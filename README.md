# minipaw

> 中文版：[README.zh.md](README.zh.md)

`minipaw` is a tiny Rust command-line agent for constrained Debian-based systems. It pairs a small local LLM (the **primary**) with an optional large remote LLM (the **advisor**), classifies every incoming message into one of three intents, and runs a short tool-calling loop to answer it. In learning modes the unselected model is also run as a **shadow** so divergences can be logged and used to auto-refine prompts.

The default build produces a Rust executable. SQLite is an optional native dependency. No additional language runtime is required by minipaw.

## Quick start

```sh
cargo build --release
./install.sh                # installs to $HOME/.minipaw and runs onboarding
minipaw config check
minipaw task new "what is 2 + 2?"
```

`install.sh` copies the release binary, seeds `SOUL.md`, `skills/`, a placeholder `minipaw.json`, and the SQLite memory store under `~/.minipaw/`. Override with `MINIPAW_HOME=/path ./install.sh`.

## Architecture

```
                  ┌──────────────────────────────┐
incoming text ─►  │  classify_message (primary)  │  →  minihow | miniwhy | miniwhat
                  └──────────────┬───────────────┘
                                 ▼
                  ┌──────────────────────────────┐
                  │ choose_executor (mode+route) │  →  primary | advisor
                  └──────────────┬───────────────┘
                                 ▼
                  ┌──────────────────────────────┐
                  │   run_session (EXEC / DONE)  │  →  trace + memory write
                  └──────────────┬───────────────┘
                                 ▼  (training / trial only)
                  ┌──────────────────────────────┐
                  │  run_shadow + record_diverge │  →  optional auto-adjust
                  └──────────────────────────────┘
```

### Message classes

The classifier picks one of three intents and renders the matching system prompt:

| Class      | Intent                                                      | Tool access |
|------------|-------------------------------------------------------------|-------------|
| `minihow`  | execute something, do arithmetic, read live system state    | yes (`EXEC:` / `DONE:`) |
| `miniwhy`  | reason / analyze / explain                                  | no (free-form answer) |
| `miniwhat` | recall a static fact or definition                          | no |

Prompts live in `<runtime_home>/prompts/{minihow,miniwhy,miniwhat,adjust-meta}.md`. The runtime auto-seeds defaults on first launch.

### EXEC / DONE loop

A `minihow` turn drives a short loop: the model emits either `EXEC: <shell-ish cmd>` (we dispatch through the tool runtime) or `DONE: <answer>` (we stop). Loop detection suppresses repeated identical commands, and the loop is capped by `MINIPAW_MAX_SESSION_STEPS`.

### Skills

`<runtime_home>/skills/*.md` are small markdown files with YAML frontmatter declaring a name, terms, and an optional `exec:` template. If user input fuzzy-matches a registered skill and the classifier picked `miniwhat`, the class is auto-upgraded to `minihow` so the EXEC loop can invoke the skill.

### Primary, advisor, modes

Configure two LLM endpoints. The advisor is optional; without it everything routes to primary.

- **Training** — advisor answers everything; primary is shadowed for telemetry.
- **Trial** — route per class (configurable), but always shadow the unrouted model and log divergence.
- **Work** — pure routing, no shadow, no auto-adjust. Production setting.

When training/trial detects a divergence, `adjust-meta` is rendered against the advisor; the parsed directive can append a numbered rule to the relevant class prompt (capped at 24 per class).

## Long-horizon primary tasks

`task long` takes a JSON goal, constraints, and optional independent acceptance checks. The primary plans a dependency graph and labels each step `what` (answer from notes, no tools), `why` (read-only inspection) or `how` (MiniHow with write access). A one-step plan routes the goal directly. The runtime persists each round and can run final checks as soon as the deliverables are ready. Failed checks guide the remaining steps or create a repair step.

```json
{
  "goal": "Read inputs and write a findings report.",
  "constraints": ["Preserve the original inputs."],
  "workdir": ".",
  "checks": [
    {"kind": "file", "path": "report.md", "contains": "# Findings"}
  ],
  "triggers": {"data_ready": {"kind": "event"}},
  "budget": {"rounds": 24, "model_calls": 96, "tool_calls": 96, "seconds": 86400}
}
```

```sh
minipaw task long start report task.json --watch --live
minipaw task long ask explain "What does SOUL.md ask the agent to do?"
minipaw task long show report
minipaw task long signal report data_ready
minipaw task long trajectory report
minipaw task long trajectory report --round 2
minipaw task long evidence report 2
```

Use `task long trajectory <id>` to view the saved round timeline. Add `--round <number>` for the saved model output, tool calls, and result previews from that round. `task long evidence` prints the saved JSON.

Add `--live` to show each visible model reply, tool call, and observation during the run. Replies appear as each request completes.

