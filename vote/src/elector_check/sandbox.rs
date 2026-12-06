//! The sandbox: one account, the elector, run by ever-node's own executor and VM (`ever_executor` 1.18.22,
//! `ever_vm` 2.2.21) under the network's block config. The sandbox plays the config contract's part: it
//! publishes the config's params as the block config and changes them where a state says so.

use std::collections::{BTreeSet, HashSet};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use ever_block::{
    Account, BuilderData, Cell, CommonMessage, ConfigParams, CurrencyCollection, Deserializable, ExternalInboundMessageHeader, Grams,
    HashmapE, HashmapType, InternalMessageHeader, Message, MsgAddressExt, MsgAddressInt, Serializable, SliceData, TrComputePhase,
    TransactionDescr, TransactionTickTock, UInt256,
};
use ever_executor::{BlockchainConfig, ExecuteParams, ExecutorError, OrdinaryTransactionExecutor, TickTockTransactionExecutor, TransactionExecutor};
use ever_vm::SmartContractInfo;
use ever_vm::executor::gas::gas_state::Gas;
use ever_vm::executor::{Engine, EngineTraceInfo, EngineTraceInfoType};
use ever_vm::stack::integer::IntegerData;
use ever_vm::stack::savelist::SaveList;
use ever_vm::stack::{Stack, StackItem};

pub const EVER: u128 = 1_000_000_000;

/// What runs on the elector: a message, a tick, or a getter call.
#[derive(Clone)]
pub enum Input {
    /// an internal message; `bounced` marks a message that bounced back to the elector
    Message { src: Box<MsgAddressInt>, value: u128, body: Cell, bounced: bool },
    External { body: Cell },
    Tick,
    Get { method: &'static str, args: Vec<Arg> },
}

/// A getter's argument.
#[derive(Clone)]
pub enum Arg {
    Int(i64),
    U256(UInt256),
}

impl Arg {
    fn item(&self) -> StackItem {
        match self {
            Arg::Int(n) => StackItem::int(*n),
            Arg::U256(n) => StackItem::integer(IntegerData::from_unsigned_bytes_be(n.as_slice())),
        }
    }
}

/// A message the elector sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Sent {
    pub dst: Option<UInt256>,
    pub value: u128,
    pub bounce: bool,
    pub bounced: bool,
    pub op: Option<u32>,
    /// the 32 bits after the op and the query id: a returned stake's reason
    pub arg: Option<u32>,
    pub body: UInt256,
}

/// The instructions a run executed: each site (its cell and bit offset) and kind, and where the VM stopped
/// with an exception.
#[derive(Clone, Default)]
pub struct Trace {
    pub sites: HashSet<(UInt256, usize)>,
    pub kinds: BTreeSet<String>,
    pub exception_at: Option<(UInt256, usize)>,
}

impl Trace {
    fn record(&mut self, info: &EngineTraceInfo) {
        let site = (info.cmd_code.cell().repr_hash(), info.cmd_code.pos());
        match info.info_type {
            EngineTraceInfoType::Normal => {
                self.sites.insert(site);
                if let Some(kind) = info.cmd_str.split_whitespace().next() {
                    self.kinds.insert(kind.to_string());
                }
            }
            EngineTraceInfoType::Exception => self.exception_at = Some(site),
            _ => {}
        }
    }
}

/// What one run did.
#[derive(Clone)]
pub struct Run {
    /// false for an external message the elector did not accept
    pub accepted: bool,
    pub success: bool,
    pub exit: i32,
    /// the elector's data after the run
    pub data: Option<Cell>,
    pub sent: Vec<Sent>,
    pub gas: i64,
    /// a getter's results
    pub values: Option<String>,
    pub trace: Trace,
}

impl Run {
    /// The op of the first message sent: the answer.
    pub fn answer(&self) -> Option<u32> {
        self.sent.first().and_then(|s| s.op)
    }
}

#[derive(Clone)]
pub struct Sandbox {
    pub params: ConfigParams,
    /// the elector's `Account` cell
    pub elector: Cell,
    pub address: MsgAddressInt,
    /// config param 0's address, which sends the upgrade and the config's answers
    pub config: MsgAddressInt,
    pub now: u32,
    lt: u64,
    /// messages the elector sent to the config contract, for the sandbox to answer
    pub to_config: Vec<Message>,
}

fn key(id: i32) -> Result<SliceData> {
    SliceData::load_builder(id.write_to_new_cell()?)
}

/// The account part of a masterchain address.
pub fn account_id(address: &MsgAddressInt) -> UInt256 {
    UInt256::from_slice(&address.address().get_bytestring(0))
}

pub fn masterchain(id: &UInt256) -> Result<MsgAddressInt> {
    MsgAddressInt::with_standart(None, -1, id.clone().into())
}

