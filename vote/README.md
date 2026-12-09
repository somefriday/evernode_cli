# evernode-vote

Changes Everscale's network configuration by validator vote. First of all it **burns the config master key**
(the "dictator"), so that from then on only validators can change the configuration. The same machinery
votes on **any config param** and on **config or elector code upgrades**.

Every proposal is checked against the config contract's rules and ever-node's own param parser. It is
dry-run on the contract's real code under ever-node's own executor before anything is paid for or sent, and
every vote is followed until the config counts it. A proposal's whole life can be played out offline
(`simulate`) against the live contract state.

The tool reaches the chain through a GraphQL endpoint. A validator of any type (single node, nominator,
DePool) votes with nothing else but that endpoint and its node's key.

It is the engine of evernode's `vote` group (see [evernode vote](#evernode-vote) and the runbook's §8),
which describes managed nodes and their Safes to it. On its own it works from a net file.

## How the contract decides

Everscale's config contract (`-1:5555…5555`) is TON's FunC config contract (`res/ton-config-code.fc`; the
April 2020 source Everscale forked differs only in a getter). Its storage is `cfg_dict seqno public_key
vote_dict`, and `public_key` is the dictator. An external message signed with it can set any param, replace
the config or elector code, or appoint another key.

Validators can do the same by vote:

1. **Proposal.** An internal message from a masterchain account:
   `0x6e565052 query_id ttl ^[cfg_proposal#f3 param_id value:^Cell if_hash_equal:(Maybe uint256)] critical:Bool`,
   carrying the storage price `(bit_price·(bits+1024) + cell_price·(refs+2)) · ttl`. The bits and refs are
   counted over the value's distinct cells. The contract keeps exactly the price and returns the rest.
2. **Votes.** Each validator signs `"VotE" idx proposal_hash` with its key in the *current* p34. Any
   masterchain account delivers it: `0x566f7465 query_id signature "VotE" idx proposal_hash`. A round is won
   when the voters' weight exceeds 3/4 of the set's weight. The voter list resets when p34 changes.
3. **Acceptance.** After `min_wins` won rounds (p11; critical params from p10 use `critical_params`) within
   `max_tot_rounds`, and with at most `max_losses` lost rounds, the value is stored as param `param_id`.
   `-999` also sets the dictator key, `-1000` the config code, and `-1001` forwards `upgrade_code` to the
   elector.

On mainnet the rules are: normal params need 2 won rounds; critical params need 4; both allow 2
lost rounds. A proposal starts with `max_tot_rounds` (3 normal, 7 critical) rounds left after the one it is
registered in, so it can be voted in at most 4 or 8 rounds.

### What to burn the key to

ever-vm checks signatures with ed25519-dalek 2's non-strict `verify`, which accepts small-order keys.
**Key 0** is what a `-999` proposal without a value would set, and it is such a point: a forged signature
`R = identity, s = 0` passes for about every fourth message. `emulate::tests::zero_dictator_key_is_forgeable_on_the_contract`
gets a forged dictator command **accepted by the real config contract under ever-vm**. Burning to 0 hands
the key to everybody.

The tool burns to a 32-byte string that **is not a curve point**: no signature can ever verify. On this
network the old key's messages then fail with exit 12 (a VM fatal error, because `CapsTvmBugfixes2022` is
off); with that capability on they fail with exit 34. The key is derived from a public label, so anyone can
check that nobody chose it:

```
$ evernode-vote burn-key
key:     ff01a3b8bd7503002aaf6f3f00bf2bddd2ae690bd401b360bf549d7b0c1ba280  (sha256(label ":" 0), not a point)
```

## What a vote needs

| Step | Needs |
|---|---|
| read the chain, send messages, follow them to their transactions | a GraphQL endpoint (`endpoint`) |
| vote signature | the validator's current key: read from the node's key ring (`keyring`), or the node signs over its control server (`control`; the key never leaves it) |
| vote delivery | nothing: an external message signed by the validator alone (the default); or a masterchain wallet (`relay`) |
| proposal | a masterchain wallet of any kind with the price + 2 EVER (`payer`) |

