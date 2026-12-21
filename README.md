# Tracegate

Map a process, run items through its gates, keep the trace.

Tracegate draws a process as a diagram (BPMN 2.0, value stream mapping, or both in one diagram), then takes any number of items through it. The engine runs what can run by itself: workers execute the commands of automated actions, conditions decide gates, timers fire, messages arrive, sub-processes and called processes run their own steps. It stops wherever a person is needed, at a manual action or a manual gate. Everything that happens is recorded: which state each item is in, which path it took, how often it went back for rework, what each command printed, and which notes and documents were attached along the way.

The first use case is following codebases being ported from one language to another (`examples/codebase-port.yaml`), but nothing in the product is specific to that.

- **Backend**: Rust (`backend/`), a Cargo workspace. The desktop (`backend/desktop/`) is the only thing that runs processes: it owns one workspace on this machine, runs its commands with its own workers, and serves the web UI, the REST API and MCP on a loopback address, for as long as it runs. It runs in the app, `tracegate-app` (`backend/app/`: a window of its own and a tray icon), or in the `tracegate` program (a terminal and the browser); both are the same desktop on the same workspace, one at a time. The runtime itself is the library at `backend/` (`tracegate`); `backend/types/` holds the types the parts share, and `backend/share/` the optional sharing service (`tracegate-share`), which never runs a process. A workspace is one SQLite file plus a folder of attached files.
- **Frontend**: TypeScript and React (`frontend/`). It holds no data of its own; everything goes through the REST API.

## Quick start

Needs Rust 1.94.1 or later (the runtime alone builds with 1.89; the desktop's chats need 1.94.1) and Node.js 22 or later.

```bash
# build the UI, then start Tracegate with it and the example templates
cd frontend && npm install && npm run build && cd ..
cd backend && cargo run --release -- --ui ../frontend/dist --seed
```

It opens Tracegate in the browser, signed in (see *Access*). Its workspace is in your application data: `~/.local/share/tracegate/workspace` on Linux, `~/Library/Application Support/Tracegate/workspace` on macOS, `%LOCALAPPDATA%\Tracegate\workspace` on Windows (`--data-dir` names another). Everything you create belongs to a **project**; the workspace starts with one, *First project*, and the selector at the top switches between them.

- **Step by step:** under **Templates**, open *Guided port (example)*, choose **Create process from template**, and press **Run**. The run opens on its diagram, with the step that is to do now in the panel beside it: what to do, what to hand in, tick or answer, and its buttons; a gate shows what was handed in before and asks for what its decision rests on. Clicking a step of the diagram shows that step in the panel. In the editor, clicking a step opens the same things to fill in (see *Runs: play, pause and stop* and *Asking of the person at a step*). **Details** opens the run's other page, with everything else.
- **A hand-in checked by a script:** *Checked report (example)* asks for a report and has a command check it: hand in a file without a *Results* section and press **Check**, and the step comes back saying what is missing; hand in a complete one and a person is asked to read it and confirm (see *Checked by a command*). In the editor, the step is **Performed by** *A person hands in, a command checks it*, with the files it asks for right under that choice.
- **Tracking by hand:** under **Templates**, open *Codebase port*, choose **Create process from template**, start a run on the **Runs** tab and open it. Every step waits for you.
- **Execution:** do the same with *Automated checks (example)*. The item runs by itself: a command fails once, the gate sends it back, a timer waits, the second run passes, and it stops at the manual action *Sign-off* for you. The commands of that example only print and write small files.
- **More BPMN:** *Module checks (example)* adds a script task, an action that runs once per module, a sub-process, and a manual action with two boundary events: a reminder after 10 seconds and a message that withdraws the item.
- **The rest of BPMN:** *Change review (example)* has a script run by a worker, a decision table, an ad-hoc sub-process, a complex gate (two of three reviews), a transaction that is cancelled and undone when the item has the variable `breaks = true`, and two event sub-processes. Name the item something with "solver" in it to take the deep lane.
- **Results with evidence:** *Evidence check (example)* has a command with a result contract: it must report one of the outcomes `proven`, `partial`, `blocked` or `unproven` with the exit code that means it and a report as evidence, and a gate routes on the outcome. Register an item with `scenario` set to one of them. *Investigation and recheck (example)* adds a protected investigation that returns repair evidence and an independent recheck that sends the item back when it is `unproven` (variables `finding` and `recheck`). *External batch (example)* waits for a batch run outside Tracegate: no worker is held; play the responder with the calls under *External actions*. These outcome names are the examples' own; Tracegate gives none of them a meaning.
- **Decisions and FEEL:** *Dinner booking (example)* takes its decisions from a DMN file (`examples/dinner.dmn`, imported by `--seed`; see the **Decisions** page), works out the price and the tables in FEEL, waits for a deposit or two days at an event with two definitions, and reserves one table per run. Register an item with `season` ("Winter"), `guestCount` (10) and `guestsWithChildren` (true); the message `booking-cancelled` with the item's name as key, or **Start** next to *Cancelled* on the item's page, releases each table again.

**The app**, `tracegate-app`, is the desktop in a window of its own, with an icon in the tray (Linux), the menu bar (macOS) or the notification area (Windows). It is the one that runs processes, edits and creates: the workspace, the workers that run the commands of executable actions (on this machine, as you), the API and MCP are there for as long as the app runs. Closing its window keeps it running in the tray. The tray menu has *Open Tracegate* (the window; a click on the icon too, on Windows and on desktops that tell the two apart), a status line (its address, how many commands run), *Open in the browser* (signed in), *Start at login* (a switch: this user's autostart entry on Linux, a LaunchAgent on macOS, the `Run` key of this user on Windows; started so, it is in the tray only, `--hidden`), and *Quit Tracegate…*, which asks first and says what quitting stops: the commands that run (they are run again at the next start), and MCP for the agents that use it. Started again while it runs, it shows the window of the one that runs; so does `tracegate`, started while the app runs. The window keeps the pages of the desktop: a link to another site opens in the browser, and so does a page of the desktop that a page wants in a new window (signed in there with a new one-time link). Downloads go to the Downloads folder, under a new name when one is taken. Passkeys and security keys are not in the window: where a key must be touched, the page opens itself in the browser and says to do it there. It takes the `tracegate` program's options (`--data-dir`, `--workers`, `--remote`, …) and `--hidden`. Its log is `tracegate-app.log` in Tracegate's folder (beside the workspace), as well as on stderr. Quitting, logging out or ending it (SIGTERM) stops the desktop first, as `tracegate` does: what a command was running is handed back. Ended so while one of its dialogs is open (Quit's question), it does not wait for an answer: once the desktop has stopped, it ends within 10 seconds. *Others see processes without running anything* through the publication service (`tracegate-share`, see *Sharing*): it shows the revisions of the projects published to it, their states and artifacts, and runs nothing.

**On a Linux desktop**, `./install.sh` installs it for you alone: the app and the `tracegate` program with `cargo install`, the UI under `~/.local/share/tracegate`, and a launcher *Tracegate* in the applications menu, which starts the app on the workspace `~/.local/share/tracegate/workspace`. It needs WebKitGTK 4.1's development files (`sudo apt install libwebkit2gtk-4.1-dev` on Debian and Ubuntu); without them it says so and changes nothing. It runs the commands of executable actions with two workers (`./install.sh --workers N` for another number). `./install.sh --autostart` also starts it at login, in the tray (the same as the menu's *Start at login*); `./install.sh --uninstall` removes everything but the data. Run again, it installs the current version over the old one (also over a version before 0.3, whose cargo package was named `tracegate`; a login entry from before is rewritten for the new version); when a Tracegate from the earlier installation is still running (the app or `tracegate`), it says so and asks whether to stop it first (`--stop` stops it without asking), and installs nothing when the answer is no. The tray icon needs a desktop that shows such icons: KDE does, and so does GNOME with the AppIndicator extension, which Ubuntu ships switched on. Without one the app runs all the same and says so in its log; the icon appears as soon as the desktop is ready to show it; until then, closing the window asks whether to quit, as *Quit Tracegate…* does (there would be no icon to bring it back from). The same holds on macOS and Windows if the icon cannot be shown.

**On macOS**, the release archive holds `Tracegate.app`, the app: open it (the first time: right-click it and choose *Open*, as it is not signed, or allow it under *System Settings › Privacy & Security*). Its icon is in the menu bar; it is in the Dock only while its window shows. Cmd+Q asks before quitting, as *Quit Tracegate…* does, and Cmd+W closes (hides) the window. `tracegate` beside it is a link to the `tracegate` program inside, for the terminal (`--seed` adds the examples, as elsewhere). **On Windows**, the archive holds `tracegate-app.exe`, the app (its icon is in the notification area: under the arrow of the taskbar, the first time), and `tracegate.exe`; both carry the icon (Explorer, the taskbar, a shortcut to it).

The icons are one drawing, the favicon's (`frontend/public/favicon.svg`), drawn at every size by `backend/desktop/src/icon.rs`: the tray and menu-bar icons and the window's at run time, and `packaging/icons/tracegate.ico` (Windows, put in the programs by `backend/desktop/build.rs` and `backend/app/build.rs`) and `tracegate.icns` (Tracegate.app), which a test keeps the same as the drawing (`TRACEGATE_WRITE_ICONS=1 cargo test -p tracegate-desktop icon` makes them again).

For frontend development, run `tracegate --no-open` and start `npm run dev` in `frontend/`. The dev server on port 5173 forwards `/api` to the backend (`TRACEGATE_API` changes the target); sign it in with the access token of the run (in `owner.json`, see *Access*).