impl Sandbox {
    /// The elector with `code` and `data` at the address config param 1 names, under `params`.
    pub fn new(params: ConfigParams, code: Cell, data: Cell, balance: u128, now: u32) -> Result<Self> {
        let address_of = |id: i32| -> Result<MsgAddressInt> {
            let mut value = params.config_params.get(key(id)?)?.with_context(|| format!("no config param {id}"))?;
            let id = SliceData::load_cell(value.checked_drain_reference()?)?.get_next_hash()?;
            masterchain(&id)
        };
        let (address, config) = (address_of(1)?, address_of(0)?);
        let mut state = ever_block::StateInit::default();
        state.set_code(code);
        state.set_data(data);
        state.set_special(ever_block::TickTock { tick: true, tock: true });
        let account = Account::active_by_init_code_hash(address.clone(), CurrencyCollection::with_grams(balance.try_into()?), 0, state, false)?;
        Ok(Self { params, elector: account.serialize()?, address, config, now, lt: 1_000_000_000_000, to_config: vec![] })
    }

    pub fn param(&self, id: i32) -> Result<Option<Cell>> {
        match self.params.config_params.get(key(id)?)? {
            Some(mut value) => Ok(Some(value.checked_drain_reference()?)),
            None => Ok(None),
        }
    }

    /// Sets config param `id` to `value` as it is, or removes it.
    pub fn set_param(&mut self, id: i32, value: Option<&Cell>) -> Result<()> {
        match value {
            Some(cell) => self.params.config_params.setref(key(id)?, cell)?,
            None => self.params.config_params.remove(key(id)?)?,
        };
        Ok(())
    }

    fn account(&self) -> Result<Account> {
        Account::construct_from_cell(self.elector.clone())
    }

    pub fn code(&self) -> Result<Cell> {
        self.account()?.get_code().context("the elector has no code")
    }

    pub fn data(&self) -> Result<Cell> {
        self.account()?.get_data().context("the elector has no data")
    }

    pub fn set_data(&mut self, data: Cell) -> Result<()> {
        let mut account = self.account()?;
        account.set_data(data);
        self.elector = account.serialize()?;
        Ok(())
    }

    fn message(&self, input: &Input) -> Result<Message> {
        Ok(match input {
            Input::Message { src, value, body, bounced } => {
                let value = CurrencyCollection::with_grams((*value).try_into()?);
                let mut header = InternalMessageHeader::with_addresses_and_bounce((**src).clone(), self.address.clone(), value, !bounced);
                header.bounced = *bounced;
                Message::with_int_header_and_body(header, SliceData::load_cell(body.clone())?)
            }
            Input::External { body } => {
                let header = ExternalInboundMessageHeader { src: MsgAddressExt::AddrNone, dst: self.address.clone(), import_fee: Grams::zero() };
                Message::with_ext_in_header_and_body(header, SliceData::load_cell(body.clone())?)
            }
            _ => bail!("not a message"),
        })
    }

    /// Runs `input` on the elector at the sandbox's time; `traced` records the instructions run.
    pub fn run(&mut self, input: &Input, traced: bool) -> Result<Run> {
        if let Input::Get { method, args } = input {
            return self.get(method, args, traced);
        }
        self.lt += 1_000;
        let trace = Arc::new(Mutex::new(Trace::default()));
        let mut params = ExecuteParams {
            block_unixtime: self.now,
            block_lt: self.lt,
            last_tr_lt: Arc::new(AtomicU64::new(self.lt)),
            block_version: self.params.global_version(),
            ..Default::default()
        };
        if traced {
            let trace = trace.clone();
            params.trace_callback = Some(Arc::new(move |_: &Engine, info: &EngineTraceInfo| trace.lock().unwrap().record(info)));
        }
        let config = BlockchainConfig::with_config(self.params.clone())?;
        let before = self.elector.clone();
        let result = match input {
            Input::Tick => TickTockTransactionExecutor::new(config, TransactionTickTock::Tick).execute_with_libs_and_params(None, &mut self.elector, params),
            _ => {
                let message = CommonMessage::Std(self.message(input)?);
                OrdinaryTransactionExecutor::new(config).execute_with_libs_and_params(Some(&message), &mut self.elector, params)
            }
        };
        let trace = trace.lock().unwrap().clone();
        let tx = match result {
            Ok(tx) => tx,
            Err(e) => {
                self.elector = before;
                let exit = match e.downcast_ref::<ExecutorError>() {
                    Some(ExecutorError::NoAcceptError(code, _)) => *code,
                    Some(ExecutorError::ExtMsgComputeSkipped(_) | ExecutorError::NoFundsToImportMsg) => -1,
                    _ => return Err(anyhow!("{e}")).context("the executor fails"),
                };
                return Ok(Run { accepted: false, success: false, exit, data: Some(self.data()?), sent: vec![], gas: 0, values: None, trace });
            }
        };
        let (compute, aborted) = match tx.read_description()? {
            TransactionDescr::Ordinary(d) => (d.compute_ph, d.aborted),
            TransactionDescr::TickTock(d) => (d.compute_ph, d.aborted),
            _ => bail!("an unexpected transaction type"),
        };
        let (success, exit, gas) = match compute {
            TrComputePhase::Vm(vm) => (vm.success && !aborted, vm.exit_code, vm.gas_used.as_u64() as i64),
            TrComputePhase::Skipped(_) => (false, -1, 0),
        };
        let mut sent = Vec::new();
        let mut to_config = Vec::new();
        tx.iterate_out_msgs(|m| {
            let m = m.get_std()?.clone();
            let op = m.body().filter(|b| b.remaining_bits() >= 32).map(|mut b| b.get_next_u32()).transpose()?;
            let arg = m.body().filter(|b| b.remaining_bits() >= 128).map(|mut b| b.move_by(96).and_then(|_| b.get_next_u32())).transpose()?;
            let body = m.body().map(|b| b.into_cell().repr_hash()).unwrap_or_default();
            let (value, bounce, bounced) = match m.int_header() {
                Some(h) => (h.value.grams.as_u128(), h.bounce, h.bounced),
                None => (0, false, false),
            };
            let dst = m.dst_ref().map(account_id);
            if m.dst_ref() == Some(&self.config) {
                to_config.push(m.clone());
            }
            sent.push(Sent { dst, value, bounce, bounced, op, arg, body });
            Ok(true)
        })?;
        self.to_config.extend(to_config);
        Ok(Run { accepted: true, success, exit, data: Some(self.data()?), sent, gas, values: None, trace })
    }

