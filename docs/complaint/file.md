# evernode complaint file

File a complaint against a validator that made too few blocks, with the count as its evidence.

## Example

```bash
sudo evernode complaint file -n validator01 --validator ADDRESS --from 2026-12-08T06:00:00Z --to 2026-12-08T07:00:00Z --fine-share 10
```

## What it does

Counts the validator's blocks over the interval, as [complaint count](count.md) does, and makes the count the complaint's evidence. Tries the complaint on a copy of the elector, shows the count, what the validator's pool earned, the estimate, the amount to send, the fine and the reward, and asks. Then pays from the node's Safe or the wallet file, and says what the elector answered.

## Flags

| Flag           | Value                          | Default          | Meaning                                                                                                                                                                                             |
| -------------- | ------------------------------ | ---------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `-n`, `--name` | NAME                           |                  | Pay from this node's Safe.                                                                                                                                                                          |
| `--pay-from`   | FILE                           |                  | Pay from the masterchain wallet this file describes.                                                                                                                                                |
| `--validator`  | ADDRESS or KEY                 | required         | The validator's wallet, or its start as `complaint count` shows it, or a DePool, proxy or pool it stakes through: its newest stake is fined. Or a public key or its first 8 hex digits: the stake under it. |
| `--from`       | WHEN                           | required         | The interval's start: a UTC date or time, or a masterchain block.                                                                                                                                   |
| `--to`         | WHEN                           | required         | The interval's end: a date or time before which blocks count, or the last masterchain block.                                                                                                        |
| `--reason`     | missed-blocks or outdated-node | missed-blocks    | What to count.                                                                                                                                                                                      |
| `--version`    | N                              |                  | outdated-node: the node version the validators should have run; ever-node 0.60 writes 60.                                                                                                           |
| `--fine`       | TOKENS                         |                  | The fine in tokens.                                                                                                                                                                                 |
| `--fine-share` | PERCENT                        |                  | The fine as a share of the stake.                                                                                                                                                                   |
| `--endpoint`   | URL                            | mainnet's public | GraphQL endpoint of the network.                                                                                                                                                                    |
| `--yes`        |                                |                  | Pay without asking.                                                                                                                                                                                 |
| `--dry-run`    |                                |                  | Show everything and send nothing.                                                                                                                                                                   |

## Behaviour

- It pays from one wallet, `-n` or `--pay-from`, in the masterchain: the elector takes complaints from nowhere else, so a DePool validator's Safe cannot file. `--dry-run` needs no wallet.
- `-n` needs root, and pays under the node's locks as every spend from its Safe. Without a terminal it needs `--yes`.
- It needs a fine: `--fine`, `--fine-share` or both. The interval follows [complaint count](count.md)'s rules and may be of any length; one of more than two rounds asks first, and `--yes` skips that question too. In a terminal, one line shows the reads done while it counts.
- `--reason outdated-node` files the rounds behind `--version` as `complaint count` counts them; its severity is 1.
- The stake fined is the newest one the elector holds of the validator's wallet, or the one under the key given. A validator whose stake the elector no longer holds cannot be fined. The evidence counts the keys of the wallet behind that stake over the interval, as voters recount it.
- Before sending anything it refuses: a complaint the elector already holds with the same validator, evidence, fine and filer, as "This complaint is already registered" (the elector would take it again, filed a second later, and keep its price again); a refusal of the elector on the copy, in the elector's words; an elector that does not save votes, as mainnet's today; a wallet holding less than the amount plus 1 token for fees.
- It sends exactly what the elector's `complaint_storage_price` asks. The elector keeps the price whatever the outcome and hands back the other 1.073741824 tokens.
- The fine shown is on the stake now; the elector computes it again on the stake left when the complaint passes. Then the filing wallet is credited an eighth of the fine, at most eight times the price.
- It ends with the complaint's hash, which [complaint show](show.md) takes.

## See also

- [complaint count](count.md)
- [complaint simulate](simulate.md)
- [complaint show](show.md)
