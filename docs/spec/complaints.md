# Complaints

How evernode reads complaints against validators and counts a validator's blocks. The work is
the vote engine's (`vote/src/complaint/`); evernode's `complaint` group passes it the endpoint
(`evernode/complaints.py`).

## The elector's side

The facts the logic relies on, from TON's elector (`evernode/vendor/elector/contracts/elector-code.fc`):

- A complaint names one validator's stake frozen in one past election, a fine and a description
  (`register_complaint`). The fine is an amount and a share of the stake in units of 1/2^32. The
  elector stores the description unchecked.
- The elector keeps each complaint with its votes: the voters' indexes, the hash of the validator
  set they voted in, and the weight still missing (`complaint_status#2d`).
- Votes count within one set: the first vote from a new set clears the earlier ones. Once
  validators holding more than 2/3 of the set's weight have voted, the fine leaves the stake at once
  (`register_vote`, `punish`).
- The fine is computed again on the stake left then, at most the stake. The filer is credited an
  eighth of it, at most eight times what filing cost. The elector keeps the rest in `grams`, of
  which each new validator set takes an eighth as bonuses.
- The elector drops an election, with its complaints, when it pays its stakes out.

## List and show complaints

Commands: [`complaint list`](../complaint/list.md), [`complaint show`](../complaint/show.md). Code:
`complaints.handle_complaint`; in the engine, `complaint::run`, `complaint::View`,
`elector::storage::read`.

**Logic**

1. evernode refuses `--net` and an empty `--endpoint`, then starts the engine with the endpoint on
   a pipe (`voting.run_engine`).
2. The engine reads the config contract and the elector's account through the endpoint, and every
   past election from the elector's storage: its frozen stakes, each with the account it is paid
   back to, and its complaints.
3. A complaint's votes are `accepted` when the weight still missing is below 0. Otherwise they count
   when they were cast in the current set, whose hash is that of param 34's cell; else there are
   none in this set.
4. The votes' weight is the sum of the current set's weights at the voters' indexes, against
   param 34's total.
5. The votes reset when the next set becomes current: at param 36's start, else at the current
   set's planned end.
6. `show` takes the complaint whose hash starts with the given hex digits, 8 or more. None, or more
   than one, is refused.
7. `show` recounts a description in the evidence layout (below) over its pinned blocks, in the round
   of the set whose hash the election holds (`vset_hash`), and judges its own count. Any other
   description it shows by size and hash.

## Count a validator's blocks

Commands: [`complaint count`](../complaint/count.md), and the recount in
[`complaint show`](../complaint/show.md). Code: in the engine, `complaint::count::count`,
`complaint::rule`, `Graphql::masterchain_at`, `Graphql::count_blocks`.

**Requires**

- `--from` and `--to` in UTC, ending in `Z`, `--from` first.
- The interval within one round whose stakes can still be frozen: the current set's (param 34)
  from its start, or the previous set's (param 32) until the current set's start.
- The validator in that round's set.

**Logic**

1. The endpoint gives the first masterchain block made at or after `--from`, the first at or after
   `--to`, and its newest block. The interval must end 60 s or more before the newest one, so that
   every shardchain block made in it has reached the endpoint. Its masterchain blocks run from the
   first to the one before the second.
2. One query has the server count the interval's masterchain blocks by sequence number and its
   shardchain blocks by their own time: all of them, and those whose `created_by` is the
   validator's key. It also reads the masterchain blocks on both edges and the round's first block.
   No block is fetched.
3. The edges must hold: the block before the first was made before `--from`, the block after the
   last at or after `--to`. The endpoint must hold every masterchain block of the interval.
   Otherwise the count is refused.
4. The share, from the round's set and param 28:
   - masterchain: 1/`main` for each of the set's first `main` validators, 0 for the others. On
     mainnet `main` is the whole set.
   - shardchains: the chance to be drawn into a shard's group of `shard_validators_num`, drawn one
     by one by weight as ever-node draws them (from the validators after the first `main` when
     `isolate_mc_validators` is set), divided by the group's size. It is computed exactly, so every
     voter gets the same number; TON's lite-client estimates it by sampling.
5. TON's rule (`checkload` in its lite-client): a validator of the masterchain is judged by its
   masterchain blocks, any other by its shardchain blocks. With 90% of its share expected, the
   chance of making as few or fewer is Poisson up to 20 blocks and normal above; shardchain blocks
   come in chunks of `shard_validators_lifetime / 3 / shard_validators_num`. Under 0.001% is
   severe, under 0.5% moderate, else none.
6. No one is judged when the interval's masterchain made blocks at under half the pace of its
   round, from the round's first block to the interval's last: in a stall every validator looks
   idle.

**The evidence**

A complaint's description in this layout is evidence: one cell of 800 bits,
`blocks_made#45764247 from:uint32 to:uint32 first:uint32 first_hash:bits256 last:uint32
last_hash:bits256 mc_made:uint32 mc_total:uint32 shard_made:uint32 shard_total:uint32`. It pins the
interval to its first and last masterchain blocks, so every recount covers the same blocks, and
carries the filer's counts: the accused's blocks and all blocks, on each chain. A recount whose
pinned blocks have other hashes on the chain, or do not bound the interval, is refused.
