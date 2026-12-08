# evernode depool terminate

Close this node's DePool for good, and move it along until every stake is back and it is gone.

## Example

```bash
sudo evernode depool terminate -n validator01
```

## What it does

The first run calls the DePool's own `terminator`, signed with the DePool's key. The DePool then takes no new stakes and refuses every bid. Every run tops up the DePool's proxies and sends the DePool one tick from the Safe. Ticks let each round's stake go back to its owner. Once every round is empty, the DePool deletes itself and sends what it has left to the Safe.

## Flags

| Flag           | Value | Default  | Meaning                       |
| -------------- | ----- | -------- | ----------------------------- |
| `-n`, `--name` | NAME  | required | The managed node.             |
| `--yes`        |       | ask      | Skip the confirmation prompt. |

## Behaviour

- Needs a synchronized node and a deployed or imported DePool.
- While the node's elections are on, it refuses: run `election stop` first.
- An open DePool gets a red warning and the question "Are you sure you want to terminate depool? [y/N]". Closing cannot be undone.
- A closed DePool gets the question whether to send it a tick. The tick carries 1 token, and the DePool returns the change.
- Only the DePool's key can close it. For an imported DePool, whose key is not on the server, call `terminator` with that key, then run this command.
- After the call, it waits up to 120 s for the DePool to read closed. If it does not, run the command again: a closed DePool is not called twice.
- While a proxy is frozen or gone, it refuses to tick: a stake that goes through that proxy could not come back.
- While the elector still holds the stake of a round that has ended, it sends nothing and names when to run again: 2 minutes after the elector's own release time. A tick before the release can make the DePool count that stake as lost.
- A tick takes a round's stake back once the elector has released it, and passes the rounds on only while elections are open. A run before both changes nothing.
- The result names the time of the next run: the start of that window, or 2 minutes later while the rounds are moving.
- A DePool that validated every round is gone in the round after the one it is closed in.
- Once the DePool is gone, the command says so and sends nothing.
- After the close, `election start` is refused for this node, and `node status` names this command as the next step.
- The setup stage does not change. Next, to start over: `wallet drop`.

## See also

- [election stop](../election/stop.md)
- [depool info](info.md)
- [wallet drop](../wallet/drop.md)
