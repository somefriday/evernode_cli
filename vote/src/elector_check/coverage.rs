//! Whether ever-vm knows the candidate's code, and how much of it the cases ran. The candidate's instructions
//! are listed with EverX's disassembler, from the root cell through every continuation and every procedure of
//! the method dictionary. Each is run alone in ever-vm: the VM decodes it or it does not, whatever the
//! instruction then does.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use ever_assembler::disasm::loader::Loader;
use ever_assembler::disasm::types::{Code, InstructionParameter};
use ever_block::{Cell, HashmapE, HashmapType, SliceData, UInt256};
use ever_vm::executor::gas::gas_state::Gas;
use ever_vm::executor::{Engine, EngineTraceInfoType};
use ever_vm::stack::Stack;

/// One instruction of the code: where it is, its name, and its own bits and references.
pub struct Site {
    pub cell: UInt256,
    pub offset: usize,
    pub name: &'static str,
    code: SliceData,
}

/// The candidate's code as the disassembler reads it.
pub struct Listing {
    pub sites: Vec<Site>,
    /// parts of the code the disassembler could not read as instructions
    pub unread: usize,
}

/// What the disassembler writes for a cell or a slice it cannot read.
const UNREAD: [&str; 3] = [".blob", ".cell", ";; missing cell"];

/// Every instruction of `code`.
pub fn listing(code: &Cell) -> Result<Listing> {
    let mut loader = Loader::new(false);
    let root = loader.load(&mut SliceData::load_cell(code.clone())?, false).map_err(|e| anyhow!("{e}"))?;
    let mut out = Listing { sites: Vec::new(), unread: 0 };
    let mut seen = HashSet::new();
    walk(&mut loader, &root, &mut out, &mut seen);
    Ok(out)
}

