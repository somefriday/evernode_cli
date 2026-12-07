# evernode depool terminate

Close this node's DePool for good, and move it along until every stake is back and it is gone.

## Example

```bash
sudo evernode depool terminate -n validator01
```

## What it does

The first run calls the DePool's own `terminator`, signed with the DePool's key. A closed DePool takes no new stakes and refuses every bid.
- Stakes not at the elector go back to their owners at once.
- The others go back as their rounds complete.

Every run, the first included, tops up the DePool's proxies and sends the DePool one tick from the Safe, so that the rounds that are due complete. Once every round is empty, a tick makes the DePool delete itself and send what it has left to the Safe.

## Flags

| Flag           | Value | Default  | Meaning                       |
| -------------- | ----- | -------- | ----------------------------- |
| `-n`, `--name` | NAME  | required | The managed node.             |
| `--yes`        |       | ask      | Skip the confirmation prompt. |

## Behaviour

- Needs a synchronized node and a deployed or imported DePool.
- Refuses while the node's elections are on: run `election stop` first. A run would still bid through the DePool, which a closed DePool refuses.
- Shows the DePool, open or closed, and each round that still holds a stake with what it waits for.
- An open DePool gets a red warning and the question "Are you sure you want to terminate depool? [y/N]". Closing cannot be undone, so inform your participants first.
- A closed DePool gets the question whether to send it a tick. The tick carries 1 token, and the DePool returns the change.
- Only the DePool's key can close it. A DePool that `depool prepare` made has it on the server. An imported DePool's key stays with its owner, so the command refuses to close it: call `terminator` with that key, as the DePool's README shows, then run this command to move it along.
- After the call, waits up to 120 s for the DePool to read closed. If it does not, run the command again: a closed DePool is not called twice.
- Refuses to tick while a proxy is frozen or gone, as an election run does. A stake that goes through it could not come back.
- Reports the rounds that still hold a stake. Run it again after each validator-set change, as the result says, until the DePool is gone. That takes about two rounds plus the stake hold time.
- A DePool that is gone needs nothing: the command says so and sends nothing.
- The node's setup stage does not change. Next, if the node is to start over: `wallet drop`.

## See also

- [election stop](../election/stop.md)
- [depool info](info.md)
- [wallet drop](../wallet/drop.md)
