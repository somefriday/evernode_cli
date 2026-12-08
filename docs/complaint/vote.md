# evernode complaint vote

Vote for a complaint with your validator keys, once you have checked its evidence.

## Example

```bash
sudo evernode complaint vote -n validator01 HASH
```

## What it does

Shows the complaint in short: its reason, the validator, the interval, the fine and its votes, and says to check the evidence with [complaint show](show.md). Finds the keys of the current validator set held here, tries their votes on a copy of the elector, and asks. Then signs each vote with its key, sends it to the elector through the node's Safe or the relay wallet, and says what the elector answered.

## Flags

| Flag           | Value | Default          | Meaning                                                 |
| -------------- | ----- | ---------------- | ------------------------------------------------------- |
| `HASH`         | HEX   | required         | The complaint's hash, or its first 8 hex digits.        |
| `-n`, `--name` | NAME  |                  | Vote with this node's key; its Safe carries the vote.   |
| `--all`        |       |                  | Vote with every managed node's key.                     |
| `--keyring`    | FILE  |                  | A copy of a node's `config.json` with its key ring.     |
| `--control`    | FILE  |                  | A node's `console.json`: the node signs, its key stays. |
| `--relay`      | FILE  | the `-n` Safe    | The wallet that carries the votes, in any workchain.    |
| `--endpoint`   | URL   | mainnet's public | GraphQL endpoint of the network.                        |
| `--yes`        |       |                  | Vote without asking.                                    |
| `--dry-run`    |       |                  | Show everything and send nothing.                       |

## Behaviour

- `-n` and `--all` need root. A `--keyring`, `--control` or `--relay` file must be readable by its owner only.
- The elector takes a vote only as an internal message, from any workchain: the `-n` node's Safe carries it, a DePool validator's too, or the `--relay` wallet. `--all`, `--keyring` and `--control` need `--relay`.
- A key votes when the current set holds it. Votes count within one set; a validator that voted in this set already is skipped.
- It does not count the evidence again: [complaint show](show.md) does. Each voter checks it and decides.
- Before sending anything it refuses: a complaint accepted already; an elector that does not save votes, as mainnet's today; no key of the current set here; a vote the copy refuses, which would only cost fees.
- `--yes` votes without asking; without a terminal it is needed.
- Each vote sends 1.5 tokens; the elector keeps the fees and sends the rest back.
- The Safe carries under the node's locks, as every spend from it.

## See also

- [complaint show](show.md)
- [complaint file](file.md)
