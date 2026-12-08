# evernode complaint show

Show one complaint in full: whom it accuses, the fine, the reward, the votes and its evidence recounted.

## Example

```bash
evernode complaint show HASH
```

## What it does

Reads the elector's storage through the GraphQL endpoint and prints one complaint: its reason (missed blocks or outdated node), the accused validator by the address it stakes from, its election and frozen stake, the fine, who gets what if it passes, when it was filed and what that cost, and its votes. Counts its evidence again through the endpoint. Changes nothing.

## Flags

| Flag         | Value | Default          | Meaning                                                  |
| ------------ | ----- | ---------------- | -------------------------------------------------------- |
| `HASH`       | HEX   | required         | The complaint's hash, or its first 8 hex digits.         |
| `--endpoint` | URL   | mainnet's public | GraphQL endpoint of the network.                         |
| `--yes`      |       |                  | Recount evidence of more than two rounds without asking. |

## Behaviour

- Needs no root, no node and no key.
- HASH may be the start of the hash, 8 hex digits or more, that only one complaint has.
- The fine is the complaint's amount plus its share of the accused's stake frozen now, at most the whole stake. The elector computes it again on the stake left when the complaint passes. A fine that takes the whole stake gets a warning.
- If the complaint passes, the filer is credited an eighth of the fine, at most eight times what filing cost. The elector keeps the rest and hands an eighth of what it keeps to each new validator set as bonuses.
- What filing cost is kept whatever the outcome.
- Votes count within one validator set. The complaint passes once validators holding more than 2/3 of the current set's weight have voted, and the fine is taken at once. Votes from an earlier set no longer count; `votes reset` says when the current set's votes stop counting.
- The elector stores a complaint's description unchecked. Evidence in this tool's layout names an interval and the filer's counts (`claimed`). `show` counts the same blocks again over the whole interval, as [complaint count](count.md) counts the validator's address (`recounted`, `the same` when they agree), with what it missed, what its pool earned, and the estimate of its own count. It is advice: each voter decides.
- A recount of more than two rounds says about how many reads it takes and asks; without a terminal it needs `--yes`. In a terminal, one line shows the reads done while it recounts.
- `also` names other complaints against the same address, in any election the elector holds.
- Any other description is shown by its size and hash: it cannot be recounted.
- `WARNING` says when the elector does not save votes, so that this complaint cannot pass, as for [complaint list](list.md).

## See also

- [complaint list](list.md)
- [complaint count](count.md)
