# Complaints

How evernode reads complaints against validators, counts a validator's blocks, plays a complaint
on a copy of the elector, files one, votes for one and collects the rewards. The work is the vote engine's
(`vote/src/complaint/`); evernode's `complaint` group passes it the endpoint, the keys and the
wallets, and compiles an elector folder (`evernode/complaints.py`).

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
- A vote is an internal message from any account, signed with the key param 34 holds at the vote's
  index. It counts that entry's weight.
- `complaint_storage_price` gives the amount to send: the price, plus 2^30 nanotokens (1.073741824
  tokens) that the elector hands back. TON's current code refuses less. Mainnet's elector, TON's
  code of 2020-04-27, refuses more, and never saves a vote, so no complaint can pass on it.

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
6. Both name the accused by its wallet, which the bids of the elections the elector holds name for its
   key, as in step 2 of Count a validator's blocks (`history::Wallets::held`).
7. `show` takes the complaint whose hash starts with the given hex digits, 8 or more. None, or more
   than one, is refused.
8. `show` recounts a description in the evidence layout (below) over its pinned blocks, as Count a
   validator's blocks counts the accused's wallet over the whole interval, the accused's own key
   always among the keys (`recount`). The pinned blocks must be the interval's first and last. A
   recount of more than two rounds asks first, unless `--yes` (`ask_reads`). Any other
   description it shows by size and hash.
9. `show` names the other complaints against the same wallet in any election the elector holds.
10. Both warn when the elector does not save votes: steps 1 to 3 of the simulation below, on a
    complaint against the largest stake of the newest election.

## Count a validator's blocks

Commands: [`complaint count`](../complaint/count.md), and the recount in
[`complaint show`](../complaint/show.md). Code: in the engine, `complaint::count`,
`complaint::history`, `complaint::rule`, `Graphql::key_sets`, `Graphql::bids`, `Graphql::masterchain_at`,
`Graphql::count_blocks`.

**Requires**

- `--from` and `--to`, each a UTC date (its midnight) or time ending in `Z`, or a masterchain block
  number; `--from` first. A block becomes the time it was made, and the end block the time of the
  block after it, so a range of blocks includes both (`count::When`, `count::Interval`,
  `Graphql::masterchain_times`).
- Any interval the endpoint holds. One in more than two rounds asks first, with about how many
  reads it takes (step 12); `--yes` skips the question, and without a terminal it is needed
  (`ask_reads`).

**Logic**

1. The rounds: the masterchain's key blocks from two rounds before `--from` to `--to`, with the set
   each holds (param 34). A round runs from the first key block that holds its set to the first that
   holds the next (`history::rounds`).
2. The wallets: a key's validator is named by its wallet, the account whose own external message set
   off the key's bid. From the bid the endpoint gives its sender's transaction, the message that
   started it and that message's sender, and so on, until a transaction an external message started:
   three accounts at most (a wallet that stakes itself; a pool and its validator wallet; a DePool's
   proxy, the DePool and its validator wallet), else the bid's sender (`Bid::wallet`). A chain the
   endpoint cannot follow stops the count. The bids are those the elector kept of at least param 17's
   smallest minimum stake, from an hour before the first election opened (param 15) to the last set's
   start, paged by logical time; messages that share one are kept by their ids. A bid the elector
   aborted on, or sent back with op 0xee6f454c, as it does one with a bad signature or a key that bid
   from another address, names nobody (`Graphql::bids`). The bids of the elections whose stakes the
   elector holds are read too, of param 17's minimum stake now, and windows that overlap once
   (`history::held_window`, `history::Wallets::read`).
3. `--validator` (`history::Whose::resolve`): a wallet, an account its bids passed through (a pool, a
   DePool or its proxy), or the start of one, 8 hex digits or more, by the bids of the newest round's
   election; a whole address none of them passed through is taken as a wallet. A key or its start,
   named by its own election's bids, or followed alone where no bid names it. `show` and `file` start
   from the wallet the frozen stake's key names.
4. The interval's ends, once (`count::pins`): the endpoint gives the first masterchain block made at
   or after `--from`, the first at or after `--to`, and its newest block; the interval must end 60 s
   or more before the newest one, so that every shardchain block made in it has reached the
   endpoint. One query reads the blocks on both edges, which must bound the interval, and counts the
   masterchain blocks made in it: the endpoint must hold every one. A range of blocks must start and
   end on its blocks: one made in the same second as its neighbour cannot end it. A recount takes
   the blocks its evidence pins instead, which must be these. Otherwise the count is refused.
