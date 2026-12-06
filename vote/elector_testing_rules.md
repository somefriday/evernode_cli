# Elector testing rules

These rules cover the elector test suite that `evernode vote check-elector` runs: what a case is, how its state
and input are made, what is compared and reported, how coverage is measured, and how the suite grows. Follow them
when you add, change or remove a case, so that anyone can rebuild the suite and get the same results.

The wording rules of [docs/rules.md](../docs/rules.md) apply: plain words, present tense, numbers with units.

## What the suite tests

- **The baseline** is the elector code the network runs. `check-elector` reads it from the validator's own node
  (with `-n`) or through the GraphQL endpoint, together with the network's config, and trusts it as it is: no hash
  is pinned for it. `cargo test` uses the reference and the recorded config instead.
- **The reference** is the code the cases were written for: `3f9e354f…`, Everscale mainnet's elector. Its code is
  `vote/tests/fixtures/mainnet-elector.boc`, and the config of the same masterchain block (64308249, 2026-12-05) is
  `vote/tests/fixtures/mainnet-config.boc`. Neither file ships: `check-elector` reads both from the network. The code
  is TON's elector, under TON's LGPL; `vote/tests/fixtures/NOTICE` names its licence and its exact source.
- **The candidate** is the code under review: evernode's elector folder (`--elector-code bundled`, the default) or
  another folder of the same layout, which `check-elector` compiles with evernode's FunC toolchain.
- **Each case runs twice from the same state.** An `upgrade_code` message from config param 0's address, as an
  accepted vote sends it, installs the code with the proposal's data: the baseline's own code in the first run, the
  candidate in the second. Then the case's input runs. Only the code differs between the two runs; the storage, the
  balance, the config, the time and the input are the same.
- **Cases cover the reference,** not the candidate. A candidate's additions get no cases of their own: where the
  candidate does something else, a case shows it.

## The sandbox

- **One account, the elector,** at the address config param 1 names, run by ever-node's executor and VM
  (`ever_executor` 1.18.22, `ever_vm` 2.2.21). No other VM takes part.
- **The block config is the network's,** with params 34 and 36 replaced. It carries the VM version and
  capabilities (param 8), the gas and storage prices, and the election and complaint parameters (13, 15, 16, 17).
- **The validator sets are the suite's own:** params 34 and 36 hold test validators, whose keys sign the votes.
- **The sandbox plays the config contract's part,** as TON's `config-code.fc` does. The config contract's code never
  runs:
  - it answers the elector's new set (`0x4e565354`) with "accepted" (`0xee764f4b`) and publishes the set as
    param 36, or with "rejected" (`0xee764f6f`) where a case says so;
  - it moves param 36 to param 34 when the set's start time comes;
  - it sends `upgrade_code` from param 0's address.
- **Each block** publishes the config, ticks the elector, delivers the messages in order, and brings the elector
  3 tokens of fees from `-1:000…0`.

## A case

- **One case is one path** through one entry point: an operation and a variant, such as `new_stake: wrong
  election id`. Every branch of the reference is a variant: a `return`, a `throw`, an `if` and its `else`.
- **Its name** is `operation: variant`, in plain words, unique in the suite. The operation is the message's op
  name, `tick`, or `get` with the getter's name. **Names are stable:** reports and reviews refer to them, so a name
  never changes, and a removed case's name is never reused.
- **Its inputs** are a state, a time, and one input: an inbound message, a tick, or a getter call with its
  arguments.
- **Its path on the reference** is recorded with it: accepted or not, the exit code, and the op of the answer.
  `cargo test` checks it with the recorded config; `check-elector` does not, since it trusts the network's elector
  and parameters as they are.
- **It starts from its own state** and reads nothing another case wrote. The order of cases never matters.
- **It is deterministic:** keys and addresses come from fixed seeds, time from the state, and the block's random
  seed is zero.

## States

- **Every state starts at genesis:** the elector's storage as TON's elector starts (no election, no credits, no
  past elections, 0 tokens, no active set), and param 34 holding the 40 test validators, valid from time
  1,000,000 for as long as param 15 elects a set for.
- **Every other state is made from genesis by messages and ticks** on the baseline's code, in a function named for
  the state. The candidate never builds a state; it takes one over, by the upgrade.

  | State                  | How it is made                                                                          |
  | ---------------------- | --------------------------------------------------------------------------------------- |
  | `genesis()`            | as above                                                                                |
  | `election_open()`      | ticks until the elector announces an election                                           |
  | `stakes_in()`          | `election_open()`, then the 40 test validators' bids                                    |
  | `elections_closed()`   | `stakes_in()`, then ticks past `elect_close`                                            |
  | `elections_finished()` | `elections_closed()`, then the tick that holds the elections                            |
  | `set_installed()`      | `elections_finished()`, then the set accepted and published as param 36                 |
  | `set_active()`         | `set_installed()`, then time past the set's start, param 36 moved to 34, and the tick that records it |
  | `credit_for(wallet)`   | a past election unfrozen, so the wallet has a credit                                    |
  | `complaint_filed()`    | `set_active()`, then a complaint at its price against validator 5                       |

