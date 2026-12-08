# evernode complaint list

List the complaints against validators in every election whose stakes the elector holds.

## Example

```bash
evernode complaint list
```

## What it does

Reads the elector's storage through the GraphQL endpoint. Prints each election whose stakes the elector still holds, with when it pays them out, and one line per complaint: its hash, the address the accused stakes from (a DePool's proxy shown as the DePool), the fine it would take now, and where its votes stand. Changes nothing.

## Flags

| Flag         | Value | Default          | Meaning                          |
| ------------ | ----- | ---------------- | -------------------------------- |
| `--endpoint` | URL   | mainnet's public | GraphQL endpoint of the network. |

## Behaviour

- Needs no root, no node and no key.
- A complaint is about a stake the elector still holds. An election leaves the list, with its complaints, when the elector pays its stakes out.
- For the current set's election, the payout time is a plan: the elector sets it when it sees the set retire.
- The fine is computed on the stake frozen now: the complaint's amount plus its share of the stake, at most the whole stake.
- Votes: `accepted` once the fine is taken; else the share of the current set's weight that voted; `no votes in this set` when there are none, or only from an earlier set, which no longer count.
- A warning says when the elector does not save votes, as mainnet's does not today: then no complaint can pass. It is found on a copy of the elector, by two votes of one stand-in key, as [complaint simulate](simulate.md) plays them.

## See also

- [complaint show](show.md)
