# evernode node memory

Show or change the memory and swap ceilings of a node's container.

## Example

```bash
sudo evernode node memory -n validator01 --memory 64G
```

## What it does

Saves the ceilings in the node record and applies them to the node's container with `docker update`; a running node keeps running. Without `--memory` and `--memory-swap`, prints the saved ceilings and, in bytes, the ones the container has now.

## Flags

| Flag            | Value           | Default                    | Meaning                                              |
| --------------- | --------------- | -------------------------- | ---------------------------------------------------- |
| `-n`, `--name`  | NAME            | the only node              | The managed node; needed when the host has several.  |
| `--memory`      | `64G`, `2048M`  | unchanged                  | Memory ceiling.                                      |
| `--memory-swap` | `128G`, `4096M` | saved, or twice the memory | Memory plus swap; equal to `--memory` means no swap. |

## Behaviour

- Needs root.
- A change is refused while another evernode command holds the node.
- A running node gets a higher ceiling at once, without a restart: `applied` is `now`.
- Refuses a lower memory ceiling while the node runs: the kernel kills a node that uses more than its ceiling. Lower it after `node stop`.
- A stopped node, or one whose container was removed, gets the ceilings at its next `node start`: `applied` is `at the next node start`.
- `--memory-swap` counts memory and swap together, as Docker does. One below the memory ceiling is refused.
- Until `--memory-swap` is given once, the swap ceiling stays twice the memory, Docker's default. Once given, it is saved and kept when only `--memory` changes.
- Does not compare the ceilings with the host's RAM.

## See also

- [node resources](resources.md)
- [node stop](stop.md)
- [node create](create.md)