- `workdir` defaults to `.` and must resolve to an existing directory inside the project. You can supply a verifier as `{"kind":"command","program":"python3","args":["check.py"]}`. It runs with the local tool policy and passes on exit code 0. Tool processes operate with the privileges of the system account.
- Steps can wait for declared events or a UTC trigger such as `{"kind":"time","unix_seconds":1796100000}`. `--watch` polls until a trigger is ready. A run without `--watch` exits on waiting and can resume via `task long run <id> --watch`.
- The worker records each tool invocation before dispatch and saves its result on return. Inspect an interrupted round with `task long evidence <id> <round>` or `trajectory <id> --round <round>`. If the round checkpoint was written, `task long run <id>` restores it. Otherwise, confirm that the tool has stopped, reconcile its effects against the workspace or destination system, and use `task long retry <id> --reconciled "<observation>"`. The task suppresses the same external program and arguments attempted in the interrupted round when the invocation has not been declared read-only. Reconcile equivalent operations against the destination system or its idempotency keys. The interrupted round keeps its reserved charges.
- Recovery reuses recorded acceptance results. If a check lacks a receipt, independently confirm its outcome and supply `--check-result pass|fail` alongside `--reconciled`. The worker runs the remaining checks.
- `task long ask <id> <text...>` creates a task with no checks. Without checks, the task is done when every step completes, and the step notes are printed as the answer.
- A `why` step may use built-in `cat`/`ls` inside the task workspace, read archived evidence, or run an exact invocation listed in the task's `read_only_commands`. For example, `"read_only_commands": [{"program":"gripper","args":["status"]}]` also lets a reconciled `how` round refresh that query. List only reviewed invocations with no side effects. Matching uses the full program and argument list and still requires ordinary execution permission. Other commands with the same program retain recovery protection.
- A plan node may explicitly set `"read_only": true`. This restricts its tool access even if it is labeled `how` and prevents escalation to writable access within that node. Without the explicit scope, `what` and `why` can still escalate after a blocked or invalid submission. Planning and read-only rounds from the current runtime can automatically replay after interruption. Interrupted `why` rounds from earlier versions without a read-only marker require reconciliation.
- After three rounds on the same step with no accepted progress or fresh tool observations, Primary can revise pending steps within the remaining budget. Completed steps and steps with declared waits are retained.
- New checkpoints and evidence live under `<runtime_home>/memory/long-tasks/.projects/<project-key>/<id>/`, keyed by the canonical project path. Select the same project for `show`, `run`, and `trajectory`. Legacy tasks are still available under the original `memory/long-tasks/<id>/` layout and resume in their saved working directory. Each round reconstructs context from the spec and saved progress. The spec defaults to `"context_mode": "compact"`. MiniHow compresses only when the next request's system prompt and message contents exceed `context_limit_bytes` (32,768 UTF-8 bytes by default). It summarizes older tool exchanges first and preserves the latest observation as far as the budget allows. Set the byte budget for your model's context window and output headroom. Use `"context_mode": "full"` to bypass this budget and retain the round's tool exchanges for comparison. Both modes can retrieve tool results with `EXEC: evidence <round> <tool-index> [byte-offset]`. Round `0` means the current round.
- The example shows the default budgets. The wall-clock budget includes waits. In-flight requests and tools have their own timeouts. Building requires Rust 1.89 or newer.

## Configuration

The runtime home defaults to `~/.minipaw/` and holds configuration, prompts, user skills, Advisor proposals, memory, and task records. Set `MINIPAW_HOME` to choose a path. If the legacy `MINIPAW_WORKSPACE` variable is set, it continues to take precedence for the runtime home.

Select the project directory with `--project <directory>` before the command, or set `MINIPAW_PROJECT_DIR`. Without either, minipaw uses the startup directory. Ordinary tools work in the selected project, and long tasks can use a project subdirectory as their `workdir`. Uninstall targets the installation directory specified by `MINIPAW_HOME` or the default `~/.minipaw/`.

```sh
minipaw --project ~/projects/game24 task long ask first-run \
  "Build a Python 24-point game that generates solvable puzzles and provides solutions. Design, implement, and test it."
minipaw --project ~/projects/game24 task long trajectory first-run
```

An existing project directory is ready to use. The path `<project>/.minipaw/` is reserved for future opt-in shared rules and skills. The user-level policy controls tool execution.

`~/.minipaw/minipaw.json`:

```json
{
  "agents": {
    "primary": {
      "provider": "llamacpp",
      "url": "http://localhost:8080/v1",
      "model": "Qwen/Qwen3.8-27B"
    },
    "advisor": {
      "provider": "deepseek",
      "url": "https://api.deepseek.com/v1",
      "model": "deepseek-chat",
      "api_key": "sk-REPLACE_ME"
    }
  }
}
```

Supported providers are `llamacpp`, `openai`, and `deepseek`. To switch an existing installation whose endpoint serves the 27B model, run `minipaw config set --model Qwen/Qwen3.8-27B`.

### Project sandbox

```sh
minipaw --sandbox --project ~/projects/game24 run
minipaw --sandbox --project ~/projects/game24 task long start first-run task.json
minipaw --sandbox=strict --project ~/projects/game24 run
```

