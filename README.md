# minipaw

> 中文版：[README.zh.md](README.zh.md)

`minipaw` is a Rust-based AI agent built around a two-tier LLM topology.
A **primary** model handles routine traffic; an **advisor** model
shadow-evaluates the same requests in parallel and produces divergence
records. The agent exposes structured tool primitives for source-code
manipulation, an IM-style admission boundary for chat-based control, and
a divergence-driven loop that converts disagreement between tiers into
incremental amendments to the local prompt set.

Tier assignment is independent of model class. Either tier may be a
locally hosted small model, an inexpensive remote model (e.g.
`deepseek-v4-flash`), or a frontier-class remote model (e.g.
`deepseek-v4-pro`, GPT-5, Claude Opus). The agent's value — deterministic
primitives, bounded resource use, auditable prompt evolution — is
preserved across tier choices.

## Quick start

```sh
cargo build --release
./install.sh                # installs to $HOME/.minipaw and runs onboarding
minipaw config check
minipaw task new "what is 2 + 2?"
```

To operate on a Rust source tree (the self-improvement scenario):

```sh
cd ~/git/sea/minipaw
minipaw run                 # CWD has Cargo.toml → project_root auto-detected
minipaw task new --subclass coding "run the tests"
```

## Capabilities

### IM-based control plane

minipaw treats Telegram (and analogous IM transports) as first-class
client surfaces, not afterthoughts. A paired chat ID — registered through
the host shell — becomes a session identity; subsequent text-in/text-out
exchanges flow through the same gateway as CLI input.

```sh
minipaw config telegram set --token '...' --chats '111111,222222'
minipaw config telegram pair 333333
minipaw telegram run
```

Pairing requires shell access to the host, so a leaked bot token cannot
unilaterally enroll new operators. Tokens are masked in `config telegram
show` output. Additional IM transports plug in by implementing the
`AgentHandler` trait and registering at startup alongside `ExecAgent` and
`TelegramAgent`.

For testing without a live bot, `gateway simulate` reads channel events
from stdin:

```text
telegram <chat-id> <message>
agent <session-key> <message>
```

### Source-code modification primitives

When pointed at a project (`--project <path>`, `MINIPAW_PROJECT`, or
implicit when CWD contains `Cargo.toml`), minipaw exposes a fixed set of
structured primitives. Each is dispatched through the EXEC/DONE loop and
is documented in the `coding` subclass overlay so the LLM has a single
authoritative reference.

```text
EXEC: cat <path> --lines A:B    paged read; output prefixed [lines A:B of N]
EXEC: grep <pattern> [<path>]   literal-substring search; tree-walking; skips .git/, target/, etc.
EXEC: find <glob> [<path>]      filename match; supports * and ?
EXEC: edit <path> [--all]       exact-string atomic replacement
<<<OLD
exact existing text
OLD
<<<NEW
replacement text
NEW
EXEC: write <path> [--force]    create new file; refuses to clobber by default
<<<BODY
file body
BODY
```

`edit` requires the `OLD` block to match exactly once (or `--all` to
match every occurrence); zero or non-unique matches return a structured
error rather than producing surprising results. `write` refuses to
overwrite an existing path unless `--force` is set; the principal use is
new-file creation. Both go through tempfile + rename in the destination
directory for atomicity.

Six bundled skills cover the standard Rust workflow and auto-install on
first launch: `cargo-check`, `cargo-test`, `cargo-fmt`, `cargo-clippy
--no-deps`, `git-status -s`, `git --no-pager diff`. Term-overlap matching
in the classifier resolves natural-language requests such as
`"run the tests"` directly to `cargo test` without explicit invocation
syntax.

When `MINIPAW_CONFIRM_WRITES=1` is set and stdin is a terminal, every
`edit`/`write` displays a unified-diff preview and waits for `[y/N]`
before applying. Non-interactive stdin denies by default; this is the
safer behavior when no operator can respond.

### Divergence-driven prompt evolution

Each incoming message is classified into one of three intent classes —
`minihow` (action / computation / live system state), `miniwhy`
(reasoning / explanation), `miniwhat` (static fact retrieval) — and
routed to the primary or advisor according to the configured
`AdvisorMode`:

| Mode      | Routing                                       | Shadow behavior                | Auto rule append |
|-----------|-----------------------------------------------|--------------------------------|------------------|
| Training  | Advisor answers every request                 | Primary shadow-evaluates       | Yes              |
| Trial     | Per-class routing (operator-configurable)     | Unrouted tier shadow-evaluates | Yes (as proposal)|
| Work      | Per-class routing                             | No shadow                      | No               |
| Coding    | Advisor only; classification skipped          | No shadow                      | No               |

**Coding mode** is the human-driven self-improvement loop. The operator
asks minipaw to read and modify minipaw's own Rust source; every request
is treated as a `minihow` action and routed directly to advisor. The
primary-side classification call is skipped (the operator already knows
this is coding work), shadow is off, and prompt mutations are disabled —
the operator, not the divergence loop, is the source of truth during a
coding session. The `coding` subclass overlay is applied automatically
unless the operator passes an explicit `--subclass`.