    /// Runs a getter as a node's `runget` does: the method id on the stack over its arguments.
    fn get(&self, method: &str, args: &[Arg], traced: bool) -> Result<Run> {
        let account = self.account()?;
        let (Some(code), Some(data), Some(balance)) = (account.get_code(), account.get_data(), account.balance()) else {
            bail!("the elector is not active")
        };
        let capabilities = BlockchainConfig::with_config(self.params.clone())?.capabilites();
        let mut info = SmartContractInfo::with_myself(SliceData::load_cell(self.address.serialize()?)?);
        info.unix_time = self.now;
        info.balance = balance.clone();
        info.config_params = self.params.config_params.data().cloned();
        info.capabilities = capabilities;
        info.set_mycode(code.clone());
        let mut ctrls = SaveList::new();
        ctrls.put(4, &mut StackItem::Cell(data.clone())).map_err(|e| anyhow!("{e}"))?;
        ctrls.put(7, &mut info.into_temp_data_item()).map_err(|e| anyhow!("{e}"))?;
        let mut stack = Stack::new();
        for arg in args {
            stack.push(arg.item());
        }
        stack.push(StackItem::int(method_id(method)));
        let mut engine = Engine::with_capabilities(capabilities).setup(SliceData::load_cell(code)?, Some(ctrls), Some(stack), Some(Gas::test()));
        let trace = Arc::new(Mutex::new(Trace::default()));
        if traced {
            let trace = trace.clone();
            engine.set_trace_callback(move |_, info| trace.lock().unwrap().record(info));
        }
        let (success, exit) = match engine.execute() {
            Ok(exit) => (true, exit),
            Err(e) => (false, ever_vm::error::tvm_exception_or_custom_code(&e)),
        };
        let stack = engine.stack();
        let values = success.then(|| (0..stack.depth()).rev().map(|i| render(stack.get(i))).collect::<Vec<_>>().join(" "));
        let trace = trace.lock().unwrap().clone();
        Ok(Run { accepted: true, success, exit, data: Some(data), sent: vec![], gas: engine.gas_used(), values, trace })
    }
}

/// A getter's id: FunC's `method_id` for a named getter, CRC-16/XMODEM of the name with bit 16 set.
pub fn method_id(name: &str) -> i64 {
    let mut crc: u16 = 0;
    for byte in name.bytes() {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    (crc as i64) | 0x10000
}

/// A stack value in words that compare equal exactly when the values do.
fn render(item: &StackItem) -> String {
    match item {
        StackItem::None => "null".into(),
        StackItem::Integer(n) => n.to_string(),
        StackItem::Cell(c) => format!("cell:{}", c.repr_hash().to_hex_string()),
        StackItem::Slice(s) => format!("slice:{}", s.clone().into_cell().repr_hash().to_hex_string()),
        StackItem::Builder(b) => format!("builder:{}", b.as_ref().clone().into_cell().map(|c| c.repr_hash().to_hex_string()).unwrap_or_default()),
        StackItem::Tuple(items) => format!("[{}]", items.iter().map(render).collect::<Vec<_>>().join(" ")),
        StackItem::Continuation(_) => "continuation".into(),
    }
}

/// A HashmapE from its serialized form (a bit, then the root as a reference).
pub fn dict(bits: usize, slice: &mut SliceData) -> Result<HashmapE> {
    let root = if slice.get_next_bit()? { Some(slice.checked_drain_reference()?) } else { None };
    Ok(HashmapE::with_hashmap(bits, root))
}

pub fn store_dict(builder: &mut BuilderData, dict: &HashmapE) -> Result<()> {
    dict.write_hashmap_data(builder)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_getter_id_is_funcs() {
        // the elector's `complaint_storage_price`, as `vote` read it from its method dictionary
        assert_eq!(method_id("complaint_storage_price"), 97951);
    }
}