fn walk(loader: &mut Loader, code: &Code, out: &mut Listing, seen: &mut HashSet<(UInt256, usize)>) {
    for insn in code.iter() {
        if UNREAD.contains(&insn.name()) {
            out.unread += 1;
            continue;
        }
        if let Some(bytecode) = insn.bytecode() {
            let site = (bytecode.cell().repr_hash(), bytecode.pos());
            if seen.insert(site.clone()) {
                out.sites.push(Site { cell: site.0, offset: site.1, name: insn.name(), code: bytecode.clone() });
            }
        }
        // FunC keeps its procedures in a dictionary the code jumps into: the disassembler follows only
        // Solidity's form of that jump, so its values are read here.
        let bits = insn.params().iter().find_map(|p| if let InstructionParameter::Length(n) = p { Some(*n) } else { None });
        for param in insn.params() {
            match param {
                InstructionParameter::Code { code, .. } => walk(loader, code, out, seen),
                InstructionParameter::Cell { cell: Some(cell), .. } if insn.name() == "DICTPUSHCONST" => {
                    let Some(bits) = bits else { continue };
                    let mut procedures = Vec::new();
                    let read = HashmapE::with_hashmap(bits, Some(cell.clone())).iterate_slices(|_, value| {
                        procedures.push(value);
                        Ok(true)
                    });
                    if read.is_err() {
                        out.unread += 1;
                    }
                    for mut procedure in procedures {
                        match loader.load(&mut procedure, false) {
                            Ok(code) => walk(loader, &code, out, seen),
                            Err(_) => out.unread += 1,
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// Gas for an instruction run alone. The VM decodes the first instruction whatever gas it has; a call or a
/// loop that would then run on, as a call into the code's own start does, stops within about 100 steps.
const ALONE_GAS: i64 = 1_000;

/// Whether ever-vm, under `capabilities`, decodes the instruction at `site`, run alone on an empty stack. The
/// VM traces the first instruction of a run with its text when it decodes it, and with none when it does not.
/// One that needs a capability the network lacks is refused by name, and counts as not known.
pub fn known(site: &Site, capabilities: u64) -> bool {
    let first: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let gas = Gas::new(ALONE_GAS, 0, ALONE_GAS, 10);
    let mut engine = Engine::with_capabilities(capabilities).setup(site.code.clone(), None, Some(Stack::new()), Some(gas));
    let seen = first.clone();
    engine.set_trace_callback(move |_, info| {
        let mut first = seen.lock().unwrap();
        if first.is_none() && info.info_type == EngineTraceInfoType::Normal {
            *first = Some(info.cmd_str.clone());
        }
    });
    // ever-vm panics while it traces a division whose mode it does not have: it has not decoded that one either
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.execute()));
    let refused = matches!(&ran, Ok(Err(e)) if e.to_string().contains("is absent"));
    let decoded = first.lock().unwrap().as_ref().is_some_and(|text| !text.is_empty());
    decoded && !refused
}

/// The instructions line's facts about the candidate's code.
pub struct Coverage {
    /// the instructions the disassembler lists
    pub all: usize,
    /// those of them the cases ran
    pub ran: usize,
    /// parts of the code the disassembler could not read as instructions
    pub unread: usize,
    /// instructions the cases ran in the code's own cells that the disassembler does not list
    pub unlisted: usize,
    /// the first listed instruction ever-vm does not know: its cell, bit offset and name
    pub unknown: Option<(UInt256, usize, &'static str)>,
}

/// Every cell of `code`, by its hash.
fn cells(code: &Cell, found: &mut HashSet<UInt256>) {
    if found.insert(code.repr_hash()) {
        for i in 0..code.references_count() {
            if let Ok(child) = code.reference(i) {
                cells(&child, found);
            }
        }
    }
}

/// `ran` is every instruction site the cases ran in the candidate's runs. A case may run other code there,
/// as the upgrade cases run the code they install: a site outside `code`'s own cells is not counted.
pub fn coverage(code: &Cell, ran: &HashSet<(UInt256, usize)>, capabilities: u64) -> Result<Coverage> {
    let listing = listing(code)?;
    let listed: HashSet<(UInt256, usize)> = listing.sites.iter().map(|site| (site.cell.clone(), site.offset)).collect();
    let mut own = HashSet::new();
    cells(code, &mut own);
    let unknown = listing.sites.iter().find(|site| !known(site, capabilities));
    Ok(Coverage {
        all: listing.sites.len(),
        ran: listed.intersection(ran).count(),
        unread: listing.unread,
        unlisted: ran.difference(&listed).filter(|(cell, _)| own.contains(cell)).count(),
        unknown: unknown.map(|site| (site.cell.clone(), site.offset, site.name)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ever_block::BuilderData;

    fn code(bytes: &[u8]) -> Cell {
        let mut b = BuilderData::new();
        b.append_raw(bytes, bytes.len() * 8).unwrap();
        b.into_cell().unwrap()
    }

    #[test]
    fn every_instruction_is_listed_with_its_place_through_continuations() {
        // NOP; PUSHCONT { INC }; DROP, which the disassembler calls POP
        let listed = listing(&code(&[0x00, 0x91, 0xa4, 0x30])).unwrap();
        let names: Vec<_> = listed.sites.iter().map(|s| (s.name, s.offset)).collect();
        assert_eq!(names, [("NOP", 0), ("PUSHCONT", 8), ("INC", 16), ("POP", 24)]);
        assert_eq!(listed.unread, 0);
    }

    #[test]
    fn the_vm_knows_an_instruction_whatever_it_then_does() {
        // DROP on an empty stack fails, and is known all the same
        let listed = listing(&code(&[0x30])).unwrap();
        assert!(known(&listed.sites[0], 0));
    }

    #[test]
    fn an_instruction_the_vm_does_not_know_is_found_among_those_no_case_ran() {
        let alone = |bytes: &[u8]| Site { cell: UInt256::default(), offset: 0, name: "?", code: SliceData::load_cell(code(bytes)).unwrap() };
        // 0xf8 0x06 is no instruction of ever-vm
        assert!(!known(&alone(&[0xf8, 0x06]), 0));
        // 0xd7 0x29 is one cut short: ever-vm cannot decode it
        assert!(!known(&alone(&[0xd7, 0x29]), 0));
        // 0xa9 0x00 is a division with no mode: ever-vm panics on it
        assert!(!known(&alone(&[0xa9, 0x00]), 0));
        let nop = code(&[0x00, 0x00]);
        let all = coverage(&nop, &HashSet::new(), 0).unwrap();
        assert_eq!((all.all, all.ran, all.unlisted, all.unknown.is_none()), (2, 0, 0, true));
        // one of the two ran; so did a place in this cell the listing does not hold, and one in other code
        let ran: HashSet<_> = [(nop.repr_hash(), 0), (nop.repr_hash(), 3), (UInt256::from([9; 32]), 0)].into_iter().collect();
        let some = coverage(&nop, &ran, 0).unwrap();
        assert_eq!((some.ran, some.unlisted), (1, 1));
        // MYCODE needs a capability: without it ever-vm does not know it, whether or not a case ran it
        let gated = code(&[0x00, 0xf8, 0x2a]);
        let ran: HashSet<_> = [(gated.repr_hash(), 8)].into_iter().collect();
        assert_eq!(coverage(&gated, &ran, 0).unwrap().unknown, Some((gated.repr_hash(), 8, "MYCODE")));
        assert_eq!(coverage(&gated, &ran, ever_block::GlobalCapabilities::CapMycode as u64).unwrap().unknown, None);
        // an instruction cut short is none to the disassembler either: it reads none of that code, and says so
        let unread = coverage(&code(&[0x00, 0xd7, 0x29]), &HashSet::new(), 0).unwrap();
        assert_eq!((unread.all, unread.unread, unread.unknown.is_none()), (0, 1, true));
    }

    #[test]
    fn the_bundled_elector_is_listed_whole_and_checked_at_once() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/elector-2dfaa64c.boc");
        let code = ever_block::read_single_root_boc(std::fs::read(path).unwrap()).unwrap();
        let started = std::time::Instant::now();
        let all = coverage(&code, &HashSet::new(), 0).unwrap();
        assert_eq!((all.all, all.ran, all.unread, all.unlisted, all.unknown.is_none()), (2223, 0, 0, 0, true));
        // its calls into the method dictionary, run alone, call the code's own start: with the VM's test gas
        // one of them ran for 3 minutes
        assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
    }
}
