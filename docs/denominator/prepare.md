# evernode denominator prepare

Compile the pool contract and derive the addresses of a denominator validator's pools.

## Example

```bash
sudo evernode denominator prepare -n validator01
```

## What it does

Builds the pool tools image, compiles the nominator-pool contract that ships with evernode and checks it against the pinned code hash, then derives each pool's address from the code, the node's Safe and the terms `node setup` recorded. It saves the addresses in the node's configuration and `env.sh`. Nothing is sent or spent.

## Flags

| Flag                | Value | Default                    | Meaning                                                              |
| ------------------- | ----- | -------------------------- | -------------------------------------------------------------------- |
| `-n`, `--name`      | NAME  | required                   | The managed node.                                                    |
| `--contract-source` | DIR   | the copy evernode installs | Another nominator-pool source directory.                             |
| `--new-contract`    |       | off                        | Move a node whose pools are deployed to new pools.                   |
| `--force`           |       | ask                        | Drop recorded pools that still hold funds without asking.            |
| `--yes`             |       | ask                        | Skip the confirmation prompt; dropping funded pools needs `--force`. |

## Behaviour

- Denominator validators only, after `wallet deploy`, or `wallet verify` for an existing Safe: an address depends on the Safe.
- Needs Docker, and a synchronized node only to read a pool it would drop. The first run builds the tools image, which downloads its packages.
- With the same contract source and terms, it rebuilds a tools image that an image prune removed, and keeps the same pools.
- Refuses terms outside what `node setup` accepts, such as more than 40 stakers.
- Refuses code that gives other addresses than the deployed pools', unless `--new-contract`.
- While the node still bids, it refuses to drop a pool that holds anything or cannot be read: run `election stop` first.
- Before it drops a pool that holds anything (a balance, a stake at the elector, stakers, queued withdrawals, an unsigned Safe transaction to it or funds in its deployer), it asks. `--force` answers yes, `--yes` does not, and without a terminal it refuses.
- Once the pools are deployed, a pool or Safe it cannot read blocks the drop unless `--force`; before deploy, such a pool is listed as not checked.
- evernode no longer maintains a dropped pool. The result lists each dropped pool with what it held.
- Pools it did not record before set the stage back to `denominator-prepared`: deploy, verify and deposit follow. With none of the old pools left, the pools' cycle is removed until `election start`.
- A pool keeps its terms for life: the Safe as its validator wallet, the reward share, the staker limit and both minimums.
- Prints the next command: `denominator deploy` after a first run.

## See also

- [node setup](../node/setup.md)
- [denominator deploy](deploy.md)
