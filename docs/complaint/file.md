# evernode complaint file

File a complaint against a validator that made too few blocks, with the count as its evidence.

## Example

```bash
sudo evernode complaint file -n validator01 --validator KEY --from 2026-12-08T06:00:00Z --to 2026-12-08T07:00:00Z --fine-share 10
```

## What it does

Counts the validator's blocks over the interval, as [complaint count](count.md) does, and makes the count the complaint's evidence. Tries the complaint on a copy of the elector, shows the amount to send, the fine, the reward and the estimate, and asks. Then pays from the node's Safe or the wallet file, and says what the elector answered.

## Flags

| Flag           | Value   | Default          | Meaning                                                                                      |
| -------------- | ------- | ---------------- | -------------------------------------------------------------------------------------------- |
| `-n`, `--name` | NAME    |                  | Pay from this node's Safe.                                                                   |
| `--pay-from`   | FILE    |                  | Pay from the masterchain wallet this file describes.                                         |
| `--validator`  | KEY     | required         | The accused's public key, or its first 8 hex digits.                                         |
| `--from`       | WHEN    | required         | The interval's start: a UTC date or time, or a masterchain block.                            |
| `--to`         | WHEN    | required         | The interval's end: a date or time before which blocks count, or the last masterchain block. |
| `--fine`       | TOKENS  |                  | The fine in tokens.                                                                          |
| `--fine-share` | PERCENT |                  | The fine as a share of the stake.                                                            |
| `--endpoint`   | URL     | mainnet's public | GraphQL endpoint of the network.                                                             |
| `--yes`        |         |                  | Pay without asking.                                                                          |
| `--dry-run`    |         |                  | Show everything and send nothing.                                                            |

## Behaviour

- It pays from one wallet, `-n` or `--pay-from`, in the masterchain: the elector takes complaints from nowhere else, so a DePool validator's Safe cannot file. `--dry-run` needs no wallet.
- `-n` needs root, and pays under the node's locks as every spend from its Safe. Without a terminal it needs `--yes`.
- It needs a fine: `--fine`, `--fine-share` or both. The interval follows [complaint count](count.md)'s rules, and the election is the one whose set validated in it.
- Before sending anything it refuses: a refusal of the elector on the copy, in the elector's words; an elector that does not save votes, as mainnet's today; a wallet holding less than the amount plus 1 token for fees.
- It sends exactly what the elector's `complaint_storage_price` asks. The elector keeps the price whatever the outcome and hands back the other 1.073741824 tokens.
- The fine shown is on the stake now; the elector computes it again on the stake left when the complaint passes. Then the filing wallet is credited an eighth of the fine, at most eight times the price.
- It ends with the complaint's hash, which [complaint show](show.md) takes.

## See also

- [complaint count](count.md)
- [complaint simulate](simulate.md)
- [complaint show](show.md)
