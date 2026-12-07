# evernode

Runs Everscale validator nodes in Docker on Ubuntu and Debian. Several nodes
per server, each with its own database, keys, containers, ports and election
schedule. Node data lives under `/var/lib/ever-validator`.

Run as root.

- Cli reference and instructions: [docs/README.md](docs/README.md).
- Specification and properties: [docs/spec/README.md](docs/spec/README.md).

## Install

```bash
apt-get update
apt-get install -y python3 python3-venv git
git clone https://github.com/somefriday/evernode_cli.git /root/evernode_cli   # for updates; the election scripts and the vote engine install with evernode

install -d -m 0755 /opt/evernode
python3 -m venv /opt/evernode/venv
/opt/evernode/venv/bin/python -m pip install --upgrade pip
/opt/evernode/venv/bin/python -m pip install /root/evernode_cli
ln -sfn /opt/evernode/venv/bin/evernode /usr/local/bin/evernode

evernode host setup --yes   # Docker, script dependencies and the vote engine
evernode host check
```

Open each node's ADNL UDP port yourself; `host setup` does not touch the firewall.

## Update

```bash
cd /root/evernode_cli && git pull --ff-only
/opt/evernode/venv/bin/python -m pip install --upgrade /root/evernode_cli
evernode host setup --yes          # rebuilds the vote engine when this version needs another
evernode node sync-scripts --all   # the install alone does not refresh these
```

A node created before evernode shipped its own election scripts still takes them
from the old checkout path or a clone of the upstream kit. Move it once with
`evernode node sync-scripts -n NAME --bundled`; the plan shows the move first.

## New validator

```bash
evernode node create -n validator01        # menu: network, image
evernode node sync -n validator01 --wait
evernode node setup -n validator01         # menu: type, new or existing Safe, DePool terms
evernode wallet create -n validator01      # prints seed phrases
evernode wallet deploy -n validator01      # fund the address first
evernode depool prepare -n validator01     # prints seed phrases
evernode depool deploy -n validator01      # fund the address first
evernode depool stake-initial -n validator01
evernode election start -n validator01
```

Once the first stake has entered an election, add the second: `evernode depool stake -n validator01 --amount 50000`. With two rounds funded, the DePool validates every round instead of every other one.

**Save every seed phrase offline before funding anything.** The only other copy
is the node's root-only `keys/` directory.

Validator types, chosen in the `node setup` menu:

- `depool` — stake in a shared pool, node bids for the pool
- `solo` — node stakes its own money, no pool
- `nominator` — cold owner holds the stake, server may bid and recover only

The commands above are the DePool sequence; the solo, nominator and existing-Safe
sequences are in [docs/README.md](docs/README.md). The role comes after the sync,
so several nodes can be created and synchronized first and set up one by one.
`node status` prints the next step whenever you lose your place.

## Everyday

```bash
evernode node list                        # every node and its state
evernode node status -n validator01       # health, sync, next step
evernode node logs -n validator01 --follow
evernode node log-level --all debug       # more detail in node logs; info switches back
evernode doctor -n validator01            # status, free disk, schedule file
evernode depool info -n validator01       # rounds, stake, pending transactions
evernode election status -n validator01   # schedule and validator set
evernode node restart -n validator01      # after election stop; refuses while in a validator set
```

## Network config votes

Burn the config master key, set a param or upgrade code, by validator vote:

```bash
sudo evernode vote propose -n validator01 --burn                       # pays from its Safe: shows the price, asks
sudo evernode vote join -n validator01 --proposal HASH                 # votes now and in every round, from cron
sudo evernode vote status                                              # round end, elections, joined proposals
sudo evernode vote history                                             # every proposal joined here, and its votes
```

`propose -n` pays from a solo or nominator node's Safe. A DePool node's Safe
is in the node's workchain, 0 by default, and the config contract takes payment
only from the masterchain: pay with `--pay-from FILE`, a masterchain wallet's
file, instead ([Paying](voting_instruction.md#paying)).

Guide: [voting_instruction.md](voting_instruction.md); engine:
[vote/README.md](vote/README.md).

Groups: `host`, `node`, `wallet`, `depool`, `stake`, `nominator`, `election`,
`image`, `doctor`, `vote`. Add `--help` to any of them.

## Tests

```bash
(cd evernode/compilers/func && npm ci --ignore-scripts)   # the FunC toolchain, for the contract tool tests
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v
(cd vote && cargo test --release)   # the vote engine, on the contracts' real code
```