5. For each round's part of the interval in which a followed key is in the set, steps 6 to 8.
6. One query per 20 keys has the server count the part's blocks by their own time, on each chain:
   those whose `created_by` is each key, and in the first query all of them and the fees of step 10
   (`count::tally`, `Graphql::count_blocks`). No block is fetched.
7. The share, from the round's set and param 28:
   - masterchain: 1/`main` for each of the set's first `main` validators, 0 for the others. On
     mainnet `main` is the whole set.
   - shardchains: the chance to be drawn into a shard's group of `shard_validators_num`, drawn one
     by one by weight as ever-node draws them (from the validators after the first `main` when
     `isolate_mc_validators` is set), divided by the group's size. It is computed exactly, so every
     voter gets the same number.
8. Each part's counts, its share times all blocks (the expected blocks), and what was missed: the
   expected less the made.
9. The sums over the parts, judged as one count: the estimate, below (`count::count_range`,
   `rule::judged`). Over more than one round the output has a line per round, then the sums. It names
   the stake a complaint would fine: the newest the elector holds under the validator's keys, of two
   in one election the greater key's, or none (`history::newest_stake`).
10. The reward: for each part, the fees the elector received from the zero address then, which it
    adds to the validating set's bonuses and pays out by stake (in the query of step 6), times the keys'
    weight over the set's total weight (`count::reward`); a set's weights are in proportion to its
    stakes. The eighth of the elector's reserve a set gets when it starts is left out.
11. Without `--validator`, every key of each round's set is counted, 20 keys to a query
    (`count::tally`), and the counts and rewards are summed by wallet as step 2 names them, a key no
    bid names on its own (`count::count_all`). The rows go worst first, by the part of the share made
    on the chain each is judged by. Each row's key is the first 8 hex digits of step 9's, `-` for none.
12. Before the count, after steps 1 and 3, the reads still to come are planned and the question is
    asked: the bids' pages, from one count of each window's, each page of 50 starting again at the
    last bid of the one before; then a query per 20 keys of each part, and for one validator one a
    part at most, since which parts hold its keys is known once the bids are read
    (`count::all_reads`, `version::reads`). Bids that share a logical time at a page's end can take a
    page more. Each query is one read; when stderr is a terminal, one line there shows the reads done
    of those planned and what is read, and is cleared at the end (`progress`).

**The estimate**

It shows how unlikely the count is for a working validator. It is advice and decides nothing
(`complaint::rule`, `Place::judge`).

- A validator of the masterchain is judged by its masterchain blocks, any other by its shardchain
  blocks. On mainnet every validator of the set validates the masterchain.
- `expected` is its share times all blocks made in the interval; `made` is its own.
- `made` at 90% of `expected` or more: none.
- Below that, `chance` is the probability that a validator expected to make 90% of its share
  makes `made` blocks or fewer. Under 0.001%: severe. Under 0.5%: moderate. Otherwise: none. It is
  shown in percent, under 0.1% as a power of ten, and under 1e-300 as `under 1e-300`.

```text
y = 0.9 × expected
chance = Σ (n = 0 … made) e^(−y) · yⁿ / n!     when made ≤ 20 (Poisson)
chance = erfc((y − made) / √(2·y)) / 2         when made > 20 (normal)
Shardchain blocks come in chunks of shard_validators_lifetime / 3 / shard_validators_num:
chance = erfc((y − made) / √(2·y·chunk)) / 2, and e^(−y / chunk) when made = 0
```

The bands in blocks depend on the interval's length. On mainnet's masterchain, with 44 validators
and 1,131 blocks an hour (a share of 25.7 blocks an hour), the rule gives this table; an engine
test (`rule::tests::the_docs_table_of_bands_is_what_the_rule_gives`) checks it:

| Interval        | Expected | Severe              | Moderate                       | None                 |
| --------------- | -------- | ------------------- | ------------------------------ | -------------------- |
| 1 hour          | 26       | 5 or fewer (19%)    | 6 to 11 (23% to 43%)           | 12 or more (47%)     |
| 1 round, 18.2 h | 468      | 333 or fewer (71%)  | 334 to 368 (71% to 79%)        | 369 or more (79%)    |
| 1 week          | 4,318    | 3,620 or fewer (84%)| 3,621 to 3,725 (84% to 86%)    | 3,726 or more (86%)  |
| 30 days         | 18,507   | 16,106 or fewer (87%)| 16,107 to 16,324 (87% to 88%) | 16,325 or more (88%) |

**The evidence**

