# evernode complaint simulate

Play a complaint to its end on a copy of the elector, with stand-in keys voting. Nothing is sent.

## Example

```bash
evernode complaint simulate --validator KEY --fine-share 10
```

## What it does

Copies the elector and the network's config through the GraphQL endpoint. On the copy it files the complaint, or takes a filed one, votes for it with stand-in keys until it passes, and runs the elector's ticks until the election pays its stakes out. Prints the answer to filing, the votes it needs, the fine taken, the reward, the rest and the accused's payout. Changes nothing.

## Flags

| Flag             | Value                    | Default          | Meaning                                               |
| ---------------- | ------------------------ | ---------------- | ----------------------------------------------------- |
| `--validator`    | KEY                      | required         | The accused's public key, or its first 8 hex digits.  |
| `--election`     | ID                       | the newest       | The election whose frozen stake the fine takes.       |
| `--fine`         | TOKENS                   |                  | The fine in tokens.                                   |
| `--fine-share`   | PERCENT                  |                  | The fine as a share of the stake.                     |
| `--complaint`    | HASH                     |                  | A filed complaint instead, or its first 8 hex digits. |
| `--elector-code` | `bundled`, a folder, BOC | the live code    | Code the copy installs first, as an upgrade would.    |
| `--endpoint`     | URL                      | mainnet's public | GraphQL endpoint of the network.                      |

## Behaviour

- Needs no root, no node and no key. `--elector-code bundled` or a folder compiles in Docker, as for `evernode vote`.
- A new complaint needs a fine: `--fine`, `--fine-share` or both. `--complaint` takes the accused, the election and the fine from the filed one.
- The default election is the newest one that holds the validator's stake.
- The copy sends exactly what the elector's `complaint_storage_price` asks: the price, plus 1.073741824 tokens it hands back. Mainnet's elector refuses more; TON's current one refuses less.
- What the copy files as the description has the size of real evidence: the elector prices a complaint by its size and never reads it.
- Each stand-in key signs for one validator of the current set and counts its weight. A complaint passes with more than 2/3 of the weight; `votes` names the fewest validators, heaviest first, that reach it.
- On an elector that does not save votes, as mainnet's is today, the same key's second vote counts again, so no complaint can pass. It stops there and says so.
- For the current set's election, the payout comes after the set's planned end, and later if the set ends later.
- A figure that differs from the elector's formulas, `punish` or the payout, is printed beside the formula's.

## See also

- [complaint list](list.md)
- [complaint show](show.md)
- [complaint count](count.md)