- **State surgery** (editing a stored field) is allowed only for a path no message reaches, in a function whose
  name starts with `edited_` and says what it edits, justified beside its case. Example:
  `edited_active_election_missing()`.
- **Time** comes from the state's own fields, such as `elect_at`, `elect_close` and `unfreeze_at`, plus a stated
  number of seconds. The wall clock is never read.

## Inputs

- **Validators:** 40. The key of validator `i` comes from the seed `evernode elector check: validator i`, its
  wallet is `-1:` and the seed `wallet i`. Validator `i` stakes `300000 + (i × 7919 mod 700000)` tokens.
- **Test bids that must be refused** carry 300,000 tokens, above 1/4096 of any total the suite builds, so each is
  refused for the reason it tests and not for its size.
- **Messages,** each built by one function in `messages.rs`, in the reference's own formats:

  | Message                | Body                                                                                       |
  | ---------------------- | ------------------------------------------------------------------------------------------ |
  | `new_stake`            | `0x4e73744b`, query, public key, `stake_at`, `max_factor`, ADNL, ^signature over `0x654c5074 stake_at max_factor wallet ADNL` |
  | `recover_stake`        | `0x47657424`, query                                                                        |
  | `upgrade_code`         | `0x4e436f64`, query, ^code, then the data or nothing                                       |
  | the config's answer    | `0xee764f4b` (accepted) or `0xee764f6f` (rejected), query = the election id                |
  | `complaint`            | `0x52674370`, query, election id, `complaint#bc` with ^description                         |
  | `vote`                 | `0x56744370`, query, signature, then the signed part `0x56744350 idx election_id chash`    |
  | transfer               | an empty body, or op 0                                                                     |

- **The sender** is a validator's wallet unless the variant is about the sender: param 0's address for
  `upgrade_code` and the config's answers, `-1:000…0` for fees, `-1:cdcd…cd` for a stranger, a `0:` address for
  "from the basechain".

## What is compared

Each run gives four observations. Three decide whether the case changed:

| Observation | What is compared                                                                         |
| ----------- | ---------------------------------------------------------------------------------------- |
| result      | accepted or not; the compute phase's success and exit code. For a getter: the values it returns |
| storage     | the hash of the elector's data after the run; on a change, the fields that differ (`elect`, `credits`, `past_elections`, `grams`, `active_id`, `active_hash`) |
| messages    | the messages sent, in order: destination, value, bounce flags, op and body hash          |
| gas         | the gas used, shown as the candidate's difference from the baseline                      |

- **A case is the same** when result, storage and messages match, and **changed** otherwise. The suite reports
  what changes; whether a change is wanted is the reader's judgement.
- **Gas never makes a case changed.** Any rebuild changes it: Everscale's 512-bit signature check adds 132 gas to a
  bid of TON's code. A path that runs out of gas fails, and that shows in the result.

## The report

- **One row per method:** the operation's name, its cases, how many are the same and how many changed, how many
  changed in result, storage and messages, and the range of gas differences.
- **Then one block per changed case:** each changed observation on its own line, saying in words what each code did
  ("current: accepts the complaint", "new: refuses it, not enough money") and, for storage, which fields differ.
  The report maps each answer op of the reference to words.
- **Colour, only on a terminal and never with `NO_COLOR`:** red for a change in result or messages, which is what
  the elector decides and sends; yellow for a change in storage alone; none for gas. The words carry the same
  information without colour.
- **The tests' line** is `SAME` when no case changed and `CHANGED` when some did. It is `FAIL` when the suite cannot
  run.
- **The instructions' line** counts the instruction sites of the candidate the cases ran and their kinds, and names
  the kinds today's elector does not run. An instruction ever-vm does not know stops its case with exit code 6 and
  fails the line, which names the site.

## Coverage

- **A site** is one instruction of the reference: its cell's hash and its bit offset.
- **The reference's sites are listed** in `vote/tests/fixtures/elector-inventory.json`, each with its length and
  its name. TON's own decoder (@ton/tasm 0.6.1) makes the list once per reference, outside evernode; here it is
  data.
- **A site is run** when ever-vm's trace reports it while the cases run on the reference.
- **Every site is run or excluded.** Exclusions are in `vote/tests/fixtures/elector-coverage.json`: the site, the
  function it belongs to, the instruction, and why no case reaches it.
- **`cargo test` fails** when a site is neither run nor excluded, when an excluded site runs, or when the trace
  reports a site the list does not have.

## The inventory

Every variant below has a case. Branches are named by the reference's functions.

**Messages to the elector** (`recv_internal`):
- **any message:** bounced, ignored; a body too short for its op and query id, exit 9; an unknown op, answered
  `0xffffffff`; an unknown answer (op with bit 31 set), ignored.
