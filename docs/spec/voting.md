# Network config votes

What evernode adds to the vote engine: which keys vote, which wallet pays, and a schedule that
votes in every round. The rules are [VOTE-1](properties.md#vote-1) to
[VOTE-5](properties.md#vote-5) and [SEC-4](properties.md#sec-4).

Two parts do the work.

| Part                                        | Does                                                              | Described in                         |
| ------------------------------------------- | ----------------------------------------------------------------- | ------------------------------------ |
| The vote engine, `evernode-vote`            | Reads the config contract, checks and dry-runs every message, pays for a proposal, casts votes and follows each until it is counted. | [vote/README.md](../../vote/README.md) |
| evernode's `vote` group                     | Tells the engine where keys and wallets are, keeps joined proposals, and starts a pass from cron. | this file                            |

The operator's procedure is in [voting_instruction.md](../../voting_instruction.md). The engine
reaches the chain through a GraphQL endpoint: mainnet's public one,
`https://mainnet.evercloud.dev/graphql` (`arguments.DEFAULT_ENDPOINT`), unless the operator names
another with `--endpoint`. Only `review-elector -n` reads through a node's console.

## How evernode runs the engine

Code: `voting.handle_vote`, `voting.run_engine`.

**Requires**

- The engine in the version evernode names ([VOTE-5](properties.md#vote-5)).
- Root, only when a managed node's keys are used (`-n`, `--all`) or for the schedule commands.
- Docker, only for an `--elector-code` folder.

**Logic**

1. Refuse the engine options evernode sets itself: `--net`, `--secret`, `--lock`, and `--from`,
   whose wallet file evernode would not check (`voting.REFUSED_OPTIONS`).
2. `burn-key` and `mint-wallet` read no chain and no key. Pass them to the engine as they are.
3. `join`, `leave`, `history` and `tick` are evernode's own: see [The schedule](#the-schedule).
4. For every other command take evernode's own options and leave the rest for the engine.
5. Refuse `cast`, `run` and `burn` with `-n` or `--all`
   ([VOTE-1](properties.md#vote-1)).
6. Refuse `--pay-from` with any command but `propose`. Refuse `propose` with both `-n` and
   `--pay-from`, and with neither unless `--dry-run` ([VOTE-2](properties.md#vote-2)).
7. `review-elector` goes on in [Review an elector upgrade](#review-an-elector-upgrade).
8. Write the *description*: the endpoint and the nodes that vote.
   - The endpoint is `--endpoint`, else mainnet's public one. An empty `--endpoint` is refused. A
     command that sends (`propose`, `cast`, `run`, `burn`) names the default before the engine
     starts.
   - Mainnet's public endpoint is refused for a managed node on another network
     (`voting.require_endpoint_network`).
   - A managed node is its key ring, `nodes/NAME/node_cfg/config.json`, read in place. The file
     must pass the private-path check ([SEC-1](properties.md#sec-1)).
   - `--all` passes over a removed node and a node with no key ring yet. If none is left, it is
     an error.
   - A `--keyring` or `--control` file must not be readable by other users.
9. Replace an `--elector-code` folder with its code (`voting.compiled_elector_code`): `bundled` is
   `evernode/vendor/elector`, and a directory is a FunC folder of the same layout. Build its tools
   image (`compilers.func.build_image`) and compile it there with `compile.cjs`. No code hash is
   pinned: a validator may replace the source.
   - The image takes the folder's `contracts/`, `tools/` and `PINNED.json`, and each must hold files
     and folders only. A link, or anything else, is refused by its path (`compilers.func.stage`): a
     link could bring any file on the host into the image.
   - The compile mounts nothing and prints only the code (`voting.ELECTOR_COMPILE`), so it also works
     with a Docker daemon that does not share evernode's filesystem.
   - evernode prints no code hash. The engine prints the hash of the code it is given: on its
     `change` line, and on review-elector's `candidate` line.
   - The engine gets the code as `@FILE`, in a temporary directory that is removed when the engine
     ends.
10. Start the engine with `--net /dev/fd/N` and write the description into that pipe
    ([SEC-4](properties.md#sec-4)). Every run gets `EVERNODE_VOTE_WRAPPED=1` (`voting.ENGINE_WRAPPED`): the
    engine's help, shown after evernode's, then leaves out the options of step 1.
11. The engine prints to the operator's terminal. Its exit code is evernode's.

`vote status` run as root adds the proposals joined on this host.

## Review an elector upgrade

Command: [`vote review-elector`](../vote/review-elector.md). Code: `voting.review_elector`,
`voting.console_node`; in the engine, `vote/src/elector_check/` and `vote/src/elector/`. The suite's rules are in
[elector_testing_rules.md](../../vote/elector_testing_rules.md).

**Requires**

- Docker, to compile the elector.
- With `-n`: root, and the node's container running.

**Logic**

1. The elector is `--elector-code`: `bundled`, the default, or a FunC folder of the same layout. A
   BOC is refused: nothing would tie it to a source. `--all`, and `-n` with `--endpoint`, are
   refused.
2. Describe where the chain is read. With `-n`, the node's console, run with `docker exec` in its
   container and its console configuration (`configuration.NODE_CONSOLE_CONFIG`); no endpoint and
   no key. Otherwise, the endpoint.
3. Compile the folder as in step 9 above, and start the engine with the code, `--node NAME` with
   `-n`, and `--source`, the name of what was compiled.
4. The engine prints one line per check, each `PASS` or `FAIL`:
   - candidate: what was compiled, and its code hash;
   - proposal: the `-1001` proposal simulated locally from that code with `propose`'s own
     `Change::plan`, and its hash compared with `--proposal`. On a mismatch, a second line says
     what the given hash is on chain: not registered, or registered with another code, data,
     parameter or condition;
   - baseline: the current elector's code hash, read with the config contract
     (`getaccountstate`). It is trusted as it is: no hash is pinned for it.
5. The engine runs the test suite: each case twice from the same state, made from genesis by
   messages and ticks on the current elector under the network's params. An `upgrade_code` message
   from param 0's address installs the current code, or the candidate, with the proposal's data;
   then the case's input runs. Each run's result, storage and messages are compared; gas only as a
   difference.
6. The engine runs the scenarios: each a script of several steps, twice from genesis, with the
   current code or the candidate installed where the script upgrades. In a `vote` or `lifecycle`
   scenario that is the first transaction, so each code builds its own states; in an `after upgrade`
   scenario it comes in the middle. The steps after the upgrade are compared one by one, as cases
   are. The scenarios' validator set has no validator with 2/3 of the weight.
7. After each case's transaction and every transaction of every scenario, on both codes, the engine
   checks the 5 safety rules: books, stakes, fines, authority and recovery. A case keeps no record
   of who voted, so the voters' weight and the fine's size are checked in the scenarios.
8. The engine prints three more lines:
   - instructions: the candidate's instructions as EverX's disassembler lists them, each run alone
     in ever-vm under the network's capabilities; how many of them the cases and scenarios ran, and
     the kinds the current elector does not run. `FAIL` when ever-vm does not know an instruction,
     listed or met in a case (exit code 6), or when part of the code cannot be read as instructions;
   - safety rules: `PASS` when the candidate kept every rule, `FAIL` with the rule, the case or the
     scenario and its step when it broke one. What the current elector broke is shown and fails
     nothing;
   - tests: `SAME` when no case or scenario changed, `CHANGED` when some did, `FAIL` when the suite
     cannot run. Then one row per method and one block per changed case, in words, a scenario's
     block step by step; red for a change in result or messages, yellow for storage alone, on a
     terminal without `NO_COLOR`.
9. The exit code is 1 when a line fails. `CHANGED` is not a failure: the reader judges each change.

## Propose and pay

Command: [`vote propose`](../vote/propose.md). Code: `voting.pay_and_propose`,
`voting.paid_propose`; in the engine, `propose` in `vote/src/campaign.rs`.

**Requires**

- One paying wallet: the Safe of the node named with `-n`, or `--pay-from FILE`. Both together are
  refused, and so is neither, unless `--dry-run`.
- For `-n`: a node whose Safe is in the masterchain (`voting.require_masterchain_safe`). The
  config contract takes payment from nowhere else, so a Safe in workchain 0 is refused.
- For `--pay-from FILE`: a wallet file in the format on the [propose page](../vote/propose.md).
  It and the key files it names must not be readable by other users.

**Logic**

1. With `--dry-run`, run the engine's dry run and stop. Nothing is paid and no lock is taken.
2. Describe the payer:
   - `--pay-from FILE` (`voting.wallet_payer`): read the file in place, never copied. A file
     that holds its key (`secret`, `keys` or `phrases`) goes into the description by its path,
     and the engine reads it. A file without one goes in as its content, with the seed phrase
     asked at a hidden prompt; a terminal is required. The phrase is never written.
   - `-n`: take the node lock. Put the Safe's address and every custodian's key file in the
     description. Pass the node's election lock to the engine as `--lock`.
3. The engine opens the wallet as the type the file names, and refuses a key that does not fit
   it ([vote/README.md](../../vote/README.md#the-net-file)).
4. The engine shows the change and its price and asks. `--yes` skips the question.
5. After the answer the engine takes the election lock
   ([LOCK-3](properties.md#lock-3)). If a run or a command holds it, nothing is paid.
6. The engine pays the price it showed, once, and follows the payment to the config's answer.

**Result**

The proposal is registered and the engine prints its hash. Voting for it is a separate step:
`vote join`.

**On failure**

The engine's own rules decide whether a payment may be sent again
([vote/README.md](../../vote/README.md#commands)). evernode keeps no record of a payment.

## The schedule

Commands: [`vote join`](../vote/join.md), [`vote leave`](../vote/leave.md),
[`vote history`](../vote/history.md), [`vote status`](../vote/status.md). Code:
`vote_schedule.py`.

A *joined* proposal is one this host votes for in every round until it is decided. The vote store
keeps each one ([state.md](state.md#vote-store)). Cron is only a clock: every minute it starts
`evernode vote tick`, which runs a *pass* for each open proposal that is due.

### Join

**Requires**

- Root and the proposal's hash.
- The keys that vote: `-n NAME`, `--all`, or, for a node evernode does not manage, `--keyring` or
  `--control`. A key ring may be a file on the host or `CONTAINER:/PATH` in a running container.
  A `--control` file is the node's `console.json`: the node signs through its control server, and
  its keys never leave it. Neither file may be readable by other users.
- `evernode` on root's `PATH`: cron starts it.

**Logic**

1. If the proposal is already joined for managed nodes on another network, refuse. One host
   keeps one schedule per proposal hash.
2. Take the endpoint: `--endpoint`, else the one the open proposal was joined with, else
   mainnet's public one, which is named. Refuse mainnet's for a managed node on another network.
3. Run a pass with the engine's `--dry-run`. It shows the proposal and sends nothing. A proposal
   that is not open is refused.
4. Ask.
5. Take the vote lock ([VOTE-3](properties.md#vote-3)).
6. Install the cron file. A join that cannot schedule its passes records nothing.
7. Add the proposal to the store as `open` and due now, with its nodes, key rings, control files
   (by absolute path) and endpoint. A proposal joined before keeps its votes and gets the new
   nodes, key rings, control files and endpoint.
8. Run one pass at once.
9. Remove the cron file if no proposal is open any more.

**Result**

The node's keys have voted in the current round, and cron votes in each later round.

### One pass

Code: `vote_schedule.tick`, `vote_schedule.run_due_pass`, `vote_schedule.run_pass`.

**Logic**

1. When a pass is due, `vote tick` first waits a random 0 to 30 s (`PASS_SPREAD_SECONDS`), without
   the lock: every host's cron starts at the same second, and external votes sent at once race for
   the config contract's seqno. A join's own pass does not wait.
2. `vote tick` takes the vote lock. If it is held, the tick ends without output.
3. For each open proposal whose next pass is due:
   1. Find every joined key ring again. A managed node's is read in place. One in a container is
      copied into a private temporary file in `voting/` for the pass. One that cannot be read is
      noted. If none can be read, the pass fails.
   2. Write the description: the stored endpoint, the key rings, the control files, and what
      earlier passes read about the proposal (`known`), which lets the engine recognise a stale
      endpoint and the proposal's end. The engine asks each control server for its keys; one it
      cannot reach is named in the pass and asked again at the next.
   3. Run `evernode-vote follow`. Its progress and its result line go to `voting/cron.log`.
      evernode adds a line of its own only for a key ring it could not read and for each
      `--keyring` file that holds no key of the round (`keyless`), with the engine's stamp,
      `[HH:MM:SSZ]` in UTC.
   4. Save each vote the moment the engine reports it counted
      ([VOTE-4](properties.md#vote-4)).
   5. Kill a pass that runs 600 s.
4. A pass that ended with a report:
   - the proposal is still open: store the progress and the time of the next pass, which the
     engine names. If a key ring could not be read, the next pass is at most 60 s away;
   - the proposal ended: store its state, `applied` or `not applied`, and remove its endpoint.
5. A pass that failed: keep the votes it reported, store the error, and leave the proposal due.
   The next minute tries again.
6. Remove the cron file when no proposal is open.

What a pass checks, when it votes and when it calls the next pass are the engine's rules:
[vote/README.md](../../vote/README.md#commands), `follow`.

### Leave, history, status

- `vote leave` takes the vote lock, marks the open proposal `left`, removes its endpoint, and
  removes the cron file if no proposal is open. Votes already sent stay on chain.
- `vote history` prints every proposal joined on this host, open and ended, with each vote sent.
- `vote status`, as root, adds the open joined proposals to the engine's report. It warns when
  the cron file is missing or no cron daemon runs. First, under the vote lock, it reads each open
  proposal with a dry-run pass through the endpoint stored with it (never the one `status` was
  given), with no key ring (`vote_schedule.check_open`). One the pass finds decided ends as at a
  pass: its state, its endpoint removed, the cron file removed when none is open. Any other gets
  the report's progress; `last_pass` and `next_pass_at` stay. A failed read changes nothing and
  is shown. While a pass holds the lock, nothing is read.

### The cron file

`/etc/cron.d/evernode_vote` for the default state directory. Another state directory gets
`evernode_vote_` and 8 hex digits of its path's hash, so two directories never replace each
other's file. The file exists only while a proposal is open. evernode refuses to replace or remove
a file that does not start with `# Managed by evernode`.

## Votes and elections on one server

- A pass signs with the node's validator keys, not with the Safe. It takes no node lock and no
  election lock, and a scheduled election run does not wait for it.
- Only `vote propose -n` uses the Safe. It holds the node lock while the engine
  works and the election lock while it pays ([LOCK-2](properties.md#lock-2)).