Nothing has to run on a validator's host. Validator keys change every election, so every validator signs
in every round: automatic with `control` and with a key ring read on the host; a copied key ring must be
refreshed after each election. On a network of independent operators, each runs `cast --watch` with their
own keys. The votes add up on chain.

## Install

With evernode, `sudo evernode host setup` builds it from the copy of this
directory the evernode package carries. On its own:

```sh
cargo install --locked --path .            # Rust 1.90 or newer
docker build -o /usr/local/bin .           # or: a static Linux binary, with no Rust on the host
```

## Commands

```sh
cargo build --release
B=target/release/evernode-vote

$B burn-key                                # the burn key and why it is unusable
$B status   --net NET [--keys]             # dictator, voting rules, p34 (and who holds which key), proposals by round
$B param    --net NET 17                   # a param as ever-node's JSON, its hash, mandatory/critical, rounds needed
$B simulate --net NET CHANGE               # the proposal's whole life offline, on the live contract state
$B review-elector --net NET --elector-code BOC --proposal H [--node NAME] [--source TEXT]   # is H this elector code? the current elector; the test suite on both
$B propose  --net NET CHANGE [--dry-run] [--lock FILE]   # check, dry-run and register
$B cast     --net NET CHANGE|--proposal H [--watch]   # vote with every current key the listed nodes hold
$B run      --net NET CHANGE [--yes]       # vote every round until it takes effect; registers it first if nobody has
$B burn     --net NET                      # run --burn
$B follow   --net NET --proposal H [--dry-run]   # one pass for evernode's schedule: JSON lines on stdout
$B complaint --net NET list                # the complaints of every election whose stakes the elector holds
$B complaint --net NET show HASH           # one complaint: the accused, the fine, the reward, the votes, its evidence recounted
$B complaint --net NET count --validator KEY --from WHEN --to WHEN   # a validator's blocks against its share, with an estimate
$B complaint --net NET simulate --validator KEY --fine-share 10   # a complaint played to its end on a copy of the elector
$B complaint --net NET file --validator KEY --from WHEN --to WHEN --fine-share 10   # files it, paid by the net file's payer
$B complaint --net NET vote HASH          # votes with the net file's keys, carried by its relay wallet
$B complaint --net NET collect            # the payer's credit in the elector, paid out
$B dictator-ping --net NET [--keys K] [--expect accepted|rejected]   # does a key still command the config? (or: not delivered)
$B dictator-set  --net NET --param N --value-json|--value-boc   # while a dictator exists: set a param directly
$B wrap-code     --net NET [--elector]     # code that behaves like the current config code, with another hash
$B boc-hash      --boc BOC                 # a value's hash, as if_hash_equal and code hashes compare it
$B mint-wallet   --name payer              # a new EverWallet file: fund its address, its first message deploys it
```

`CHANGE` is one of:
- `--burn [--label L]`
- `--dictator KEY [--allow-usable-key]`
- `--param N --value-json JSON|--value-boc BOC`. The JSON is ever-node's zerostate format
  (`{"p17": {...}}` or the value alone); start from `param` output. `--if-hash auto|current|none|HASH`
  defaults to the current value's hash.
- `--config-code BOC`
- `--elector-code BOC [--elector-data BOC]`

Changes to p0, p1, p8–p12, p32, p34, p36 and the code upgrades need `--force`. A JSON value must read back
exactly as written: ever-node's reader ignores unknown fields, prefers a number's `_dec` twin and wraps
numbers that do not fit, so the value it builds is written back with its own serializer and compared, field
by field. A number's hex twin may be left out. `propose` and `status` show a change field by field.

