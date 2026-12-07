# Elector testing rules

These rules cover the elector test suite that `evernode vote check-elector` runs: what a case is, how its state
and input are made, what is compared and reported, and how the suite grows. Follow them when you add, change or
remove a case, so that anyone can rebuild the suite and get the same results. The code is in
[src/elector_check/](src/elector_check/).

The wording rules of [docs/rules.md](../docs/rules.md) apply: plain words, present tense, numbers with units.

## What the suite tests

- **The baseline** is the elector code the network runs. `check-elector` reads it from the validator's own node
  (with `-n`) or through the GraphQL endpoint, together with the network's config, and trusts it as it is: no hash
  is pinned for it.
- **The reference** is the code the cases were written for: `3f9e354f…`, Everscale mainnet's elector on
  2026-12-05, TON's `9f008b1` with Everscale's changes. Its branches make the inventory. No copy of it is kept:
  the suite runs on the elector the network runs.
- **The candidate** is the code under review: evernode's elector folder (`--elector-code bundled`, the default) or
  another folder of the same layout, which `check-elector` compiles with evernode's FunC toolchain.
- **Each case runs twice from the same state.** An `upgrade_code` message from config param 0's address, as an
  accepted vote sends it, installs the code with the proposal's data: the baseline's own code in the first run, the
  candidate in the second. Then the case's input runs. Only the code differs between the two runs; the storage, the
  balance, the config, the time and the input are the same.
- **Cases cover the reference,** not the candidate. A candidate's additions get no cases of their own: where the
  candidate does something else, a case shows it.

## The sandbox

- **One account, the elector,** at the address config param 1 names, with 1,000 tokens and tick-tock, run by
  ever-node's executor and VM (`ever_executor` 1.18.22, `ever_vm` 2.2.21). No other VM takes part.
- **The block config is the network's,** with params 34 and 36 replaced. It carries the VM version and
  capabilities (param 8), the gas and storage prices, and the election and complaint parameters (13, 15, 16, 17).
- **The validator sets are the suite's own:** params 34 and 36 hold test validators, whose keys sign the votes.
- **The sandbox plays the config contract's part,** as TON's `config-code.fc` does, where a state says so. The
  config contract's code never runs:
  - it answers the elector's new set (`0x4e565354`) with "accepted" (`0xee764f4b`) and publishes the set as
    param 36, or with "rejected" (`0xee764f6f`);
  - it moves param 36 to param 34 at the set's start;
  - it publishes a set the elector did not elect, which retires the elected one;
  - it sends `upgrade_code` from param 0's address.
- **Each block** ticks the elector, brings it 3 tokens of fees from `-1:000…0`, and delivers the messages in order.
  Every transaction of a block must succeed.

## A case

- **One case is one path** through one entry point: an operation and a variant, such as `new_stake: another
  election's id`. Every branch of the reference is a variant: a `return`, a `throw`, an `if` and its `else`.
- **Its name** is `operation: variant`, in plain words, unique in the suite. The operation is the message's op
  name, `tick`, or `get` with the getter's name. **Names are stable:** reports and reviews refer to them, so a name
  never changes, and a removed case's name is never reused.
- **Its inputs** are a state, a time, and one input: an inbound message, a tick, or a getter call with its
  arguments. The input is made once, from the state on the baseline's code, and both runs take it.
- **It starts from its own state** and reads nothing another case wrote. The order of cases never matters.
- **It is deterministic:** keys and addresses come from fixed seeds, time from the state, and the block's random
  seed is zero.

## States

- **Every state starts at genesis:** the elector's storage as TON's elector starts (no election, no credits, no
  past elections, 0 tokens, no active set), at time 1,000,000, and param 34 holding the 40 test validators, valid
  from that time for as long as param 15 elects a set for. In it, validator 0 holds 3/4 of the weight and each
  other validator 1/156: one vote of validator 0 passes a complaint on any code, since the reference never saves a
  vote.
- **Every other state is made from genesis by messages and ticks** on the baseline's code, in a function named for
  the state. The candidate never builds a state; it takes one over, by the upgrade.

  | State                         | How it is made                                                                    |
  | ----------------------------- | --------------------------------------------------------------------------------- |
  | `Genesis`                     | as above                                                                          |
  | `GenesisRecorded`             | a block: the tick records the genesis set as the current one                       |
  | `ElectionOpen`                | `GenesisRecorded`, then a block at `utime_until - elections_start_before` of param 34: the elector announces an election |
  | `StakesIn`                    | `ElectionOpen`, then a block 60 s later with the 40 test validators' bids          |
  | `ElectionsClosed`             | `StakesIn`, at `elect_close`                                                      |
  | `ElectionsFinished`           | `ElectionsClosed`, then the block whose tick holds the elections                  |
  | `SetInstalled`                | `ElectionsFinished`, then the config's "accepted", and the set published as param 36 |
  | `SetKnown`                    | `SetInstalled`, then a block: the elector forgets the election                     |
  | `SetActive`                   | `SetKnown`, at the set's start, param 36 moved to 34, then the block that records it |
  | `SetRetired`                  | `SetActive`, 60 s later param 34 a set the elector did not elect, then the block that records it |
  | `UnfreezeDue`                 | `SetRetired`, at the election's `unfreeze_at`                                     |
  | `StakesCredited`              | `ElectionsFinished`, then the config's "rejected": every stake credited back      |
  | `ComplaintFiled`              | `SetInstalled`, then a complaint against validator 5 at its price, from `-1:cdcd…cd`, while the genesis set is current |
  | `EmptyClosed`                 | `ElectionOpen`, at `elect_close`, no bids                                         |
  | `FewBidsClosed`               | `ElectionOpen`, then bids of one validator fewer than param 16's minimum, at `elect_close` |
  | `ElectionsFailed`             | `FewBidsClosed`, then the block whose tick fails the elections                    |
  | `EditedActiveElectionMissing` | edited: `SetActive` with the active election removed from the past ones           |