On Linux with Landlock ABI 3 or newer, `--sandbox` limits built-in file reads and directory listings to the project. Commands and their descendants can read and write project files. They can also use system programs and libraries in `/usr/bin`, `/bin`, `/usr/lib`, `/usr/lib64`, `/lib`, and `/lib64`, read `/etc/ld.so.cache`, and use `/dev/null`. The command environment contains the system `PATH`, locale, and a project-local temporary directory. Use `--sandbox=strict` to grant filesystem access solely under the project. Executables and their dependencies need to work within that boundary.

Place the minipaw runtime home outside the project. Long tasks retain their original sandbox mode on resume, including declared acceptance checks. For private acceptance, run the verifier separately after collecting the project artifact. Landlock enforcement here covers file opens, directory listing, and content writes. Network access and some filesystem metadata remain subject to the host's policies.

### Environment variables

| Variable                  | Purpose                                                |
|---------------------------|--------------------------------------------------------|
| `MINIPAW_HOME`            | Runtime home (default `$HOME/.minipaw`)                |
| `MINIPAW_WORKSPACE`       | Legacy runtime home override with precedence over `MINIPAW_HOME` |
| `MINIPAW_PROJECT_DIR`     | Project directory, overridden by `--project`          |
| `MINIPAW_SQLITE_PATH`     | SQLite file path, relative to the runtime home if relative                                     |
| `MINIPAW_ALLOW_EXEC`      | Master switch for `exec.run`                           |
| `MINIPAW_EXEC_ALLOWLIST`  | Comma list of permitted command names                  |
| `MINIPAW_TELEGRAM_TOKEN`  | Bot token (overrides config)                           |
| `MINIPAW_TELEGRAM_CHATS`  | Comma list of allowed chat IDs                         |
| `MINIPAW_LLM_PROVIDER/URL/MODEL/API_KEY` | Fallback when the config file has no primary        |
| `MINIPAW_MAX_SESSION_STEPS` | Cap EXEC/DONE loop length (default modest)           |

### Feature flags

```toml
[features]
default = []
sqlite = []           # libsqlite3 FFI memory backend
telegram = []         # Telegram long-polling channel
llm-http = []         # OpenAI-compatible HTTP client
tools-exec = []       # exec.run tool
compact-memory = []   # lightweight fallback memory
```

The `sqlite` feature needs `libsqlite3-dev` at build time.

## CLI reference

```text
minipaw run                       interactive REPL (minicore)
minipaw task new <text>           create and run one task
minipaw task list                 list tasks for this process
minipaw task show <id>            inspect a task
minipaw memory get <key>          read a fact
minipaw memory set <key> <value>  write a fact
minipaw config check              validate config
minipaw onboarding                configure model and channel

minipaw config advisor set ...    configure remote advisor LLM
minipaw config advisor mode <m>   training | trial | work
minipaw config advisor route <class> <agent>
minipaw config advisor show
minipaw config advisor clear

minipaw config telegram set --token <t> --chats <ids>
minipaw config telegram pair <id>     |  unpair <id>  |  show

minipaw telegram run              poll Telegram and answer paired chats
minipaw gateway run               foreground gateway (stdin + Telegram)
minipaw gateway simulate          read stdin gateway events for tests
minipaw uninstall [--keep-data|--remove-user-data|--purge]
```

REPL shortcuts that bypass the LLM:

```text
/ls [path]                  list a directory
/read <path>                read a capped file
/exec <program> [args...]   run an allowlisted command
/help, /quit, /exit
```

Everything else in the REPL is natural language and goes through the classify → route → optional shadow flow.

## Telegram (optional)

```sh
minipaw config telegram set --token '123456:bot-token' --chats '111111,222222'
minipaw config telegram pair 333333
minipaw telegram run
```

Unpaired chats only receive the literal pairing instruction; pairing requires shell access to the host. Tokens are masked in `show`. `exec.run` still requires `MINIPAW_ALLOW_EXEC=1` and an allowlist entry regardless of channel.

## Footprint goals

- Bounded history (`VecDeque`), capped file reads, synchronous tool dispatch.
- Release profile: `lto = "fat"`, `opt-level = "z"`, `panic = "abort"`, symbols stripped, single codegen unit.
- No async runtime, no general-purpose JSON library, no allocator-heavy data structures by default.
- Optional integrations behind narrow feature flags so the default binary stays tiny.

## Project layout

```
src/
  minicore.rs       classify → route → run_session → shadow → record divergence
  planner.rs        message classifier + plan-step heuristics + help text
  prompts.rs        class & subclass prompt rendering, rule-append
  adjustments.rs    parse advisor directives, apply rule appends
  llm.rs            LlmClient trait + OpenAI-compatible HTTP + offline mock
  tools.rs          fs.read, fs.list, exec.run (allowlisted)
  skills.rs         markdown skill registry + fuzzy matcher
  memory.rs         in-memory + optional SQLite + indexes
  channels/         Telegram admission and message plumbing
  orchestration.rs  legacy heartbeat / pipeline / map-reduce primitives
  cli.rs            manual argparse dispatcher
  config.rs         JSON+env config, redacted display
```

`orchestration.rs` (heartbeat loop, pipeline, map-reduce) is preserved for callers that wire it explicitly; the default REPL path is `minicore` only.

## License

MIT (see `Cargo.toml`).