A complaint's description in this layout is evidence: one cell of 800 bits,
`blocks_made#45764247 from:uint32 to:uint32 first:uint32 first_hash:bits256 last:uint32
last_hash:bits256 mc_made:uint32 mc_total:uint32 shard_made:uint32 shard_total:uint32`. It pins the
interval to its first and last masterchain blocks, so every recount covers the same blocks, and
carries the filer's counts: the accused's blocks and all blocks, on each chain. A recount whose
pinned blocks have other hashes on the chain, or do not bound the interval, is refused.

**The outdated-node reason**

`--reason outdated-node --version N` (`complaint::version`). ever-node writes its protocol version
into each block it makes (`gen_software_version`; 60 for ever-node 0.60) when param 8 enables
version reports, as mainnet's does.

1. Rounds, wallets and the validator as in steps 1 to 3 above.
2. For each round's part, one query per 20 keys reads, for every key of the set, how many blocks it
   made on any chain and the lowest and highest version among them, the first also the fees
   (`Graphql::versions`).
3. The part of the set's weight whose highest version is N or newer: the context in each round's
   line and the table's head.
4. A round of the validator is behind when its blocks' highest version is below N, and without blocks
   when it made none. Several keys of one wallet in one set count together.
5. The reward as in step 10. There is no estimate: the counts are for validators to judge.
6. Without `--validator`, every wallet, the most rounds behind first, with the key of step 11.

Its evidence: one cell of 784 bits, `node_versions#45764e56 from:uint32 to:uint32 first:uint32
first_hash:bits256 last:uint32 last_hash:bits256 version:uint32 rounds:uint16 behind:uint16
silent:uint16 highest:uint32`: the interval pinned as above, N, the rounds in the set, behind and
without blocks, and the highest version seen. `file` gives it severity 1.

## Simulate a complaint

Command: [`complaint simulate`](../complaint/simulate.md). Code: in the engine,
`complaint::simulate::copy` and `complaint::simulate::play`; evernode compiles an `--elector-code`
folder first (`voting.compiled_elector_code`).

**Requires**

- For a new complaint: the accused's key among the frozen stakes of an election, and a fine:
  `--fine`, `--fine-share`, or both. For a filed one: its hash.

**Logic**

1. The copy: the elector's account and the config's params, read through the endpoint, run by
   ever-node's executor at the current time. With `--elector-code`, the copy installs the code by an
   `upgrade_code` message from the config contract, with an empty cell for the upgrade hook, as a
   proposal from `vote propose --elector-code` does by default. A code the copy does not take stops it.
2. A new complaint is filed from `-1:7777…` with exactly what `complaint_storage_price` asks, and a
   description of 800 bits in one cell: the evidence's size.
3. The copy's param 34 gets a stand-in key at each index, with the same weight and ADNL address. The
   heaviest stand-in votes twice. A second vote answered "voted already" means the elector saves
   votes; any other answer means it does not, and the play stops there.
4. The others vote, heaviest first, until the elector accepts the complaint. That must come at the
   vote the weights call for: more than `muldiv(total, 2, 3)`.
5. The fine, the reward and the rest are read from the storage before and after: the stake, the
   filer's credit and `grams`.
6. The payout: if the election's set validates now, the copy's clock moves to the set's planned end.
   The copy's param 34 is a set the elector did not elect, so a tick retires that set. The
   clock then moves to the election's payout, and ticks run, 8 at most, until the elector releases
   the election. The accused's credit grows by its payout, which is compared with
   `unfreeze_with_bonuses`: the stake left plus its share of the bonuses.

## File a complaint

Command: [`complaint file`](../complaint/file.md). Code: `complaints.paid`; in the engine,
`complaint::file::file` and `complaint::file::prepare`.

**Requires**

- A fine, and an interval as for the count.
- One paying wallet in the masterchain: the `-n` node's Safe, which needs root, or a `--pay-from`
  file. `--dry-run` needs none.
- An elector that saves votes.

**Logic**

1. evernode refuses two wallets, none without `--dry-run`, `-n` without root, and a Safe outside the
   masterchain. With `-n` it holds the node's operation lock, and passes the election lock's path to
   the engine (`--lock`).
2. The engine checks every flag before it reads anything.
3. An interval of more than two rounds asks first, unless `--yes`. The rounds come as in Count a
   validator's blocks.
4. The stake to fine, by the bids of the elections the elector holds (`history::Wallets::held`): for a
   wallet, an account its bids passed through, or the start of one, the newest stake the elector holds
   of that wallet; for a key or its start, the stake under that key (`history::newest_stake`,
   `accused`). None is refused: a complaint can fine only a stake the elector holds. Its key is the
   accused.