- **State surgery** (editing a stored field) is allowed only for a path no message reaches, in a state whose name
  starts with `Edited` and says what it edits, justified beside it.
- **Time** comes from the state's own fields, such as `elect_at`, `elect_close` and `unfreeze_at`, and from the
  validator sets, plus a stated number of seconds. The wall clock is never read.

## Inputs

- **Validators:** 40. The key of validator `i` comes from the seed `evernode elector check: validator i`, its
  wallet is `-1:` and the seed `wallet i`, its ADNL address the seed `adnl i`. Validator `i` stakes
  `300000 + (i × 7919 mod 700000)` tokens, plus 1 token for the confirmation, with `max_factor` 3.
- **Test bids that must be refused** carry 300,000 tokens, above 1/4096 of any total the suite builds, so each is
  refused for the reason it tests and not for its size.
- **Messages,** each built by one function in `messages.rs`, in the reference's own formats:

  | Message                | Body                                                                                       |
  | ---------------------- | ------------------------------------------------------------------------------------------ |
  | `new_stake`            | `0x4e73744b`, query, public key, `stake_at`, `max_factor`, ADNL, ^signature over `0x654c5074 stake_at max_factor wallet ADNL` |
  | `recover_stake`        | `0x47657424`, query                                                                        |
  | `upgrade_code`         | `0x4e436f64`, query, ^code, then ^data or nothing                                          |
  | the config's answer    | `0xee764f4b` (accepted) or `0xee764f6f` (rejected), query = the election id                |
  | `complaint`            | `0x52674370`, query, election id, `complaint#bc` with ^description                         |
  | `vote`                 | `0x56744370`, query, signature, then the signed part `0x56744350 idx election_id chash`    |
  | transfer               | an empty body, or op 0                                                                     |

- **A complaint's price** is the reference's own `complaint_storage_price` for the complaint's bits and cells and
  the seconds until its election unfreezes.
- **A complaint's fine** is twice the price of the same complaint without one: above its price on any network
  (param 13 sets the deposit), below any test validator's stake.
- **The sender** is a validator's wallet unless the variant is about the sender: param 0's address for
  `upgrade_code` and the config's answers, `-1:000…0` for fees, `-1:cdcd…cd` for anyone, a `0:` address for "from
  the basechain".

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
- **Gas never makes a case changed.** Any rebuild changes it. A path that runs out of gas fails, and that shows in
  the result.

## The report

- **One row per method:** the operation's name (every getter in one row, `getters`), its cases, how many are the
  same and how many changed, how many changed in result, storage and messages, and the range of gas differences.
- **Then one block per changed case:** each changed observation on its own line, saying in words what each code did
  ("current: accepts the complaint", "new: refuses the complaint: not enough money") and, for storage, which fields
  differ. The report maps each answer op of the reference to words.
- **Colour, only on a terminal and never with `NO_COLOR`:** red for a change in result or messages, which is what
  the elector decides and sends; yellow for a change in storage alone; none for gas. The words carry the same
  information without colour.
- **The tests' line** is `SAME` when no case changed and `CHANGED` when some did. It is `FAIL` when the suite cannot
  run.
- **A case whose state the network's params rule out** does not run. The tests' line counts such cases with the
  reason, and a `NOT RUN` block lists them by name. A state that fails for any other reason fails the suite.
- **The instructions' line** counts the instruction sites of the candidate the cases ran and their kinds, and names
  the kinds today's elector does not run. An instruction ever-vm does not know stops its case with exit code 6 and
  fails the line, which names the site and the case.

## The inventory

Each name below is a case, `operation: variant`. Branches are named by the reference's functions.

**any message** (`recv_internal`): `bounced`; `too short for its op and query id` (exit 9); `an unknown op`
(answered `0xffffffff`); `an unknown answer` (op with bit 31 set, ignored).

**transfer** (`process_simple_transfer`): `an empty body, from anyone`; `op 0, from anyone`; `fees while no active
set is recorded`; `fees to the active election's bonuses`; `fees while the active election is missing` (edited).

