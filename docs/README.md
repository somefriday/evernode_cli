# evernode command reference

One page per command. Each has an example, what the command does, its flags, and how it behaves. The rules these pages follow are in [rules.md](rules.md). How evernode works inside is in the [specification](spec/README.md).

Every command except `host check` and the offline and key-file `vote` commands needs root. `--state-dir DIR` goes before the group (default `/var/lib/ever-validator`; no whitespace, `:`, `$` or `%` in it); `evernode --version` prints the version.

## Setup by validator type

`node status` names the next command at every step. A node is created and synchronized first and gets its validator role afterwards, from `node setup`, so several nodes can be created and synchronized before any of them is set up. The whole sequence for each type (`validator01` stands for your node's name; fund an address when the previous command prints it):

**DePool**

```bash
sudo evernode node create -n validator01
sudo evernode node sync -n validator01 --wait
sudo evernode node setup -n validator01
sudo evernode wallet create -n validator01
sudo evernode wallet deploy -n validator01
sudo evernode depool prepare -n validator01
sudo evernode depool deploy -n validator01
sudo evernode depool stake-initial -n validator01
sudo evernode election start -n validator01
```

**Solo**

```bash
sudo evernode node create -n validator01
sudo evernode node sync -n validator01 --wait
sudo evernode node setup -n validator01 --validator-type solo
sudo evernode wallet create -n validator01
sudo evernode wallet deploy -n validator01
sudo evernode stake set -n validator01 --mode balanced
sudo evernode election start -n validator01
```

**Nominator**

```bash
sudo evernode node create -n validator01
sudo evernode node sync -n validator01 --wait
sudo evernode node setup -n validator01 --validator-type nominator --owner-address -1:COLD_OWNER
sudo evernode wallet create -n validator01
sudo evernode wallet deploy -n validator01
sudo evernode nominator prepare -n validator01
sudo evernode nominator deploy -n validator01
sudo evernode nominator verify -n validator01
sudo evernode stake set -n validator01 --mode balanced
sudo evernode election start -n validator01
```

**Denominator**

```bash
sudo evernode node create -n validator01
sudo evernode node sync -n validator01 --wait
sudo evernode node setup -n validator01 --validator-type denominator
sudo evernode wallet create -n validator01
sudo evernode wallet deploy -n validator01
sudo evernode denominator prepare -n validator01
sudo evernode denominator deploy -n validator01
sudo evernode denominator verify -n validator01
sudo evernode denominator deposit -n validator01 --amount 1000   # the validator's own funds, into each pool
sudo evernode denominator link -n validator01                     # the links stakers use, rescue links included
sudo evernode election start -n validator01
```

**Import (existing Safe, from seed phrases)**

```bash
sudo evernode node create -n validator01
sudo evernode node sync -n validator01 --wait
sudo evernode node setup -n validator01 --import-wallet --wallet-address ADDRESS [--depool-address ADDRESS | --validator-type TYPE]
sudo evernode wallet recover -n validator01                # types the seed phrases; checks them against the chain
sudo evernode wallet verify -n validator01
# then, by type:
sudo evernode depool verify -n validator01                # DePool
sudo evernode stake set -n validator01 --mode balanced    # solo; --amount N while the former node's stake is at the elector
sudo evernode nominator prepare -n validator01            # nominator; then nominator verify and stake set
sudo evernode denominator prepare -n validator01          # denominator; then deploy, verify and deposit
sudo evernode election start -n validator01               # once the former node is fenced
```

A nominator's owner funds the contract after `nominator verify`. A bid the former node already made in the open election stays with its key, and a solo or nominator node would stake again under its own: start elections on it after that election closes. A solo or nominator stake has to be large enough to be elected: the elector seats the set with the largest total stake.

## Maintenance

**Update a node to a rebuilt image.** `node update` refuses while the schedule is installed or the node is in a validator set.

```bash
sudo evernode election stop -n validator01              # no new bids; a stake already placed stays
sudo evernode node status -n validator01                # wait until it is outside the current and next set
sudo evernode node config -n validator01                # "image" is OLD_IMAGE
sudo evernode image rebuild OLD_IMAGE                   # prints the new image
sudo evernode node update -n validator01 --image NEW_IMAGE
sudo evernode election start -n validator01
```

If the node does not synchronize on the new image, wait with `node sync --wait`, read `node logs --component stderr`, and go back with `sudo evernode node update -n validator01 --rollback`.

**Change a node's memory ceiling.** A higher ceiling applies to a running node at once. A lower one waits until the node is stopped.

```bash
sudo evernode node memory -n validator01 --memory 64G   # higher: applied now, no restart
sudo evernode election stop -n validator01              # lower: no new bids; a stake already placed stays
sudo evernode node status -n validator01                # wait until it is outside the current and next set
sudo evernode node stop -n validator01
sudo evernode node memory -n validator01 --memory 32G
sudo evernode node start -n validator01                 # rebuilds the container with the new ceilings
sudo evernode election start -n validator01
```

**Seed a new node's database from another node on this host.** The source is synchronized and outside both validator sets; neither node has a schedule installed.

```bash
sudo evernode node lsync --from SOURCE_NODE --to validator01 --dry-run   # the checks, nothing changes
sudo evernode node lsync --from SOURCE_NODE --to validator01             # stops both, copies, starts both
sudo evernode node sync -n validator01 --wait
```

**Stop and start.** `node stop` removes the node's schedule; `node start` does not install it again.

```bash
sudo evernode node stop -n validator01                  # refuses in a validator set; --force overrides
sudo evernode node start -n validator01
sudo evernode election start -n validator01
```

**Export the state of a masterchain block.** [state-export](https://github.com/somefriday/ever-node-state-export) reads a stopped node's database. Use a node outside both validator sets, and schedule the stop while the node is still below block N.

```bash
sudo evernode node stop -n validator01 --after-block N  # cron stops the node once it has applied block N; Ctrl+C ends only the display
sudo evernode node stop -n validator01 --watch          # the progress again; --cancel removes the scheduled stop
sudo state-export info --evernode validator01           # the proof: the range in its last line holds N
sudo state-export export --evernode validator01 --mc-seqno N --out ./export
sudo evernode node start -n validator01                 # after the export: a running node deletes old states
```

If `state-export info` does not list N, start the node, stop it again with `node stop`, and check again, all within 30 minutes of block N. After that, export N from another node.

**Send tokens from the Safe.** `wallet send` refuses while the schedule is installed.

```bash
sudo evernode election stop -n validator01              # no new bids; a stake already placed stays
sudo evernode wallet send -n validator01 --address 0:ADDRESS --amount 100   # waits until the Safe has paid
sudo evernode election start -n validator01
```

**Wind down a denominator validator.** The pools' cycle keeps running after `election stop`, so every stake comes back and every queued withdrawal is paid.

```bash
sudo evernode election stop -n validator01                       # no new bids; the pools' cycle keeps running
sudo evernode denominator info -n validator01                    # wait until every pool is idle, with no queued withdrawals
sudo evernode denominator withdraw -n validator01 --pool A --amount TOKENS   # the validator's own funds, per pool
sudo evernode denominator retire -n validator01                  # removes the cycle
```

**A node that does not bid.** Read these in order.

```bash
sudo evernode election status -n validator01            # schedule installed, cron daemon running, validator sets
sudo evernode node logs -n validator01 --component election-cron --tail 100   # each scheduled run
sudo evernode depool info -n validator01                # DePool: rounds, stake, pending Safe transactions
sudo evernode stake status -n validator01               # solo, nominator: stake, balance, pending transactions
sudo evernode denominator info -n validator01           # denominator: each pool's phase and next action
```

A pending Safe transaction to the elector, the DePool or the nominator contract stops every run until `depool confirm` or `stake confirm` finishes it, or it expires after an hour. A DePool round that holds no stake has nothing to bid with.

## Host

| Command                       | What it does                                                                                 |
| ----------------------------- | -------------------------------------------------------------------------------------------- |
| [`host check`](host/check.md) | Report whether this host has what evernode needs.                                            |
| [`host setup`](host/setup.md) | Install Docker, the tools the election scripts use and the vote engine, on Ubuntu or Debian. |

## Nodes

| Command                                     | What it does                                                           |
| ------------------------------------------- | ---------------------------------------------------------------------- |
| [`node create`](node/create.md)             | Create a node: its workspace, identity, containers and ports.          |
| [`node setup`](node/setup.md)               | Give a created node its validator role: type, Safe and DePool.         |
| [`node list`](node/list.md)                 | Show every managed node and its state.                                 |
| [`node status`](node/status.md)             | Show one node's containers, sync state and next setup step.            |
| [`node config`](node/config.md)             | Print a node's saved configuration.                                    |
| [`node start`](node/start.md)               | Start a node's containers.                                             |
| [`node stop`](node/stop.md)                 | Stop a node and its election schedule, now or at a masterchain block.  |
| [`node restart`](node/restart.md)           | Stop and start a node.                                                 |
| [`node remove`](node/remove.md)             | Remove a node's containers, keeping its keys and configuration.        |
| [`node logs`](node/logs.md)                 | Read one of a node's logs.                                             |
| [`node log-level`](node/log-level.md)       | Show or switch how much a node logs.                                   |
| [`node sync`](node/sync.md)                 | Report whether a node is synchronized, or wait until it is.            |
| [`node resources`](node/resources.md)       | Show CPU, memory, I/O and disk use.                                    |
| [`node memory`](node/memory.md)             | Show or change the memory and swap ceilings of the node's container.   |
| [`node lsync`](node/lsync.md)               | Seed an unsynchronized node's database from another node on this host. |
| [`node sync-scripts`](node/sync-scripts.md) | Refresh a node's saved scripts, configs and contracts from its source. |
| [`node update`](node/update.md)             | Switch a node to another managed image, or back.                       |

## Safe wallet

| Command                               | What it does                                                                            |
| ------------------------------------- | --------------------------------------------------------------------------------------- |
| [`wallet create`](wallet/create.md)   | Generate the node's Safe multisig wallet.                                               |
| [`wallet deploy`](wallet/deploy.md)   | Deploy the funded Safe.                                                                 |
| [`wallet recover`](wallet/recover.md) | Rebuild an imported Safe's keys from its seed phrases and check them against the chain. |
| [`wallet verify`](wallet/verify.md)   | Check an imported Safe's custodians and threshold again.                                |
| [`wallet send`](wallet/send.md)       | Send tokens from the node's Safe to any address.                                        |
| [`wallet drop`](wallet/drop.md)       | Forget the node's Safe and pool, so that its setup can start over.                      |

## DePool validator

| Command                                           | What it does                                                               |
| ------------------------------------------------- | -------------------------------------------------------------------------- |
| [`depool prepare`](depool/prepare.md)             | Generate the DePool's key and address.                                     |
| [`depool deploy`](depool/deploy.md)               | Deploy the funded DePool.                                                  |
| [`depool stake-initial`](depool/stake-initial.md) | Stake the validator assurance from the Safe into the DePool.               |
| [`depool verify`](depool/verify.md)               | Check that an imported DePool belongs to this node's Safe.                 |
| [`depool terminate`](depool/terminate.md)         | Close the DePool for good and move it along until it is gone.              |
| [`depool info`](depool/info.md)                   | Show the DePool's rounds, this node's stake and pending Safe transactions. |
| [`depool stake`](depool/stake.md)                 | Add an ordinary stake to the DePool from the Safe.                         |
| [`depool withdraw`](depool/withdraw.md)           | Withdraw this node's stake from the DePool, or cancel a withdrawal.        |
| [`depool replenish`](depool/replenish.md)         | Top up the DePool's own operating balance.                                 |
| [`depool confirm`](depool/confirm.md)             | Finish a Safe transaction that is short of signatures.                     |

## Solo and nominator stake

| Command                             | What it does                                                       |
| ----------------------------------- | ------------------------------------------------------------------ |
| [`stake set`](stake/set.md)         | Record what a solo or nominator validator stakes in each election. |
| [`stake status`](stake/status.md)   | Show the stake, the staking account and what the elector owes.     |
| [`stake recover`](stake/recover.md) | Ask the elector to return the stake of finished rounds now.        |
| [`stake confirm`](stake/confirm.md) | Finish a Safe transaction that is short of signatures.             |

## Nominator contract

| Command                                       | What it does                                                  |
| --------------------------------------------- | ------------------------------------------------------------- |
| [`nominator prepare`](nominator/prepare.md)   | Compile the single-nominator contract and derive its address. |
| [`nominator deploy`](nominator/deploy.md)     | Deploy the nominator contract.                                |
| [`nominator verify`](nominator/verify.md)     | Check the deployed contract before funding it.                |
| [`nominator info`](nominator/info.md)         | Show where a nominator validator's money is.                  |
| [`nominator withdraw`](nominator/withdraw.md) | Prepare an owner withdrawal for signing elsewhere.            |
| [`nominator rotate`](nominator/rotate.md)     | Prepare the owner's replacement of the hot wallet.            |
| [`nominator submit`](nominator/submit.md)     | Broadcast a message the owner signed.                         |
| [`nominator link`](nominator/link.md)         | Make a wallet link the owner confirms in a wallet app.        |

## Denominator pools

A denominator validator stakes through one or two nominator pools that stakers deposit into. A pool holds one stake at a time, so a pair bids in alternate elections.
A pool's stake has to be large enough to be elected, as a solo stake does; one that is not elected comes back only after two new validator sets and the hold time, 30 to 36 hours after its bid on mainnet.

| Command                                           | What it does                                               |
| ------------------------------------------------- | ---------------------------------------------------------- |
| [`denominator prepare`](denominator/prepare.md)   | Compile the pool contract and derive the pools' addresses. |
| [`denominator deploy`](denominator/deploy.md)     | Create the pools on chain.                                 |
| [`denominator verify`](denominator/verify.md)     | Check each pool's code, validator wallet and terms.        |
| [`denominator deposit`](denominator/deposit.md)   | Send the validator's own funds into the pools.             |
| [`denominator withdraw`](denominator/withdraw.md) | Take the validator's own funds out of an idle pool.        |
| [`denominator info`](denominator/info.md)         | Show where each pool's money is and what happens next.     |
| [`denominator stakers`](denominator/stakers.md)   | List each pool's stakers and what they hold.               |
| [`denominator link`](denominator/link.md)         | Make the Oberton links stakers use, rescue links included. |
| [`denominator retire`](denominator/retire.md)     | Remove the pools' cycle once no stake is out.              |

## Elections

| Command                                 | What it does                                             |
| --------------------------------------- | -------------------------------------------------------- |
| [`election start`](election/start.md)   | Install a node's election schedule.                      |
| [`election status`](election/status.md) | Show a node's schedule and what the chain says about it. |
| [`election list`](election/list.md)     | Show the schedule state of every node.                   |
| [`election stop`](election/stop.md)     | Remove a node's election schedule.                       |

## Images

| Command                             | What it does                                           |
| ----------------------------------- | ------------------------------------------------------ |
| [`image build`](image/build.md)     | Build a node image from source.                        |
| [`image rebuild`](image/rebuild.md) | Build a new image from the commits of an existing one. |
| [`image list`](image/list.md)       | Show managed images and which node uses which.         |
| [`image remove`](image/remove.md)   | Delete a managed image that nothing uses.              |

## Doctor

| Command                      | What it does                                   |
| ---------------------------- | ---------------------------------------------- |
| [`doctor`](doctor/doctor.md) | Print one node's status with a few host facts. |

## Network config votes

| Command                                         | What it does                                                               |
| ----------------------------------------------- | -------------------------------------------------------------------------- |
| [`vote status`](vote/status.md)                 | Show the network's governance state and the proposals joined on this host. |
| [`vote param`](vote/param.md)                   | Print a config param.                                                      |
| [`vote simulate`](vote/simulate.md)             | Play a proposal's whole life offline.                                      |
| [`vote review-elector`](vote/review-elector.md) | Review an elector upgrade before voting: its code, and what it changes.    |
| [`vote propose`](vote/propose.md)               | Register a proposal and pay its price.                                     |
| [`vote join`](vote/join.md)                     | Vote for a proposal now and in every round, from cron.                     |
| [`vote leave`](vote/leave.md)                   | Stop voting for a joined proposal.                                         |
| [`vote history`](vote/history.md)               | List every proposal joined on this host and the votes sent.                |
| [`vote cast`](vote/cast.md)                     | Vote with validator keys named by file.                                    |
| [`vote run`](vote/run.md)                       | Vote for a change, named by what it does, in every round.                  |
| [`vote burn`](vote/burn.md)                     | Vote for the master-key burn in every round.                               |
| [`vote burn-key`](vote/burn-key.md)             | Print the key a burn installs.                                             |
| [`vote mint-wallet`](vote/mint-wallet.md)       | Make a new wallet file to pay for proposals.                               |

## Complaints

| Command                                       | What it does                                                             |
| --------------------------------------------- | ------------------------------------------------------------------------ |
| [`complaint list`](complaint/list.md)         | List the complaints in every election whose stakes the elector holds.    |
| [`complaint show`](complaint/show.md)         | Show one complaint in full: whom it accuses, the fine, the votes.        |
| [`complaint count`](complaint/count.md)       | Count blocks over an interval, one validator's or all, with an estimate. |
| [`complaint simulate`](complaint/simulate.md) | Play a complaint to its end on a copy of the elector.                    |
| [`complaint file`](complaint/file.md)         | File a complaint, with the count as its evidence.                        |
| [`complaint vote`](complaint/vote.md)         | Vote for a complaint, after counting its evidence again.                 |
| [`complaint collect`](complaint/collect.md)   | Collect the filing wallet's rewards from the elector.                    |
