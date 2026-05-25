# minipaw

> English: [README.md](README.md)

`minipaw` 是一个用于 Debian 类受限系统的微型 Rust 命令行 agent。它把一个本地小模型（**primary**）和一个可选的远端大模型（**advisor**）组合起来：每条用户输入先被分类为三种意图之一，再走一个短的工具调用循环给出答案。在学习态下还会让未被选中的那一侧并行跑一份 **shadow**，记录两边的分歧，用于自动微调系统提示。

默认构建只依赖 Rust 标准库。在能换回明显的体积或可靠性收益时，允许使用 C / C++ / 汇编（例如 SQLite、rustls）。不引入 Python、JavaScript、JVM、Ruby 这类运行时。

## 快速开始

```sh
cargo build --release
./install.sh                # 安装到 $HOME/.minipaw 并启动 onboarding
minipaw config check
minipaw task new "2 加 2 等于几？"
```

`install.sh` 会把 release 二进制、`SOUL.md`、`skills/`、占位的 `minipaw.json`、SQLite 存储和 workspace 写入 `~/.minipaw/`。可用 `MINIPAW_HOME=/path ./install.sh` 覆盖位置。

## 架构

```
                  ┌──────────────────────────────┐
用户输入   ─►     │  classify_message (primary)  │  →  minihow | miniwhy | miniwhat
                  └──────────────┬───────────────┘
                                 ▼
                  ┌──────────────────────────────┐
                  │ choose_executor (mode+route) │  →  primary | advisor
                  └──────────────┬───────────────┘
                                 ▼
                  ┌──────────────────────────────┐
                  │   run_session (EXEC / DONE)  │  →  trace + 写入 memory
                  └──────────────┬───────────────┘
                                 ▼  (仅 training / trial)
                  ┌──────────────────────────────┐
                  │  run_shadow + record_diverge │  →  可触发 auto-adjust
                  └──────────────────────────────┘
```

### 三种 message class

分类器只选一种意图，并加载对应的系统提示：

| Class      | 意图                                            | 工具访问 |
|------------|-------------------------------------------------|----------|
| `minihow`  | 要做事 / 算数 / 取本机实时状态                  | 有（`EXEC:` / `DONE:`） |
| `miniwhy`  | 要分析、推理、解释                              | 无（自由作答） |
| `miniwhat` | 查静态事实或定义                                | 无 |

提示模板位于 `<workspace>/prompts/{minihow,miniwhy,miniwhat,adjust-meta}.md`。首次运行会自动写入默认版本。

### EXEC / DONE 循环

`minihow` 走一个短循环：模型每轮要么输出 `EXEC: <类 shell 命令>`（由工具运行时分发），要么输出 `DONE: <最终回答>`（结束）。识别到完全重复的命令会被压制，循环步数由 `MINIPAW_MAX_SESSION_STEPS` 上限保护。

### Skills

`<workspace>/skills/*.md` 是带 YAML frontmatter 的小 markdown，声明名字、匹配 term，以及可选的 `exec:` 模板。如果输入模糊匹配上某个 skill 而分类器又选了 `miniwhat`，class 会被自动升级为 `minihow`，让 EXEC 循环有机会调用这个 skill。

### Primary、advisor、三种模式

可以配置两套 LLM 端点。advisor 是可选的；不配时所有流量都走 primary。

- **Training**：advisor 应答全部请求，primary 作为 shadow 跑，仅用于学习。
- **Trial**：按 class 路由（可配），但始终让未被路由的那一侧作为 shadow 跑，并记录分歧。
- **Work**：纯路由，无 shadow、无 auto-adjust。生产用。

Training / trial 检测到分歧时，会用 `adjust-meta` 模板问 advisor，把它的回复解析为一条 directive；可以向对应 class 的提示文件追加一条编号规则（每个 class 上限 24 条）。

## 配置

运行时 workspace 是 `~/.minipaw/`（可用 `MINIPAW_WORKSPACE` 或 `MINIPAW_HOME` 覆盖）。它**不属于**源码树。

`~/.minipaw/minipaw.json`：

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

支持的 provider：`llamacpp`（任意 OpenAI 兼容本地服务）、`deepseek`、offline。

### 环境变量

