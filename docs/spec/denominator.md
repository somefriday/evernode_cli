# Denominator pools

A denominator validator stakes through one or two TON nominator-pool contracts that stakers deposit
into. Code: `evernode/denominator.py`, the kit's `scripts/denominator_cycle.sh` and the pool tools
in `evernode/vendor/nominator-pool/tools/cells.cjs`, run in the pool's tools image, which
`evernode/compilers/func` builds.

## The contract facts the logic relies on

- The code is upstream's pool v1, unchanged; `PINNED.json` names its commit and code hash
  `9a3ec14b…`, which the pinned compiler reproduces. The image build fails on any other hash.
- The pool's data fixes its validator wallet, reward share, staker limit and both minimums for
  life. No operation changes them, and none changes the code.
- A pool holds one stake at a time: state 0 idle, 1 bid sent, 2 staked. A pair bids in alternate
  elections; each pool's address differs only by `stake_at` in its initial data, which the first
  bid overwrites.
- Stakers send the comments `d` (deposit, 1-token fee) and `w` (withdraw everything) from
  basechain wallets. A `w` while staked is queued; the pool refuses to bid while any is queued.
- Taking the stake back needs two validator-set changes counted by op 6 and then `stake_held_for`
  + 60 s, or three changes. Anyone may send op 6, the recovery request and the payout of queued
  withdrawals (op 2).
- The pool pays every staker in the transaction that takes the stake back. At 40 stakers that
  uses about 190,000 of the masterchain's 1,000,000 gas; from about 177 it fails and the whole
  stake is lost. evernode never prepares or accepts a limit above 40.

## What every denominator command does first

Code: `denominator.handle_action`.