| Command | What it does |
| --- | --- |
| `tracegate` | The desktop: owns the workspace, runs its commands with `--workers N` workers (default 2) for every pool, or only the pools named with `--pool`, serves the REST API under `/api`, MCP at `/mcp` and the UI at `/` (`--ui DIR`, default `ui` beside the program, or in `Tracegate.app`'s `Resources`), and opens the UI in the browser (not with `--no-open`). Started while it already runs the workspace, it only opens the UI of the one that runs; while the app runs it, the app shows its window. The tray icon is the app's (`--tray` is no longer used: it is taken and ignored, with a warning). |
| `tracegate-app` | The app: the same desktop, in a window of its own, with a tray icon (see *The app* above). `--hidden` starts it in the tray only |
| `tracegate mcp` | MCP on stdin/stdout, for clients that start their server themselves: it attaches to the desktop that runs the workspace, and refuses when none does |
| `tracegate seed` | Adds the example templates when they are missing (while the desktop is stopped) |
| `tracegate openapi` | Prints the OpenAPI 3.1 description of the REST API |
| `tracegate verify <file>` | Checks a run's proof (exported with *Export proof* on its page), a copy of a workspace's `tracegate.db`, or a workspace folder, without a running Tracegate: says where something was changed, removed, moved or added, and exits with 1 then. `--heads heads.json` (downloaded from the viewer) also checks it against the journal heads the publication service kept |

`--data-dir` (or `TRACEGATE_DATA_DIR`) names the workspace. `--addr` (or `TRACEGATE_ADDR`) defaults to `127.0.0.1:8787`, and must be a loopback address; when the port is taken, another free one is used.

## Vocabulary

| Term | Meaning |
| --- | --- |
| Process | A mapped workflow: nodes joined by edges. |
| Template | A process definition kept as a starting point. It holds no items. |
| Item | The thing taken through a process, for example one codebase. A process can hold many items. |
| Action | A node where work happens: a BPMN task, a VSM process step. |
| Gate | A node where a decision is taken: a BPMN gateway. Its outgoing edges are its outcomes, and an outcome may lead back to an earlier state (rework). |
| State | One stay of an item in one node. It is *pending* (waiting for a manual start), *active* or *closed*. |
| Performer | Who does the work of a state: a **person** (a manual action or a manual gate), a **worker** (an action with a command), a **timer**, an **event** (a message, a signal or a condition the state waits for), another **process** (a call activity), the **steps** inside it (a sub-process), or the **engine** (pass-through states, script tasks, and gates decided by conditions). |
| Inside | A sub-process, or an action that runs several times, is open while states inside it are. It is not itself "where the item is"; the states inside are. |
| Job | One execution of an action's command for one item, queued for a pool of workers. |
| Worker | A program that takes jobs and runs them. A *pool* is a name that says which workers may take a job. |
| Variables | What the process knows about an item: inputs given when it was registered, results of commands, values people set. Conditions read them. |
| Trigger | When a state *starts*. *Automatic*: as soon as the previous one closes. *Manual*: it waits until someone starts it. This is separate from who performs it: a command can wait for a manual start too. |

## How the engine works

The engine moves items and records every move in an append-only log. It never runs a command itself: it queues a job, and a worker runs it.

- Registering an item places it on the start of its process: the start events, or when there are none, the nodes without incoming flow.
- When a state starts, its performer gets the work:
  - **An action with a command** gets a job. When the job succeeds, the state closes and the item moves on.
  - **A timer event** closes when its duration has passed.
  - **A gate whose outgoing flows have conditions** is decided on the spot.
  - **A sub-process** starts its inner steps and completes when none of them is open any more. **A call activity** sends a child item through another process and waits for it.
  - **A message or signal event** waits to be told; **an event-based gate** waits for the first of the events after it.
  - **Start and end events, parallel gates and gates that only merge paths** pass through. Events that throw (a message, a signal, an error, a compensation) do so on the way.
  - **Everything else waits for a person**: a manual action, a gate without conditions, a message or signal event. It is closed with `state_close` from the UI, the API or MCP. The engine waits for as long as it takes.
- A node set to start **manually** is reached as *pending* and must be started first, whoever performs it.
- While an action is open, the **boundary events** on it listen. When one fires, the item leaves along its flow, instead of the action (interrupting: the action stops, with its command, its inner steps and the items it called) or in addition to it.
- A parallel gate with several outgoing flows opens all of them. With several incoming flows it waits until each one has arrived. An inclusive gate that joins paths waits for those that can still arrive, and no longer.
- An item is completed when no state is open any more.

The current state, the traversed path and the rework count are derived from the log, so they cannot drift apart. A rework loop is one trip along an edge that leads back to an earlier state.

A process can be edited while items are in it. Only removing a state that an item currently occupies is refused.

## Executing a process

### Commands

Give an action a `run` block and it becomes executable:

```yaml
- id: cargo_checks
  kind: bpmn:task
  name: Cargo checks
  run:
    command: cargo clippy --all-targets -- -D warnings && cargo test
    dir: ${port_dir}          # an item variable; default: an empty scratch directory
    pool: local               # which workers may run it; default: default
    timeout: 30m              # default 1h
    retries: 1                # further attempts after a failure; default 0
    allow_failure: true       # a non-zero exit code is a result, see below
    env: { RUSTFLAGS: "-D warnings", BASELINE: "${source_dir}" }
```

The command runs under `sh -c` on the worker. It sees:

| In the command | Meaning |
| --- | --- |
| `$TG_ITEM_NAME`, `$TG_ITEM_ID`, `$TG_ITEM_REF` | The item and its external reference |
| `$TG_VAR_<NAME>` | Every text, number or boolean variable of the item, e.g. `$TG_VAR_PORT_DIR` |
| `$TG_VARIABLES` | A JSON file with all variables |
| `$TG_OUTPUT` | Write a JSON object to this file to report results |
| `$TG_ARTIFACTS` | Files written to this directory are attached to the state as documents |
| `$TG_GIVEN_<NAME>`, `$TG_GIVEN`, `$TG_ALL_GIVEN` | The artifacts the step `uses`, as files: the file of each name, the directory they are in (`<name>/<file>`), and a JSON list of them all (see *Asking of the person at a step*) |
| `$TG_RUN`, `$TG_ATTEMPT` | How often the action has run for this item, and the attempt within this run |

Afterwards the item has a variable named after the node:

```json
{ "cargo_checks": { "ok": true, "exit_code": 0, "duration_seconds": 41.2, "run": 2, "worker": "laptop" } }
```

plus whatever the command wrote to `$TG_OUTPUT`. What the command printed is attached to the state as a document (`cargo_checks run 2 attempt 1.log`), with the command line, the worker and the exit code. Output beyond the last megabyte is dropped.

`${name}` in `dir` and `env` is filled in from the item's variables when the job is queued (`${item.name}`, `${item.id}` and `${item.ref}` are there too). The command itself is not rewritten; it reads variables through the environment. The **Items** tab asks for the variables a process uses this way.

Every job also has an `operation_id` (`$TG_OPERATION_ID`), the same for all its attempts and retries, and each attempt an `attempt_id` (`$TG_ATTEMPT_ID`). A command that changes something outside Tracegate can send the operation id along, so that the system it changes recognises a repeat.

### Results with a contract

Without more, a command's result is its exit code and whatever it wrote to `$TG_OUTPUT`. A result contract makes the result something the engine checks before the item moves on:

```yaml
run:
  command: ./check.sh
  result:
    version: 1
    outcomes:                                  # names of your own: lower case, digits, _
      proven:   { exit_codes: [0], evidence: [report] }
      partial:  { exit_codes: [3], evidence: [report] }
      blocked:  { exit_codes: [4] }
```

The command then writes a result envelope to `$TG_OUTPUT`:

```json
{ "tracegate_result": 1, "operation_id": "<$TG_OPERATION_ID>", "attempt_id": "<$TG_ATTEMPT_ID>",
  "definition_digest": "<$TG_DEFINITION_DIGEST, for a pinned item>",
  "outcome": "partial", "data": { "cases": 12 },
  "evidence": [ { "role": "report", "artifact": "report.md" },
                { "role": "trace", "locator": "s3://bucket/run/7.tar", "sha256": "<64 hex>" } ] }
```

The item moves on only when all of this holds; otherwise the attempt fails with the reason, and `allow_failure` does not change that:

- the envelope is version 1 with no other fields, names this job's operation (and attempt, when it gives one) and, for a pinned item, its definitions;
- the outcome is declared, and the exit code is one of the codes that mean it (an exit code the contract does not name is a failure);
- `data` is an object, and there is evidence of each role the outcome needs;
- evidence that names an `artifact` (a file the command put in `$TG_ARTIFACTS`) or a `document_id` must be a file uploaded for this very attempt: the worker streams it into the store with the job's token, its SHA-256 computed on the way, and before the result is checked Tracegate reads the stored content again, whole, and compares its SHA-256 with the one stated. A file of an earlier attempt, of another item or a link is refused, and so is an upload that failed;
- a `locator` (`scheme://…`) must come with a SHA-256. That is a **citation**: a claim about bytes Tracegate has not seen. A `file://` locator under a folder approved with `--evidence-root` is read when the result arrives, hashed and kept: it is **verified**. One outside those folders, or whose content no longer has the SHA-256 cited, fails the attempt with the reason. Other locators are never fetched and stay citations, even when Tracegate happens to hold bytes with that digest;
- the evidence each role of the outcome requires must be verified: a citation alone does not meet it, though it may be given beside verified evidence (each entry of `<node id>.evidence` says `verified: bytes` or `citation`). Whether the evidence proves what the outcome claims is for whoever reads it to judge.

The item then has `<node id>.outcome`, `.data` and `.evidence` for the conditions that follow, besides `ok`, `exit_code`, `operation_id` and the rest. The job keeps per attempt what was reported, as received, with the reason it was refused (`job_get` lists `attempts`). The worker and the exit code are the server's own record, never taken from the envelope. A worker that sends the same report again (an answer it lost) gets the same answer; a different report for the same attempt is refused. A person closing the state by hand cannot write the result variable of such an action: only a result that meets the contract, or a reconciliation, can.

### Protected commands

`protected: true` (which needs a result contract) marks a command that has an effect outside Tracegate: a deployment, a payment, a ticket. Once it may have started, it is never run again by itself:

- its variables are frozen when the job is queued (`inputs`, with their SHA-256 in `fingerprint`); every attempt, and a retry a person authorizes, runs on exactly these;
- a failure known to have happened before the command was launched (`job_fail` with `launched: false`, which the worker sends when it could not start it) is retried as usual;
- anything else that leaves the outcome open — the worker's lease runs out, the worker reports a timeout or a stop, a result that breaks the contract, cancellation or an interrupting boundary event while it runs — fails the job with `recovery: unresolved` and the reason. No worker gets it again, a restart does not change that, and `job_retry` and closing the state by hand are refused;
- a report that arrives after that is kept with its attempt (`accepted: false, recorded: true`) and moves nothing.

A person settles it with `job_reconcile` (or on the item's page), giving their name, a reason, the job's `operation_id` and evidence of what they found:

| Action | Needs | Effect |
| --- | --- | --- |
| `confirm` | a result envelope of what the command did, and evidence | The result is checked against the contract and recorded; the item moves on (or, when the state was interrupted meanwhile, the result is only recorded). |
| `retry` | `prior_finished: true` and evidence that the earlier run ended or is fenced off | The command runs once more, with the frozen inputs and the same operation id. If that run is in doubt too, it is reconciled again. |
| `block` | a reason | It stays as it is, on record. `confirm` and `retry` remain possible. |

Each decision is kept (`job_get` lists `recoveries` and the `recovery_actions` allowed now). Tracegate does not promise that an effect happens exactly once: it promises never to repeat it by itself, and gives the outside system a stable operation id to recognise a repeat by. Only that system's cooperation makes a repeat harmless.

The token of a job is not proof of who someone is, and `actor` is what the caller says (see *Access*).

### Pinning items to their definitions

By default an item follows its process as it is edited: a renamed state, a changed command, a new version of a called process or of a DMN file applies to it from then on. With **Pin new items** on the process (`pin_items: true` on `process_update`), or `pin: true` on `item_create`, an item runs on a snapshot taken when it is created: its diagram, every process it may call (through call activities, followed to their own calls) and every DMN file it uses, with the files those import. The snapshot is stored once per distinct content, under the SHA-256 of a manifest that lists the SHA-256 of each definition; the item's children run on the same snapshot.

Pinning fails, and the item is not created, when a definition cannot be pinned: a call or a decision named by an expression (`=…`, `${…}`), a called process that does not exist or whose name is ambiguous, a missing decision or a missing import. Before each use, the manifest and each definition are checked against their SHA-256; when one is missing or altered, the item stops with an error that says which, rather than running on something else. Restore the database from a backup then.

Editing goes on as before: the process changes for new items and unpinned ones. Renaming a state does not rename it in the history of pinned items; a state where only pinned items stand can be removed; a process that open pinned items call cannot be deleted. The item's page shows its own diagram, its digest, and which definitions were edited since. What is pinned are definitions; the item's variables, the commands' programs and anything outside are not.

### Mandatory actions and strict processes

A process with at least one mandatory action is *strict*. An action is made mandatory with `data.mandatory`, and a step that needs proof from mandatory actions names them in `data.requires`:

```yaml
- id: check_a
  kind: bpmn:task
  run: { command: ./check a, allow_failure: true, result: { version: 1, outcomes: { pass: { exit_codes: [0] }, fail: { exit_codes: [1] } } } }
  data:
    mandatory: { accept: [pass], inputs: [baseline_a] }   # what counts as success; the variables it is worked out from
- id: release
  kind: bpmn:task
  data: { requires: [check_a, verify_a, check_b] }
```

A declaration that would not be enforced is refused when the process is saved or imported: a mandatory action must run a command or be an external action, with a result contract, and run once per state (no multi-instance or loop); `accept` names outcomes of its contract; `requires` names mandatory actions of the same process, without cycles, and not on a join (put it on the step the join enters); and every path ends at an end event, where the proof is looked at (a step with no way out is refused, unless it rightly has none: a step of an ad-hoc sub-process, a link that jumps, a compensation handler). An item with nothing left open that still owes proof does not complete: it stays in progress and says why until a revalidation proves what is missing. Items of a strict process always run on pinned definitions, and a process with open unpinned items cannot be made strict under them.

- **Receipts.** Each result of a mandatory action (or of a step that requires one) is kept as a receipt with a manifest: the version of each declared input, the receipts it rested on (`requires`, and for a called item what its call rests on), the digest of the pinned definitions (which include the commands), the digest of the result and of each piece of evidence it cites. Its fingerprint is worked out from content only — the digest of each input's value, the fingerprints of the receipts it rested on, the definitions' digest — so the same inputs give the same fingerprint in any item. What a command's program does is not pinned (see *Pinning*), so it is not in the fingerprint. Receipts are never deleted or rewritten; one only moves on once, from `current` to `superseded` (a later run) or `stale`. An item or process with receipts is archived instead of deleted.
- **Staleness.** When an item variable that a mandatory action declares as an input changes value, it gets a new version, and every current receipt worked out from an earlier one becomes stale, then every receipt that rested on a stale one, in this item and in the items it called. Nothing is re-run by itself.
- **Eligibility, checked in the transaction that would move the item.** A step that `requires` actions is entered (or, if already open, started or closed by a person) only when each has a current receipt with an accepted outcome from its latest run; otherwise it waits, *blocked*, with the reasons, and starts by itself once they are met. Work not yet handed out when what it rests on goes stale is not handed out: its queued command is cancelled, or its pending external request withdrawn, and its state is held. A result worked out from inputs that changed while it ran is kept, stale, and its state holds the item. An end event is reached only when each mandatory action the item went through ended with a current result of its own (an outcome its contract routes elsewhere is a result too) — not closed by hand, nor interrupted by an event, a sub-process closed around it or a person — and each strict process it called completed by its own end with nothing stale; a terminate end also waits for the mandatory actions still open.
- **No substitutes.** Closing a mandatory action by hand leaves no receipt (and a contract-bound result cannot be typed in). Picking the way out of a gate by hand, editing variables, a retry, a reconciliation or a call returning all go through the same checks.
- **Revalidation** (`item_revalidate` with the action's `node_id` and a `reason`, or **Run again** on the item's page) runs the action again on the current inputs: the held state itself when its result was held back, otherwise a run of its own beside the flow, which takes no way out (closed by a person, it ends there and proves nothing; a failure is a person's to look at, not a boundary event's). It is refused while the action still runs, and until what it requires is proven: revalidate in order. The earlier receipts stay. When the new result is accepted, the states it held back move on; anything else that rests on it is revalidated explicitly in its turn.

`item_gates` (and `gates` on `item_get`) gives the state of each obligation — `accepted`, `rejected`, `stale`, `blocked`, `running`, `waiting`, `cancelled`, `closed_without_result`, `not_reached`, `bypassed` — the states held now with why, every receipt with its manifest, and every bypass asked for the run.

### Progress checks for loops

Without one, an action that runs again and again for an item with nobody stepping in stops after 5 runs in a row (`max_runs`). An action a flow brings back — an issue loop, a repeated call of a sub-process, an external action — can declare a progress check instead (`data.progress`, or **Progress check** in the editor, which explains each value):

```yaml
data:
  progress:
    scope: "${campaign}"          # one history per campaign, whichever item measures it (default: the item)
    measure: fix.remaining        # a number, or a list or set of units (its size)
    direction: decrease           # or increase: accepted units add up
    state: [fix.remaining, fix.current]   # only these are compared
    allowance: 2                  # runs in a row without progress let through
    ceiling: 5000                 # the most runs the scope may ever take, progress or not
    inputs: [reference]           # changed from outside the loop: a new epoch
    unresolved: fix.unresolved    # count or list; default for decrease: the measure
    eligible: fix.eligible        # count or list of what can be worked on now
```

- **What counts.** Every run the check lets through counts toward the ceiling. Each run of the action that completes by itself (a command, an external action, a called item, an embedded sub-process) is one measurement of its scope, once: a retried or handed-back delivery is the same run, and a revalidation is none. A run that ends without a measurement (it failed and a boundary event sent it round again, was interrupted, or was closed by hand) counts as a run without progress. Progress is the measure going past the best of the epoch the declared way (a set must gain a unit it never had); a changed state with a flat measure is not progress. Only the declared state is fingerprinted: timestamps, attempt ids and logs left out of it are not change. A loop's other steps (a gate whose conditions a worker evaluates, the steps of a called or embedded sub-process) are counted per round of the loop, so the ordinary limit still holds within a round, not across a thousand of them.
- **Pauses.** The run whose measurement stops the loop is held where it is (its work done, not moving on), so nothing after the loop runs on it; the next run of a paused loop is not started. The loop pauses, saying why, on a state unchanged past the allowance (`repeated`), a measure that does not improve past it (`no_progress`), a state it was already in (`oscillation`), a missing measure or runs ending without one (`missing_measure`), its ceiling (`exhausted`), and when no unit can be worked on while some remain unresolved (`no_eligible_work`). A pause is lifted only by a correction a person records with a reason (`progress_resume`, or **Resume after correction** on the item's page; past the ceiling it must give a higher one), or by a change of the declared inputs from outside the loop, which starts a new epoch. Checking again, retrying, or closing the step by hand to go round once more does not lift it. Only a change from outside counts — set on the item (`item_update`) or brought by a newer item: a step of the loop that writes an input keeps the epoch, and the ceiling counts every epoch. The held run cannot be closed by hand: only a correction lets it go on. After a correction, runs without progress are counted anew; the measure is still judged against the best of its epoch.
- **Ending.** An end event is not reached, nor started or closed by hand (and an item with nothing left open does not complete), while the last measurement still counts unresolved units: what was accepted on the way is kept, and the item says what remains. Mandatory checks of a strict process apply as well.
- **Kept.** Measurements (`item_progress`, and the item page's **Progress checks**) are kept per scope and epoch, never changed nor deleted, and belong to no item: a restart, a deleted item, a new item in the same scope or a new epoch does not wipe out what was found before.

### Bypassing a mandatory step

Sometimes a run must go on without the proof a step owes: the checker is down and the check was done by hand, a unit can never be resolved. A **bypass** lets the run past that one step, on the record, and never makes it accepted.

- **Off unless allowed.** Whether a step may be bypassed is a setting on the step, on its process, or on its project (the **Bypass** page; `bypass_rule`, `bypass_configure`): the nearest one set wins, and with none set it is not allowed. A project can also *forbid* it, whatever its processes and steps say. The settings are a person's: an agent can neither change them nor turn bypass on by editing a process, because they live beside the process, not in its definition. They apply to every run as they are now, pinned or not; a step that exists only in a run's pinned definitions cannot have a setting of its own, and settings do not travel with a copied, exported or transferred process.
- **Three steps.** (1) **Bypass…** on the item's page (`bypass_request`): the step must hold the run back now, and a reason is required (at most 2,000 characters; it is published with the run). An agent may ask, over MCP or the chat. (2) A person **confirms** by typing the step's name exactly, as when deleting a repository (`bypass_confirm`). (3) It is **approved** (`bypass_approve`): by the person who confirmed it, in a step of its own (the default, *same person*), or, when the project says *another person*, by someone else who holds the owner or approver role among the **people** named on the Bypass page (`bypass_people`). A desktop that names no one else says it cannot be approved before a reason is written. Until it is approved, refused or withdrawn (`bypass_refuse`, `bypass_withdraw`), the request is pending and the run waits where it is. Confirming, approving, refusing, withdrawing and the settings are refused to agents by the runtime itself, not only left out of their tools: over MCP (HTTP or stdio, where `tracegate mcp` marks its calls as an agent's) and in the chat.
- **What it covers.** Every kind of mandatory stop: an action whose result is missing, refused, stale, closed by hand or held back because its inputs changed while it ran; a step that `requires` it; an end event or a run's completion held for a step's proof or a called run's; a loop paused by its progress check, and an end held because units are left unresolved (`bypass_options` lists what holds a run back now, and whether each may be bypassed and why). A step that holds a run back both ways (its proof and its loop's check) is bypassed for one at a time (`kind`). A step still under way holds nothing back yet, so it cannot be bypassed: a command that keeps failing, a request outside never answered. Close it by hand first (which proves nothing); what that leaves unproven can then be bypassed. The same goes for a call: closed by hand, the run it called proves nothing, and the call step is bypassed in the run that made it.
- **What it waives, and for how long.** A bypass names what the step stood on when it was asked for: its latest run and result, or the latest mark of its loop. Approval checks that the step still holds the run back for that same thing. It then holds only while that stays so: a step that runs again, a result that goes stale or a loop that goes round needs a bypass of its own, and a result worked out after the step was let past names the bypass in its manifest (`bypassed`), so it goes stale when the bypass no longer holds.
- **Stopped by a change of setting.** A request is confirmed and approved only while its step may still be bypassed: a project that forbids it, or a step whose setting is taken away, stops the requests pending; they can still be refused or withdrawn. A bypass already approved keeps holding: a setting decides what may be asked for from then on, it does not undo a decision.
- **Never accepted.** The step's state is `bypassed` (`item_gates`, the item's **Mandatory checks**, a ⤼ mark on the diagram, the viewer). Reports count it apart: in the coverage denominator, never in the numerator, and a finished run let past a step is **bypassed**, not accepted; so is a run whose called run was (`obligations.bypassed_inside`). Each request, decision and setting is journaled. A run's proof lists its requests and decisions, with the touches of people's keys they were made with, and `verify` finds one changed or left out; the settings are in the project's journal, not in the proof of each run. A run with a bypass, even a refused one, is archived instead of deleted.
- **Who is who.** A name is what each caller says it is (`actor`), as everywhere in Tracegate: the roles say who may approve, they do not authenticate anyone. Confirming, approving and the settings are refused to agents over MCP and in the chat. An agent that can also run commands on this machine as the same user can read `owner.json` and call the REST API as a person, unless touches of people's keys are asked for (see *People's keys*): then each of these steps needs a person's key, the person whose key signed is the one who acted, and the run's proof carries the signatures.

### Resource locks and capacity

A command (`run`) or an external action (`data.external`) can declare what it needs while it runs; one scheduler hands out the work of every project, campaign, called item, local worker and external responder of the workspace with it:

```yaml
run:
  command: ./migrate.sh
  resources:
    - { key: "path:${repo}", mode: write }     # exclusive (the default)
    - { key: "baseline:${baseline}", mode: read }   # shared with other readers
  capacity: { farm: 1 }                         # slots of a counted pool
```

- **Keys** are `<kind>:<value>`, kind one of `path`, `worktree` (absolute paths), `branch` (`<repository>#<branch>`), `baseline`, `name`. `${...}` is filled in from the item's variables when the work is queued, and the key is frozen in canonical form: `/work/./src/../repo/` and `/work/repo` are one lock, a `worktree` is the `path` it is, and where file names do not tell case apart (Windows, macOS) neither do paths. A path covers what is inside it: a lock on `/work` conflicts with one on `/work/repo`, not with `/workshop`. No file is looked at, so two spellings that only a link makes one are two locks. A kind or mode that does not exist, or 0 slots, is refused when the process is saved; a key that does not resolve (an empty variable, a relative path), a pool that is not set up, or more slots than its limit fails the work when it is queued, with why.
- **Capacity pools** are the workspace's (a pool lowered below what queued work needs leaves that work waiting, shown as such, and holding nothing back): `capacity_set` (PUT `/api/capacity/{name}` with `{ "slots": n }`, or the **Resources** panel on the Status page). A lower limit applies to what is handed out next; running work is not stopped.
- **Handing out.** `job_claim` and `external_claim` take the oldest work they may serve whose locks and slots can all be had now, and take them in the same transaction, or nothing; no claim waits. A waiting claim reserves every resource it needs (and the pools it waits for), so younger work cannot overtake it or take its resources one by one (readers that come after a waiting writer wait for it), while work that wants none of them goes on. A command holds what it needs for its attempt (a local worker slot); an external request from the moment a responder takes it until it ends, without a worker. Locks are taken only by actions (not by call activities or sub-processes), so a parent never holds something its child waits for.
- **Doubt.** When the outcome of a command is in doubt — its worker stopped reporting (a lease ran out, the desktop stopped), or a protected command was left unresolved — its write locks and slots stay held, across restarts, until the work completes, is reconciled, or a person releases them with a reason (`hold_release`, or **Release** in the panel); its read locks go. A lost heartbeat is not taken as proof that a writer stopped. An ordinary command run again after a lost worker is the same operation, keeps its locks in between, and is no longer in doubt once a worker runs it again.
- **Taken away while it runs.** A running command that is cancelled or whose state is closed goes on until its worker stops it: what it holds is kept until the worker says it stopped it (`job_stopped`, which the desktop's workers send). When the item of a running command is deleted, nothing is left to say so: a person releases its locks with a reason.
- Fencing rests on the job's token: a worker whose job was given to another cannot report for it. The hold records the attempt it was taken for (`generation`), for the record.
- `resource_status` (GET `/api/resources`, and the panel) shows each lock and slot held, by which job or request, of which item, since when, whether it is in doubt; the work waiting, in queue order, with what it waits for; and each pool's limit and use.

Only work run through this workspace takes these locks. A program outside it that writes the same target is not excluded unless it cooperates, for instance by running as a Tracegate action.

**What a run waited for is kept.** Each wait is kept as an interval with its start, its end and why: a lock or a slot held by other work (from when the change that held it back was made to when it took what it needed), the answer of an outside system (from the request to the answer), a mandatory check it rests on (while the state is held back), a timer (from when it was set to when it fired). A wait's reason names no work of another project. `item_timeline` (the *Timeline* tab of an item's page) draws a run on one time line: when each state waited to be started and was under way, the attempts of its commands and the waits, as far as the run went, and with *With the runs it called* the runs it called too, at any depth. Each published revision carries every run's timeline as of when it was taken, drawn alike in the viewer. Waits are part of the journal.

### External actions

An action with `data.external` is done outside Tracegate, by a system that answers when it is done. Nothing waits in a shell: the state holds a request, made in the same transaction as the state, that a *responder* (any program calling the API) takes and answers. No worker is held and there is no time limit; put a timer boundary event on the state for one.

```yaml
- id: batch
  kind: bpmn:task
  name: Run batch
  data:
    external:
      type: batch                 # what kind of request, for the responders
      pool: default
      input: { suite: suite }     # name: expression, worked out once when the request is made
      result:                     # a result contract, without exit codes
        version: 1
        outcomes: { proven: { evidence: [report] }, unproven: {} }
```

The life of a request:

```text
pending ──claim──▶ claimed ──acknowledge(run id)──▶ running ──submit(result)──▶ completed
   │                  │  ╰──submit (a result before the acknowledgement)──────────▶ completed
   │                  ╰──release (nothing was started outside)──▶ pending
   ╰─ the state ends ─▶ withdrawn                  (never handed out: nothing to stop)
claimed / running ── the state ends, or external_cancel ──▶ cancel_requested
                      ──external_cancelled (the responder stopped the run outside)──▶ cancelled
```

A responder, over REST (or the same operations over MCP):

```bash
curl -s -X POST $API/external-requests/claim -H 'content-type: application/json' -d '{"owner":"scheduler","types":["batch"]}'
# → request: { id, operation_id, input, contract, token, ... }; start the run outside with operation_id as its key
curl -s -X POST $API/external-requests/<id>/acknowledge -H 'content-type: application/json' \
     -d '{"token":"<token>","external_run_id":"nightly-4411"}'
# later, when the run outside has finished: evidence first (bound to this request), then the result
curl -s -X POST $API/documents -H 'content-type: application/json' \
     -d '{"request_id":"<id>","token":"<token>","name":"report.md","text":"40 of 40"}'
curl -s -X POST $API/external-requests/<id>/submit -H 'content-type: application/json' -d '{"token":"<token>",
     "operation_id":"<operation_id>","result":{"tracegate_result":1,"operation_id":"<operation_id>","outcome":"proven",
     "data":{},"evidence":[{"role":"report","document_id":"<doc id>"}]}}'
```

A result that meets the contract is kept under the node's id (with `outcome`, `data`, `evidence`, `operation_id`, `external_run_id`) and ends the state, once. One that does not is answered `accepted: false` with the reason, and the request keeps waiting for a corrected one. The same result sent again gets the same receipt; a different one after it was accepted is refused. A result for another operation, or from a responder that no longer holds the request, or after the state stopped waiting, moves nothing: the late ones are kept on the request (`late_result`). Entering the state again (rework, a loop) makes a new request with a new operation id, so an answer to an earlier one cannot move it.

After a crash, a responder asking again under the same `owner` gets back the request it took and did not acknowledge, with the same token: it looks the operation up outside before starting anything. A request taken and never acknowledged may or may not have started something outside; if its responder is gone, a person settles it with `external_reconcile` and the rules of protected commands: `confirm` with the result found outside, `retry` (pending again, same operation id, with `prior_finished: true`) or `block`. Cancelling (`external_cancel`, or the state ending some other way) withdraws a request nobody took, and asks the responder of a taken one to stop its run (`cancel: true` in the answer to `external_acknowledge`; `external_list` with `status=cancel_requested`); `external_cancelled` confirms it. An item with a request a responder still holds cannot be deleted until then. A person can close the state of an external action by hand, but not write its result.

### Conditions

A condition on a flow lets its gate decide by itself:

```yaml
edges:
  - { from: checks_pass, to: numerical_equivalence, name: "yes", condition: cargo_checks.ok }
  - { from: checks_pass, to: wait_commit, name: "no" }      # no condition: the default
  - { from: within_tolerance, to: performance, name: "yes", condition: compare.max_error < 1e-6 and compare.cases >= 10 }
```

The gate takes the first flow whose condition is true (an inclusive gate: all of them). The flow without a condition is the default. Operators: `= != < <= > >=`, `and or not`, `+ - * / %`, parentheses; values: numbers, `'text'`, `true`, `false`, `null`; variables by path (`a.b[0]`, positions from 0). What other tools write as JUEL is read as well: `eq ne lt gt le ge`, `div mod`, `empty x`, `c ? a : b`.

Conditions also work on the flows out of an action or an event, where they pick the way once the work is done. They never take a manual action away from its person: the action waits, and when the person closes it without naming an outcome, the conditions choose.

A variable that is not set makes the condition undecidable rather than false, so a misspelt name stops the gate for a person instead of quietly taking the default. Only `= null` and `!= null` accept a missing variable. A gate that cannot be decided stays open, says why, and is decided as soon as the variable is set, or by a person picking the outcome.

**FEEL.** An expression that starts with `=` is FEEL, the expression language of BPMN and DMN tools, with FEEL's own rules: positions count from 1, a variable that is not set is `null`, and there are `if … then … else`, `for`, `some`/`every`, lists, contexts, ranges, dates and durations and the built-in functions (`=sum(order.lines[qty > 2].price)`, `=date(due) < today()`). This holds wherever an expression is written: conditions, `data.set`, inputs and outputs, completion conditions. A FEEL condition that gives `null` stops its gate for a person, like an unset variable does. FEEL computes with decimals of 34 significant digits, as DMN asks: `0.1 + 0.2` is `0.3`. JSON has no decimals, so a number from JSON is taken as it is written there, and a number that goes to JSON is a whole number when it is one that fits 64 bits and otherwise the nearest 64-bit float (15 to 17 digits); `string(n)` keeps every digit. Time-zone names (`@Europe/Paris`) are compared by the bundled IANA rules.

**Conditions in a scripting language.** A flow with `data: { language: javascript }` (or `python`, `groovy`) has its condition evaluated by a worker, with `node`, `python3` or `groovy` on the worker's machine:

```yaml
- { from: size, to: big, name: big, condition: "order.lines.filter((l) => l.qty > 2).length >= 2", data: { language: javascript } }
```

Variables are names in the condition (`execution.getVariable("name")`, as other engines write it, works too). The gate waits for that job as an action waits for its command; when the script fails, the job is *failed* and a person decides the gate or retries. A loop that comes back to such a gate five times in a row with nobody stepping in is stopped the same way as a loop of commands.

The conditions an element has of its own can be scripted the same way: the condition of a loop (`data.loop.language`), the completion condition of a multi-instance action (`data.multi_instance.completion_language`) or of an ad-hoc sub-process (`data.completion_language`), and the condition of a conditional event (`data.language` on an intermediate event, a boundary event or the start of an event sub-process):

```yaml
- { id: polish, kind: "bpmn:task", name: Polish, data: { loop: { condition: "shine < 3", language: javascript } } }
- { id: enough, kind: "bpmn:intermediateEvent", name: Enough stock, data: { event_type: conditional, condition: "stock >= 10", language: python } }
```

The worker is asked once after each run that ended (a loop, a completion condition) or once per change of the item's variables (an event); the answer is kept with its job, never as a variable. While it is asked, the state waits; an answer that could not be given (the job failed) counts as not given until a person retries the job. The one place a scripting language does not work is the conditional start event of a process: there is no item yet whose worker could be asked, and the validation says so.

### Timers and events

An intermediate event with `data: { event_type: timer, duration: 10m }` closes when the time has passed. A timer can also name a moment (`date: 2026-12-24T10:00:00Z`) or repeat (`cycle: R3/PT10M`, three times ten minutes apart; `R/PT1H` or `1h` without end); durations may be written the ISO 8601 way (`PT10M`, and `P1M` or `P1Y` for a calendar month or year). A cycle can be a cron expression, in UTC: `0 2 * * *` (minute, hour, day, month, weekday), `0 0 9 ? * MON-FRI` (with seconds in front, as Spring and Camunda 8 write it), `@daily`; as day of the month `L` (the last), `L-2`, `15W` (the working day nearest to the 15th) and `LW` (the last working day), as weekday `FRI#3` (the third Friday) and `FRIL` (the last Friday). A message event with a message name closes when that message is published, for example by a CI job when a commit lands (`POST /api/messages` with `name`, the `key` that says which item, and `variables` such as the commit id). An event without a name waits until something closes it with `state_close`. *BPMN elements* below has the rest: signals, boundary events, event-based gates.

### Manual actions and manual gates

An action without a command is a manual action; a gate without conditions is a manual gate. The engine stops there and the item page shows it as waiting for a person. Closing it can record results for later conditions:

```bash
curl -s -X POST $API/items/<item_id>/states/close -H 'content-type: application/json' \
     -d '{"actor":"pl","note":"Reviewed with the owner.","variables":{"review":{"approved":true}}}'
```

### Asking of the person at a step

A step a person closes (a manual action, a manual gate) can ask things of them before it is closed. The step's `description` is the instruction (*What to do* in the editor); `data.asks` lists what it asks for, each of one `type`, and `data.uses` what it needs to see of what was handed in before:

| `type` | The person | Given with |
|---|---|---|
| `artifact` (default) | hands in a named file or link while the step is open | `document_add` with `item_id` and `ask` |
| `confirm` | ticks a box: the `description` is the statement confirmed | `state_close` with `answers: { <name>: true }` |
| `text` | types a short answer to the `description` | `state_close` with `answers: { <name>: "..." }` |

```yaml
- id: inventory
  kind: bpmn:task
  name: Take the inventory
  description: List every source file and the module of the port it goes to.
  data:
    asks:
      - { name: file_map, description: "The list of source files with their target modules" }
      - { name: notes, description: "Anything worth knowing", required: false }
      - { name: all_listed, type: confirm, description: "Every source file is in the list" }
      - { name: file_count, type: text, description: "How many files?" }
- id: files_mapped
  kind: bpmn:exclusiveGateway
  name: All files mapped?
  data:
    uses: [file_map]
    asks:
      - { name: mapping_review, description: "Who reviewed the map and what they found" }
```

- **Handing in** is `document_add` with the `item_id` and `ask` (the artifact's name), a file or a link; the run's page has a button per artifact. In the editor, clicking a step opens its panel, which leads with *What to do* and the list of what is asked (a file or a link, a box to tick, a short answer); the settings few steps need are under *More settings*. The document is bound to the open stay of the step that asks for that name.
- **Closing** (`state_close`) is refused until every required artifact of the stay is there, every required statement is confirmed (`true`) and every required answer is given (a non-empty text of at most 4000 bytes), whoever closes it: the pages, the API, MCP, the chat. An answer to something the step does not ask is refused. Each stay asks anew, so a step reached again by a rework loop asks again. A hand-in can be taken back while its step is open, not after.
- **What was handed in** is kept as `<node id>.evidence` (`role` the artifact's name, the document, its SHA-256 for a file), the shape a result contract leaves, and is listed on the item (`artifacts`). What was ticked and answered is kept as `<node id>.answers` (`{ all_listed: true, file_count: "12" }`), which a later condition can read, and is said in the history. A step that `uses` a name is shown the latest artifact of that name, wherever it was handed in.
- **Later, with a command.** These steps are the first stage of a process that gets automated. When a step is given a command with a result contract (see *Results with a contract*) whose outcomes name evidence of the same roles, the steps after it go on reading `<node id>.evidence` and `uses` under the same names. A step with a command that starts by itself cannot have `asks` (saving it is refused): its artifacts come from its result.
- **Checked by a command.** A step with a command that waits to be started (`run` with `trigger: manual`) can ask for artifacts: the person hands them in while it waits, starting it (`state_start`, **Check** on the run's page) is refused until every required one is there, and the command is given them as files (below) and decides. Make its refusal an ordinary result (`allow_failure: true`, or outcomes of a result contract) and let a gate on `<node id>.ok` send the run back: the step is then reached again and asks anew. Without that, a failed check leaves the step open with its command failed: another file is taken then, and running the command again (`job_retry`, **Check again**) gives it that one, and is refused while a required file is missing. As with any command, a person can still close the open step by hand (`state_close`, on the **Details** page): that passes it on their word, and the result says so (`ok: true, manual: true` and who, with what was handed in as `evidence` and no `handed`), so a gate reading only `<node id>.ok` lets it through; read `<node id>.manual` too where only the command's verdict may pass. While the command is queued or running nothing is handed in or taken back. Such a step asks for files only (no link, tick or answer: a command reads files), does not repeat, and does not ask under a name its own result contract uses as an evidence role. What the command writes as `message` in `$TG_OUTPUT` is shown to the person on the run's page, with a refused file as with an accepted one. What the command was given is kept as `<node id>.handed` (`role`, `document_id`, `sha256`, `name`), written by Tracegate from the job, whatever the command reports.

  ```yaml
  - id: check
    kind: bpmn:task
    name: Hand in the report
    description: Hand in the report. A script checks that every section is there.
    trigger: manual
    data:
      asks:
        - { name: report, description: "The report, as Markdown" }
    run:
      command: ./check-report.sh "$TG_GIVEN_REPORT"
      allow_failure: true
  - { id: passed, kind: bpmn:exclusiveGateway, name: Report passes? }
  # edges: check -> passed; passed -> next (condition: check.ok); passed -> check (condition: "not check.ok")
  ```
- **Given to a command.** A step with a command that `uses` a name is given the latest artifact of that name as a file, and one that asks for artifacts is given what was handed in to it (after what it uses, oldest first, so the latest hand-in of a name is the one its variable names): `$TG_GIVEN_<NAME>` is its path (`$TG_GIVEN/<name>/<file>`, the file name brought to letters, digits, `.`, `_` and `-`), and `$TG_ALL_GIVEN` is a JSON file listing all of them (`name`, `document_id`, `from` the step it came from, and `file`, `sha256`, `size`, `path` for a file or `locator` for a link, whose address is all the command gets). Which documents these are is settled when the job is queued and kept in it with their SHA-256 (`spec.given` of `job_get`): every attempt gets those bytes, the worker reads them from the store and checks the SHA-256 of what it wrote before the command starts, and fails the attempt otherwise. A name nothing was handed in for yet is simply not given. Asking for another run by hand (`job_retry`) prepares the command again, and with it what it is given.

A name is lower-case letters, digits and `_`. Saving refuses `asks` on a step no person closes, a name asked twice by one step, a `confirm` without its statement, and a `uses` of a name no step asks for as an artifact and no result contract names as evidence (a tick or an answer is not an artifact).

A gate itself runs no command (BPMN gives a gateway none): a hand-in a script decides on is a step with a command, as above, followed by a gate on its result.

### Runs: play, pause and stop

A run is an item going through its process. **Run** on a process (its card and its page) registers and starts a new run and opens it (`/runs/<item id>`): the run on its diagram, and beside it the steps that are to do now with their instructions, what they ask for and their buttons, what was handed in so far, and what is done. A step clicked on the diagram shows in that panel: one that is open with its buttons, another with what it asks and what this run handed in there. A process that reads variables asks for them first; otherwise the run starts at once, named *Run N*. The run's other page (**Details**, `/items/<item id>`) stays the place for variables, jobs, checks and the full history, and has the same controls, as has each row of the **Runs** tab of the process. In the API and in files a run is an `item` (`item_create`, `item_id`): the same thing under its older name.

The controls show while the run has something that goes by itself (`tracking.automated`: a command queued or running (not one that failed, which waits for a person), a timer, an event or an answer awaited, a run it called that has), and on a paused run. A run whose open steps all wait for a person has nothing to pause: its steps have their own buttons, and the pages show no Pause or Stop for it (the operations take it all the same; a run nobody will finish is deleted from its page).

- **Pause** (`item_pause`): nothing of the run starts until it is resumed. Its queued commands are not given to a worker, its timers wait (one that came due fires at the resume), and starting or closing one of its states by hand is refused, as are `item_advance`, `item_revalidate`, letting a loop go on after a correction (`progress_resume`) and approving a bypass. A value set on it (`item_update`) is taken. A command that is running finishes, and its result is taken; a message or an answer from outside that arrives is taken too, and what it leads to waits. Runs it called are paused with it. A pause and its resume are dated and kept with who asked (`pauses` on the item).
- **Resume** (`item_resume`): the run goes on from where it rests. A run paused with its caller is resumed by resuming the caller.
- **Stop** (`item_stop`): ends the run for good, with outcome `stopped`. What is open in it is cancelled as when an interrupting event ends a run (running commands are told to stop, runs it called are stopped too), its history is kept, and it cannot be resumed. A stopped run of a strict process does not have to prove its route, and is never counted as accepted: in the campaign report, the mandatory actions it had open and those still ahead of where it was stopped are cancelled obligations, in the denominator.

A pause is of one run: new runs of the same process start as usual, also those a timer or a message start event of the process creates.

### When something goes wrong

The engine never moves an item on after a failure. It retries what it may, then stops and says what a person has to look at (`tracking.problems`, the **Needs attention** marker in the UI):

| What happened | What the engine does |
| --- | --- |
| The command exits non-zero | With `allow_failure`: that is the result (`ok: false`), the state closes and the next gate can send the item back. Otherwise: tried again while `retries` are left, then the job is *failed*. |
| The command runs longer than `timeout` | It is stopped, with everything it started. Counts as a failed attempt. |
| Tracegate stops while a command runs (a crash, a power cut, the computer turned off) | When it starts again, the run is marked lost and the job is queued again. This does not use up a retry, up to three times. A late result from the lost run is refused. A protected command is not run again: it waits, unresolved, for a person (see *Protected commands*). |
| A variable used in `dir` or `env` is not set, or the directory does not exist on the worker | The job is *failed* with that reason. |
| A rework loop keeps going round with nobody stepping in | After `max_runs` runs of a command in a row (default 5) the next job is not started. An action that runs once per element, a loop action and a call activity are stopped the same way after 5 entries in a row; **Check again** lets them run once more. Stepping in means a person or an outside caller closing or starting a state of that item, retrying a job, or asking the engine to check again. |
| A gate's conditions cannot be decided | The gate stays open with the reason. |
| A call activity names a process that does not exist, a list for a multi-instance action is missing, a called item ends in an uncaught error | The state stays open with the reason. **Check again** (`item_advance`) tries it anew once the cause is fixed. |
| The command succeeded but the diagram gives the item nowhere to go (for example gates that pass it round forever) | The result is kept, the state stays open and says why. After the diagram is corrected, **Check again** (`item_advance`) moves the item on. |

To step in: **retry** the job (`job_retry`; the command is prepared again from the current diagram and variables, the pinned one for a pinned item), **cancel** it (`job_cancel`; a running command is stopped on the worker, with everything it started), set a **variable** (`item_update`), or **close the state by hand** (`state_close`, with `{"<node id>": {"ok": false}}` in `variables` to record that it did not pass; not for an action with a result contract). A protected command in doubt is **reconciled** instead (`job_reconcile`).

**Stopping a command.** On Linux and macOS a command runs in a process group of its own. Cancelling, a time limit, a lost lease and the worker shutting down send the group SIGTERM, wait three seconds, and send SIGKILL to what is left. The group stays reserved until then even when the shell has ended, so nothing outside the command is hit. A process that leaves the group itself (`setsid`, a daemon that detaches) is not reached, and when a command ends by itself, background processes it left behind are left alone. On Windows a command runs inside a job object: stopping it ends every process in it, and the job object ends them too when Tracegate itself is killed. On Linux and macOS Tracegate killed outright (`kill -9`, power loss) leaves its command running.

## BPMN elements

Everything below can be drawn in the editor, written as code, and imported from or exported to BPMN 2.0 XML.

| BPMN element | How it executes here |
| --- | --- |
| User task, manual task | A manual action: a person closes it. |
| Service task | With a command: a worker runs it. Without: a manual action. |
| Script task | With `data.script` and `data.script_format`: a worker runs the script with the interpreter of its language. In FEEL (`script_format: feel`), or with `data.set`: the engine works it out itself. |
| Business-rule task | With `data.decision`: the engine evaluates the decision table. With `data.decision_ref`: the decision of that name from an imported DMN file. |
| Send task | With a message name: sends that message. With a command: a worker runs it. |
| Receive task, message catch event | With a message name: waits for that message (`message_publish`). Without: waits for a person or an API call. A receive task with `instantiate: true` creates the item when its message comes. |
| Timer catch event | Closes after its duration or at its date. |
| Multiple and parallel multiple events | An event with several definitions (`data.events`) happens when any one of them does; with `parallel: true`, when all of them have. A throwing one throws them all. |
| Signal, conditional, link events | Wait for a signal broadcast, for a condition on the variables to become true, or jump from a link throw event to the catch event of the same name. |
| Message, signal, escalation throw events and end events | Send the message to its one receiver, broadcast the signal, or raise the escalation, and go on. |
| Error end event | Ends its sub-process; the nearest error boundary event for that code takes the item. Uncaught, the item ends there with outcome `error:<code>`. |
| Terminate end event | Ends everything still open in its sub-process, or in the item. |
| Cancel end event, cancel boundary event | In a transaction: stops it, undoes what it completed, and leaves by the cancel boundary event. |
| Exclusive and inclusive gateway | By conditions, or by a person. An inclusive gateway that joins waits for every path that can still arrive. |
| Parallel gateway | Opens every outgoing path; waits for every incoming one. |
| Complex gateway | Splits like an inclusive gateway. As a join it fires once enough paths arrived (a count or a condition) and absorbs the rest. |
| Event-based gateway | Waits for the first of the timers, messages, signals and conditions after it; the others stop listening. With `event_gate_type: parallel`, for all of them. With `instantiate: true`, the first of its events creates the item (of the parallel kind: when all of them have come). |
| Sub-process (expanded) | Runs its inner steps; completes when none is open. With `own_variables: true` what is set inside stays inside. |
| Event sub-process | Starts on its start event while the scope around it is open, or by hand; interrupting or not. |
| Transaction | A sub-process whose completed work is undone when it is cancelled. |
| Ad-hoc sub-process | Its steps are started in any order, any number of times; complete by condition or by hand. |
| Call activity | Sends a child item through another process and waits for it; what it hands over and takes back is set by `input`, `input_all`, `output`, `output_all`. |
| Boundary event: timer, message, signal, conditional, error, escalation | Fires while its action is open; interrupting or not. A timer may repeat. |
| Compensation boundary event, compensation throw event, compensation action | The throw event runs the compensation actions of what was completed, last completed first; once per completed run of a multi-instance or loop action. |
| Multi-instance and loop markers | The action runs once per element of a list, at once or one after the other, or repeats while a condition holds. |
| Message, signal, timer and conditional start events | A published message or signal, a timer that is due (also by cron expression), or offered variables for which the condition holds start a new item; with `check_every` the engine looks at the condition by itself. |
| Several flows out of an activity | A choice by default; with `data.split: all`, BPMN's implicit split (set for files imported from other tools). |
| Pools, lanes, data objects, annotations, message flows | Drawn; they have no effect on execution, except a data object inside a sub-process that names a `variable`. |

**Sub-process.** Inner steps name their sub-process as `parent`:

```yaml
- { id: package, kind: "bpmn:subProcess", name: Package }
- { id: archive, kind: "bpmn:task", name: Archive, parent: package, run: { command: ./archive.sh } }
- { id: checksum, kind: "bpmn:task", name: Checksum, parent: package, run: { command: ./sum.sh } }
edges:
  - { from: archive, to: checksum }      # inside the sub-process
  - { from: package, to: approve }       # the sub-process itself is connected like any action
```

**Boundary events** name the action they sit on as `attached_to`:

```yaml
- { id: approve, kind: "bpmn:task", name: Approve release }
- { id: remind, kind: "bpmn:boundaryEvent", name: After 2 days, attached_to: approve,
    data: { event_type: timer, duration: 2d, interrupting: false } }       # opens a second path
- { id: withdrawn, kind: "bpmn:boundaryEvent", name: Withdrawn, attached_to: approve,
    data: { event_type: message, message: withdrawn, correlation_key: "${item.name}" } }   # takes the item away
- { id: broken, kind: "bpmn:boundaryEvent", name: Build broken, attached_to: build,
    data: { event_type: error } }                                           # catches a failed command
```

A command that fails for good (no retries left, no `allow_failure`) goes to the error boundary event of its action, or of a sub-process around it, when there is one; otherwise it waits for a person as before. A command can name its error by writing `{"error_code": "DISK"}` to `$TG_OUTPUT` before it exits non-zero; a boundary event with `error: DISK` catches just that one, and such an error is not retried. A person can take any boundary path by hand: close the state with the boundary event's name as `outcome`.

**Messages and signals.** A message goes to exactly one waiting state; a signal goes to all of them.

```bash
curl -s -X POST $API/messages -H 'content-type: application/json' \
     -d '{"name":"commit-pushed","key":"solver-core","variables":{"commit":"4f2a91c"}}'
curl -s -X POST $API/signals -H 'content-type: application/json' -d '{"name":"code-freeze"}'
```

A waiting state may name a `correlation_key` (for example `${item.name}` or `${order_id}`); it then takes only messages with that key, which is how one of many items waiting for the same message name is picked. When several states could take a message, it is refused rather than delivered to a guess. When nobody waits and no process starts on that message, the answer says `delivered: false`; with a `ttl` the message is kept for a while (see *Kept messages* below). Message throw events and message end events deliver the same way, between items.

**Call activity.** `data.called_process` names a process (by id or name; a template cannot be called). The child item starts with a copy of the caller's variables (or, with `data.input`, with what that names) and its own page, history and jobs; when it completes, the caller gets `<node id>: { ok, item_id, outcome, variables }`, where `variables` is what the child added or changed, and moves on. `data.input_all: true` hands over everything and the inputs in addition, `data.input_all: false` only the inputs (nothing, without inputs); `data.output_all: true` also sets every variable the child ended with on the caller, under its own name. If the caller's state is interrupted, the child is cancelled. If the child ends in an error, an error boundary event on the call activity takes it; without one, the call activity stays open and says so. An escalation nothing catches in the child reaches the escalation boundary events of the call activity.

**Once per element, and loops.**

```yaml
- id: check
  kind: bpmn:task
  name: Check module
  run: { command: './check.sh "$TG_VAR_MODULE"', allow_failure: true }
  data: { multi_instance: { collection: modules, element: module } }   # sequential: true for one at a time
```

Each run sees its element (`module`, `module_index`); the item's own variables are not touched until all runs are in, then `check` is `{ ok, count, results: [...] }` in the order of the list, with `ok` false if any run was not. For a sub-process, the result of a run is what was set inside it. The same works on a sub-process and on a call activity (one child item per element). `completion_condition` (for example `instances.completed >= 2`) stops the remaining runs early. `data.loop: { condition, max }` repeats an action while a condition holds (`test_before: true` looks before the first run too). Both conditions may be in a scripting language, see *Conditions*.

**Compensation.** An action with a compensation boundary event is undone by the action that event is connected to (`data.for_compensation: true`). A compensation throw event runs those actions for everything that completed in its sub-process, one at a time, last completed first, and goes on when they are done.

Compensation reaches into a completed sub-process: its inner actions are undone unless the sub-process has compensation of its own (a compensation boundary event, or an event sub-process whose start event has `event_type: compensation`). Of a multi-instance or loop action every completed run is undone by itself, and the undoing action sees the variables that run had (its element). A compensation throw event inside an event sub-process undoes what was completed in the scope that event sub-process belongs to, which is how an error event sub-process takes back the work of its sub-process.

**Event sub-process.** A sub-process with `data.triggered_by_event: true`, placed at the top level or inside a sub-process, has no flow leading to it. Its start event says what starts it, while the scope around it is open:

```yaml
- { id: on_withdrawn, kind: "bpmn:subProcess", name: Withdrawn, data: { triggered_by_event: true } }
- { id: w_start, kind: "bpmn:startEvent", parent: on_withdrawn,
    data: { event_type: message, message: withdrawn, correlation_key: "${item.name}" } }   # interrupting
- { id: on_nudge, kind: "bpmn:subProcess", name: Nudge, data: { triggered_by_event: true } }
- { id: n_start, kind: "bpmn:startEvent", parent: on_nudge,
    data: { event_type: timer, cycle: R/P1D, interrupting: false } }                         # beside the rest, daily
```

An interrupting one stops everything else in its scope and takes its place; the scope ends when it does. One that does not interrupt runs beside the rest, as often as its event comes. The start event can be a timer, a message, a signal, a condition, an error or an escalation. An error or escalation goes to the event sub-processes inside a scope first, then to the boundary events on it, then outwards. `tracking.event_subs` lists the ones that can start for an item. Each of them can also be started by hand, as if its event had happened (`event_sub_start`, or **Start** on the item's page); only an event sub-process that undoes its sub-process (`event_type: compensation`) cannot.

**Events with several definitions.** `data.events` gives an event more than one event definition:

```yaml
- id: either
  kind: bpmn:intermediateEvent
  name: Go, or an hour
  data:
    events:
      - { event_type: message, message: go, correlation_key: "${item.name}" }
      - { event_type: timer, duration: PT1H }
```

A catching event (a start event, an intermediate event, a boundary event, the start of an event sub-process) happens when any one of them does; the others then stop listening. With `parallel: true` it happens only once all of them have (BPMN's parallel multiple event); what came with each part is kept. A throwing event (an end event, or an intermediate event that passes through) throws them all: its signals, messages and escalations first, then at most one of error, cancel, terminate, compensation and link.

**Transaction.** A sub-process with `data.transaction: true`. When an end event inside with `event_type: cancel` is reached, what still runs in the transaction stops, what was completed in it is undone (the compensation actions, last completed first), and the item leaves by the boundary event with `event_type: cancel`. Taking that boundary event by hand does the same.

**Ad-hoc sub-process.** A sub-process with `data.ad_hoc: true`. Nothing in it starts by itself: its steps without an incoming flow are started from outside, in any order and as often as needed (`step_start`, or the buttons on the item's page); flows between inner steps are followed as usual.

```yaml
- { id: investigate, kind: "bpmn:subProcess", name: Investigate,
    data: { ad_hoc: true, completion_condition: "investigated = true" } }
- { id: read_diff, kind: "bpmn:task", name: Read the diff, parent: investigate }
- { id: run_cases, kind: "bpmn:task", name: Run reference cases, parent: investigate, run: { command: ./cases.sh } }
```

The completion condition is looked at whenever a step ended; when it holds, the sub-process completes and what is still open in it is cancelled (`cancel_remaining: false` lets it finish instead). Without a condition a person closes the sub-process. `data.activate` (an expression giving step ids) starts some steps on entry.

**Complex gateway.** `bpmn:complexGateway` with `data.activation_count: 2` fires when two of its incoming paths have arrived; `data.activation_condition` does the same with an expression over `arrived`, `incoming` and the variables. Paths of the same round that arrive later are absorbed. Without either it waits for every path that can still arrive.

**Scripts.** A script task carries its script and its language; a worker runs it with the interpreter of that language (`node`, `python3`, `sh`, `bash`, `ruby`, `groovy`, `perl`, `php`, `Rscript`, `pwsh`; `data.interpreter` names another program). The script reads the variables from the JSON file `$TG_VARIABLES` and writes a JSON object to `$TG_OUTPUT`, whose entries become variables. `run` gives it a pool, a timeout and retries like any command.

```yaml
- id: count
  kind: bpmn:task
  name: Count words
  data:
    task_type: script
    script_format: javascript
    script: |
      const fs = require("fs");
      const v = JSON.parse(fs.readFileSync(process.env.TG_VARIABLES, "utf8"));
      fs.writeFileSync(process.env.TG_OUTPUT, JSON.stringify({ words: v.text.split(" ").length }));
```

**Decision tables.** A business-rule task with `data.decision` evaluates the table when it starts and keeps the result under its id (or `data.result_variable`):

```yaml
- id: route
  kind: bpmn:task
  name: Choose lane
  data:
    task_type: businessRule
    decision:
      hit_policy: first                 # unique (default), first, any, priority, collect, rule_order, output_order
      inputs: [touches_solver, lines]   # expressions
      outputs: [lane, approvals]
      rules:
        - { when: [true, ">= 400"], then: ["'deep'", 2] }
        - { when: [true, "-"],      then: ["'deep'", 1] }
        - { when: ["-", "-"],       then: ["'light'", 0] }
```

A test is `-` (anything), a value, a comparison (`> 5`), a range (`[1..5]`, `(1..5)`), several of these separated by commas, or `not(...)`. The next gate reads `route.lane`. `collect` with `aggregation: sum` (or `min`, `max`, `count`) gives `route.value`; `collect`, `rule_order` and `output_order` give `route.results`.

**Decisions from DMN files.** A DMN file is imported once (`decision_import`, or the **Decisions** page); a business-rule task then names one of its decisions by id or name:

```bash
curl -s -X POST $API/decisions -H 'content-type: application/json' -d "$(jq -Rs '{source: .}' examples/dinner.dmn)"
```

```yaml
- { id: drinks, kind: "bpmn:task", name: Choose beverages,
    data: { task_type: businessRule, decision_ref: Beverages, result_variable: beverages } }
```

Decision tables with every hit policy and aggregation, literal expressions, contexts, invocations, relations, lists, business knowledge models and decision services are read; the tests and expressions in them are FEEL. A decision that requires other decisions has them evaluated first. The result has DMN's shape: the value for one output, an object for several, a list for the collect, rule order and output order policies, and nothing (`null`) when no rule matches or the result is not of the type the file declares. `data.map_decision_result` (`singleEntry`, `singleResult`, `collectEntries`, `resultList`) reshapes it the way other engines offer. Importing a file with the same definitions id and namespace again replaces it, for every task that names its decisions. A file may import other DMN files (`<import>`): what the file imported as `b` defines is used as `b.Name`, its input data is given under that name (`{"b": {"Region": "north"}}`), and the files find each other by namespace among the imported files when a decision is made, so the order of importing does not matter. While an imported file is missing, `decision_import` says so and the decisions that need it stop with that reason. `decision_evaluate` tries a decision out without an item. When no imported file holds the named decision, saving the process says so, and an item stops at the task with that reason until the file is there.

A table written in the task itself (`data.decision`, above) can use FEEL too: `language: feel` makes its tests FEEL unary tests and its entries FEEL expressions.

**Variables of their own.** Variables belong to the item, with these exceptions. `data.input: { name: expression }` gives an action (a task, a sub-process, a call activity) variables of its own while it is open, and `data.output: { name: expression }` hands values on when it completes. The element of a multi-instance run belongs to that run. And whatever is set inside one run of a multi-instance action stays with that run, so that runs side by side do not overwrite each other; the action gathers it into `results`. A call activity with an input mapping gives the called item what the mapping names, together with the element of its run and the own variables of the sub-processes around it, instead of a copy of everything; its output mapping is worked out over the variables the called item ended with. On a multi-instance action, inputs and outputs are worked out for each run, and the outputs land in that run's entry of `results`, not on the item.

A sub-process shares the item's variables: what its steps set is set on the item. With `data.own_variables: true` it keeps what is set inside to itself, and it is gone when the sub-process ends, except what `data.output` hands on:

```yaml
- { id: draft, kind: "bpmn:subProcess", name: Draft, data: { own_variables: true, output: { text: "=upper case(scratch)" } } }
- { id: write, kind: "bpmn:task", name: Write, parent: draft, data: { task_type: script, set: { scratch: "title + '!'" } } }
```

Between the two, a data object drawn inside a sub-process with `data: { variable: note }` declares that one name as the sub-process's own: `note` is set and read inside, the item's variable of the same name is not touched. This is what BPMN's data objects mean; the sub-process without either is how most engines behave when nothing is said, and stays the default.

**Items that start by themselves.** A start event of the process with `event_type: timer` creates items when it is due (`date`, `cycle` or `duration`; a template creates none). With `event_type: conditional`, `POST /api/conditions` offers variables, and each process whose condition holds for them starts an item. Message and signal start events start one when the message or signal is published. A start event with several definitions starts on any of them; a parallel one creates the item only when all of its events have come. Until then each event is remembered, per correlation key (`key` of `message_publish`): an order for `A` and a payment for `B` start nothing, the payment for `A` starts the item for `A`, with the variables both carried. An event that has no key (a signal, a timer) counts for every key. `GET /api/subscriptions` lists what is remembered as `starts`; the answer of `message_publish` and `signal_publish` says `remembered` with how many of how many have come.

A conditional start event with `check_every: 1m` is looked at by the engine itself, that often: it starts an item when the condition becomes true, and again only after it was false in between. Nobody offers variables then, so such a condition is about the clock (`=today() > date("2027-01-01")`, `=now().hour >= 18`).

Two more elements can create the item. A receive task with `instantiate: true` and no incoming flow does when its message is published. An event-based gateway with `instantiate: true` and no incoming flow does when the first of its events happens (a message or a signal that is published, a timer that is due, a condition that holds for offered variables); with `event_gate_type: parallel` the item is created when all of its events have come, remembered per key like those of a parallel start event, and every event's path is taken. An item registered by hand in such a process waits at the receive task or the gate like at any other.

**Kept messages.** `message_publish` with `ttl` (for example `10m`), or `data.ttl` on a message throw event or send task, keeps a message nobody waits for; the first state that comes to wait for it within that time receives it. `tracegate --message-ttl 10m` (or `TRACEGATE_MESSAGE_TTL`) keeps every message that names no time itself for that long; without it such a message is not kept.

**What a thrown message or signal carries.** Nothing, unless `data.payload` says so: `payload: all` sends every variable the throwing state sees, `payload: { amount: "total * 2" }` the named values. They are set on the item that takes the message or signal, or on the item it starts.

## Where it runs: on your machine

Tracegate runs where you are. The desktop program owns its workspace (one owner at a time: a second start on the same workspace only opens the first one's UI), and only its own workers run commands, on this machine, as you. Nothing else can take a job: the operations workers use (`job_claim`, `job_heartbeat`, `job_complete`, `job_fail`) are internal, offered neither over REST nor over MCP. Timers, waits and messages are kept in the workspace and go on when the desktop is started again, also after it was stopped for longer than they had to wait.

Pools still say which work runs where: the desktop's workers serve every pool unless Tracegate is started with `--pool` (repeatable; `*` for all), and a job for a pool nobody serves waits, which the status report shows and says how to fix. `GET /api/workers` reports per pool how many jobs are queued and running and how many workers are online.

**What this machine lacks.** `report_dependencies` (`GET /api/reports/dependencies`) lists what the processes need from this machine and whether it is there: the interpreters of scripts and scripted conditions, looked up on the PATH the workers have; the directories commands are written to run in; the pools their actions use, served by this desktop's workers or not. Templates and archived projects are left out. The status page says what is missing, and which processes need it, before an item gets there.

Work done outside Tracegate, on another machine or by another system, is an *external action* (see *External actions*): the request waits, holding no worker, until it is answered with its result and evidence.

**Where the data is.** A command works on files that are already on this machine (`dir`), or in an empty scratch directory. To work from a git repository instead, keep the URL and the commit in item variables and let the command fetch them into the scratch directory (`git clone "$TG_VAR_REPO" . && git checkout "$TG_VAR_COMMIT" && cargo test`).

**Projects and campaigns.** A workspace holds projects; a project owns its processes and their items, and its id never changes when it is renamed. Templates belong to no project and are shared by all; a process made from one belongs to the project it was made in. A call activity calls processes of its own project only. A campaign groups related runs of one project for reporting: an item is registered in one, and items it starts through call activities are in it too. An archived project keeps everything but takes no new processes or campaigns; the default project cannot be archived. The operations are `project_list`, `project_get`, `project_create`, `project_update`, `campaign_list`, `campaign_create` and `campaign_update`.

### Access

By default Tracegate listens on a loopback address only (see *Other machines* for the one exception you can turn on), refuses requests addressed to other host names and refuses changes coming from other web sites. Each run makes a new access token, and every API and MCP call must carry it (`Authorization: Bearer <token>`); only `/api/health` answers without it. The desktop writes the address and the token of the run to `owner.json` in the workspace, readable by you alone, and removes it when it stops: that is how `tracegate mcp` and your own scripts find it.

The browser signs in through a link the desktop opens, at `http://localhost:<port>` (passkeys need a host name, not an address; programs use the address in `owner.json`): a ticket that works once, within two minutes, and gives the browser a session cookie for this run (HttpOnly, SameSite=Strict). A page left open from an earlier run asks to sign in again: open Tracegate from its launcher (or run `tracegate`). The token is not a user account: `actor` is still whatever the caller says.

The desktop's workers run the commands of the processes in the workspace, as you. Import processes only from people you trust.

### Other machines (`--remote`, off by default)

Out of the box Tracegate answers this machine only: `--addr` must be a loopback address, and nothing listens anywhere else. To use it from other machines too, start it with all four of:

```sh
tracegate --remote 0.0.0.0:8443 --public-host pc.example.lan \
          --tls-cert /path/to/cert.pem --tls-key /path/to/key.pem
```

The loopback address stays as it is, for the browser and programs on this machine (`owner.json` keeps it). `--remote` adds a second address, for other machines:
- **TLS only.** The certificate and key are PEM files. A plain-HTTP request there gets no answer, and a handshake that does not finish in ten seconds is dropped.
- **The names given, and those only.** Every request there, including the UI's files and MCP, must be addressed to a `--public-host` (repeatable), or to the address itself when it is not `0.0.0.0`. Any other name is refused, which guards against DNS rebinding.
- **The same token.** Every call needs the token of the run, as here. A browser there signs in through a one-time link that `tracegate sign-in-link` prints on this machine (it works once, within two minutes), or by pasting the token. Its session cookie is `Secure`.
- **That address or none.** A port in use stops the start, rather than moving to another one. Turning it on is the command line's only: no environment variable or setting does it.

Know what it gives:
- **The token is this account, from the network.** Whoever has it can do there what you can do here: create a process and have the workers run its commands as you, use the chats on your accounts, read and change everything. Give the token or a sign-in link only to people you would give this account to.
- **Touches stay on this machine.** People's keys work at `http://localhost` only, so from another machine nothing that needs a touch can be done. With touches asked for, confirming and approving a bypass, its settings and (with "for everything") sharing need someone at this machine with their key. With touches off, `actor` is whatever a remote caller says, as here.
- **A certificate the browsers trust.** Use one from a certificate authority your machines trust; otherwise each browser warns.

### People's keys (passkeys and security keys)

The token says a call comes from this machine, not who made it. Where it matters who decided, Tracegate can ask for a **touch** of a person's key: a passkey or a security key (WebAuthn), which a person holds and a program on the machine cannot use. The **Bypass** page lists each person's keys, adds and removes them, and sets when touches are asked for:

- **Off** (the default): only adding and removing keys asks for one.
- **For bypass**: also confirming, approving, refusing and withdrawing a bypass, the bypass settings and the people who approve (the settings and people need an owner's key).
- **For everything a person decides**: also sharing. Agents are refused all of these, as before, whatever the setting.

The desktop answers such a call with `step_up_required` and what to sign: a short statement naming the operation, what it acts on, the digest of its input and a one-time nonce. The browser has the key sign it (`navigator.credentials.get`) and sends the call once more with the signature (`step_up`). A touch is good for that one call, within five minutes. **Who touched is who acts**: the person whose key signed replaces the `actor` the call gave, in the operation and the audit log. A bypass that "another person" approves needs another person's key, and that person's role.

**Keys.** Only public keys are kept, shown by their fingerprint (the SHA-256 of the key). The workspace's first key comes in on the desktop's session; after that, adding one needs a touch of one of that person's keys, or for their first key an owner's. Keys work at `http://localhost:<port>` only, which is why the browser is sent there; the algorithms taken are ES256, EdDSA and RS256.

**In the proof.** Each touch is kept, as signed, with the run it was about (`step_ups`, journaled), and a run's proof carries its touches, the keys that made them and the touches that let each key in. `tracegate verify` checks them offline: each signature, over its statement, at localhost, with the person present; each key going back through the touches that let it in to one that came in without a touch, whose fingerprint it prints. It also checks that whoever confirmed and decided each bypass is the person whose key signed, and it notes bypasses approved while touches were not asked for. Compare the fingerprints it prints with the ones each person keeps (the Bypass page shows the start of each; hover over it for the whole). `tracegate verify` on a workspace or a copy of its database checks every touch of the workspace the same way, the ones no run was about included. The item page and the viewer say which decisions were made with a key, and which were names typed with no key asked for.

**A lost key.** Add a second key, and make **recovery codes**: ten of them, each good once, shown once and kept only as digests. A code removes that person's keys and adds a new one, made in the browser then. Without codes, an owner removes the lost key, and then adds the person's new one with a touch of the owner's own key. When no key is left at all: stop Tracegate and run `tracegate reset-keys`. It removes every key, revokes the codes, stops asking for touches and lets a first key come in again; the journal keeps that it was done, and from the command line.

**What keys do not stop.** A key keeps a caller with the token (an agent, a script, another program) from confirming or approving as a person over REST. It does not stop a program running as the same user from editing the workspace's database or the UI's files, or from waiting for a person to touch their key for something else. A proof shows such an edit only against fingerprints and journal heads kept elsewhere: the fingerprints a person keeps and the heads a publication service keeps. The UI tells a person what they are signing (the statement), but a changed UI could ask for a touch for something else.

## Sharing a project (optional)

A project is private: nothing of it leaves the desktop. Sharing sends complete, read-only revisions of one project to a *publication service* (`tracegate-share`), where the people you give a private link can read them. The service shows; it runs nothing, holds no workers, and nothing comes back from it to change your work. The desktop goes on working the same with the service unreachable or gone.

**Publishing.** On the Sharing page (or `PUT /api/projects/{id}/sharing`), give the address of the service and the publisher credential its operator made. The credential is checked with the service, then kept in the system's credential store (the Secret Service on Linux, the Keychain on macOS, the Credential Manager on Windows), never in the workspace; `TRACEGATE_PUBLISHER_TOKEN` in the environment is used instead when set. The address must be `https://`, except on a loopback address. *Publish now* takes a revision; *Enable automatic sharing* takes one after changes, at most every ten seconds, and only when something changed: nothing is built while the workspace is idle, and a change elsewhere, or one that publishes nothing new, queues nothing. Evidence is read and checked once per run of the desktop (content never changes under its digest). A revision is taken in one transaction and frozen: what was true at that moment, from the same read models the desktop shows (the project, each process and its drawing, the definitions items are pinned to, each item's state, history, gates, progress checks, jobs, external requests, notes and documents, the reports), with the evidence files. It is sent in the background, in order, and resumes after an interruption or a restart of either side; the service shows it only once all of it has arrived, in one step, so a reader never sees half a revision. A newer revision replaces an older one not sent yet (it holds its history too), never one whose commit was already asked for. *Pause sending* keeps revisions queued; *Stop sharing* turns automatic sharing off and cancels what is not sent. If the service shows a revision this desktop did not send (another installation publishing the same project), sending stops with a conflict and *Repair* publishes a revision that follows what the service shows.

**What is never published.** The access token of the desktop, job tokens and the credentials of external requests, and the publisher credential. Before a revision is sent, every record and every readable evidence file is checked for what looks like a credential (private keys, cloud and service keys, tokens, passwords in URLs, authorization headers, `password: …` and similar assignments; references such as `${DB_PASSWORD}` are not). A revision with a finding is **blocked**: it is not sent and the service keeps showing the last good one. Correct the source (a later revision no longer has it), or decide with a reason that the finding is not a secret. Evidence the checks cannot read (binary, or over 8 MiB) is published only once a person decided to publish it; withheld evidence is listed as withheld. The audit log redacts what looks like a credential before it is kept. *Preview* shows what Publish now would send, and what would block it. Sharing operations are a person's decisions: they are REST routes of the desktop's own interface and are offered neither as MCP tools nor to the chat (only `share_status` is).

**Links and revocation.** A link is `https://<service>/view#tgv_…`: the secret is after `#`, so browsers send it neither to the service nor on as a referrer. The viewer exchanges it once for a session cookie bound to that one project (HttpOnly, SameSite=Strict, the project's path only) and removes it from the address bar and the history. Every request checks again that the link is not revoked and the project not withdrawn. *Replace* gives a new address and revokes the old one; *Revoke* ends it, also in sessions already open; *Withdraw published material* makes the service stop showing every revision, file and link of the project. Revocations and withdrawal made while the service is unreachable stay **pending**, shown as such, and are retried until the service confirms them. **Copies already downloaded, or pages already read, cannot be recalled.** Withdrawal changes nothing on the desktop: publish again to share again.

**The viewer** is read-only: the project, each process with its diagram, each item with where it is and has been (on the version of the diagram it runs on, when it is pinned; a flow it never took is drawn dashed, and a step says in words what holds it: a mandatory check, a wait, a paused loop, a run, a request outside), its gates, progress checks, history (one scope at a time: a sub-process or a repeated action opens to show its own states, and only then is that part loaded), notes, runs, attempts (failed ones too), external requests, receipts and evidence (downloaded as attachments, never shown inline), and *Everything in this revision*, every record and file published, by section. An older revision can be chosen; what is open stays open. The address says what is shown (`/view?project=…&revision=…&item=…&visit=…`, `visit` being the path of states to one state), so it can be passed on to someone who has a link too; without `revision` it shows the latest. On the desktop, `/items/{id}?visit=…` opens the item's history at that state. It says that it shows a copy, which revision, when it was taken and when it was published; durations of what was still open are as of when it was taken.

### Running a publication service

`tracegate-share` is a separate program with its own data directory (never a Tracegate workspace). It stores revisions by content digest, keeps only digests of credentials and links, and refuses a revision before anything is sent when it would exceed its storage limit.

```bash
# make a publisher; its credential is shown once, give it to the person who publishes
tracegate-share --data-dir /srv/tracegate-share publisher add "Release team"
tracegate-share --data-dir /srv/tracegate-share publisher list     # and: publisher revoke <id>
# serve, behind a TLS-terminating reverse proxy, with the viewer built from frontend/
tracegate-share --data-dir /srv/tracegate-share --addr 127.0.0.1:8790 \
    --public-url https://share.example.org --viewer-dir /opt/tracegate/ui --max-bytes 20G
tracegate-share --data-dir /srv/tracegate-share projects           # what is published
```

**A service on this machine, with the desktop.** `tracegate --local-share 127.0.0.1:8790` (or `TRACEGATE_LOCAL_SHARE`) starts `tracegate-share` there with the desktop (the program beside `tracegate`, or `TRACEGATE_SHARE_BIN`), its data in `<workspace>/share-8790` and the desktop's viewer, waits until it answers, and stops it when the desktop stops. The desktop does the same, at its start, for each project whose sharing address is `http://` on this machine (`127.0.0.1`, `localhost`, `[::1]`). A service that already answers at that address is used as it is and left running; a port held by something else is refused for `--local-share` (Tracegate does not start) and reported for a project's address. Its publishers are added as for any service: `tracegate-share --data-dir <workspace>/share-8790 publisher add "This desktop"`. On Linux a service the desktop started stops also when the desktop is killed outright. Services are looked for when the desktop starts: a project set to publish to this machine while the desktop runs needs its service running already (`--local-share` at the next start, or started by hand), since its credential is checked with it.

`--public-url https://…` marks the viewer's cookies Secure. Put it behind HTTPS only, keep the data directory backed up and readable by the service alone. Every answer carries `Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff`, denies framing, and API answers are not cached.

**Publication format** (`format: tracegate.publication`, `manifest_version: 1`). A revision is a manifest, canonical JSON (keys sorted, no spaces), identified by its SHA-256: `publisher_id`, `project_id`, `revision` (numbers only grow; a blocked revision uses its number too), `parent_revision`, `created_at`, `schema_version`, and `sections` (`project`, `definitions`, `states`, `history`, `reports`, `evidence`), each a list of entries `{ id, kind: record | blob, sha256, size, name }`. Records are canonical JSON documents; blobs are evidence bytes. The service keeps objects per project, accepts only those listed in a staged manifest and with the digest and size it says, and answers a commit of the same manifest again with the same receipt (`{ project_id, revision, manifest_sha256, committed_at }`).

## Mapping a process

**Visually.** Drag elements from the palette, connect them from one side dot to another, select anything to edit its name, description, kind, who performs it (a person or a worker with a command), when it starts, and its data; select a flow to edit its outcome name and condition. Changes are saved as you make them. If someone else changes the same process meanwhile, the editor says so instead of overwriting.

**Nested processes.** Beside the diagram, the **outline** (the **Outline** button shows or hides it; it stays as you left it) shows the process as a tree: its steps, what each sub-process holds, the events on an action, and what a call activity calls (loaded when opened; a process that calls itself, directly or through another, is not opened again). It is read with the keyboard: up and down move, right opens, left closes or goes up, Enter selects, Space chooses. Closing a sub-process hides its steps on the canvas; the search finds a step and shows the frames around it; the breadcrumbs above the canvas say where the selected step is; **Focus** dims everything but one sub-process and fits the view to it. None of this is saved: it is how you look at the process, not the process.

Steps chosen in the outline can be **grouped** into a new sub-process, a sub-process **ungrouped**, and a step **moved** into another sub-process or to the top level (`node_group`, `node_ungroup`, `node_move`, also over MCP). Each shows first what it would change (`dry_run`): the steps that move, keeping their ids, the flows that lead into and out of the new frame instead (keeping theirs), the start and end events added inside. A change that would make the process do something else is refused with the reason: steps of different scopes, a start or end event, more than one way in or out, a way out with a condition, the path of a boundary event leaving the steps, a data object of the scope, an item standing in a step that would move (items pinned to their definitions are not affected), a flow that would cross the border of a sub-process, an action that takes part in compensation or a scope that throws it (a compensation throw undoes what completed in its own sub-process); ungrouping, a frame that means something (boundary events, multi-instance or loop, ad-hoc, a transaction, its own variables or mappings, a compensation handler, a mandatory action, a progress check, `requires`). Grouping then ungrouping gives back the process it was. **Undo** and **Redo** (Ctrl+Z, Ctrl+Shift+Z) take back the editor's changes of this session, regroupings included, by saving the diagram as it was: an item already running keeps its history, and a pinned item its definitions.

**As code.** The **Code** tab shows the same diagram as YAML, JSON or BPMN 2.0 XML, editable in place. Positions may be left out; Tracegate lays the diagram out. Lines and the places of names are not stored: `process_drawing` works them out from positions and sides, the diagram and the BPMN export both use it, and a flow is led around unrelated nodes even after nodes are moved or sides are chosen by hand; the name of an event or a gate moves to another side of its shape when a flow runs through the usual one.

What a flow keeps clear of: every node it has nothing to do with, data objects and notes included, with 12 pixels around each (where the badges of a node hang); the names written beside shapes; the titles of sub-process frames. Two flows are not drawn as one line: where they would run along each other, one is led beside the other. Only flows that leave a node by the same side, or arrive at one by the same side, run together from there. Flows cross only where there is no way around: the automatic layout picks other sides for a flow when that saves a crossing, two flows that cross are led again to see whether they only have to change places, and parts of a process that no flow connects are laid out one under the other (a single step without any flow keeps its place among the first). Where two flows still cross, the one that runs level hops over the other in a small arch (`hops` in `process_drawing`), so that a crossing is not read as two flows that meet. A side with another node right in front of it is left through the gap between the two; when the nodes touch, the line runs through, which is the one case the layout cannot draw clear. Message flows, associations and the information flows of a value stream may cross what they like. On an event or a gate, which is too small to carry badges on its corners, they stand beside it; a flow turns before those places where it has room. Where it has none (two nodes placed less than about 80 pixels apart), the badges move instead: over or under the shape, or to its other side, wherever no flow runs (`badges` in `process_drawing`).

Boundary events sit on the bottom border of their action, the one whose flow leads the least far sitting rightmost, so that their flows do not cross each other; a flow leaves a boundary event away from its action. An action with more boundary events than its border holds is laid out as wide as they need. Their names stand side by side under the border: in full where the action is wide enough for the events to sit that far apart, otherwise cut to the room between two flows (pointing at a cut name shows all of it), and one step lower each where even that does not fit. A text of a flow that has a line in its way and no other place to go is cut to the room it has; pointing at it shows all of it.

```yaml
name: Review
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: draft, kind: "bpmn:task", name: Draft, description: Write the change. }
  - { id: lint, kind: "bpmn:task", name: Lint, run: { command: "make lint", allow_failure: true } }
  - { id: clean, kind: "bpmn:exclusiveGateway", name: "Clean?" }
  - { id: ok, kind: "bpmn:exclusiveGateway", name: "Approved?" }
  - { id: done, kind: "bpmn:endEvent", name: Merged }
edges:
  - { from: start, to: draft }
  - { from: draft, to: lint }
  - { from: lint, to: clean }
  - { from: clean, to: ok, name: "yes", condition: lint.ok }
  - { from: clean, to: draft, name: "no" }
  - { from: ok, to: done, name: "yes" }
  - { from: ok, to: draft, name: "no", description: Changes requested. }
```

Here *Draft* is a manual action, *Lint* is run by a worker, *Clean?* is decided by the engine and *Approved?* by a person. `GET /api/meta/kinds` (MCP tool `meta_kinds`) lists every node and edge kind and the execution settings.

**BPMN 2.0.** Files written by Camunda Modeler or bpmn.io can be imported, and exports are written for those tools. The end-to-end checks load exports with `bpmn-moddle`, the parser both tools are built on, and require zero warnings. They also import every export into `bpmn-js`, the renderer of both tools, in a headless browser and require that it draws every element without a warning. With `CAMUNDA_MODELER` naming the program, they also open every export, and every stored DMN file, in the Camunda Modeler application itself (run without a window, with its reports, statistics and update checks off, and checked to have reached no server), and require that it draws each one and writes nothing about it to its log; a file with a flow that leads nowhere is opened too, and must be complained about.

- **Read and written as standard BPMN:** events with all their definitions (timers by duration, date, cycle or cron expression; messages, signals, errors and escalations as root elements that the events refer to; `parallelMultiple`), all task types, expanded sub-processes with their inner steps to any depth, event sub-processes (`triggeredByEvent`), transactions, ad-hoc sub-processes, call activities with `calledElement`, boundary events with `attachedToRef` and `cancelActivity`, all five gateway types (with `instantiate` and `eventGatewayType` on the event-based one), `instantiate` on receive tasks, conditions as `conditionExpression` with their `language`, default flows, multi-instance and standard loop characteristics with their conditions, `isForCompensation`, scripts with their `scriptFormat`, data objects, data stores, text annotations, pools and lanes, sequence flows, message flows and associations, with the diagram layout.
- **Carried in `tracegate:` attributes**, because BPMN has no simple standard place: commands, the list and element name of a multi-instance action, correlation keys, manual starts, decision tables and the names of DMN decisions, and the VSM kinds. The whole `data` of a node travels there too, so a file exported and imported again comes back unchanged.
- **From other tools:** the standard elements are enough to execute. Camunda's and Zeebe's own attributes are understood for multi-instance collections, correlation keys, input and output mappings, called processes, FEEL script tasks and the decision a business-rule task calls. An expression that starts with `=`, or is marked as FEEL, stays FEEL; JUEL's `${...}` is unwrapped and read by Tracegate's own language; a condition in JavaScript, Groovy or Python keeps its language and is evaluated by a worker, on a flow as on a loop, a completion condition or a conditional event. Event definitions kept at the root of the file and referred to by `eventDefinitionRef` are read where they are used. On call activities, Camunda 7's `camunda:in` / `camunda:out` and Zeebe's `propagateAll…` attributes become `input`, `input_all`, `output` and `output_all`; the variables a thrown signal carries (`camunda:in`) become its `payload`. Scripts and conditions a file keeps in files of their own (`camunda:resource="classpath://rules/check.groovy"`) are taken from `resources` (file name -> text) of `process_create` and `process_import`. Several flows out of an activity are taken together, as BPMN says (`split: all`).
- **Imported with a remark:** choreographies and conversations, scripts in JUEL, conditions in a language nobody evaluates, a script or condition kept in a file that was not given with the import, a reference to an event definition the file does not hold, and what Camunda 7 has no counterpart for here: a business key other than the item's own reference, input parameters of a call activity (its own variables there, the called item's inputs here), `local` sources without such a parameter. A boundary event whose action is missing from the file is dropped, with a remark. The import dialog of the editor takes one file; `resources` are given through the API.
- **To other tools:** Tracegate's own expressions are written with a leading `=`, as FEEL is, so that other tools read them as expressions; where they use what FEEL does not have (`'text'`, `&&`, `not x`), those tools will not accept them.

**VSM.** Process steps with a data box (cycle time, changeover time, uptime, operators), inventory, supermarket, supplier, customer, production control and kaizen bursts, joined by push, pull, shipment and information flows. They can be wired to BPMN elements in the same diagram (`examples/delivery-value-stream.yaml`), and a VSM process step can have a command like any other action. In a BPMN export they are written as the nearest BPMN element with their real kind in a `tracegate:` attribute, so importing the file again restores them.

Every element, including edges and lanes, has a description.

## Notes and documents

Notes and documents attach to a gate, an action, any other node, or to the process or item as a whole. There are two levels:

- **On the definition** (`process_id`): guidance such as a checklist. It is shown for every item and is copied when a template is made from a process or a process from a template.
- **On an item** (`item_id`): evidence about that item at that state. It is tied to the stay during which it was added. The logs and artifacts of commands are attached here by the workers.

A document is an uploaded file, of any size, or a link. Nodes with attachments carry a badge on the diagram.

### Stored content and evidence

File content is kept once per SHA-256 under `blobs/cas/`, written by streaming: nothing is held in memory whole, and no database transaction is held while a file is read or written. Large files go in as a resumable upload:

```bash
curl -s -X POST $API/uploads -d '{"size": 734003200, "sha256": "<64 hex>"}'      # → { id, received: 0 }
curl -s -X PUT "$API/uploads/<id>?offset=0" --data-binary @trace.tar             # broken off? …
curl -s $API/uploads/<id>                                                        # → { received: n }: send the rest
curl -s -X PUT "$API/uploads/<id>?offset=<n>" --data-binary @<the rest>
curl -s -X POST $API/uploads/<id>/finish -d '{"item_id": "…", "name": "trace.tar"}'  # → the document
```

An upload survives a restart; a part sent from the wrong offset is refused with where to go on from; the length and SHA-256 declared are checked when it is finished. Downloads (`/api/documents/<id>/content`) stream, with range requests.

**Evidence is kept for good.** What an accepted result, a failed or doubtful attempt, a reconciliation or an answered external request cited is recorded as evidence: its role, SHA-256, whether Tracegate holds its bytes or only a citation, and the project, process, item, visit, operation, job, attempt or request and definition snapshot it belongs to (`evidence_list`). The record cannot be changed or deleted, nor can the document it names. Deleting the item or the process it is evidence for archives them instead: a running item is cancelled, nothing starts in or calls an archived process, and both are kept with their history, left out of lists (`item_list` with `include_archived: true` shows such items). Deleting a document or a process removes no content: content goes only when nothing refers to it any more, by collection.

**The journal is the proof of what was done.** Every change of state is recorded in it, in the transaction that makes it: each operation (the audit log, `GET /api/audit`, is the list of these), and each row written, changed or deleted of items and the states they went through, runs and their attempts, outside requests, evidence and receipts, locks held, decisions, notes and documents, definitions and their versions, as the row then was (worker lease keys left out, long texts by their SHA-256, kept in full beside the chain so that a report can be rebuilt at any moment). Entries form one chain per project (and one for the workspace's own things): each entry names its project, process and item, and its hash covers its content, the item it is about and the hash of the one before; the database refuses to change or delete an entry. `item_proof` (*Export proof* on an item's page) gives a run's proof: its project's chain, with the content of the entries about the run and the runs it called and only the hashes of the others, its evidence and receipts, and the definitions it ran on. An entry whose content looks like a credential (a key in a variable) is given by its hash only, and the proof says how many. `tracegate verify` checks a proof or a copy of the database: an entry changed, removed, moved or added breaks the chain there; in a proof, an entry about the run given without its content, or evidence, receipts or definitions listed otherwise than the journal recorded them, are found; in a database, a row changed or deleted behind Tracegate's back is found (a column added by a later version is checked from when it is first recorded). A chain cut at its end, or rewritten and hashed again from some point on, still holds together: that is what the journal heads are for. Each published revision carries the end of its project's journal; the publication service keeps every head it receives, after a withdrawal too, and the viewer offers them (*Everything in this revision*, *Journal*); a proof checked with `--heads` must go through each of them. The runs a proof is of are those it lists: one called run left out of the list with all its entries is not seen.

`storage_usage` (and the *Storage* panel on the *Status* page) shows what is kept, what is no longer referred to and what uploads are unfinished. `storage_collect` reports what it would remove (`dry_run` is the default), and with `dry_run: false` removes it, checking the references again in the transaction that removes it; content stored in the last hour is left alone. `document_verify` and `storage_verify` read stored content again and report anything damaged or missing, with what refers to it.

## Upgrading and backups

Everything is in the workspace folder: `tracegate.db` (one SQLite file), the content of documents and evidence under `blobs/` (`cas/` by SHA-256, `staging/` for unfinished uploads), and `workspace.json`, which says what the folder is (`"format": "tracegate-workspace"`, its version and the workspace's id). To back up while it runs, `workspace_backup` (`POST /api/storage/backup` with an empty or new `target` folder) copies the database as of one moment and every stored file it refers to, checking each, while collection waits. To restore, stop Tracegate, put the copy in the workspace's place and start it; `storage_verify` then says whether every file that is referred to is intact. With Tracegate stopped, copying the folder works too.

**0.3 starts afresh.** The desktop does not open a data directory of an earlier version, nor any folder that is not a workspace: it says so and changes nothing in it (no lock file, no table). Its workspace is in a new place (see *Quick start*), so an earlier data directory stays where it was, untouched. There is no import of old data.

## API

Every capability is a REST operation, described by `GET /api/openapi.json`.

```bash
API=http://127.0.0.1:8787/api
# create a process from a template, register a codebase with the variables its commands need
curl -s $API/templates
curl -s -X POST $API/templates/<template_id>/processes -H 'content-type: application/json' -d '{"name":"Port of the solver"}'
curl -s -X POST $API/items -H 'content-type: application/json' \
     -d '{"process_id":"<process_id>","name":"solver-core","variables":{"port_dir":"/srv/solver-rs"}}'
# see where it is, who it waits for and what needs attention
curl -s $API/items/<item_id>            # tracking.actions, tracking.jobs, tracking.problems, variables
# close a manual action, decide a manual gate
curl -s -X POST $API/items/<item_id>/states/close -H 'content-type: application/json' -d '{"actor":"pl"}'
curl -s -X POST $API/items/<item_id>/states/close -H 'content-type: application/json' \
     -d '{"outcome":"no","actor":"pl","note":"3 include files not mapped"}'
# start a step of an ad-hoc sub-process; send a message; offer variables to processes that start on a condition
curl -s -X POST $API/items/<item_id>/steps/start -H 'content-type: application/json' -d '{"step":"Read the diff","actor":"pl"}'
curl -s -X POST $API/messages -H 'content-type: application/json' -d '{"name":"withdrawn","key":"solver-core","ttl":"10m"}'
curl -s -X POST $API/conditions -H 'content-type: application/json' -d '{"variables":{"temperature":41}}'
# start an event sub-process by hand; import a DMN file and try one of its decisions
curl -s -X POST $API/items/<item_id>/event-subs/start -H 'content-type: application/json' -d '{"event_sub":"Cancelled","actor":"pl"}'
curl -s -X POST $API/decisions -H 'content-type: application/json' -d "$(jq -Rs '{source: .}' examples/dinner.dmn)"
curl -s -X POST $API/decisions/dinner/evaluate -H 'content-type: application/json' \
     -d '{"decision":"Beverages","variables":{"season":"Fall","guestCount":4,"guestsWithChildren":true}}'
# step in on a job, watch the workers
curl -s -X POST $API/jobs/<job_id>/retry -H 'content-type: application/json' -d '{"actor":"pl"}'
curl -s $API/workers
# attach evidence to an action, then read the status report
curl -s -X POST $API/documents/upload -F item_id=<item_id> -F node_id=cargo_checks -F file=@report.txt
curl -s $API/reports/overview
```

`GET /api/items/<item_id>` returns `tracking.actions`: for every open state who it waits for (`performer`: `person`, `worker`, `external`…), its job (with `recovery` for a protected command in doubt), its external `request`, what a person can do and which outcomes a gate offers. A pinned item also has `snapshot`. Mutating calls accept `actor` (or `author`), which is kept in the item's history and in the audit log (`GET /api/audit`). Every call carries the token of the run: `-H "Authorization: Bearer $(jq -r .token <workspace>/owner.json)"`.

## MCP

MCP is served by the desktop, on this machine only. It offers the same operations as tools (105 of them; sharing decisions, confirming, approving and settling a bypass, and people's keys are a person's and stay REST only, refused to an agent's call), with the same names and inputs as the REST API. Both are generated from one list in `backend/src/ops/`, and a test fails if they differ.

```bash
# stdio: the client starts `tracegate mcp`, which attaches to the running desktop (start it first)
claude mcp add tracegate -- /path/to/tracegate mcp
# or Streamable HTTP at /mcp, with the token of the current run (it changes at each start)
claude mcp add --transport http tracegate http://127.0.0.1:8787/mcp --header "Authorization: Bearer <token from owner.json>"
```

Documents are uploaded through MCP as `text` or `content_base64` and read back with `document_read`. An MCP client cannot be a worker: commands run only on the desktop's own workers. It can map and change processes, register items, close states and answer external actions.

## Chat

The desktop has a chat (the **Chat** button, top right) where you author processes with **Claude** or **GitHub Copilot**: ask for a process, or a change to one, and it reads and edits the workspace for you. It is an optional authoring aid, outside the engine: it runs only the public operations (the same ones as REST and MCP, never the workers' internal ones), and the engine knows nothing of it.

- **Every change waits for you.** Reading runs at once; each operation that changes something shows as a card in the chat (the operation and its input) and runs only when you press **Allow**. **Decline** leaves everything as it was and tells the model so. *Make changes without asking* lets one conversation make Tracegate changes on its own until you untick it. Every call is in the audit log with the source `chat`.
- **It knows Tracegate, and what you are looking at.** Both models are briefed on Tracegate itself: what it is, its vocabulary, its pages, and to answer from your workspace (reading it first) rather than in general. With each message the desktop also tells the model what you have on screen: the project chosen in the menu bar, and the process, template, item or page shown. The line *About: …* above the message box says which. So "add a review step to this process" or "why is this item stuck?" mean the one in front of you, and the model is told to work in the chosen project unless you name another. The desktop reads this fresh at each message, with the same public reading operations as the chat's own (a project's name, a process's nodes and flows, an item's open states, what they wait for and what needs attention). It keeps it short, at most 6,000 bytes: a large process is told by its first nodes, at most 30, and the model reads the rest with its tools. It is sent again only when it differs from what the model was last told (it leaves out what changes without the page reading any differently, such as a process's version), and it is never shown in the conversation as something you said. A process or an item that is no longer there is told as such; the message still goes.
- **Claude** asks `claude-opus-5-5` on the Claude API, with your own credentials: sign in with `ant auth login`, or set `ANTHROPIC_API_KEY`, before starting Tracegate. Tracegate keeps no key. The tool loop runs in the desktop rather than as a hosted agent (Managed Agents is the usual default for an agent on Claude) because its tools are operations on your own workspace, which only this desktop can run, and because each change has to stop for your approval in the middle of the loop. Answers come from Claude Opus 5.5 with adaptive thinking and streaming; if a safety classifier declines a request, the API retries it on a fallback model (`fallbacks: "default"`), and the chat says which model answered. The briefing is the system prompt: the same text in every request, marked for the API's prompt cache together with the tools. What you have on screen goes in the conversation instead, as a block of its own ahead of your message, so nothing already sent changes.
- **GitHub Copilot** uses the Copilot CLI you have installed and signed in to (`copilot login`; found on the PATH, or name it with `--copilot <path>` or `TRACEGATE_COPILOT`). Tracegate runs it as an Agent Client Protocol server (`copilot --acp`) and gives each conversation Tracegate as an MCP server, `tracegate mcp --chat <conversation>`: it reaches the running desktop through `owner.json` (no token is handed to Copilot), and every call it makes goes through the conversation, so a change waits for your approval there whatever Copilot asks itself. Copilot's own shell, file-writing and web tools are denied; it works in an empty folder of its own, outside the workspace, and any other tool it asks to use is put to you. Its protocol has no system prompt and it runs without custom instructions, so the briefing goes ahead of your first message, and what you have on screen ahead of a message whenever it changed; your own words are always last.
- Without a sign-in, or without the Copilot CLI, the chat says what to do; nothing else changes.

The chat's routes (`/api/chat/...`) are behind the same token and the same checks as the rest of the API, and are not operations: they are not offered over MCP or in OpenAPI.

## Reporting

- **Status** (the home page, `report_overview`): every item with its process, current state, who that state waits for and since when, progress, rework loops taken, attachment counts, last activity, and what needs attention. Protected work in doubt and requests waiting outside are counted apart, and pinned items are marked. The workers and the queue of each pool are shown next to it.
- **Process report** (`report_process`): per state the items there now, entries, rework entries and average time spent, the planned value-stream times and the measured lead time.
- **Campaigns** (the *Campaigns* page, `report_campaign`, GET `/reports/campaign`): what the runs of a campaign, or of a whole project, achieved. Runs are grouped by process, definition revision (the version a pinned run is pinned to, or the live one) and input epoch (the latest version of each declared input, or `initial`). *Execution* (not started, in progress, completed) is kept apart from *acceptance*: a run is **accepted** only when it is finished and every applicable obligation has a current accepted result; **refused** when one has a current result that is not accepted; **stale** when one rests on a replaced input; **blocked**; **partly accepted**; **pending**; or has **no obligations**, which is not counted as accepted. A run a person let past a step (see *Bypassing a mandatory step*) is **bypassed**, never accepted. Every figure opens to the runs, steps, receipts and attempts it is made of, each a link to the run at that state (`?visit=`), and its tooltip says its unit, denominator and what it leaves out (the report carries the same `definitions`). How things are counted, so that nothing is counted twice:
  - **Runs** are items. A run a call activity started (a *child run*) is counted in the group of its own process and marked as called, never also in its caller's.
  - An **obligation** is one mandatory action of one run, judged by its latest visit and receipt on the definitions the run is pinned to. A repeated action, a retry, a run again after a replaced baseline and a parallel join entered once per branch do not make more of them. Superseded and stale receipts are *earlier results*, not current ones; an obligation whose action closed without a result, or whose latest result was replaced by a later run, has *no current result*.
  - **Coverage** is obligations accepted over applicable obligations. An action a finished run did not reach (an alternative not taken), or that an open run can no longer reach, is not applicable. While an open run can still reach an action it has not reached, the denominator is not known: coverage reads *k of at least n: not known yet*, with no percentage. With no obligations at all it is *none to cover*, never 100%.
  - **Evidence** of each accepted obligation: held (Tracegate has the bytes and checked their digest), cited only (a locator and a digest someone gave), or none.
  - **Work**: attempts of commands, successful ones (completed, whatever outcome their result gave), retries (attempts after the first), failed attempts, rework (entries into a state beyond the first, not counting parallel joins and the runs of a repeated action), and the rounds of loops with a progress check, with progress (a round that leaves nothing unresolved is one) or without. **Remaining** is the latest unresolved measure of each progress scope that still has a run open, whichever run took it: a scope several runs measure (a campaign) is counted once, not once per run. Measures of different variables are kept apart, each with its own unit.
  - **Time**: elapsed is wall-clock from the first start to the last completion, or to the moment of the report while a run is open; task time is the sum of the stays in actions (parallel ones add up), not in a sub-process, a call or a repeated action, whose time is that of what is inside.
  - **Waits** (for a lock or a slot, an outside answer, a mandatory check, a timer) are the ones open at the report's moment; the history of each wait, with its start and end, is in its run's timeline.
  - **`as_of`** (an RFC 3339 time; the *As of* picker of the *Campaigns* page and of a process's *Report* tab, kept in the page's address) makes the report as it stood at that moment: the store is rebuilt from the journal as it was then (every row as its last entry up to that moment left it: a run made later is not there, one archived later counts as it was, each run on the definitions of then, results stale or superseded only from when they became so, the waits that were open), and the report is made on it by the same code, open intervals counted to that moment. `report_process` and `item_gates` take it too (a gate report as of a moment through the API and MCP; the item page shows its gates now). A moment still to come is now; one before the workspace was made is refused. Published revisions keep the reports of when they were taken.
  - Archived runs (a deleted run that evidence or receipts refer to is archived, not removed; the runs it called go with it) are counted like the others, and also in their own figure, `runs.archived`; wherever a run is listed under a figure, an archived one says `"archived": true` (*archived* on the page). `archived: false` (*Include archived runs* unticked, `archived=0` in the page's address) leaves them out; the report's `scope.archived` says which. A published revision carries the report of each campaign of its project and of all its runs (`report:campaign:{id}`, `report:campaign:all`), and each again without its archived runs (`…/without-archived`, the viewer's *Include archived runs*), worked out by the same operation with the moment the revision was taken as the time open work is counted to: the viewer shows the figures the desktop had then.
  - **Across projects.** *All projects* on the *Campaigns* page (`report_campaign` with no campaign, project or process) is the report of each project at one moment, merged: counts and outcomes added, coverage worked out again from the added counts, elapsed from the earliest start to the latest end (never added), task time added, the groups side by side, each naming its project; `scope.projects` lists the projects, each with its moment. The publication service keeps the latest published report of all the runs of each project (both forms, with and without archived runs) in its database, and gives a reader the merge of those of every project the reader holds a session of (`GET /api/view/reports/campaign`, `?archived=0`; the viewer's *All your projects*, where a run of another project opens in that project): the same merge (`tracegate_types::report::merge`), each project as of when its latest revision was taken, which the report says. A project whose link is revoked, whose session ended or that was withdrawn is left out from the next request on; with none left, the service refuses. A merge is kept, by the projects and revisions it is made of, until one of them publishes again or is withdrawn.
- **Item page**: the item on its diagram. The current state is ringed and pulses, pending states are dashed, the traversed path is green with a count on edges and states travelled more than once, and unreached states are dimmed. Next to it: what happens next and who does it, the jobs with their logs, and the item's variables. The **History** tab lists every event with who did it, the engine and the workers included.

## Repository layout

```
backend/src/model.rs      graph model, the BPMN and VSM kinds, commands and conditions
backend/src/engine/       the engine: states and scopes, events, jobs, called items, and what is derived from the log
backend/src/expr.rs       the condition language
backend/src/feel/         FEEL: parser, values, built-in functions
backend/src/dmn.rs        DMN files: reading them, evaluating their decisions
backend/src/decision.rs   decision tables: hit policies, in Tracegate's own form or FEEL
backend/src/calendar.rs   cron expressions, durations with months and years
backend/desktop/          the desktop (library `tracegate_desktop`) and the program `tracegate`: owns a workspace, its workers, the Linux tray, the icons, the shell seam
backend/app/              the app `tracegate-app`: the desktop in a window (tao, wry), the tray on macOS and Windows, Quit's question, start at login
backend/chat/             the desktop's authoring chats (Claude, GitHub Copilot): outside the engine, through the operations
backend/share/            the optional sharing service `tracegate-share` (never runs a process)
backend/types/            types shared by the runtime and the sharing service
backend/src/worker/       the desktop's workers: run commands; tree.rs stops a command whole
backend/src/owner.rs      owner.json, and the client that attaches to the running desktop
backend/src/contract.rs   result envelopes: what is checked before a result moves an item on
backend/src/snapshot.rs   pinned definitions: snapshots, their manifest and SHA-256 checks
backend/src/ops/          the operations: the single source for REST, MCP and OpenAPI
backend/src/http.rs       REST routes generated from the operations, access token and sign-in
backend/src/mcp.rs        MCP tools generated from the operations
backend/src/bpmn.rs       BPMN 2.0 XML import and export
backend/src/layout.rs     automatic layout, and the drawing: the line of every flow and the place of every name
backend/src/publish/      sharing on the desktop: revisions (build.rs), checks for credentials (scan.rs), the sender (send.rs), the credential store (secrets.rs)
third_party/dmn-tck/      the DMN Technology Compatibility Kit, a git submodule (only the tests read it)
frontend/src/diagram/     canvas, node shapes and edges
frontend/src/pages/       status report, process editor, item page
frontend/src/viewer/      the read-only viewer the publication service serves (viewer.html)
frontend/src/execution/   what the desktop and the viewer both show of a run, from props only (no requests, no actions)
examples/                 templates and the DMN file added by --seed
e2e/                      end-to-end checks
e2e/feel/                 the comparison of Tracegate's FEEL with another implementation
```

## Release candidates

`.github/workflows/ci.yml` runs the tests on Linux, Windows and Intel macOS (`macos-15-intel`), with formatting, Clippy, a Windows cross-check (also linted) and the web UI's build, and on Linux the app's check (`e2e/tray.py`, on Xvfb), on every push and pull request. On a push to `main`, once all of that passes, it calls `.github/workflows/candidates.yml`, which makes a release candidate from the archives of `.github/workflows/package.yml`: version `<major>.<minor>.<build>`, the major and minor from `backend/Cargo.toml` and the build the CI run number (so `tracegate --version` and the health endpoint say which build it is). It builds portable x64 archives, `tracegate-<version>-windows-x64.zip`, `tracegate-<version>-linux-x64.tar.gz` and `tracegate-<version>-macos-x64.tar.gz`, each with the app and the `tracegate` program, the built UI in `ui/` (on macOS all inside `Tracegate.app`, with its icon and a `tracegate` link beside it), the examples, README, LICENSE and NOTICE, and a `.sha256` file; each archive is unpacked and started on its own platform before it is kept (`packaging/smoke.sh`). The smoke test also reads the Windows programs' icon (`packaging/exe-icon.py`), checks that `Tracegate.app` is whole, and starts the app hidden (as at login, on Linux on Xvfb): it serves its UI, shows its icon in the menu bar (macOS) or the notification area (Windows), shows its window with the UI when started a second time, and stops when asked, letting its workspace go (on Windows it is ended by force). It then tags the commit `v<version>` and publishes the archives with `SHA256SUMS` as a GitHub release, marked latest. Each archive also gets a signed build provenance attestation, which shows that this repository's CI built it from the tagged commit: `gh attestation verify tracegate-<version>-linux-x64.tar.gz -R DisciplinedSoftware/tracegate` checks a download (the GitHub CLI fetches the attestation itself). The release is made with the repository secret `RELEASE_TOKEN` when it is set: a fine-grained personal access token for this repository alone, with *Contents* and *Workflows* read and write. GitHub's built-in token is refused when it tags a commit that later commits on `main`, changing workflow files, have already passed; without the secret such a build is not released. Nothing is signed: Windows SmartScreen and macOS Gatekeeper warn about the program (on macOS, `xattr -dr com.apple.quarantine Tracegate.app` after unpacking, or *Open* from the Finder's context menu). On a push to any other branch, CI runs `package.yml` alone: the same archives are built and started on the three platforms, and nothing is published. `packaging/package.sh <platform> <binary> <out dir>` builds the same archive locally.

## Tests

```bash
cd backend && cargo test    # engine rules, every BPMN element, conditions, jobs and their failure cases, a real worker
                            # running commands, rework loops, templates, editing as code, BPMN round trips, REST/MCP parity
                            # and the DMN compatibility kit (a git submodule; fetch it once, see below)
bash e2e/run.sh             # builds everything, then checks REST, MCP, execution with a crash and restart, FEEL against
                            # another implementation, and the browser UI
git submodule update --init --depth 1 third_party/dmn-tck      # once after cloning: the DMN compatibility kit
CAMUNDA_MODELER=/path/to/camunda-modeler bash e2e/run.sh        # also opens every export in Camunda Modeler itself
```

FEEL and DMN are checked against two references that are not Tracegate's own: the DMN Technology Compatibility Kit, of which all 116 cases of conformance level 2 and all 3321 cases of level 3 pass (numbers are compared as the kit's own runners compare them, to 0.00000001, because the kit writes some expected results rounded), and the `feelin` interpreter, with which 359 of 382 expressions agree. The 23 others are listed in `e2e/feel/known.mjs`, each with the clause of the DMN standard that settles it, and `e2e/feel/run.mjs` fails on any difference that is not listed. The kit is part of the repository as a git submodule, `third_party/dmn-tck`, pinned to the commit these numbers were counted on; `cargo test` runs it and fails when the submodule has not been fetched (`DMN_TCK_SKIP=1` leaves it out). The checkout is about 430 MB, most of it the kit's own documentation; only `TestCases` is read.

The tests of the desktop runtime: `tests/store.rs` (a store of an earlier version, `tests/fixtures/`, and other folders refused unchanged; one owner per workspace; projects, campaigns and their scoping; a running command after a restart), `tests/offline.rs` (a nested sub-process with a call activity, a two-hour timer and a command: the desktop stops during the wait, the clock moves on, it starts again and the run ends with its history), `desktop/tests/desktop.rs` (the program itself: one owner, the token, a foreign host, the one-time sign-in, a second start, `seed` refused while it runs, MCP over stdio attached to it, a clean stop; and `--remote`, covering:
- refused without TLS and a name, and not turned on from the environment;
- a default run with no address for others;
- with a certificate made for the test, an answer over TLS only, the token needed, other host names refused (this machine's too) for the API, MCP and the UI's files;
- `sign-in-link` giving a one-time link whose cookie is `Secure`, while the loopback address keeps refusing the public name.) `share/tests/boundary.rs` (the sharing service depends on no runtime crate and serves no execution route) and `chat/tests/` (the chats with no model service: a scripted model drives the real Claude loop to create and edit a process, each change waiting for an approval, declined ones not made, internal operations and cut inputs refused, every call audited as `chat`, the chat routes needing the token; the Messages API request checked against the SDK's mock transport, with a fallback, an answer cut short and the step limit each followed by another turn; a stand-in ACP agent for Copilot; the `tracegate mcp --chat` bridge over real HTTP; what the models are told: the briefing, and what the person has on screen, read again at each turn, told only when it changed, bounded for a process of 400 nodes, said to be unreadable when its ids name nothing, never in the conversation's events, leaving no audit entry, and for Claude outside the system prompt, with every earlier message sent again unchanged). Stored content and evidence: `tests/large_upload.rs` (an 80 MiB file over HTTP, more than documents could once be: the connection drops 30 MiB in, the owner restarts, the upload goes on from where it stopped, a part from the wrong offset is refused, the declared digest is checked, the file comes back whole and by range, the process's peak memory grows by a few MiB; the same content again is kept once; a wrong digest is refused; one damaged byte is found) and `tests/evidence.rs` (evidence of a result, a failed attempt and a reconciliation kept with where it came from; neither deleting the document, the item or the process, nor a cascade or a change in the database underneath, nor collection removes it; unreferenced content goes only by collection, after its grace period and a dry run; content kept the earlier way is moved on opening), with citations, `file://` evidence under an approved folder, a changed file and a path out of the folder in `tests/contracts.rs`. Strict processes: `tests/gates.rs` (two branches and a final join: one baseline replaced while the other branch's check runs, so only that branch's results go stale, transitively; the late result from the old baseline is kept and does not let the join fire; closing by hand, picking the way out of a gate and starting a held step are refused or prove nothing; revalidation, a failing one included, restores eligibility with the old receipts kept; queued work on stale proof not handed out; staleness reaching a called process, and its recovery in order; a sub-process or a call closed by hand, a boundary event fired by hand, a terminate end and a revalidation run closed by hand finding no way to the end; the same inputs giving the same fingerprint; declarations refused when authored; receipts that cannot be deleted or rewritten underneath; each of these checked to fail when its rule is taken out) and `e2e/gates.mjs` (the item page's checks and **Run again**). Bypass: `tests/bypass.rs` (off by default, the nearest setting winning and a project's forbidding winning over all; an agent asking and refused, by the runtime, every step that is a person's; the name typed exactly; the same person approving in a step of its own, another person with a role, and a desktop with no one else saying so first; a failed action, a result held back because its input changed while it ran, a step closed by hand keeping the run from completing, a paused loop and an end with units unresolved, each let past; approval refused when the step moved on, a bypass lapsing when what it waived changes and what was let past it going stale; never accepted, counted apart, also through a call; journaled, in the proof and checked, one changed or left out found; refused and withdrawn requests; a request stopped when the project forbids bypass; a loop's check bypassed and the same step's proof still owed; a failing command and a request never answered closed by hand, then bypassed; a call cut off in its caller, still owed after the run is looked at again, then bypassed; a run with one archived, not deleted; each of the lapse, staleness and counting rules checked to fail when taken out), a bypass pending then approved in `tests/as_of.rs`, a reason with a secret in it blocking publication in `tests/publication.rs`, and `e2e/bypass.mjs` (the Bypass page, the three steps on the item page, another person approving, the report, the diagram and the viewer). People's keys:
- `src/webauthn.rs` checks a ceremony recorded from Chrome, with tampered copies refused, plus an RS256 and an EdDSA signature.
- `tests/person_keys.rs` covers:
  - the first key on the session, a later key only with a touch, and a person's first key with an owner's;
  - a touch refused for another request, another key, a counter going back or the same touch sent twice, or from the address for other machines;
  - the desktop's own callers not asked;
  - the policy set only with an owner's key;
  - recovery codes good once, for their own person, and never kept in the journal or audit log;
  - `reset-keys` letting a first key in again, while keys removed over REST do not.
- `tests/step_up_http.rs` runs the exchange over HTTP.
- `tests/bypass.rs` covers:
  - who touched acting, whatever name the call gave;
  - another person's approval as another key holder;
  - the proof's touches checked offline back to the first key;
  - a changed signature, person, key, touch or policy, and a touch left out, each found;
  - a proof still holding after keys change (a key added with a recovery code, one removed);
  - a bypass whose entries are withheld said to be unchecked;
  - `verify` on a copy of the database checking the touches, a changed signature found.
- `desktop/tests/desktop.rs`: `reset-keys` refused while the desktop runs.
- `e2e/keys.mjs`, on a desktop of its own with Chrome's virtual authenticators:
  - keys added at localhost, and recovery codes shown once;
  - the token alone refused, Ann confirming and Bob approving with their keys;
  - `tracegate verify` on the proof, an edit found, and the proof verified again after keys change;
  - a key removed, and a lost key replaced with a code;
  - sharing asking for a touch. Locks and capacity: `tests/locks.rs` (three projects, two writing one target spelled two ways and one another: mutual exclusion, the unrelated one going on, the waiting one's reason and place; readers together, a writer after them, a later reader after the writer; one capacity limit across a command, a called item's command and an external request, lowered without stopping anything; a protected writer in doubt across a restart holding off a conflicting one until a person releases it, and an ordinary writer whose worker was lost run again as the same operation; four claimers at once; declarations and needs refused early; a cancelled writer holding until its worker says it stopped, and a deleted one until a person releases it; a protected one until settled; work given out again keeping its place and no longer in doubt; waiting work keeping every resource it needs; directories covering what is inside them, worktrees being paths; and in `tests/tree.rs`, a real worker letting go once it stopped the command's whole tree) and `e2e/resources.mjs` (two external writers and the Resources panel). Runs and artifacts: `tests/pause.rs` (a paused run's commands kept from the workers while another run's go on, the older job keeping its place; a running command finishing and its result taken, what follows waiting; hand moves refused; a called run paused with its caller and resumed with it; a message taken while paused and an outside request not handed out; stop cancelling what is open, a called run and a strict run ending with it, a protected command that ran left to settle; a stopped run counted as partial, never accepted, with what was ahead of it owed; refusals; pauses and stops journaled; a workspace made before pauses opening and verifying), `tests/pause_timer.rs` (with a moved clock: a timer that came due while paused firing at the resume), `tests/asks.rs` (a step refusing to close before what it asks for is there, over the operations whoever calls; an optional one not holding it; the hand-ins as `<node id>.evidence`; a later step shown the latest of a name, also one a command's result left as evidence of that role; a rework stay asking anew; a hand-in of a closed step not removable; every refused declaration; a workspace made before artifacts opening; statements to confirm and short answers required with the close, kept as `<node id>.answers` and said in the history, an answer to what is not asked refused, a stay given nothing keeping nothing of the one before), `tests/given.rs` (with a real worker: a command reading the artifact its step uses as a file whose name cannot leave the job's folder, a link given as its address, the job naming the bytes before any worker has it; a stored file changed behind Tracegate's back failing the attempt before the command starts; a command that waits to be started asking for a file, not started before it is there, refusing a link, given the file and sending a refused one back to a stay that asks anew, `<node id>.handed` naming the bytes, under a result contract too and whatever the command reports; nothing handed in or taken back while the command has it; a failed check taking another file and run again on it, and not run again on nothing; a protected command's job naming what it is given; a checked step closed by hand saying so; every refused declaration) and `e2e/guided.mjs` (in the browser: Run on the guided example, a step held until its file is handed in, a gate shown the earlier file and given a link, no pause or stop on a run that waits for a person, a pause over the API refusing the decision in the page and over REST, resume, an optional artifact; a run waiting at a timer paused, resumed and stopped, from its page, its row of the Items tab and its process's card; Run asking for a variable, a command's evidence shown to the next step; the editor's artifact fields saving). Progress checks: `tests/progress.rs` (1,001 issues through a loop of a command, an external action and a gate a worker evaluates, and 1,001 rounds of a called process, past the five-run limit, which still stops the same loop without a check; a stalled loop, an oscillation, a timestamp-only change, a changed state with a flat measure, a missing measure and an outstanding refusal each pausing with their reason; checking again or going round by hand not lifting a pause, a correction lifting it; a restart, a deleted item, a new item and a lost delivery not resetting the count; new inputs from outside starting an epoch while the loop's own cannot; the ceiling; a loop of failing runs sent round by an error boundary; an embedded sub-process; a stopped loop not letting the item run on past it, even closed by hand; a held call, sub-process and strict mandatory action resumed; a step of the loop writing an input; refused declarations) and `e2e/progress.mjs` (a paused loop resumed from the item page, and the editor's explanations). Sharing: `share/tests/publication.rs` (the service alone: a link opens its own project only and stops working mid-session when revoked, also for a file; each request checks the link and the project again, not only its session; rotation, withdrawal and publishing again; a revision shown whole or not at all, an upload resumed, a lost acknowledgment answered with the same receipt, other content under a shown number, an out-of-order revision, a wrong digest and an object not in the manifest refused; one publisher's objects and projects out of another's reach, a revoked publisher; the storage limit) and `tests/publication.rs` (the desktop against a real service in the same process, stopped and started again on the same port: an upload cut off, the desktop and the service restarted, a newer revision replacing one not sent, revisions shown in order, readers seeing the old one until the new one is complete, the published state the same as the desktop's, a pinned item's definitions published, no command run by publishing; a lost commit acknowledgment and a chained parent, a conflict with another installation and its repair; a password blocking a revision and fixed, evidence withheld or published by review, the storage limit, missing bytes; a revocation made offline, pending, then confirmed and the open session ended; pause, automatic sharing, stop, withdrawal; sharing operations not offered to agents; the published history and evidence read through a link with the desktop and its workspace gone; automatic sharing building nothing while nothing changes) and `e2e/sharing.mjs` (the Sharing page, a link opening the viewer in another browser, the secret leaving the address bar, a failed attempt and every record of the revision, an older revision with the item still open, a blocked revision not reaching the viewer, a finding decided not secret, revocation ending the open viewer, withdrawal). Nested processes: `tests/nested.rs` (an exclusive choice, a sub-process with an interrupting boundary event, a parallel fork and join and a repeated call activity, round-tripped through YAML, JSON and BPMN, run pinned, edited while its item keeps its definitions and history, its history read one scope and one page at a time, and published with pinned diagrams and history pages), `tests/structure.rs` (grouping and ungrouping keeping ids and what the process does, through BPMN too, a preview saving nothing, every refusal with its reason, an item in the way, a move into a frame) and `e2e/nested.mjs` (the outline with the keyboard, closing a sub-process, breadcrumbs, focus, search, a refused grouping, a grouping previewed, applied, undone and redone, a process calling itself, a link to one run of a repeated action on the desktop and in the viewer, the pinned diagram and the flow not taken, and opening that run loading one published record). Campaigns: `tests/campaign.rs` (a campaign with a command failed and retried, two parallel branches, an alternative not taken, a baseline replaced while its check runs and the check run again, a finished run whose result went stale afterwards, an open run with an action still ahead, and called child runs: every count against numbers worked out by hand, none counted twice; an empty campaign and a project of runs with no obligations reporting an empty denominator, the open run an unknown one; the published report equal to the desktop's at the moment the revision was taken, and nothing of another project published; a mandatory action in an event sub-process undecided while its run is open; rounds of a progress-checked loop, a finished round among them, and what remains of a scope two runs measure counted once; a writer waiting for another's lock and a request waiting outside; each counting rule checked to fail when it is changed), `tests/campaign_time.rs` (with a moved clock: parallel stays adding up in task time and not in elapsed time, a call's stay left out and its child's time counted in its own group, an open run counted to `as_of`, an `as_of` that is not a time refused) and `e2e/campaign.mjs` (a real worker retrying a command; the desktop's Campaigns page and the viewer showing the same figures, a figure opening to its run at that state, a run opening from the report). The engine's tests pass both when built alone and in the workspace, where a dependency of the chats turns serde_json's `preserve_order` on: where the order of an object's keys matters (assignments of a script task, a decision's single entry, FEEL contexts, BPMN export, fingerprints) it is the order of the names either way. Earlier: `tests/pinning.rs`, `tests/contracts.rs`, `tests/protected.rs` (among others: a side effect followed by the loss of its worker is not repeated after a restart, a retry asked for or a late report), `tests/tree.rs` (a command's children and grandchildren, from a path with spaces, stopped on cancel, time limit, shutdown and lost lease, and nothing else touched; on Windows, also when the worker is killed outright), `tests/external.rs` and `tests/external_restart.rs` (a request that survives a restart and three days of a moved clock without a worker, driven over REST and MCP), and `tests/examples.rs`. On Windows, `cargo test --target x86_64-pc-windows-gnu --test tree` runs the process-tree tests; under Linux they can be run with Wine (`CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine`).

`e2e/run.sh` starts the desktop with one worker on a throwaway workspace (every check carries the token of its current run, `e2e/auth.mjs`) and checks, among other things: the porting scenario with its rework loops, uploads and downloads, the BPMN exports against `bpmn-moddle`, the MCP tool list against the REST operations using the official MCP client over HTTP and stdio, an MCP client that cannot take a job stepping in instead, concurrent writes over stdio and REST, the executable example running to its manual action, twelve jobs each run exactly once, the desktop killed in the middle of a job and started again, a cancelled job being stopped, access (loopback only, the token, the one-time sign-in, one desktop per workspace, no worker operations outside), the second example with its multi-instance action, sub-process and boundary events firing on real timers, an interrupting boundary timer stopping a running command, call activities with child items, signals and an event-based gate, the third example with its script, decision table, ad-hoc sub-process, complex gate, cancelled transaction and event sub-processes, a JavaScript script task run with `node`, a timer start event creating items by itself, a kept message, conditions in JavaScript and Python evaluated by `node` and `python3` on the worker (on flows, and those of a loop, a completion and conditional events; in Groovy too when `groovy` is on the `PATH`, otherwise that part says it was skipped), a parallel start that waits for both of its messages, a conditional start seen by the clock, a cron timer firing every second, items created by a receive task and by an event-based gate, each run of a multi-instance action undone by its own command in an event sub-process started by hand, the fourth example with its DMN decisions and FEEL, the exports rendered by `bpmn-js` (and, with `CAMUNDA_MODELER` set, opened in Camunda Modeler), Tracegate's FEEL compared with `feelin`, reliable execution (the evidence example routing each declared outcome on pinned items that keep their diagram after an edit; a protected command whose desktop is killed with SIGKILL right after its side effect, left in doubt after the restart and run by nobody again, then confirmed with evidence in the browser's reconciliation form; an external request taken over MCP, acknowledged and answered over REST, replayed with the same receipt, and shown on its item page; the overview's *In doubt* and *Waiting outside* tiles and pinned marks; an external action with its contract, a protected command and pinning set in the process editor and found saved), and in the browser the tracking indicators, closing manual actions and gates, attaching notes, and editing by diagram and by code. The browser also measures what it drew, on process pages and item pages: no flow through a node, a name, a title or a badge, no two flows drawn as one line, no crossing in the seeded examples. The chat is checked in the browser with a stand-in for the Copilot CLI (`e2e/fake-copilot.mjs`) that reaches Tracegate through the real `tracegate mcp --chat`: its reads run at once, its change waits for Allow and is not made on Decline; it is briefed with the first message only, and told the page, then the process, that the browser shows, as the *About* line says. The app (`tracegate-app`, `e2e/tray.py`) is checked on a session bus that starts nothing (`e2e/session-bus.conf`) and a display of its own (Xvfb, or GTK's Broadway), where the check plays the panel: started hidden, as at login, its icon registers (also with a panel that comes up after the app), its menu is read, *Open in the browser* gives the browser a new sign-in link, *Start at login* writes and removes the autostart entry (in a folder of the check's own), a second start shows the running app's window signed in to the UI, and *Quit Tracegate…* answered no keeps it while answered yes stops it, even while a connection is open, and lets the workspace go; stopped by the system (SIGTERM) while the real question is open, it ends all the same (`TRACEGATE_APP_CONFIRM` answers the question in tests; it may name a file that holds the answer, where `ask` shows the dialog). The browser check uses the installed Google Chrome (`E2E_BROWSER_CHANNEL` selects another Playwright channel).

## Limits

- **Sharing.** Published revisions are copies: what a reader downloaded stays with them after a revocation or withdrawal. The checks before publication find credentials by their shape, every secret this desktop holds (by exact match), and long random-looking strings; a secret this desktop does not hold that reads like ordinary words (a short password in a free-text note) is not found, so publish only projects whose notes and evidence you would show. The publisher credential is kept in the system's credential store, which the tests replace with one in memory: the real stores (Secret Service, Keychain, Credential Manager) are not exercised by the tests. A revision is a snapshot as of when it was taken: the time spent in a state still open is counted to that moment. The audit log of each process is published up to its latest 1,000 entries; the history of items, their attempts, evidence and receipts are published whole. An item pinned to a version that has changed since is drawn on its pinned version (published once per distinct diagram, as `pinned:` records); an item that is not pinned is drawn on the process as it is now. An item's history is published as pages of states per scope (`trace:` records, 500 states a page).
- **One person, one machine, by default.** The token keeps out other programs and web sites, not other users of the same account: whoever can read `owner.json` can do everything that asks for no touch. With `--remote`, so can whoever on the network holds the token (see *Other machines*). There are no user accounts. `actor` is whatever the caller says, except where touches of people's keys are asked for: there the person whose key signed acts. With touches off, "another person" is a rule people keep, not one the desktop can enforce against someone who types another name. Keys do not stop a program running as the same user from editing the database or the UI's files (see *People's keys*). The passkey checks run against keys made in software and Chrome's virtual authenticator (and one ceremony recorded from Chrome), not against a hardware key. Whole ceremonies are tested with ES256 keys; RS256 and EdDSA are tested at the signature only.
- **A proof with withheld entries.** An entry about the run that holds what looks like a credential is given by hash only, and `verify` cannot compare what it held. For a bypass, that means who confirmed and decided it, and with which touches, go unchecked in the proof: `verify` says so. Verifying the workspace itself (`tracegate verify <workspace>`) compares the bypass with its journal there, and checks its touches' signatures.
- **What remains of BPMN.** Choreographies and conversations are not executable in BPMN itself and are not drawn. An event that throws several definitions throws at most one of error, cancel, terminate, compensation and link. Cron expressions are worked out in UTC. A start that needs several events remembers them per correlation key for as long as the process keeps that start; an event without a key counts for every key, and completes the set that has waited longest.
- **FEEL and DMN.** Numbers are decimals of 34 digits inside FEEL, but a number that leaves FEEL as JSON keeps at most what a 64-bit float holds. Functions written in Java (`external`) are worked out without Java for a fixed list of `java.lang` methods; any other method, and PMML, gives `null`, with a remark at import. Two times are equal when they are the same second. Text needs double quotes in FEEL, and `'a'`, `&&` and `==` are errors there: an expression written for Tracegate's own language may stop being valid when a `=` is put in front of it.
- **Scripts and scripted conditions run on workers.** A script needs its interpreter installed where the worker runs, and reads and writes variables through `$TG_VARIABLES` and `$TG_OUTPUT`, not through an `execution` object as in other engines. Conditions in JavaScript, Python or Groovy are evaluated by a worker wherever a condition is written, with two exceptions that must be in Tracegate's language or in FEEL: the conditional start event of a process (no item exists yet) and the activation condition of a complex gateway (the engine works it out while paths arrive). A gate whose flows are scripted in two different languages asks no worker; the validation says so. JUEL is read as far as operators go (`${amount gt 100 && !empty name}`); method calls in it are not. The Groovy path is run by `e2e/rest3.mjs` when `groovy` is on the `PATH` (Groovy 6.0.1 when this was written); without it that part is skipped, and the check says so.
- **Choices where BPMN leaves room.** A plain sub-process shares the item's variables unless `own_variables` or a data object with a `variable` says otherwise. A message nobody waits for is kept only when its sender gives a `ttl` or Tracegate was started with `--message-ttl`. A conditional start event is looked at when variables are offered (`condition_publish`), or by the clock with `check_every`; it does not watch the variables of other items. A gate that has asked a worker for the conditions of its flows is not asked again when variables change by themselves, only when a person changes them or lets the engine check again (the conditions of events, loops and completion are asked again whenever what they read has changed).
- A parallel join waits for every incoming flow, as BPMN says. If one of them can never arrive (for example it sits behind an exclusive choice), the item stays waiting there.
- **Commands run under `sh -c`** on Linux and macOS, and under `cmd /C` on Windows. The worker's process handling is tested on Linux, and on Windows only under Wine so far; see *Stopping a command* for what is and is not reached.
- On Linux and macOS a command that is running when Tracegate is killed outright (`kill -9`, power loss) is not stopped with it. An ordinary job is run again when Tracegate starts again, so it may run twice: ordinary commands should be safe to repeat, and those that are not should be `protected`.
- Only loops that run commands are stopped after `max_runs`. A loop made of timers and gates alone repeats for as long as its conditions say, and a timer start event or a repeating timer without an end keeps firing (at most once a second) until the process is changed or the item completes.
- Workers ask for work every half second rather than being pushed to, and one SQLite file holds everything.
- A job keeps the command it was queued with. Editing the diagram changes later jobs, and a retry prepares the command anew (a protected one keeps what it was queued with; a pinned item takes it from its snapshot).
- Timers fire while Tracegate is running, within about half a second of their time; one that came due while it was stopped fires when it starts.
- **Bypass.** A publication service older than this version merges reports across projects without counting bypassed steps in the coverage denominator: run the service of the same version as the desktop. The upgrade of a workspace made by the previous version was checked by hand (two projects, one left untouched: `verify` with both versions, reports as of a moment before the upgrade unchanged), not by a test in this repository.
- **Across projects**, a reader's merged report counts the projects whose links were opened in that browser, each as of its own latest revision, so their moments differ (the report lists them). A session opened before this version counts once its link is opened again.
- **Reports as of a moment** are rebuilt from the journal, so a workspace made before it kept everything (an earlier version of Tracegate) has them only from when it first opened with this one; an earlier moment is refused and says from when. What the journal does not keep is taken as it is now: the workspace's settings, the workers, the records of files, and when a worker's lease runs out (a command that had stopped reporting is counted as running until the engine took it back). A rebuilt report reads the whole journal up to its moment: a few hundred milliseconds for a few thousand entries (the last moment rebuilt is kept, so the reports of one moment rebuild once). Each long text is kept in full once per different text: one that changes often (variables over 4 KiB changed at every step, a large diagram saved often) adds a copy each time.
- **Artifacts and commands.** A command is given the artifacts its step `uses`, and those handed in to it when it waits to be started, as files; a link is given as its address only and never fetched. A command that starts by itself cannot ask a person for anything, a checked step asks for files only, and a gate runs no command of its own: the check is a step before it. A pause is of one run; there is no pause of a whole process, and start events of the process go on creating runs.
- There is no undo for closing a state. Corrections are made by continuing along the process or by editing it.
- The editor selects one element at a time on the canvas; several steps are chosen together in the outline, to group them. Undo covers the changes made in the editor since the process was opened, not those made elsewhere (the Code tab, the API, MCP, the chat).
- Notes and documents attached to an element stay stored when the element is removed. They are no longer shown on the diagram, remain listed by `note_list` and `document_list` for the process, and show again if an element with the same id is added.

## Licence

Copyright 2026 Disciplined Software. Licensed under the [Apache License, Version 2.0](LICENSE); see [NOTICE](NOTICE).
The DMN TCK in `third_party/dmn-tck` is a git submodule under its own licence.