- **transfer** (`process_simple_transfer`), with an empty body and with op 0: from anyone, to `grams`; fees from
  `-1:000…0` while no active set is recorded (`genesis()`); fees to the active election's bonuses; fees while the
  active election is not found (`edited_active_election_missing()`).
- **new_stake** (`process_new_stake`): no election open; from the basechain; a signature cell of 0, 256, 511, 513
  and 1023 bits; a wrong signature; `max_factor` below 1; below 1/4096 of the total; a wrong election id; the
  elections finished; the same key from another wallet; below the minimum stake; accepted, first stake, query id
  0; accepted, first stake, a query id; accepted, added to an earlier stake.
- **recover_stake** (`recover_stake`): from the basechain; no credit; a credit, sent.
- **upgrade_code** (`upgrade_code`): from anyone but the config contract; from the config, without data; from the
  config, with data (runs `after_code_upgrade`).
- **the config's answer** (`config_set_confirmed`): from anyone but the config contract; no elections; another
  election id; elections not finished; accepted; rejected (stakes credited back, `unfreeze_all`).
- **complaint** (`register_complaint`): from the basechain; nested 128 cells deep; election not found; expired;
  the price check, at the price, 1 nanotoken under, 1 token over; no such validator; fine above the stake; fine
  not above the price; already filed; accepted.
- **vote** (`recv_internal`'s vote branch, `register_vote`, `proceed_register_vote`, `punish`): a wrong signed
  tag, exit 37; an index outside the set; a forged signature, exit 34; election not found; complaint not found;
  voted already; registered; accepted, the target fined; accepted, the target not among the frozen stakes.

**External messages:** any external message, not accepted.

**The tick** (`run_ticktock`):
- **announce** (`announce_new_elections`): a next set already published; before the elections begin; announced.
- **hold** (`conduct_elections`, `try_elect`, `compute_total_stake`): before `elect_close`; the total stake below
  the minimum; failed earlier and no new stakes; fewer bids than the minimum number of validators; no set reaches
  the minimum total; elected, the set sent to the config contract.
- **install** (`validator_set_installed`): elections not finished; the election not among the past ones; the set
  not yet published; published as the next set; published as the current set.
- **active set** (`update_active_vset_id`): unchanged; a new current set found among the past elections.
- **unfreeze** (`check_unfreeze`, `unfreeze_with_bonuses`, `unfreeze_without_bonuses`): nothing due; due with
  bonuses; due without bonuses; a banned stake kept back.

**Getters,** each with an argument that finds something and one that does not: `active_election_id`,
`participates_in`, `participant_list`, `participant_list_extended`, `compute_returned_stake`, `past_election_ids`,
`past_elections`, `past_elections_list`, `get_past_complaints`, `show_complaint`, `list_complaints`,
`complaint_storage_price`.

## What has no case

A site may be excluded only for one of these reasons, named in `elector-coverage.json`:
- **the network makes it unreachable:** `upgrade_code` and `conduct_elections` without config param 0, and
  `announce_new_elections` when the elector is not at the address param 1 names. No network runs without either.
- **an earlier check makes it unreachable:** `throw_unless(44, msg_value)` in `process_new_stake`, which only a
  stake of 0 reaches, and the minimum stake refuses that first.
- **an invariant the elector checks itself:** `throw_unless(59, …)` in the unfreeze functions, `throw_unless(49,
  …)` and `throw_unless(61, …)` in `try_elect`, `throw_unless(57, …)` in `update_active_vset_id`. A case that
  reaches one has found a defect in the reference, which is its own finding.

## Adding or changing a case

1. Find the branch in the reference's source and name the variant.
2. Build its state with the existing state functions, or add one made by messages. Use `edited_` only as above.
3. Add the case to the inventory above and to `cases.rs`, with its path on the reference, in the same commit.
4. Run `cargo test`: the case must take its path, be the same with the reference as its own candidate, and
   coverage must not drop.

## Changing the reference

After an upgrade the network runs another elector, and the suite's reference moves with it:
1. Save the elector's code and the config of the same block as `mainnet-elector.boc` and `mainnet-config.boc` in
   `vote/tests/fixtures/`, and change the fixtures' `NOTICE` to the new code's source.
2. Change the code hash, the block and the date in [What the suite tests](#what-the-suite-tests).
3. List the new code's sites in `elector-inventory.json` with TON's decoder, as the audit's inventory script
   ([elector_upgrade.md](../elector_upgrade.md), 2.2) does. Rebuild the inventory of variants from the new code's branches, each case's path, and
   the exclusions.

## Running

```bash
cd vote && cargo test --release elector       # every case with the reference as its own candidate; paths; coverage
sudo evernode vote check-elector -n validator01 --proposal HASH   # today's elector against evernode's (--elector-code DIR: another)
ELECTOR_CASES_OUT=DIR cargo test --release elector_cases_export   # each case's inputs as files, for the audit's run
```
