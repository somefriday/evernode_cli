# evernode complaint count

Count a validator's blocks over an interval against its share, with an estimate.

## Example

```bash
evernode complaint count --from 2026-12-08T06:00:00Z --to 2026-12-08T07:00:00Z
evernode complaint count --validator ADDRESS --from 2026-12-01 --to 2026-12-08
```

## What it does

Counts, through the GraphQL endpoint, the blocks the validator made from `--from` to before `--to`, round by round, and all blocks made then, on the masterchain and on the shardchains. Prints them against the validator's share, with what it missed, what its pool earned, and an estimate. Without `--validator` it counts every validator elected in the interval and prints a table, worst first. Changes nothing.

## Flags

| Flag          | Value                          | Default          | Meaning                                                                                                                                                                                       |
| ------------- | ------------------------------ | ---------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `--validator` | ADDRESS or KEY                 | every validator  | The validator's wallet, or its start as the table shows it; a DePool, proxy or pool it stakes through, while in the newest round's election; or a public key or its first 8 hex digits. |
| `--from`      | WHEN                           | required         | The interval's start: a UTC date or time, or a masterchain block.                                                                                                                             |
| `--to`        | WHEN                           | required         | The interval's end: a date or time before which blocks count, or the last masterchain block.                                                                                                  |
| `--reason`    | missed-blocks or outdated-node | missed-blocks    | What to count.                                                                                                                                                                                |
| `--version`   | N                              |                  | outdated-node: the node version the validators should have run; ever-node 0.60 writes 60.                                                                                                     |
| `--endpoint`  | URL                            | mainnet's public | GraphQL endpoint of the network.                                                                                                                                                              |
| `--yes`       |                                |                  | Count an interval of more than two rounds without asking.                                                                                                                                     |

## Behaviour

- Needs no root, no node and no key.
- A time ends in `Z`, and its seconds may be left out: `2026-12-08T06:00Z`. A date is its midnight in UTC: `2026-12-08`. A number is a masterchain block, and a range of blocks includes both.
- A block made in the same second as its neighbour cannot end a range of blocks: the count is in whole seconds.
- The interval may be of any length the endpoint holds. One of more than two rounds says about how many reads it takes and asks; without a terminal it needs `--yes`. It must end a minute or more before the endpoint's newest block.
- In a terminal, one line shows the reads done and what is read, and is cleared when the count ends.
- A validator's key changes every election; its wallet does not. The count follows the wallet whose own message starts the validator's bids: the wallet itself when it stakes, else the one that runs its pool or DePool, so a DePool's two proxies and a denominator's two pools are one validator. A key stands for its wallet's keys; a key no bid names is counted alone.
- It names the stake a complaint would fine: the key the elector holds the validator's newest stake under, or that it holds none.
- Over more than one round it prints a line per round, then the sums: blocks made, the share, and the share missed.
- With `--reason outdated-node` it counts the rounds in which the validator's blocks carried an older node version than `--version`: ever-node writes its protocol version into each block it makes. A round without blocks is counted apart. Each round's line, and the table's head, give the part of the set's weight on that version or newer. There is no estimate for this reason.
- The reward is what the validator's pool earned in the interval, whatever its type and before any split with its stakers: the elector adds every masterchain block's fees to the validating set's bonuses and pays them out by stake, so the pool's part is its part of the set's weight. It is paid when the stake comes back. It leaves out the eighth of the elector's own pool that a new set also gets: see [TODO](#todo).
- The table has a row per wallet elected in the interval, worst first by the part of its share made: the key a complaint would fine (`-` for none), the rounds it was in the set, then blocks made, missed and the percent of its share on each chain, the reward, and the estimate. A wallet is shown by its workchain and first 8 hex digits, which `--validator` takes; `*` marks one that held several keys in one set, counted together.
- Each validator of the masterchain has an equal share of its blocks. The share of the shardchains' blocks is the chance of sitting in a shard's group, which grows with weight; the groups change during the round, so these counts spread more.
- The estimate judges a validator of the masterchain by its masterchain blocks, any other by its shardchain blocks. On mainnet every validator of the set validates the masterchain.
- The estimate is none at 90% of the share or more. Below that, it is moderate when a working validator makes so few with a chance under 0.5%, severe under 0.001%. It is advice only. The formula and its bands for an hour to 30 days are in the [specification](../spec/complaints.md#count-a-validators-blocks).
- It refuses when the endpoint lacks a masterchain block of the interval.
- The same interval gives the same numbers whenever it is counted.

## TODO

The reward is below what the elector pays. When a set becomes current, the elector moves an eighth of its own pool (`grams`) into that set's bonuses, and pays it out by stake with the fees. The pool collects transfers to the elector from any address but the masterchain's fee address, fees that arrive while no set is current, the elector's part of each fine (the fine less the filer's reward), and bonuses left unpaid at a release. On mainnet the eighth is about 0.1% of a round's bonuses, more after large fines.

The fix: for a round the elector still holds, take the reward from that election's bonuses in the elector's state, which `count` already reads and which include the eighth; no extra read. The endpoint keeps no past state of the elector, so older rounds, and a range covering part of a round, stay on the fees alone.

## See also

- [complaint show](show.md)
- [complaint list](list.md)
