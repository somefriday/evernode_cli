# evernode vote review-elector

Review an elector upgrade before voting: check that a proposal installs the bundled elector's code, name the
current elector, and show what the change does.

## Example

```bash
sudo evernode vote review-elector -n validator01 --proposal HASH
evernode vote review-elector --elector-code ./my-elector --proposal HASH
```

```
candidate    PASS     bundled elector compiles to code 2dfaa64c33cb…
proposal     PASS     proposal hash matches local proposal simulation with bundled elector
baseline     PASS     current elector read from validator01's node: code 3f9e354f7c39…
instructions PASS     ever-vm knows all 2,223 instructions of the bundled elector; the cases ran 2,174 of them, 128 kinds
safety rules PASS     5 rules held in 97 cases and at every step of 10 scenarios (current elector: 5 held)
tests        CHANGED  107 cases against the current elector: 96 the same, 11 changed

             METHOD           CASES  SAME  CHANGED  RESULT  STORAGE  MESSAGES  GAS
             any message          4     4        -       -        -         -  same
             transfer             5     5        -       -        -         -  same
             new_stake           17    17        -       -        -         -  same
             recover_stake        3     3        -       -        -         -  same
             upgrade_code         3     3        -       -        -         -  0..+225
             config's answer      6     6        -       -        -         -  same
             complaint           11     9        2       -        2         2  -6815..+6799
             vote                12     5        7       -        7         4  -1623..+14991
             external             1     1        -       -        -         -  same
             tick                16    16        -       -        -         -  -75..+200
             getters             24    24        -       -        -         -  same
             lifecycle            2     1        1       -        1         1  +700..+19895
             after upgrade        3     2        1       -        1         1  +100..+11944

             CHANGED CASES
             complaint: 1 nanotoken under its price
                 messages  current: accepts the complaint    new: refuses the complaint: not enough money
                 storage   past_elections differs
             complaint: 1 token over its price
                 messages  current: refuses the complaint: not enough money    new: accepts the complaint
                 storage   past_elections differs
             vote: three validators' votes pass 2/3, the target fined
                 step 7, validator 0 votes, 30% of the weight
                     storage   past_elections differs
                 step 8, validator 1 votes, 55% so far
                     storage   past_elections differs
                 step 9, validator 2 votes, 70% so far
                     messages  current: registers the vote    new: registers the vote and accepts the complaint
                     storage   credits, past_elections and grams differ
             vote: the same validator again
                 step 7, validator 0 votes, 30% of the weight
                     storage   past_elections differs
                 step 8, validator 0 votes again
                     messages  current: registers the vote    new: answers voted already
                     storage   past_elections differs
```

The example shows 4 of the 11 changed blocks. All 11 are TON's complaint fix (TON commit `040df63`), the only
difference between mainnet's elector and the bundled one: the complaint's price is checked the right way round,
and votes are saved, so that the votes of several validators add up to a fine.

## What it does

Compiles the elector, builds the proposal for its code locally as `vote propose` would, and compares that
proposal's hash with the one given. Then reads the elector the network runs now, from the node's own state or
through the endpoint, and runs the elector test suite, each case on the current elector and on the candidate:
97 cases over every message the elector takes, its tick and its getters, and 10 scenarios of several steps, such
as three validators' votes adding up, an election to its last recovered stake, and an upgrade in between. After
each case's transaction and every transaction of a scenario it checks 5 safety rules on both electors. Prints
one line per check, then a table of the cases by method and what each changed case does differently.

The table has one row per method. Each column after `CASES` counts that method's cases; `-` means none.

- `METHOD`: what the cases send to the elector or ask of it. An internal message by its operation (`new_stake`, `recover_stake`, `upgrade_code`, `complaint`, `vote`); `config's answer`, the config contract's reply to a new validator set; `transfer`, a plain transfer; `any message`, a bounced, short or unknown message; `external`, an external message; `tick`, the tick transaction the elector runs in every masterchain block; `getters`, its get-methods; `lifecycle`, the scenarios that follow an election to its last recovered stake; `after upgrade`, the scenarios where the candidate takes over a state the current elector built.
- `CASES`: how many cases the method has.
- `SAME`: cases where both electors give the same result, storage and messages.
- `CHANGED`: cases where the candidate differs in result, storage or messages.
- `RESULT`: cases whose transaction ends differently: accepted or not, success, exit code. For a get-method, the values it returns.
- `STORAGE`: cases where the elector's data after the transaction differs.
- `MESSAGES`: cases where the messages the elector sends differ: destination, value, bounce flags, operation or body.
- `GAS`: the candidate's gas minus the current elector's, from the lowest to the highest of the method's cases; `same` when equal in every case. Gas never makes a case changed.

