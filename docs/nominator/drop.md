# evernode nominator drop

Forget this node's nominator contract, so that `nominator prepare` can prepare one again.

## Example

```bash
sudo evernode nominator drop -n validator01
```

## What it does

Shows the contract and what it holds, warns in red, asks, then stops the node's election schedule, moves the contract's prepared files into a dropped folder in the node's directory and clears the contract from the node's settings and `env.sh`. Nothing on chain changes.

## Flags

| Flag           | Value | Default  | Meaning                                     |
| -------------- | ----- | -------- | ------------------------------------------- |
| `-n`, `--name` | NAME  | required | The managed node.                           |
| `--yes`        |       | ask      | Skip the question; the warning still shows. |

## Behaviour

- For a nominator validator with a contract recorded, from stage `nominator-prepared` on.
- Everything the contract holds stays in it: the owner's stake and anything at the elector. evernode no longer manages or recovers it, so it can be lost. The owner should withdraw first.
- Shows the contract's address, its owner, its liquid balance, what the elector holds for it and any open bid. If they cannot be read, it says so and still drops.
- Asks "Are you sure you want to drop nominator? [y/N]". Without a terminal, it needs `--yes`.
- The contract's files move to `nodes/NAME/dropped/<UTC time>-nominator/` with `record.json`; nothing is deleted.
- The node goes back to `wallet-deployed`, or `imported` for an imported node. The stake setting stays.
- The contract's address follows from its code, its owner and the Safe: `nominator prepare` with the same owner derives the same contract again.

## See also

- [nominator prepare](prepare.md)
- [nominator withdraw](withdraw.md)
- [election stop](../election/stop.md)