5. The count gives the evidence as a voter recounts it: the keys of the wallet the accused key's bid
   names, and the accused's own key. The severity is 2 when the estimate is severe and 1 otherwise; the elector
   does not read it.
6. A complaint the election already holds with the same accused key, evidence, fine and filer is
   refused: "This complaint is already registered" (`file::registered`). The elector's id for a
   complaint hashes in the second it arrived, so it would take a later copy and keep its price again.
   A copy of the elector takes the complaint from the paying wallet's address, with exactly what
   `complaint_storage_price` asks, then two votes of one stand-in key. A refusal, or an elector that
   does not save votes, stops it with nothing sent.
7. It prints the count, what the pool earned, the estimate, the fine on the stake now, the reward, the
   rest and the amount. It refuses a wallet holding less than the amount plus 1 token, then asks
   unless `--yes`.
8. After the answer it takes the election lock: a scheduled run that holds it stops the filing with
   nothing paid. The wallet then sends the amount to the elector.
9. It follows the message to the elector's transaction and reads the elector's answer. On acceptance
   it finds the complaint in the elector's storage after that transaction, by the accused, the time
   and the filer, and prints its hash.

**Result**

- On chain: the complaint in its election's complaints, the price kept by the elector, and the rest
  back in the paying wallet.

**On failure**

- A refusal by the elector on the chain, for a state that changed after the dry run: the elector
  sends the value back, and nothing is filed.
- A Safe that needs more confirmations: its transaction waits, and the complaint goes when the other
  custodians confirm it.

## Vote for a complaint

Command: [`complaint vote`](../complaint/vote.md). Code: `complaints.vote_complaint`; in the engine,
`complaint::vote::vote`, `complaint::vote::sign` and `complaint::vote::try_votes`.

**Requires**

- Keys: the key rings of the `-n` or `--all` managed nodes, which needs root, `--keyring` copies,
  or `--control` console files.
- A relay: the `-n` node's Safe, in any workchain, or a `--relay` wallet file.
- A complaint not accepted yet, whose evidence this tool reads and can recount, and an elector that
  saves votes.

**Logic**

1. evernode gathers the keys as for config votes, and names the wallets that carry the votes: the
   `--relay` wallet carries every vote; else each managed node's Safe carries its own, under that
   node's operation lock, with its election lock's path (`--lock`, one per node). `--keyring` and
   `--control` need `--relay`.
2. The engine prints the complaint in short: its reason, the accused's wallet and key, the interval,
   the fine and its votes (`summary`). It does not recount: `show` does, and each voter decides. It
   refuses a complaint accepted already and an elector that does not save votes.
3. The keys are each listed node's keys that param 34 holds (`campaign::held_keys`), one vote per
   validator. A validator that voted in this set already is skipped.
4. Each node signs the 42 bytes `0x56744350 idx election chash`, from its key ring or over its
   control server. A vote's query id is the same at every try.
5. A copy of the elector runs the votes one after another, each from its carrier's address. A vote
   it refuses stops the run with nothing sent. It prints each answer, and whether the votes pass the
   complaint.
6. It says to check the evidence with `complaint show`, then asks, unless `--yes`.
7. After the answer it takes every election lock it was given. Each carrier then sends its votes,
   1.5 tokens each, and the engine follows each to the elector's transaction and prints the answer.

**Result**

- On chain: the votes in the complaint's status. Votes that pass it take the fine at once, credit
  the filer's reward and add the rest to `grams`.

**On failure**

- A vote that fails on the chain leaves the others as they are. Running it again skips the
  validators that voted.
- A multisig relay that needs more confirmations: its transaction waits.

## Collect the rewards

Command: [`complaint collect`](../complaint/collect.md). Code: `complaints.paid`; in the engine,
`complaint::collect::collect` and `complaint::collect::try_collect`.

**Requires**

- One wallet in the masterchain, the elector's only place for credits: the `-n` node's Safe, which
  needs root, or a `--pay-from` file.

**Logic**

1. evernode names the wallet as for filing: `-n` under the node's operation lock, with the election
   lock's path (`--lock`), or `--pay-from`.
2. The engine reads the wallet's credit in the elector's storage. With none it says that nothing is
   owed, and ends with nothing sent.
3. A copy of the elector runs `recover_stake` from the wallet with 1 token, and must answer with the
   credit (`0xf96f7324`). It prints what comes back, refuses a wallet holding under 2 tokens, and
   asks unless `--yes`.
4. After the answer it takes the election lock. The wallet sends `recover_stake`, and the engine
   follows it to the elector's transaction and prints what the elector sent.

**Result**

- On chain: the wallet's credit paid out to it, and gone from the elector's credits.
