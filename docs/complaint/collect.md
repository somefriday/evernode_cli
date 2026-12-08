# evernode complaint collect

Collect what the elector owes the filing wallet: the rewards of its complaints that passed.

## Example

```bash
sudo evernode complaint collect -n validator01
```

## What it does

Reads what the elector owes the wallet. If anything, tries `recover_stake` on a copy of the elector, shows what comes back, and asks. Then sends `recover_stake` from the node's Safe or the wallet file, and says what the elector paid.

## Flags

| Flag           | Value | Default          | Meaning                                                  |
| -------------- | ----- | ---------------- | -------------------------------------------------------- |
| `-n`, `--name` | NAME  |                  | Collect for this node's Safe.                            |
| `--pay-from`   | FILE  |                  | Collect for the masterchain wallet this file describes.  |
| `--endpoint`   | URL   | mainnet's public | GraphQL endpoint of the network.                         |
| `--yes`        |       |                  | Send without asking.                                     |
| `--dry-run`    |       |                  | Show everything and send nothing.                        |

## Behaviour

- It needs one wallet, `-n` or `--pay-from`, in the masterchain: the elector pays credits there only. `-n` needs root, and sends under the node's locks as every spend from its Safe.
- When the elector owes the wallet nothing it says so, sends nothing and exits 0.
- A wallet's credit is all the elector owes it: a stake the elector returned to the same wallet comes out with the rewards.
- `recover_stake` carries 1 token, which comes back with the credit; the wallet needs 2 tokens.
- Without a terminal it needs `--yes`.

## See also

- [complaint file](file.md)
- [stake recover](../stake/recover.md)