Under `CHANGED CASES`, each changed case shows what differs: `current:` is what the elector the network runs
does, `new:` what the candidate does, and `storage` names the fields of the elector's data that differ. A
scenario shows this for each step that differs, by the step's number and what happens in it.

## Flags

| Flag             | Value            | Default          | Meaning                                                                      |
| ---------------- | ---------------- | ---------------- | ---------------------------------------------------------------------------- |
| `--proposal`     | HASH             | required         | The proposal's 64 hex digits.                                                |
| `--elector-code` | `bundled` or DIR | `bundled`        | The elector to compile: evernode's own, or a FunC folder of the same layout. |
| `--elector-data` | BOC              | empty cell       | Data for the elector's upgrade hook, when the proposal carries any.          |
| `-n`, `--name`   | NAME             |                  | Read the current elector from this managed node's own state.                 |
| `--endpoint`     | URL              | mainnet's public | GraphQL endpoint of the network, without `-n`.                               |

## Behaviour

- Sends nothing and signs nothing.
- Compiling needs Docker: the folder compiles in its tools image with evernode's FunC toolchain. A folder of the same layout holds `contracts/stdlib.fc`, which compiles first, and the elector's other sources, which follow by name. A BOC is refused: nothing would tie it to a source.
- No code hash is pinned, for the bundled elector or the current one: the current elector is the one the network runs, trusted as it is.
- `proposal` fails when the hashes differ. A second line then says what the given hash is: not registered, or registered with another code, data, parameter or condition.
- `baseline` says when the current elector already runs the same code.
- The cases start from states made from genesis by messages and ticks on the current elector, under the network's params, with the suite's own 40 validators. An `upgrade_code` message from the config contract installs the current code or the candidate, with the `--elector-data`; then the case's input runs. Only the code differs between the two runs. Both run on ever-node's own executor and VM, in memory.
- A case changes when its result, the elector's storage, or the messages it sends differ; the block names the storage fields that differ. Gas only shows as the candidate's difference and never changes a case.
- A scenario runs from genesis on each elector with the same script, so each elector builds the state it goes on from. An `after upgrade` scenario starts on the current elector and installs the candidate in the middle. The scenarios' own validator set has no validator with 2/3 of the weight: validators 0, 1 and 2 hold 30%, 25% and 15%.
- `instructions` lists the candidate's instructions with EverX's disassembler and runs each one alone in ever-vm, under the network's capabilities. It says how many of them the cases ran, and names the instruction kinds the current elector does not run. It fails when ever-vm does not know an instruction, naming it and its place, or when part of the code cannot be read as instructions.
- `safety rules` fails when the candidate breaks one of 5 rules in a case or a scenario, and names the rule, the case, or the scenario and its step. The current elector breaking a rule is shown and does not fail the line. The rules:
  - `books`: the elector's balance covers what it owes;
  - `stakes`: once everyone has recovered, each validator has its stake back, less its fines and fees;
  - `fines`: a frozen stake falls only when 2/3 of the set's weight voted for it, once, by no more than the complaint's fine;
  - `authority`: only the config contract changes the code;
  - `recovery`: a recover request is paid the whole credit, once.
- `tests` is `SAME` when no case changed and `CHANGED` when some did. It fails when the suite cannot run, for example when the current elector does not hold elections from the genesis state, or when param 16's minimum number of validators is outside 2 to 40, the suite's own validators.
- The rules find what the cases and scenarios run into, and prove nothing beyond it. The scenarios, the rules and their limits are listed in `vote/elector_testing_rules.md`.
- On a terminal, rows and cases that change a result or a message are red, and those that change storage alone are yellow. `NO_COLOR` turns colour off; the words say the same.
- With `-n` it needs root and the node's running container: it reads through the node's console, so no key and no endpoint are used. `-n` with `--endpoint` and `--all` are refused.
- Exit code 1 when a line fails. `CHANGED` is not a failure: whether a change is wanted is the reader's judgement.
- `check-elector`, the command's earlier name, still runs it.

## See also

- [vote propose](propose.md)
- [vote join](join.md)
