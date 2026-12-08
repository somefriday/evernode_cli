# evernode wallet drop

Forget this node's Safe and its pool, so that the node can start its setup over.

## Example

```bash
sudo evernode wallet drop -n validator01
```

## What it does

Checks that this node owes nothing as a validator, shows the Safe and the pool with what they hold, warns in red and asks. Then it moves every key in the node's `keys/` folder, and the pool's prepared files, into a dropped folder in the node's directory. The node goes back to where it was right after `node create`: it runs, but has no role, no Safe and no pool. Nothing is sent and no contract is touched.

## Flags

| Flag           | Value | Default  | Meaning                                     |
| -------------- | ----- | -------- | ------------------------------------------- |
| `-n`, `--name` | NAME  | required | The managed node.                           |
| `--yes`        |       | ask      | Skip the question; the warning still shows. |

## Behaviour

- Works for every validator type, with a new or an imported Safe.
- Needs a synchronized node: only its console can show that the node owes nothing as a validator.
- Refused while this node:
  - is in the current validator set, until that round ends;
  - is in the next validator set, until that round ends;
  - has its elections on: run `election stop` first;
  - holds a validator key for the election open now, until the election closes. The node made that key to bid, so it applied or is applying.
  - is a solo validator whose stake the elector still holds or owes: wait until the hold time has passed, then run `stake recover`. Only this node's keys can bring a solo stake back.
- A refusal names every reason that applies.
- These are this node's own state. The same Safe and pool may be validating through another server, whose node uses its own keys; the drop does not affect it.
- Shows the Safe and the pool as read now: addresses, balances, stakes and what the elector owes. If they cannot be read, it says so and goes on.
- Everything the Safe and the pool hold stays on chain, and this node no longer manages, withdraws or recovers it. Unless another server manages them, you can lose all of these assets: withdraw them and inform your stakers first.
- Asks "Are you sure you want to drop wallet and depool? [y/N]", with the node's type in place of `depool`. A solo validator is asked "Are you sure you want to drop wallet? [y/N]". Without a terminal, it needs `--yes`.
- Keys are never deleted. Everything in `keys/` and the pool's prepared files move to `nodes/NAME/dropped/<UTC time>/` with `record.json`, so funds can still be recovered with those keys.
- A denominator's pools keep their cycle after `election stop`; the drop removes it. Another server that manages the pools runs its own.
- Next: `node setup`, then the first setup again.
  - A new Safe (`wallet create`) gives every type a new pool.
  - An imported Safe brings back the pools that follow from it.

## See also

- [node setup](../node/setup.md)
- [election stop](../election/stop.md)
- [wallet send](send.md)
