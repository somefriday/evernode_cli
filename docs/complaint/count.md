# evernode complaint count

Count a validator's blocks over an interval against its share, and give TON's verdict.

## Example

```bash
evernode complaint count --validator KEY --from 2026-12-08T06:00:00Z --to 2026-12-08T07:00:00Z
```

## What it does

Counts, through the GraphQL endpoint, the blocks the validator made from `--from` to before `--to`, and all blocks made then, on the masterchain and on the shardchains. Prints them against the validator's share, with the verdict of TON's rule. Changes nothing.

## Flags

| Flag          | Value | Default          | Meaning                                                |
| ------------- | ----- | ---------------- | ------------------------------------------------------ |
| `--validator` | KEY   | required         | The validator's public key, or its first 8 hex digits. |
| `--from`      | TIME  | required         | The interval's start, in UTC: `2026-12-08T06:00:00Z`.  |
| `--to`        | TIME  | required         | The interval's end; blocks made before it count.       |
| `--endpoint`  | URL   | mainnet's public | GraphQL endpoint of the network.                       |

## Behaviour

- Needs no root, no node and no key.
- A time ends in `Z`. The seconds may be left out.
- The interval must lie within the current set's round, or the previous set's: only their stakes can still be frozen. It must end a minute or more before the endpoint's newest block. The refusal names the rounds.
- Each validator of the masterchain has an equal share of its blocks. The share of the shardchains' blocks is the chance of sitting in a shard's group, which grows with weight; the groups change during the round, so these counts spread more.
- TON's rule judges a validator of the masterchain by its masterchain blocks, any other by its shardchain blocks. On mainnet every validator of the set validates the masterchain.
- Under 90% of its share, with so few coming by chance under 0.5% of the time, is moderate; under 0.001%, severe. Otherwise the verdict is none.
- No one is judged when the masterchain made blocks at under half its pace in the round: in a stall every validator looks idle.
- It refuses when the endpoint lacks a masterchain block of the interval.
- The same interval gives the same numbers whenever it is counted.

## See also

- [complaint show](show.md)
- [complaint list](list.md)
