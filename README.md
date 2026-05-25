# minipaw

> 中文版：[README.zh.md](README.zh.md)

`minipaw` is a high-performance, pure-Rust AI agent designed for low-power
deployments where a frontier model is impractical to host locally. It does
three things:

- **Takes commands over IM.** Telegram is the canonical channel; any
  text-in/text-out IM transport maps to the same admission boundary.
- **Modifies code.** Read, edit, write, search, build, and verify a Rust
  project (typically minipaw's own source) via a small set of structured
  tool primitives — no shell tricks required.
- **Self-evolves.** A small local LLM (the **primary**) handles routine
  traffic; a larger remote LLM (the **advisor**) shadow-answers in
  parallel, and divergences get distilled into rules appended to the
  primary's prompt set. The small model gets better at the user's actual
  tasks over time, with no fine-tuning.

The runtime is std-only Rust by default. No async runtime, no GC, no
general-purpose JSON library — the agent layer adds near-zero overhead, so
whatever CPU and token budget the hardware allows goes to the model.

## Quick start

```sh
cargo build --release
./install.sh                # installs to $HOME/.minipaw and runs onboarding
minipaw config check
minipaw task new "what is 2 + 2?"
```

To use minipaw on its own source tree (the self-improvement loop):

```sh
cd ~/git/sea/minipaw
minipaw run                 # CWD has Cargo.toml → project_root auto-detected
minipaw task new --subclass coding "run the tests"
```

## What minipaw does

### 1. IM commanding

```sh
minipaw config telegram set --token '...' --chats '111111,222222'
minipaw config telegram pair 333333
minipaw telegram run
```

The Telegram channel only accepts paired chat IDs; pairing requires shell
access to the host. Tokens are masked when displayed. Other IM channels
plug into the same gateway abstraction — implement an `AgentHandler` and
register it next to `ExecAgent` / `TelegramAgent`.

For end-to-end testing without a real Telegram bot, `gateway simulate`
reads channel events from stdin:

```text
telegram <chat-id> <message>
agent <session-key> <message>
/quit
```

### 2. AI-assisted programming

Pointed at a Rust project (`--project <path>` or auto-detected when CWD
contains `Cargo.toml`), minipaw can read, modify, and verify code through
a fixed set of structured primitives:

```text
EXEC: cat <path> --lines A:B    # paged read with [lines A:B of N] header
EXEC: grep <pattern> [<path>]   # literal substring search, tree-walking
EXEC: find <glob> [<path>]      # filename match with * and ?
EXEC: edit <path> [--all]       # exact-string atomic edit
<<<OLD
exact text being replaced
OLD
<<<NEW
replacement
NEW
EXEC: write <path> [--force]    # create new file (refuses to clobber)
<<<BODY
file body
BODY
```

Six bundled skills cover the typical Rust workflow:
`cargo-check`, `cargo-test`, `cargo-fmt`, `cargo-clippy --no-deps`,
`git-status -s`, `git --no-pager diff`. They auto-install to
`<workspace>/skills/` on first run. Term-overlap matching means
`"run the tests"` resolves to `cargo test` without explicit invocation.

A `coding` subclass overlay (`prompts/minihow.coding.md`) layers extra
rules onto the base minihow prompt when a task is tagged
`--subclass coding`: always read before editing, prefer structured
primitives over shell, run verification before `DONE:`, never `DONE:` on
a broken build.

Optional safety: set `MINIPAW_CONFIRM_WRITES=1` to require operator
approval (with a unified diff displayed) before any `edit`/`write`
applies. Non-interactive stdin denies by default — refusing is safer
than applying silently when no one can confirm.

### 3. Self-evolution

minipaw classifies every incoming message into one of three intents
(`minihow` for actions, `miniwhy` for reasoning, `miniwhat` for static
facts), then routes to primary or advisor based on the configured
`AdvisorMode`:

| Mode      | Routing                                            | Shadow            |
|-----------|----------------------------------------------------|-------------------|
| Training  | Advisor answers everything                         | Primary shadows   |
| Trial     | Per-class routing (configurable)                   | Unrouted side shadows |
| Work      | Per-class routing                                  | No shadow         |

In Training/Trial modes the shadow runs in parallel; outputs are compared,
and a non-zero divergence triggers `adjust-meta` — the advisor proposes
a single directive (typically `RULE_APPEND`) that gets appended to the
relevant class's prompt file. Capped at 24 rules per class so an
overzealous advisor can't bloat the system prompt indefinitely.

The loop is bounded, deterministic, and inspectable. Generated proposals
land at `<workspace>/proposals/<timestamp>-rule-append-<task>.md` for
audit; the prompt files themselves are plain markdown the operator can
edit at any time.

## Why minipaw

### High performance

- Release profile: `lto = "fat"`, `opt-level = "z"`, `panic = "abort"`,
  symbols stripped, single codegen unit.
- No async runtime; tool dispatch is synchronous. Predictable latency,
  no thread-scheduler tax.
- Bounded history (`VecDeque`), capped file reads (256 KB default,
  configurable), capped tool output. Memory use stays inside the
  configured bounds regardless of task length.
- Progressive memory disclosure: the orchestrator doesn't dump full
  history into the prompt — it loads a compact scored index first, then
  details only for the top-scoring entries, capped by byte budget.
- TLS via `rustls + ring`; no OpenSSL link surface.

### Low power

- Std-only default build. Optional features (`sqlite`, `telegram`,
  `llm-http`, `tools-exec`, `compact-memory`) opt in to native deps only
  when a target device needs them.
- No daemon, no resident server. `gateway run` is a foreground loop
  that exits cleanly; integrate it with the host's process manager as
  you see fit.
- File reads/writes use atomic tempfile + rename — recoverable from a
  mid-operation power loss without leaving half-written state.

### Token-thrifty

- Skill upgrade short-circuits the LLM: a `miniwhat` ("what's the current
  time?") that matches a registered executable skill upgrades to
  `minihow` and resolves to a deterministic command — zero LLM calls
  beyond classification.
- EXEC/DONE step cap (`MINIPAW_MAX_SESSION_STEPS`) bounds the worst case
  per task.
- Paged reads (`cat <path> --lines A:B`) avoid sending whole files when
  a slice will do.
- Loop detection: identical EXEC commands are suppressed; the LLM gets
  the cached result with a "loop suppressed" marker so it must re-plan
  instead of spinning.

### Small-model-friendly

- Structured primitives over prompt-engineering. A small primary that
  follows the overlay can edit, search, and verify code reliably; we
  saw repeatedly during development that a large advisor without these
  primitives falls back to shell idioms (`sed -i`, `grep -E '\\s'`) and
  occasionally gets the wrong answer where the small primary with the
  structured tool gets the right one.
- Per-class prompt overlays. `<workspace>/prompts/<class>.<subclass>.md`
  layers context-specific rules on top of the base prompt without
  retraining anything.
- Operator-facing rule append. The auto-tuning loop produces small,
  human-readable changes to plain markdown files. Anyone can read, edit,
  or roll back the rules the agent has learned.

## Configuration

The runtime workspace is `~/.minipaw/` (override with `MINIPAW_WORKSPACE`
or `MINIPAW_HOME`). It holds the binary, `minipaw.json`, prompts, skills,
and memory. The **target project** (where file ops and exec land) is a
separate concept — resolved from `--project <path>` → `MINIPAW_PROJECT`
env → CWD if `Cargo.toml` present → workspace fallback.

`~/.minipaw/minipaw.json`:

```json
{
  "agents": {
    "primary": {
      "provider": "llamacpp",
      "url": "http://localhost:8080/v1",
      "model": "qwen9b"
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

Supported providers: `llamacpp` (any OpenAI-compatible local server),
`deepseek`, and offline.

### Environment variables

| Variable                       | Purpose                                              |
|--------------------------------|------------------------------------------------------|
| `MINIPAW_HOME`                 | Install root (default `$HOME/.minipaw`)              |
| `MINIPAW_WORKSPACE`            | Prompts/skills/state root (default = `MINIPAW_HOME`) |
| `MINIPAW_PROJECT`              | Target project for file ops + exec                   |
| `MINIPAW_SQLITE_PATH`          | SQLite memory file                                   |
| `MINIPAW_MAX_FILE_BYTES`       | Max bytes per file read/edit/write (default 256 KB)  |
| `MINIPAW_MAX_SESSION_STEPS`    | Cap EXEC/DONE loop length                            |
| `MINIPAW_CONFIRM_WRITES`       | `1` to require operator y/N on edit/write            |
| `MINIPAW_ALLOW_EXEC`           | Master switch for `exec.run`                         |
| `MINIPAW_EXEC_ALLOWLIST`       | Comma list of permitted command names                |
| `MINIPAW_TELEGRAM_TOKEN`       | Bot token (overrides config)                         |
| `MINIPAW_TELEGRAM_CHATS`       | Comma list of allowed chat IDs                       |
| `MINIPAW_LLM_PROVIDER/URL/MODEL/API_KEY` | Override primary config from env           |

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
minipaw run [--project <path>]          interactive REPL (minicore)
minipaw [--project <path>] task new <text> [--subclass <name>]
minipaw task list                       list tasks for this process
minipaw task show <id>                  inspect a task
minipaw memory get <key>                read a fact
minipaw memory set <key> <value>        write a fact
minipaw config check                    validate config
minipaw onboarding                      configure model and channel

minipaw config advisor set ...          configure remote advisor LLM
minipaw config advisor mode <m>         training | trial | work
minipaw config advisor route <class> <agent>
minipaw config advisor show
minipaw config advisor clear

minipaw config telegram set --token <t> --chats <ids>
minipaw config telegram pair <id>     |  unpair <id>  |  show

minipaw telegram run                    poll Telegram and answer paired chats
minipaw gateway run                     foreground gateway (stdin + Telegram)
minipaw gateway simulate                read stdin gateway events for tests
minipaw uninstall [--keep-data|--remove-user-data|--purge]
```

REPL shortcuts that bypass the LLM:

```text
/ls [path]                  list a directory
/read <path>                read a capped file
/exec <program> [args...]   run an allowlisted command
/help, /quit, /exit
```

## Project layout

```
src/
  minicore.rs       classify → route → run_session → shadow → record divergence
  planner.rs        message classifier + plan-step heuristics + help text
  prompts.rs        class & subclass prompt rendering, rule-append
  adjustments.rs    parse advisor directives, apply rule appends
  llm.rs            LlmClient trait + OpenAI-compatible HTTP + offline mock
  tools.rs          fs.read / list / edit / write / grep / find, exec.run,
                    paged reads, confirm hook
  skills.rs         markdown skill registry + fuzzy matcher + bundle installer
  memory.rs         in-memory + optional SQLite + progressive index
  channels/         Telegram admission + exec agent + IM plumbing
  orchestration.rs  legacy heartbeat / pipeline / map-reduce primitives
  cli.rs            manual argparse dispatcher
  config.rs         JSON+env config, project_root resolution, redacted display

prompts/
  minihow.md / miniwhy.md / miniwhat.md       base class prompts
  minihow.coding.md                            coding subclass overlay
  adjust-meta.md                               advisor self-evolution template

skills/
  cargo-check.md / cargo-test.md / cargo-fmt.md / cargo-clippy.md
  git-status.md / git-diff.md
```

## License

MIT (see `Cargo.toml`).
