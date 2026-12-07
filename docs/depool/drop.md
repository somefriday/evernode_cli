# evernode depool drop

Forget this node's DePool, so that `depool prepare` makes a new one for the same node and Safe.

## Example

```bash
sudo evernode depool drop -n validator01
```

## What it does

Shows the DePool and what it holds, warns in red, asks, then stops the node's election schedule and moves the DePool's files into a dropped folder in the node's directory. The node goes back to stage `wallet-deployed`. Nothing on chain changes.

## Flags

| Flag           | Value | Default  | Meaning                                     |
| -------------- | ----- | -------- | ------------------------------------------- |
| `-n`, `--name` | NAME  | required | The managed node.                           |
| `--yes`        |       | ask      | Skip the question; the warning still shows. |

## Behaviour

- For a DePool that `depool prepare` made, from stage `depool-prepared` on. An imported DePool is refused: this node has no files of it, and cannot make a new one.
- Everything the DePool holds stays in it: your stake, your participants' stakes and anything at the elector. evernode no longer manages, withdraws or recovers it, so you can lose all of these assets. Withdraw the assets and inform your participants first.
- Shows the DePool's address, its own balance, the stakes in its rounds and this node's stake. If they cannot be read, it says so and still drops: a DePool whose constructor failed answers nothing.
- Asks "Are you sure you want to drop depool? [y/N]". Without a terminal, it needs `--yes`.
- Keys are never deleted: `DPKeys_NAME/`, `depool.addr`, `depool.keys.json` and the proxies' addresses move to `nodes/NAME/dropped/<UTC time>-depool/` with `record.json`. Its funds can still be recovered with those keys.
- Next: `depool prepare`, which makes a new key and so a new address.

## See also

- [depool prepare](prepare.md)
- [depool withdraw](withdraw.md)
- [election stop](../election/stop.md)