**new_stake** (`process_new_stake`): `no election open`; `from the basechain`; `a signature cell of 0 bits`, `256
bits`, `511 bits`, `513 bits`, `1023 bits`; `a wrong signature`; `max_factor below 1`; `below 1/4096 of the total`;
`another election's id`; `the elections finished`; `the same key from another wallet`; `below the minimum stake`;
`accepted, a first stake, query id 0`; `accepted, a first stake with a query id`; `accepted, added to an earlier
stake`.

**recover_stake**: `from the basechain`; `no credit`; `a credit, sent`.

**upgrade_code**, after the run's own upgrade, with the baseline's code: `from anyone but the config contract`;
`from the config contract, without data`; `from the config contract, with data` (runs `after_code_upgrade`).

**config's answer** (`config_set_confirmed`): `from anyone but the config contract`; `no elections`; `another
election's id`; `the elections not finished`; `accepted`; `rejected` (stakes credited back, `unfreeze_all`).

**complaint** (`register_complaint`): `from the basechain`; `nested 128 cells deep`; `the election not found`;
`expired`; `at its price`; `1 nanotoken under its price`; `1 token over its price`; `no such validator`; `the fine
above the stake`; `the fine not above the price`; `already filed`.

**vote** (`recv_internal`'s vote branch, `register_vote`, `proceed_register_vote`, `punish`): `a wrong signed tag`
(exit 37); `an index outside the set` (exit 7); `a forged signature` (exit 34); `the election not found`; `the
complaint not found`; `registered`; `accepted, the target fined`.

**external:** `any message`, not accepted.

**tick** (`run_ticktock`):
- `active set: recorded, not among the past elections`; `active set: found among the past elections`; `active
  set: the active election retired` (`update_active_vset_id`);
- `announce: before the elections begin`; `announce: announced`; `announce: announced over 60 s after the
  elections began`; `announce: a next set already published` (`announce_new_elections`);
- `hold: before elect_close`; `hold: the total stake below the minimum`; `hold: fewer bids than the minimum number
  of validators`; `hold: failed earlier, no new stakes`; `hold: elected, the set sent to the config contract`
  (`conduct_elections`, `try_elect`, `compute_total_stake`);
- `install: the set not yet published`; `install: published as the next set`; `install: published as the current
  set` (`validator_set_installed`);
- `unfreeze: due, with bonuses` (`check_unfreeze`, `unfreeze_with_bonuses`).

**Getters,** each with an argument that finds something and one that does not: `active_election_id`,
`participates_in`, `participant_list`, `participant_list_extended`, `compute_returned_stake`,
`past_election_ids`, `past_elections`, `past_elections_list`, `get_past_complaints`, `show_complaint`,
`list_complaints`, `complaint_storage_price`.

## Branches without a case

- **No message reaches them on the reference:**
  - `vote: voted already`: the reference never saves a vote, so no voter is recorded;
  - `punish`'s "no validator to punish": a complaint is only filed against a frozen stake, and the stake leaves
    only with its whole election;
  - `unfreeze: a banned stake kept back`: no code sets `banned`;
  - `install: the election not among the past ones`: the elections write both together.
- **The network makes them unreachable:** `tick: hold: fewer bids than the minimum number of validators` and
  `tick: hold: failed earlier, no new stakes` while param 16's minimum is below 2 (they then do not run);
  `hold: no set reaches the minimum total`, while param 16's minimum
  number of validators times param 17's minimum stake is at least its minimum total stake (mainnet: 13 × 10,000
  ≥ 100,000 tokens); `upgrade_code` and `conduct_elections` without config param 0, and `announce_new_elections`
  when the elector is not at the address param 1 names.
- **An earlier check makes it unreachable:** `throw_unless(44, msg_value)` in `process_new_stake`, which only a
  stake of 0 reaches, and the minimum stake refuses that first.
- **Invariants the elector checks itself:** `throw_unless(59, …)` in the unfreeze functions, `throw_unless(49, …)`
  and `throw_unless(61, …)` in `try_elect`, `throw_unless(57, …)` in `update_active_vset_id`. A case that reaches
  one has found a defect in the elector, which is its own finding.
- **Reached by another case:** `unfreeze_without_bonuses`, by `config's answer: rejected`.

## Adding or changing a case

1. Find the branch in the reference's source and name the variant.
2. Build its state with the existing state functions, or add one made by messages. Edit a state only as above.
3. Add the case to the inventory above and to `cases.rs` in the same commit.
4. Run it on the reference and check that it takes the branch its name says: its answer and exit code. With the
   reference as its own candidate, it must be the same.

## When the elector changes

The cases cover the elector they were written for. After an upgrade they still run on the new elector, but its
new branches have no case: add cases for them, and change this file's reference, when the next upgrade needs
them reviewed.

## Running

```bash
cd vote && cargo test --release elector         # the suite's unit tests: names, the comparison, the report's words
sudo evernode vote check-elector -n validator01 --proposal HASH   # today's elector against evernode's (--elector-code DIR: another)
```
