# evernode denominator drop

Forget this node's pools, so that `denominator prepare` can prepare them again.

## Example

```bash
sudo evernode denominator drop -n validator01
```

## What it does

Shows each pool and what it holds, warns in red, asks, then stops the node's election schedule, moves the pools' prepared files into a dropped folder in the node's directory and clears the pools from the node's settings and `env.sh`. Nothing on chain changes.

## Flags

| Flag           | Value | Default  | Meaning                                     |
| -------------- | ----- | -------- | ------------------------------------------- |
| `-n`, `--name` | NAME  | required | The managed node.                           |
| `--yes`        |       | ask      | Skip the question; the warning still shows. |

## Behaviour

- For a denominator validator with pools recorded, from stage `denominator-prepared` on.
- Everything the pools hold stays in them: the validator's funds, the stakers' stakes and anything at the elector. evernode no longer runs their cycle, recovers their stakes or pays queued withdrawals, so all of it can be lost. Withdraw the validator's funds and inform the stakers first; `denominator retire` is the way to stop a cycle that still has work.
- Shows each pool's phase, balance, stakers and their funds, the validator's funds, the stake out and what the elector owes. If they cannot be read, it says so and still drops.
- Asks "Are you sure you want to drop denominator? [y/N]". Without a terminal, it needs `--yes`.
- The pools' files move to `nodes/NAME/dropped/<UTC time>-denominator/` with `record.json`; nothing is deleted.
- The node goes back to `wallet-deployed`, or `imported` for an imported node. The pools' terms stay.
- The pools' addresses follow from the code, the terms and the Safe: `denominator prepare` with the same terms derives the same pools again.

## See also

- [denominator prepare](prepare.md)
- [denominator retire](retire.md)
- [denominator withdraw](withdraw.md)
