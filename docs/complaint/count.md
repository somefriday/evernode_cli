# evernode complaint count

Count a validator's blocks over an interval against its share, with an estimate.

## Example

```bash
evernode complaint count --validator KEY --from 2026-12-08T06:00:00Z --to 2026-12-08T07:00:00Z
```

## What it does

Counts, through the GraphQL endpoint, the blocks the validator made from `--from` to before `--to`, and all blocks made then, on the masterchain and on the shardchains. Prints them against the validator's share, with an estimate. Changes nothing.

## Flags

| Flag          | Value | Default          | Meaning                                                                                      |
| ------------- | ----- | ---------------- | -------------------------------------------------------------------------------------------- |
| `--validator` | KEY   | required         | The validator's public key, or its first 8 hex digits.                                       |
| `--from`      | WHEN  | required         | The interval's start: a UTC date or time, or a masterchain block.                            |
| `--to`        | WHEN  | required         | The interval's end: a date or time before which blocks count, or the last masterchain block. |
| `--endpoint`  | URL   | mainnet's public | GraphQL endpoint of the network.                                                             |

## Behaviour

- Needs no root, no node and no key.
- A time ends in `Z`, and its seconds may be left out: `2026-12-08T06:00Z`. A date is its midnight in UTC: `2026-12-08`. A number is a masterchain block, and a range of blocks includes both.
- A block made in the same second as its neighbour cannot end a range of blocks: the count is in whole seconds.
- The interval must lie within the current set's round, or the previous set's: only their stakes can still be frozen. It must end a minute or more before the endpoint's newest block. The refusal names the rounds.
- Each validator of the masterchain has an equal share of its blocks. The share of the shardchains' blocks is the chance of sitting in a shard's group, which grows with weight; the groups change during the round, so these counts spread more.
- The estimate judges a validator of the masterchain by its masterchain blocks, any other by its shardchain blocks. On mainnet every validator of the set validates the masterchain.
- The estimate is none at 90% of the share or more. Below that, it is moderate when a working validator makes so few with a chance under 0.5%, severe under 0.001%. It is advice only. The formula and its bands for an hour to 30 days are in the [specification](../spec/complaints.md#count-a-validators-blocks).
- It refuses when the endpoint lacks a masterchain block of the interval.
- The same interval gives the same numbers whenever it is counted.

## See also

- [complaint show](show.md)
- [complaint list](list.md)
