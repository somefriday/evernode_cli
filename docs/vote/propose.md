# evernode vote propose

Register a proposal and pay its price.

## Example

```bash
sudo evernode vote propose -n validator01 --burn
```

## What it does

Checks the change against the contract's rules, shows it and its price, dry-runs the registration on the contract's real code, asks, pays from the named wallet and follows the payment to the config's answer.

## Flags

| Flag                 | Value                        | Default                   | Meaning                                                          |
| -------------------- | ---------------------------- | ------------------------- | ---------------------------------------------------------------- |
| `--burn`             |                              |                           | Change: replace the master key with an unusable one.             |
| `--label`            | TEXT                         | `it is a fight club baby` | Public text the burn key is derived from.                        |
| `--dictator`         | KEY                          |                           | Change: appoint this master key (hex).                           |
| `--allow-usable-key` |                              | off                       | Allow `--dictator` with an ordinary key.                         |
| `--param`            | N                            |                           | Change: set config param N.                                      |
| `--value-json`       | JSON                         |                           | The param's value as `param` prints it.                          |
| `--value-boc`        | BOC                          |                           | The param's value as base64 or `@file`.                          |
| `--config-code`      | BOC                          |                           | Change: replace the config contract's code.                      |
| `--elector-code`     | BOC, `bundled` or DIR        |                           | Change: replace the elector's code; `bundled`: evernode's own.   |
| `--elector-data`     | BOC                          | empty cell                | Data for the elector's upgrade hook.                             |
| `--if-hash`          | `auto` `current` `none` HASH | `auto`                    | Apply only if the param still has this value.                    |
| `--force`            |                              | off                       | Allow changes to params 0, 1, 8-12, 31, validator sets and code. |
| `-n`, `--name`       | NAME                         |                           | Pay from this managed node's Safe (root).                        |
| `--pay-from`         | FILE                         |                           | Pay from the masterchain wallet this file describes.             |
| `--ttl`              | SECONDS                      | the minimum               | Keep the proposal longer, for a higher price.                    |
| `--dry-run`          |                              | off                       | Stop after the checks; shows hash and price.                     |
| `--yes`              |                              | ask                       | Pay without asking.                                              |
| `--endpoint`         | URL                          | mainnet's public          | GraphQL endpoint of the network.                                 |

## Behaviour

- One change flag is required, and one payer, `-n` or `--pay-from`, unless `--dry-run`: both together are refused.
- Without `--endpoint` it pays on mainnet through its public endpoint and says so first; it refuses a node on devnet named with `-n`.
- The config takes payment only from the masterchain, so a DePool validator's Safe is refused (use `--pay-from FILE`); a Safe with several custodians carries at most 4 cells, a burn or a small param.
- A `--pay-from` file is one JSON object: `name`, which the question shows; `type`, `ever_wallet` or `multisig` (SafeMultisig, SetcodeMultisig, SurfMultisig); `address`; and the key, either `secret` (as `vote mint-wallet` writes it) or `keys`, key files `{"public", "secret"}` named relative to the file.
- With no key in the file, it asks for the wallet's seed phrase at a hidden prompt, in a terminal, and passes it to the engine through a pipe; the phrase is never written.
- A key that does not fit the wallet ends the command and nothing is paid: an `ever_wallet` must be the EverWallet of its key, and a `multisig` needs one of its custodians' keys.
- `--from`, the engine's own wallet option, is refused: use `-n` or `--pay-from FILE`. So are an address given to `--pay-from` in place of the file, and `--pay-from-safe`, which is gone (`-n` pays from the node's Safe).
- The payer needs the price plus 3 tokens; the config keeps the price and returns the rest.
- A proposal already registered is not paid for again; a change already in effect is refused.
- A busy endpoint, or one that cannot be reached, is asked again after a pause, which it says. If it gives up while a payment is on its way, it names the payment, which may still reach the config: check `vote status` before paying again.
- Warns when the elections for the next round have closed: an unwon round costs one allowed loss.
- With `-n`, it takes the node's election lock only after you answer, for the payment. While a scheduled election run holds it, nothing is paid: propose again when the run finishes.
- A wallet file, and the key files it names, must be readable by their owner only. It is read where it is, never copied.
- `--elector-code bundled` compiles the elector evernode ships, and a directory compiles a FunC folder of the same layout, in its tools image, which needs Docker. No code hash is pinned: `vote review-elector` ties the code to a proposal hash.

## See also

- [vote join](join.md)
- [vote mint-wallet](mint-wallet.md)