**Every vote is followed until the config counts it.** An external vote's own transaction, or the config's
transaction for the internal message a relay sent, must be found through the endpoint and succeed. A vote
is sent only if its dry run shows the config counting it (the validator among the round's voters) or
accepting the proposal with it: the config takes an external vote's seqno before it counts the vote, so a
vote that would count nothing is not sent. Then the config's state after the vote's transaction must list
the validator among the round's voters, or, for a relayed vote, the config's answer must say the vote counted
or accepted the proposal. An external vote gets no answer: a proposal gone after it may have been closed by
another vote first, so it is reported as closed, not as counted, and the next pass says how it ended. Each
vote prints that transaction's hash. A vote that is not counted is
signed and sent again at the next pass; once another message took the seqno, a vote is called lost only if
the config does not count its validator. `cast` without `--watch` ends once every key held is counted in the
current round, or the round is won without them. It fails, after voting with the rest, if a listed node
could not be asked for its keys, and it stops early if the contract refuses a vote in its dry run. Keys whose
p34 entry the contract cannot read are never voted with: the round line names them. `propose --dry-run`
exits 1 if the config would not register the proposal.

**A payment is made once.** The dry run checks that the config would keep exactly the price shown, and
`propose` asks before it pays, in the same run (`--yes` pays without asking; with no terminal and no
`--yes` it refuses), so the value confirmed is the value sent. `--lock FILE` locks that file (flock) after
the answer and before the payment, until the run ends; while someone else holds it, nothing is paid. A payment sent again because its message
expired unexecuted is not asked about again while the value is the one confirmed. A proposal already registered is not paid
for: `propose` says so and points to `--proposal`. A wallet message that may have reached the network,
because something failed after it was handed to the endpoint, is looked up before anything new is sent. It
counts as unexecuted only once the endpoint holds a block made after its expiry (plus 20 s for indexing),
never by the wall clock alone: a lagging endpoint must not make a late payment look lost. The internal
message that pays is followed to the config's answer; the answer line shows what the config kept, measured
as the value paid minus the value sent back. A wallet message is also refused if its dry run drops the
transfer: the wallets send with "ignore errors", so a transfer the balance does not cover would otherwise
"succeed" and send nothing.

**`follow`** is evernode's schedule's pass: one read of the chain, a vote with every key the listed nodes
hold that the config has not counted in the current round (each followed until counted, tried again after
a lost seqno race), and a report. Progress goes to stderr; stdout carries JSON lines: `{"vote": …}` for each
vote of ours the moment it is known counted, then the report (state `open`, `applied` or `not applied`,
progress, the next pass time). It keeps nothing: evernode hands back `known` (param, target, the config
version last read open) in the net description. With it, a missing proposal is closed; without it,
`follow` needs the proposal registered. A config older than `known`'s version is a stale endpoint and is
never acted on, and after voting a pass decides from the config's state that includes its own vote, never
from another read. A proposal voted on by its hash gets `propose`'s checks first. An elector upgrade that is
gone but not yet in the elector's code is read again for up to two minutes: the elector applies it in its
own transaction, after the config's. The result line starts with `CANNOT WIN` when the validators whose
entries the contract reads hold no more than 3/4 of the weight, and names any key held here that cannot
vote.

Campaigns print one line per change of the round state and keep running through transient errors. Options:
- `--from WALLET`: the wallet file that pays for the proposal (default: the net file's `payer`)
- `--relay WALLET`: carry votes as internal messages through this wallet. Without it, and without `relay` in
  the net file, votes go as external messages.
- `--external`: external messages even if the net file sets a relay
- `--settle 40`: wait after a new validator set starts before voting (see the test results)
- `--timeout`: off by default; on mainnet a critical change takes 4+ rounds of ~18 h

### The net file

```json
{
  "endpoint": "https://mainnet.evercloud.dev/<project>/graphql",
  "payer": "wallets/payer.json",
  "nodes": [
    {"name": "validator01", "keyring": "/var/lib/ever-validator/nodes/validator01/node_cfg/config.json"},
    {"name": "node2", "control": "keys/console-node2.json", "address": "127.0.0.1:3032"}
  ]
}
```

Paths are relative to the file. The file can be a pipe (`--net /dev/fd/N`), as evernode passes it.
- `endpoint`: the chain. Every command needs it. Keep a URL that holds a project key out of shared
  places (`runs/` is git-ignored).
- `nodes`: the validators this operator votes for, by where their keys are. `keyring` is the node's config
  file; `control` is a `console.json` or its `config` section, and `address` overrides its server address.
- `payer` pays for proposals. `relay`, if set, carries votes as internal messages. Each is a wallet file's
  path, or the wallet file's content in its place.
- **A wallet that stakes should not carry votes.** Replay protection rejects a message once a newer one from
  the same wallet has executed, so two senders on one wallet lose messages.
- `dictator` exists only for test networks, whose master key the test holds. A node's `exec` runs `console`
  next to it, for `review-elector`.

Wallet files:

```json
{"name": "payer", "type": "ever_wallet", "address": "-1:…", "public": "…", "secret": "…"}
{"name": "validator01", "type": "multisig", "address": "-1:…",
 "keys": ["/var/lib/ever-validator/nodes/validator01/keys/validator01_1.keys.json"]}
{"name": "surf", "type": "multisig", "address": "-1:…", "phrases": ["word1 … word12"]}
```

- `type` is required: which wallet it is is never guessed.
- `ever_wallet`: one key, and the address must be the EverWallet of that key, which is checked when the
  wallet is opened. `mint-wallet --name payer` makes a new one; send its address some EVER, and its first
  message deploys it.
- `multisig`: SafeMultisig, SetcodeMultisig or SurfMultisig (same transfer functions), with the custodian
  keys held on this machine: key files `{"public", "secret"}`, as ever-cli and evernode write them. A
  transfer signs only with keys among the account's custodians.
- `phrases`: seed phrases, from which the keys are derived as ever-cli and ever-sdk do: BIP39 (English, 12
  to 24 words, checksum checked), BIP32 on secp256k1 along `m/44'/396'/0'/0/0`, and that private key as the
  ed25519 secret. Checked against ever-cli 0.44 (`wallet::tests`).
- A key that does not fit the wallet ends the command at once, and nothing is sent: an `ever_wallet` whose
  address is not its key's, an account that does not answer the multisig's getters, or keys none of which
  is a custodian. Another try would fail the same way. Network errors are retried.

## GraphQL

The tool reaches the chain only through a GraphQL endpoint: evercloud's public API, or q-server in front of
a local network (the ever-gql project).
- **Reads.** Account states (`blockchain.account.info.boc`). Every campaign pass first checks that the
  endpoint's newest masterchain block is less than 60 s old.
- **Sends.** `postRequests` with the message's hash, body and expiry. A dropped connection is retried; a
  message is identified by its hash, so a copy is harmless.
- **A busy server.** An answer of 429, 502, 503 or 504, or one whose GraphQL error the server reports as its own
  (`INTERNAL_SERVER_ERROR`, as when it loses its database connection), is asked again after 2, 4, 8 and 16 s, or
  after the server's `Retry-After`, a minute at most; then it is reported. So is a server that cannot be reached
  (down or restarting: nothing was sent). A request with no answer within 60 s is asked twice more. Each wait is said
  on stderr. Queries go one at a time.
- **Follow-up.** `blockchain.transactions_by_in_msg` gives the transaction a message caused, with its exit
  code and the internal messages it sent (`out_messages { hash dst }`). A message with no transaction by its
  expiry (plus 20 s for indexing) did not land. A wallet sends its next message only after the previous
  one's transaction. A relayed vote is followed one step further, by the hash of the message the relay
  sent, into the config's own transaction (within 60 s).
- **Counted.** After a vote's transaction, the config's account state that includes it must list the
  validator among the round's voters.

Node control servers still sign (`control`).

**The local endpoint and evercloud are the same interface for this tool** (checked 2026-11-02: q-server
0.68.0 locally, 0.66.1 at evercloud):
- **Schema.** Every field, argument and input type the tool uses has the same type on both.
- **Answers.** The tool's queries, sent verbatim to both, come back in the same shapes: `lt` as `0x` hex,
  addresses as `wc:hex`, account BOCs in standard base64, `boc: null` for a missing account, `[]` for an
  unknown message hash, `dst: ""` for an outbound external message.
- **Behind the interface they differ.** Locally, sent messages go through Kafka to one feed node; if that
  node loses its Kafka consumer, posts are still accepted but never delivered. At evercloud, heavy
  scans can fail with `INTERNAL_SERVER_ERROR`; the tool only looks things up by address or hash.

What mainnet has, as it matters here:
- **Same contract.** The config contract's code hash is `bac24be4…`, the code the engine's tests run, so
  everything verified on it applies.
- **Same rules.** Critical changes (including `-999`) need 4 won rounds, with 2 lost ones allowed, within at
  most 8 rounds; p11 is not critical.
  Rounds last 65,536 s (about 18 h), so a critical change takes 3–4 days of voting.
- **No signature id.** p8 does not set `CapSignatureWithId`, so votes are signed without a network id. The
  tool refuses a network whose p8 sets it: it signs and dry-runs without an id.
- **The elector is TON's FunC elector** (code `3f9e354f…`): its root is the FunC method table, as in the
  config's. `status` reads no elector: the round and the elections come from params 15, 34 and 36.

## Who signs what

A vote has two parts.

**The vote itself is the same for every validator.** It is signed once, by the validator's key in p34:
the node's key, created by its `election-bid`. No wallet, owner or custodian key is involved, and no
multisig count applies.

```
internal:  0x566f7465 query_id:64 signature:512 | "VotE" idx:16 proposal:256     (signed part after |)
external:  signature:512 | "Vote" seqno:32 valid_until:32 idx:16 proposal:256
```

An internal vote signs nothing that changes between rounds except the key, so it can be signed early and
delivered by anyone. An external vote includes the contract's seqno, so it must be signed just before
sending.

**The carrier is whatever reaches the config.** A proposal must be paid for by a masterchain account. An
internal vote must come from a masterchain account. An external vote needs no account, but it names the
contract's seqno: only one external message can take each seqno, and a vote that loses the race is signed
again with the next one.

| Setup | Votes | Pays for a proposal |
|---|---|---|
| any validator | an external message signed by its key (the default) | |
| EverWallet (masterchain) | carries them (`relay`) | yes; a new one is deployed by its first message |
| SafeMultisig / SetcodeMultisig / SurfMultisig, 1 custodian (masterchain) | carries them | yes (`sendTransaction`) |
| the same, k of n custodians | carries them if k keys are here | yes: one custodian submits, the others confirm. Each runs the same command with their own keys, and it confirms the pending transaction. At most 4 cells of payload: a burn or a small param, not code |
| DePool validator | its wallet cannot: it is in workchain 0, and its stake proxy has no key | a masterchain EverWallet, funded from its own wallet |
| nominator | its hot wallet (a masterchain Safe) can; the nominator contract only through its cold owner | the hot wallet |

So the vote's signature never depends on the setup, and external votes need no wallet at all. The setup
only decides who can pay for the proposal, which one validator does once.

## evernode vote

evernode's `vote` group (`../evernode/voting.py`) runs this binary for its operator commands. It writes the
net description into a pipe (`--net /dev/fd/N`): the endpoint, absolute paths, and wallets in place, so that
a seed phrase or an endpoint's project key never shows in an argument or the engine's environment, and
the engine's errors never name the endpoint's URL. A joined
proposal's endpoint is kept in the root-only vote store while the proposal is open, and dropped when it
ends. `--endpoint` and `--yes` are evernode's own (`--yes` is passed on to a paying `propose`); every other
option passes through unchanged; `--net`, `--secret`, `--lock` and `--from` are refused. evernode sets
`EVERNODE_VOTE_WRAPPED=1` on every run: this binary's help, which evernode shows after its own, then leaves out
those four options and names `evernode vote`. Run directly, its help lists them.

- **`-n NAME`, `--all`** (root): the node's key ring, `/var/lib/ever-validator/nodes/<node>/node_cfg/config.json`,
  read in place after evernode's checks (no symlink, root's, mode 0600). ever-node rewrites it at every
  election and keeps its mode, so it is always current. The control server listens on `127.0.0.1:5888`
  inside the node's container and is not published, so `control` cannot reach evernode nodes.
- **`-n NAME` on `propose`**: the payer is the node's Safe, its address in `keys/<node>.addr` and
  every custodian's `<node>_<i>.keys.json`. evernode holds the node's operation lock while `propose` shows
  the price, asks and pays, and passes the node's election lock as `--lock`: it is taken after the answer,
  so a question left open holds up no election run, and a run holding it means nothing is paid. A solo or nominator validator's Safe is
  in the masterchain and can pay; a DePool validator's is in workchain 0 and is refused.
- **`--pay-from FILE`** (`propose`, instead of `-n`): a wallet file, read in place; neither it nor its key files may be
  readable by other users. A file that holds its key goes into the pipe as its path, and this binary reads it. A file
  without one goes in as its content, with the seed phrase typed at a hidden prompt first as `phrases`;
  then `propose` shows the price and asks before it pays.
- **`--keyring FILE`, `--control FILE`**: plain mode, from any machine, without root.
- **`join`, `leave`, `history`, `tick`** (`../evernode/vote_schedule.py`): evernode's store,
  `voting/proposals.json`, keeps every proposal joined on the host and every vote sent; cron's minute runs
  `follow` for each joined proposal whose next pass is due. With `-n` and `--all`, `cast`, `run` and `burn`
  are refused: managed nodes vote through `join`. Every payment goes through `propose`, which asks.
- evernode needs this binary's exact version (`ENGINE_VERSION` in `voting.py`; a test ties it to
  `Cargo.toml`).