| 变量                      | 用途                                                  |
|---------------------------|-------------------------------------------------------|
| `MINIPAW_HOME`            | 安装根目录（默认 `$HOME/.minipaw`）                   |
| `MINIPAW_WORKSPACE`       | 提示/skills/状态根目录（默认与 `MINIPAW_HOME` 相同）  |
| `MINIPAW_SQLITE_PATH`     | SQLite 存储文件路径                                   |
| `MINIPAW_ALLOW_EXEC`      | `exec.run` 总开关                                     |
| `MINIPAW_EXEC_ALLOWLIST`  | 允许执行的命令名列表（逗号分隔）                       |
| `MINIPAW_TELEGRAM_TOKEN`  | Bot token（覆盖配置文件）                              |
| `MINIPAW_TELEGRAM_CHATS`  | 允许的 chat id 列表（逗号分隔）                        |
| `MINIPAW_LLM_PROVIDER/URL/MODEL/API_KEY` | 用环境变量覆盖 primary 配置             |
| `MINIPAW_MAX_SESSION_STEPS` | EXEC/DONE 循环步数上限                              |

### Feature flags

```toml
[features]
default = []
sqlite = []           # libsqlite3 FFI 持久存储
telegram = []         # Telegram long-polling 通道
llm-http = []         # OpenAI 兼容 HTTP 客户端
tools-exec = []       # exec.run 工具
compact-memory = []   # 轻量级 fallback 存储
```

`sqlite` feature 需要构建机器上有 `libsqlite3-dev`。

## CLI 速查

```text
minipaw run                       交互式 REPL（minicore）
minipaw task new <text>           创建并运行一个任务
minipaw task list                 列出本进程的任务
minipaw task show <id>            查看任务详情
minipaw memory get <key>          读取一个 fact
minipaw memory set <key> <value>  写入一个 fact
minipaw config check              校验配置
minipaw onboarding                交互式配置模型与通道

minipaw config advisor set ...    配置远端 advisor LLM
minipaw config advisor mode <m>   training | trial | work
minipaw config advisor route <class> <agent>
minipaw config advisor show
minipaw config advisor clear

minipaw config telegram set --token <t> --chats <ids>
minipaw config telegram pair <id>     |  unpair <id>  |  show

minipaw telegram run              轮询 Telegram 并应答已配对的 chat
minipaw gateway run               前台 gateway（stdin + Telegram）
minipaw gateway simulate          从 stdin 读取 gateway 事件（测试用）
minipaw uninstall [--keep-data|--remove-user-data|--purge]
```

REPL 里跳过 LLM 的直通指令：

```text
/ls [path]                  列目录
/read <path>                读文件（带长度上限）
/exec <program> [args...]   执行 allowlist 中的命令
/help, /quit, /exit
```

其余自然语言输入都会走「分类 → 路由 → 可选 shadow」的主流程。

## Telegram（可选）

```sh
minipaw config telegram set --token '123456:bot-token' --chats '111111,222222'
minipaw config telegram pair 333333
minipaw telegram run
```

未配对的 chat 只会收到一行配对指引；完成配对需要登上 minipaw 宿主机执行 `config telegram pair`。`show` 显示的 token 会做掩码。无论从哪条通道进来，`exec.run` 都仍然要求 `MINIPAW_ALLOW_EXEC=1` 且命令在 allowlist 内。

## 体积/资源目标

- 历史是有界的（`VecDeque`），文件读有长度上限，工具调度同步。
- Release profile：`lto = "fat"`、`opt-level = "z"`、`panic = "abort"`、strip symbols、单 codegen unit。
- 默认构建没有 async runtime、没有通用 JSON 库、没有大块分配的数据结构。
- 可选集成都收在 feature flag 后面，让默认二进制保持小。

## 源码结构

```
src/
  minicore.rs       分类 → 路由 → run_session → shadow → 记录分歧
  planner.rs        分类器 + plan-step 启发式 + help 文本
  prompts.rs        class / subclass 提示渲染、规则追加
  adjustments.rs    解析 advisor directive，应用规则追加
  llm.rs            LlmClient trait + OpenAI 兼容 HTTP + offline mock
  tools.rs          fs.read、fs.list、exec.run（allowlist）
  skills.rs         markdown skill 注册表 + 模糊匹配
  memory.rs         内存存储 + 可选 SQLite + 索引
  channels/         Telegram 准入与消息管道
  orchestration.rs  遗留的 heartbeat / pipeline / map-reduce 原语
  cli.rs            手写 argparse 派发
  config.rs         JSON+env 配置，显示时做脱敏
```

`orchestration.rs`（heartbeat 循环、pipeline、map-reduce）被保留给显式接线它们的调用方；默认 REPL 路径只走 `minicore`。

## License

MIT（见 `Cargo.toml`）。
