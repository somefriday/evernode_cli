# Complaints

How evernode reads complaints against validators. The work is the vote engine's
(`vote/src/complaint/`); evernode's `complaint` group passes it the endpoint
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