## Checks before anything is sent

| Check | Why (verified in `emulate.rs` on the deployed code) |
|---|---|
| value parses with ever-node's `ConfigParamEnum` for that param and serializes back to the same cell | the network must read exactly what was voted for; unknown params get a warning |
| no removal (null value) | it registers and its price is paid, but every vote that would accept it fails with exit 7 (`idict_set_ref` with null). It can never be accepted |
| mandatory params (p9) carry `if_hash_equal` | without it the contract refuses to register (`0xcd506e6c`), whatever the value |
| `if_hash_equal` equals the current value's hash | otherwise registration fails (`0xe2646356`). If the value changes during the vote, the proposal is accepted **without effect** (reported as REMOVED) |
| critical flag from p10 | a critical param proposed as normal is refused (`0xc3726954`) |
| depth < 128, at most 1024 distinct cells | the contract refuses deeper values and cannot price bigger ones |
| dictator key is not weak, and not usable without `--allow-usable-key` | see above |
| dry run of the registration and of every vote | wrong key or index (exit 34), index outside p34 (exit 7), a p34 entry the contract cannot read (41) are never sent; a vote is sent only if the dry run's state counts it or the proposal is accepted with it, so an unknown or expired proposal (−1), an index already counted (−2) and a removal's winning vote (exit 7 after the seqno is taken) are not |
| dry run of every wallet message on the wallet's own code and state | a key that is not the wallet's or a custodian's (100), a confirmation already given (103), a payload too big for a multisig (−14), replay (52) and a transfer the balance does not cover (dropped by the action phase) are never sent |
| a proposal voted on by hash (`join`, `cast --proposal`) | `propose`'s checks: a value ever-node cannot read as written, a weak key and a removal are refused; what `propose` needs `--force` or `--allow-usable-key` for is a WARNING |
| payer balance | price + 2 EVER + fees |
| payer and relay in the masterchain | the config ignores anything else; checked before the campaign starts |
| the wallet's `type`, and its key against its account | an `ever_wallet` whose address is not its key's is refused when opened; a `multisig` signs only with custodians' keys. Either failure ends the command: no other try is made |