In Training and Trial modes the unrouted tier runs the same task in
parallel. When the two outputs diverge beyond a similarity threshold, the
advisor is invoked with the `adjust-meta` template and asked to produce a
single directive — typically `RULE_APPEND` — that would have brought
primary's answer in line with advisor's. The directive, if approved by
the parser, appends a numbered rule to the relevant class prompt
(`prompts/<class>.md` or its subclass overlay). A per-class cap of 24
rules prevents unbounded prompt growth.

The loop is bounded, inspectable, and reversible:

- Generated proposals are persisted at
  `<workspace>/proposals/<timestamp>-rule-append-<task>.md` for audit.
- Prompt files are plain markdown; operator edits override learned rules
  at any time.
- Similarity comparison is deterministic (no LLM-as-judge); divergence
  records are stored as structured data.

## Engineering properties

### Low runtime overhead

The runtime is std-only Rust by default, single-threaded, no async
executor. Tool dispatch is synchronous; the EXEC/DONE loop runs in the
calling thread. There is no resident server process — `gateway run` is
a foreground loop that exits cleanly.

Release builds use `lto = "fat"`, `opt-level = "z"`, `panic = "abort"`,
single codegen unit, and stripped symbols, targeting compact binaries
suitable for resource-constrained hosts. TLS is provided by `rustls +
ring` with no OpenSSL link surface.

The agent layer itself contributes negligible CPU and RAM overhead;
inference runs either on a separate accelerator (for local models) or
out-of-process via HTTP (for remote models). The runtime's role is to
keep the host's resources available for user workloads, not to compete
with inference for them.

### Bounded resource use

- History is held in a fixed-capacity `VecDeque`.
- File reads default to a 256 KB cap (`MINIPAW_MAX_FILE_BYTES`),
  configurable downward for stricter targets.
- Tool output is byte-capped with explicit truncation markers.
- EXEC/DONE sessions are step-bounded (`MINIPAW_MAX_SESSION_STEPS`),
  protecting against runaway loops.
- Memory access follows progressive disclosure: a compact scored index
  is loaded first, with details fetched only for the highest-scoring
  entries within a byte budget. The full transcript is never replayed
  into the prompt.

### Inference-economical design

- Skill upgrade short-circuits the LLM: `miniwhat` requests matching a
  registered executable skill are upgraded to `minihow` and resolved
  through a deterministic command, requiring only the initial
  classification call.
- Paged reads (`cat <path> --lines A:B`) avoid sending full files as
  context when a slice suffices.
- Loop suppression: identical successive EXEC commands return a cached
  result with a marker, forcing the model to re-plan rather than spin.
- Tier-asymmetric routing: deterministic intent classes can be pinned
  to the cheaper tier; complex reasoning routed to advisor on demand.

### Deterministic, auditable behavior

- File edits use exact-string match with explicit occurrence counts.
  Fuzzy or model-driven editing is not part of the surface.
- Atomic tempfile + rename for every write; a half-applied state is not
  reachable.
- Tool errors are structured strings the LLM consumes through the same
  EXEC channel as success output. There is no separate exception
  pathway to model around.
- Learned rules are plain markdown files. The operator can read, edit,
  reorder, or remove them at any time without recompiling.

## Configuration

The **runtime workspace** is `~/.minipaw/` (override with
`MINIPAW_WORKSPACE` or `MINIPAW_HOME`). It holds the binary,
`minipaw.json`, prompts, skills, and memory. The **target project** —
the directory where file operations and `exec.run` resolve relative
paths — is a separate concept, resolved in this order:

1. `--project <path>` CLI flag
2. `MINIPAW_PROJECT` environment variable
3. Current working directory, if it contains `Cargo.toml`
4. Falls back to the runtime workspace

`~/.minipaw/minipaw.json`:

```json
{
  "agents": {
    "primary": {
      "provider": "deepseek",
      "url": "https://api.deepseek.com/v1",
      "model": "deepseek-v4-flash",
      "api_key": "sk-REPLACE_ME"
    },
    "advisor": {
      "provider": "deepseek",
      "url": "https://api.deepseek.com/v1",
      "model": "deepseek-v4-pro",
      "api_key": "sk-REPLACE_ME"
    }
  }
}
```

Supported providers: `llamacpp` (any OpenAI-compatible local server),
`deepseek`, and `offline` (a deterministic mock for tests).

### Environment variables

| Variable                       | Purpose                                              |
|--------------------------------|------------------------------------------------------|
| `MINIPAW_HOME`                 | Install root (default `$HOME/.minipaw`)              |
| `MINIPAW_WORKSPACE`            | Prompts/skills/state root (default = `MINIPAW_HOME`) |
| `MINIPAW_PROJECT`              | Target project for file operations and exec          |
| `MINIPAW_SQLITE_PATH`          | SQLite memory file                                   |
| `MINIPAW_MAX_FILE_BYTES`       | Per-file byte cap (default 256 KB)                   |
| `MINIPAW_MAX_SESSION_STEPS`    | EXEC/DONE step cap                                   |
| `MINIPAW_CONFIRM_WRITES`       | `1` to require y/N approval on edit/write            |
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

The `sqlite` feature requires `libsqlite3-dev` at build time.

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