1. Take the node lock ([LOCK-1](properties.md#lock-1)).
2. Require a role and the denominator type.
3. Require a synchronized node ([NODE-1](properties.md#node-1)), except for `prepare`, `link` and
   `drop`. Link reads nothing from the chain, prepare reads it only for a pool it would drop, and
   drop reads the pools if it can and goes on if it cannot.
4. Ask for confirmation, except for `info`, `stakers`, `link` and `verify`. For `drop`, the red
   warning and its question come first ([Drop the pools](#drop-the-pools)).
5. Take the election lock for `deploy`, `deposit`, `withdraw`, `retire` and `drop`
   ([LOCK-2](properties.md#lock-2)). `prepare` takes it itself, for the change alone
   ([LOCK-3](properties.md#lock-3)).
6. Run the command. A read of a pool (`_tools`) or a send to one (`_cycle`) first checks the
   tools image (`require_tools_image`). Without the image, the command stops and names the image
   and `denominator prepare`.
7. Save the node record only if the command succeeds.

## Prepare, deploy and verify

[denominator prepare](../denominator/prepare.md), [denominator deploy](../denominator/deploy.md),
[denominator verify](../denominator/verify.md): `denominator.prepare`, `deploy`, `verify`.

**Requires**: a denominator node whose Safe is in the masterchain (`wallet-deployed` or
`imported`). Deploy and verify need a synchronized node.

**Logic**:

1. Prepare builds the tools image, tagged by a fingerprint of everything it is built from, and runs
   `PREPARE_PROGRAM` in it. The source's `contracts/`, `tools/` and `PINNED.json` must hold files
   and folders only: a link, or anything else, is refused by its path. The program compiles the contract with `compile.cjs`, which refuses any
   hash but the pinned one, then builds for each pool its StateInit, its address and a one-shot
   deployer with its trigger.
2. Prepare refuses addresses that differ from deployed pools' unless `--new-contract`.
3. Prepare reads each recorded pool the new addresses drop (`_check_dropped_pools`) on a
   synchronized node (`scripts.require_node_console`), with the recorded tools image. It reads the
   account, what its deployer still holds, its stake at the elector (the larger of the elector's
   credit and the stake sent), its stakers and queue, and the Safe's unsigned transactions to it.
   When only the pool's own figures cannot be read, its balance still counts. A pool or Safe that
   cannot be read stops prepare at `denominator-deployed` or later, unless `--force`; at an earlier
   stage it is reported as not checked.
4. A dropped pool that holds anything, or could not be read, stops prepare while the node can bid
   (`elections.schedule_can_bid`), with `--force` too: the question comes before the election
   lock ([LOCK-3](properties.md#lock-3)), and a bidding cycle could stake from the pool meanwhile.
5. Otherwise such a pool needs a yes at the terminal, or `--force`. `--yes` does not count, and with
   no terminal prepare stops.
6. Under the election lock, prepare moves the files, records the pools and the image, and rewrites
   `env.sh`. With none of the recorded pools left, it also removes the cron file: a run could only
   fail until the new pools exist ([SETUP-6](properties.md#setup-6)).
7. Pools it did not record before set the stage back to `denominator-prepared`
   ([SETUP-1](properties.md#setup-1)).
8. Deploy funds each missing pool's deployer from the Safe (`scripts.fund_nominator_deployer`) and
   sends the trigger through the console, three times at most, until the pool is active. The
   deployer creates the pool with a top-up (op 1) and deletes itself.
9. Verify reads each pool through `getaccountstate` and the tool's `account`, and compares the
   code hash and every term with the manifest.

**Result**: `config["denominator"]["pools"]`, `DENOMINATOR_ADDRS` and `DENOMINATOR_TOOLS_IMAGE` in
the settings and `env.sh`; stages `denominator-prepared`, `-deployed`, `-verified`.

**On failure**: a refused prepare leaves the previous files and records, apart from a tools image it
built. A deploy that stops after paying is run again; a paid deployer is not paid again.

## The validator's funds

[denominator deposit](../denominator/deposit.md), [denominator withdraw](../denominator/withdraw.md):
`denominator.deposit`, `withdraw`, through `denominator_cycle.sh send`.

**Requires**: stage `denominator-verified` or later. A withdrawal needs an idle pool, and is at
most the pool's balance less its stakers' funds, the 10-token reserve and a year of storage for a
full pool at the current config 18 prices (`storage_year`). A full pool is 150 cells and 36,000
bits: the pinned code with 40 stakers, plus the account cell.

**Logic**: the cycle script builds the body (op 4, or op 5 with the amount), submits it from the
Safe with `Submit_And_Identify` and signs it through with `Complete_And_Await`. A deposit is
confirmed when the Safe's balance falls. A withdrawal is confirmed when the pool's validator funds
fall by the amount (`Effect_Pool_Validator_Funds_At_Most`): the Safe gets the amount back, so its
balance rises.

**Result**: the pool's validator funds change. A deposit moves the stage to `ready-for-elections`
once every pool holds the minimum, at least 101 tokens without config 40.

## The pools' cycle

[election start](../election/start.md), [election stop](../election/stop.md),
[stake recover](../stake/recover.md): `elections._denominator_sequence_program`,
`denominator.start_bidding`, `stop_bidding`, `maintain`; `denominator_cycle.sh cycle`.

**Requires**: stage `ready-for-elections` and the tools image.

**Logic**: every scheduled run, bidding or not:

1. For each pool with a stake out: send op 6 when config 34's `utime_since` is later than the
   pool's last counted change and fewer than three are counted. Otherwise, once the pool's guard
   allows it, ask for the stake back when the elector owes at least what was sent, or three
   changes are counted.
2. For each idle pool with queued withdrawals: send op 2 for up to 40, with 1 token plus 0.15
   per withdrawal.
3. With bidding on: skip the election if a pool already bid in it. Otherwise take the first idle
   pool with no queue, nothing owed by the elector, enough validator funds and a stake of at least
   the elector's minimum, and run the kit's `take_part_in_elections.sh` unchanged in its nominator
   mode from a directory whose `env.sh` names that pool and its stake: its balance less 11 tokens.

**Result**: `election stop` sets `bidding` false and rewrites the program; the cycle keeps running.
`stake recover` runs steps 1 and 2 once. With bidding off, `wallet send`, `node restart` and image
maintenance no longer wait for the schedule (`elections.schedule_can_bid`); they hold the election
lock, so no run overlaps them, and keep the cycle. `node stop` turns the bids off and keeps the
cycle (`elections.stop_denominator_bidding`). `node remove` refuses while the cycle is installed,
unless `--force` (`nodes._refuse_while_pools_need_their_cycle`).

**On failure**: a step that fails is decided again by the next run from the pool's state.

## Reports, links and retirement

[denominator info](../denominator/info.md), [denominator stakers](../denominator/stakers.md),
[denominator link](../denominator/link.md), [denominator retire](../denominator/retire.md).

**Logic**:

1. Info and stakers read each pool, the elector's credit and the Safe; info also reads config 18
   for a year of storage (`storage_year`).
2. Link builds every Oberton link from the recorded addresses and fixed bodies, offline, only at
   `denominator-verified` or `ready-for-elections`: a deposit to an address with no pool yet is not
   credited to the staker.
3. Retire refuses while bidding. It reads the Safe's unsigned transactions
   (`scripts.read_wallet_pending`, the rule of the cycle's `Pending_To`), and stops if the Safe
   cannot be read.
4. Retire then reads each pool. It refuses, naming every reason, while the Safe holds an unsigned
   transaction to a pool, a stake is out, the elector owes a pool or a withdrawal is queued.
   Otherwise it removes the cron file.

## Drop the pools

Command: [`denominator drop`](../denominator/drop.md). Code: `pool_drop.drop_denominator`, with the
shared warning and question of the DePool's drop ([setup.md](setup.md#drop-the-depool)).

**Requires**

- The denominator type, pools recorded, and stage `denominator-prepared` or later.

**Logic**

1. Read the pools (`denominator.info`) and print each one's phase, balance, stakers and their
   funds, the validator's funds, the stake out and what the elector owes. If they cannot be read,
   say so and go on.
2. The red warning and the question "Are you sure you want to drop denominator?". `--yes` skips the
   question, never the warning.
3. Under the node's operation and election locks: remove the node's election schedule, and with it
   the pools' cycle.
4. Move `elections/denominator/`, the pools' prepared files, into a new folder,
   `nodes/NAME/dropped/<UTC time>-denominator/`, with `record.json`: the pools, the node's record
   of them, the terms and the stage ([SETUP-7](properties.md#setup-7)).
5. Clear `DENOMINATOR_ADDRS` and `DENOMINATOR_TOOLS_IMAGE` in the settings and in `env.sh`, and
   the node's record of the pools. The terms stay.
6. The stage becomes `wallet-deployed`, or `imported` for an imported node.

**Result**

The node can prepare pools again. Their addresses follow from the code, the terms and the Safe, so
with the same terms `denominator prepare` derives the same pools, with what they hold. Retire is
the way to stop a cycle that still has stakes to bring back; drop stops it regardless.