## Contract behaviour and network risks
- **Burning to key 0 leaves the config open to anyone.** Verified on the deployed contract. The tool
  refuses weak keys.
- **Validators whose p34 entry has tag `0x93` (since-seqno) or `0x74` (BLS key) cannot vote.** The contract
  reads only `#53/#73` and their votes fail with exit 41. If such validators hold 1/4 of the weight or
  more, no round can be won, and only the dictator could fix it.
  `status` warns; campaigns and passes print `CANNOT WIN`, and never vote with such a key: they name it.
  **Check this on mainnet before burning.**
- **After the burn, validators can still appoint a new dictator** (`-999`, 4 critical rounds). That is
  inherent in the contract.
- **p11 (the voting rules) is not critical on this network**, so a normal 2-round vote could first lower
  the critical requirements.
- **The elector has no owner key.** `upgrade_code` is accepted only from the config address
  (`elector-code.fc`). After the burn, elector upgrades need a `-1001` vote.
- **Elector upgrades by vote work, if the new code has the elector's own layout.** On an accepted `-1001`
  the config sends `upgrade_code(code, data)` to the elector. The elector checks that the sender is the
  config and sets the new code. When data follows the code, it calls the new code's upgrade hook, method
  1666 of its root method table, and a hook that throws rolls everything back; a value holding only the
  code is installed unchecked. `evernode-vote` always sends a data cell. Validators voting on new elector
  code have to review its hook: one that does not throw but rewrites storage badly would be installed. Code
  in another layout fails with exit 11. `simulate` on mainnet's state installs the elector's own code with
  a NOP appended (`wrap-code --elector`).
- **Accepted values stay in the config.** Param `-999` (and `-1000`/`-1001` after an upgrade) is stored in
  the config dict; ever-node keeps running with it (live, more than an hour).
- **Rounds are counted lazily.** A round is booked at the next vote or random tick-tock scan, once,
  however many sets went by. `RoundView` reproduces this and matches the contract at every step of the
  tests.
- **A vote can be replayed by anyone.** The signature covers only `(idx, proposal_hash)`, so a later round
  in which the validator has the same key at the same index counts it again. Once keys rotate, a replay
  fails with exit 34 (`vote_replay_needs_the_same_key_at_the_same_index`). Elections rotate keys here, but
  a validator that reuses its key and keeps its index carries its vote forward.
- **Config code upgrades work by vote.** `-1000` replaces the config code (the `throw(0)` after `set_code`
  still applies it). Verified with code that delegates to the old code (`wrap-code`): after the upgrade
  the contract keeps tick-tocking, registering, counting votes and obeying the dictator, in emulation and
  live.
- **Mainnet's config code is byte-identical to Tycho's `cli/res/config_code.boc`** (hash `bac24be4…`).
  An "upgrade" to Tycho's config code is therefore a no-op, and `simulate` now says so.
- **Votes need no wallet.** The contract also takes votes as external messages
  (`sig "Vote" seqno valid_until idx phash`), so a validator can vote holding nothing but its key (the
  default without a relay). External votes share the seqno with the dictator, so
  only one lands per seqno.
- **A multisig with several custodians cannot carry a code upgrade.** SafeMultisig's `submitTransaction`
  measures the payload before it accepts the message, on the 10,000 gas an external message gets. From 5
  cells on it runs out of gas (exit −14) before its own 8-cell limit (121). A burn (3 cells) and small
  params fit; code upgrades and large params need an EverWallet or a single-custodian multisig, whose
  `sendTransaction` does not measure the payload. Verified on the real code
  (`several_custodians_carry_at_most_four_cells_and_no_stranger`).

## Code structure

| Module | Role |
|---|---|
| `config.rs` | the contract model: storage, proposals, `RoundView` (lazy round accounting), p9/p10/p11/p34, message bodies, answer codes |
| `proposal.rs` | `Change` kinds, the checks above, value JSON/BOC via ever-node's parser, "is it in effect" |
| `emulate.rs` | `Sandbox`: the config contract under ever-node's executor (dry runs, `simulate`); wallet dry runs and getters run locally; the contract tests |
| `graphql.rs` | the chain: account states, `postRequests`, the transaction a message caused, and the one a message it sent caused |
| `campaign.rs` | one loop for every change: propose once after a dry run, vote each round until each vote is counted, stop at the outcome |
| `follow.rs` | one pass for evernode's schedule: vote what is missing in this round, report as JSON, say when the next pass is due |
| `timeline.rs` | when the current round ends and where the elections are, from p15, p34 and p36 |
| `wallet/` | wallets that pay and carry: wallet files, inline wallets and seed phrases (`mod.rs`), `ever_wallet.rs` (one key, deployed by its first message; zerostate accounts), `multisig.rs` (the SafeMultisig family: submit and confirm across custodians) |
| `node.rs`, `control.rs` | the net file, signers (key ring or control server), the native control client |
| `report.rs` | `status`, plans, `simulate`, `dictator-ping`, `dictator-set` |
| `elector_check/` | `review-elector` (`mod.rs`): the elector code's proposal simulated locally with `Change::plan` and compared with a hash; the current elector, read through a listed node's console (`exec`) or the endpoint and trusted as it is; then the test suite ([elector_testing_rules.md](elector_testing_rules.md)), on `elector/`: the states made from genesis (`states.rs`), the cases (`cases.rs`), the scenarios of several steps run from genesis on each code (`scenarios.rs`), the safety rules checked after each of their transactions (`rules.rs`), the candidate's instructions listed and those nothing ran checked against ever-vm (`coverage.rs`), the table and the changed cases in words (`report.rs`) |
| `complaint/` | `complaint list`, `show` and `count` (`mod.rs`): the elector's storage read through the endpoint, each complaint's fine, reward and votes in the current set; a validator's blocks counted by the endpoint over an interval, and the evidence's layout (`count.rs`); TON's rule and the exact shard share (`rule.rs`); a complaint played on a copy of the elector with stand-in keys, and whether the elector saves votes (`simulate.rs`); a complaint built from the count, tried on a copy and paid (`file.rs`); votes signed by the nodes' keys, tried on a copy and carried by the relay (`vote.rs`); the filer's credit asked back (`collect.rs`); what the tests share (`fixtures.rs`) |
| `elector/` | TON's FunC elector, as Everscale mainnet runs it: the elector alone under ever-node's executor (`sandbox.rs`), the messages it takes (`messages.rs`), its storage read into numbers (`storage.rs`), its answers in words (`answers.rs`) |
| `burn.rs` | the burn key |

To add a kind of change, add a `Change` variant with its `value()`, `describe()`, checks in `plan()` and
`in_effect()`. Registration, dry runs, voting, `simulate` and `status` then work for it unchanged. To add a
kind of wallet, add a `Kind` with its transfer; the rest of the tool only calls `Wallet::transfer`.

## Tests

`cargo test --release` runs the engine's tests. Some execute contract code under ever-vm:
- the config contract of ever-node's test template (`testnet/template`, from ever-node's `tests/test_run_net`);
- SafeMultisig (`res/SafeMultisigWallet.tvc`): deploy, getters, submit, confirm, its limits, a transfer it drops;
- EverWallet, deployed by its first message;
- the bundled elector (`tests/fixtures/elector-2dfaa64c.boc`), in the elector suite's own tests: the case names,
  the comparison, the rules and the report's words.
- the bundled elector and mainnet's (`tests/fixtures/elector-3f9e354f.boc`), in the complaint tests: a complaint
  played to its payout on the bundled code, and refused its votes on mainnet's.

Two more derive keys from seed phrases (ever-cli's results) and read inline wallets.
