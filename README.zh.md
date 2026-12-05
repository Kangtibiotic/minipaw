# minipaw

> English: [README.md](README.md)

`minipaw` 是一个用于 Debian 类受限系统的微型 Rust 命令行 agent。它把一个本地小模型（**primary**）和一个可选的远端大模型（**advisor**）组合起来：每条用户输入先被分类为三种意图之一，再走一个短的工具调用循环给出答案。在学习态下还会让未被选中的那一侧并行跑一份 **shadow**，记录两边的分歧，用于自动微调系统提示。

默认构建生成 Rust 可执行文件，SQLite 是可选的原生依赖。运行 minipaw 本身无需额外的语言运行时。

## 快速开始

```sh
cargo build --release
./install.sh                # 安装到 $HOME/.minipaw 并启动 onboarding
minipaw config check
minipaw task new "2 加 2 等于几？"
```

`install.sh` 会把 release 二进制、`SOUL.md`、`skills/`、占位的 `minipaw.json` 和 SQLite 存储写入 `~/.minipaw/`。可用 `MINIPAW_HOME=/path ./install.sh` 覆盖位置。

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

提示模板位于 `<runtime_home>/prompts/{minihow,miniwhy,miniwhat,adjust-meta}.md`。首次运行会自动写入默认版本。

### EXEC / DONE 循环

`minihow` 走一个短循环：模型每轮要么输出 `EXEC: <类 shell 命令>`（由工具运行时分发），要么输出 `DONE: <最终回答>`（结束）。识别到完全重复的命令会被压制，循环步数由 `MINIPAW_MAX_SESSION_STEPS` 上限保护。

### Skills

`<runtime_home>/skills/*.md` 是带 YAML frontmatter 的小 markdown，声明名字、匹配 term，以及可选的 `exec:` 模板。如果输入模糊匹配上某个 skill 而分类器又选了 `miniwhat`，class 会被自动升级为 `minihow`，让 EXEC 循环有机会调用这个 skill。

### Primary、advisor、三种模式

可以配置两套 LLM 端点。advisor 是可选的；不配时所有流量都走 primary。

- **Training**：advisor 应答全部请求，primary 作为 shadow 跑，仅用于学习。
- **Trial**：按 class 路由（可配），但始终让未被路由的那一侧作为 shadow 跑，并记录分歧。
- **Work**：纯路由，无 shadow、无 auto-adjust。生产用。

Training / trial 检测到分歧时，会用 `adjust-meta` 模板问 advisor，把它的回复解析为一条 directive；可以向对应 class 的提示文件追加一条编号规则（每个 class 上限 24 条）。

## Primary 长程任务

`task long` 接收一份 JSON 规格，独立检查可选。Primary 生成子任务依赖图，并给每个子任务标注类型：`what` 依据已有笔记作答、不用工具，`why` 只读检查与分析，`how` 由 MiniHow 读写执行。计划只有一步时即为直接路由。每轮保存状态、工具结果和产物路径。产物就绪后，运行时执行用户指定的独立检查。验收失败会把缺项反馈给后续子任务，必要时新增修复子任务。

```json
{
  "goal": "阅读 inputs 目录，生成一份包含主要发现的 report.md。",
  "constraints": ["保留原始文件，在当前工作目录写入报告。"],
  "workdir": ".",
  "checks": [
    {"kind": "file", "path": "report.md", "contains": "# 主要发现"}
  ],
  "triggers": {"data_ready": {"kind": "event"}},
  "budget": {"rounds": 24, "model_calls": 96, "tool_calls": 96, "seconds": 86400}
}
```

```sh
minipaw task long start report task.json --watch --live
minipaw task long ask explain "SOUL.md 要求 agent 做什么？"
minipaw task long show report
minipaw task long signal report data_ready
minipaw task long trajectory report
minipaw task long trajectory report --round 2
minipaw task long evidence report 2
```

用 `task long trajectory <id>` 查看逐轮时间线。加 `--round <number>` 可查看当轮保存的模型输出、工具命令和结果预览。`task long evidence` 可查看保存的 JSON。

加 `--live` 可在运行时查看每次模型回复、工具调用和观察结果。每次模型请求返回后立即显示该次回复。

- `workdir` 默认是 `.`，相对于项目根目录解析，须指向项目内的已有目录。可用 `{"kind":"command","program":"python3","args":["check.py"]}` 添加用户提供的验收程序，以退出码 0 判定通过。命令沿用本地工具权限。相对工作目录用于解析产物和设置命令工作目录，工具进程仍具有系统账户的权限。
- Primary 只能等待规格声明的触发条件，其他就绪子任务可继续推进。除外部事件外，还可声明 `{"kind":"time","unix_seconds":1796100000}`。带 `--watch` 的进程会轮询唤醒条件。省略此参数时遇到等待会退出，可用 `task long run <id> --watch` 续跑。
- 工具调用前保存命令意图，返回后保存结果。用 `task long evidence <id> <round>` 或 `trajectory <id> --round <round>` 查看中断现场。若整轮已写入检查点，`task long run <id>` 会直接恢复。若整轮尚未提交，先确认工具进程已结束、核对实际产物或目标系统，再执行 `task long retry <id> --reconciled "<核对结果>"`。对未声明为只读的调用，同一任务会拦截中断轮已尝试的同一外部程序与参数。不同命令造成的等价副作用需通过目标系统或操作的幂等键核对。中断轮已预留的预算仍计入消耗。
- 验收中断后，已收到回执的检查会沿用已有结果。某条检查缺少回执时，先独立确认其结果，在 `retry` 时加 `--check-result pass|fail`。运行时接着执行余下检查。
- `task long ask <id> <文本...>` 创建不带检查的任务。没有检查时，全部子任务完成即为 Done，并打印各子任务笔记作为回答。
- `why` 子任务可以通过内置的 `cat`/`ls` 检查任务工作目录、回读工具证据，或执行规格中 `read_only_commands` 声明的完整调用。例如 `"read_only_commands": [{"program":"gripper","args":["status"]}]` 也允许核对后的 `how` 轮重新查询状态。只声明经核实没有副作用的调用。运行时匹配完整程序和参数，仍要求原有执行权限。同程序的其他参数继续受防重放保护。
- 计划节点可显式声明 `"read_only": true`。即使节点标为 `how`，运行时也会限制其工具权限，且该节点不能升级到可写权限。没有显式约束的 `what` 和 `why` 仍可在受阻或无有效提交时升级。当前版本的规划轮和只读轮中断后可自动重放。缺少只读标记的旧版中断 `why` 轮需要核对后恢复。
- 同一步骤连续三轮未提交有效进展且未得到新的成功工具观察时，若预算足够，Primary 会按证据重拟待办步骤，保留已完成步骤和声明等待的步骤。
- 新任务的状态和轨迹位于 `<runtime_home>/memory/long-tasks/.projects/<project-key>/<id>/`，项目键由规范化后的项目路径确定。用相同项目启动 `show`、`run` 或 `trajectory`；旧任务仍可从原来的 `memory/long-tasks/<id>/` 查询，并在保存的工作目录里恢复。每轮从任务规格和持久进展重建提示，并附上最近两个执行轮的最新成功观察和最新工具拒绝。规格的 `context_mode` 默认为 `"compact"`。MiniHow 只在下一次请求的系统提示与消息正文合计超过 `context_limit_bytes`（默认 32768 个 UTF-8 字节）时压缩，优先摘要较早交互，保留最新观察。可按所用模型的上下文窗口和预留输出空间调整该字节预算。设为 `"full"` 可跳过此预算控制，保留该轮全部工具交互供对照。两种模式均可用 `EXEC: evidence <round> <tool-index> [byte-offset]` 回读工具结果，轮次 `0` 指当前轮。
- 预算可省略，默认值与示例相同。总时限包含等待，运行时在模型调用和工具操作前检查时限，已发出的调用也受各自的超时控制。构建需要 Rust 1.89 或更新版本。

## 配置

运行目录默认是 `~/.minipaw/`，存放配置、提示、用户 skills、Advisor 建议、记忆和任务记录。用 `MINIPAW_HOME` 指定路径；旧变量 `MINIPAW_WORKSPACE` 如果仍有设置，继续优先指定运行目录。

项目目录由命令前的 `--project <目录>` 指定，其次取 `MINIPAW_PROJECT_DIR`，默认取启动时的当前目录。普通工具在选定项目里工作，长任务也可指定项目内的 `workdir`。卸载目标是 `MINIPAW_HOME` 指定的安装目录，默认是 `~/.minipaw/`。

```sh
minipaw --project ~/projects/game24 task long ask first-run \
  "用 Python 写一个 24 点游戏，能随机出可解的题并给出解答。请自行设计、实现并运行测试。"
minipaw --project ~/projects/game24 task long trajectory first-run
```

普通项目可以直接启动。`<project>/.minipaw/` 预留给将来显式共享项目规则和 skills；工具执行权限由用户级策略决定。

`~/.minipaw/minipaw.json`：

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

支持的 provider 有 `llamacpp`、`openai` 和 `deepseek`。已有端点若提供 27B，可用 `minipaw config set --model Qwen/Qwen3.8-27B` 更新已安装的 primary 配置。

### 项目沙箱

```sh
minipaw --sandbox --project ~/projects/game24 run
minipaw --sandbox --project ~/projects/game24 task long start first-run task.json
minipaw --sandbox=strict --project ~/projects/game24 run
```

在启用了 Landlock ABI 3 或更新版本的 Linux 上，`--sandbox` 将内置文件读取和目录列举限制在项目内。外部命令及其子进程可以读写项目文件，并可使用 `/usr/bin`、`/bin`、`/usr/lib`、`/usr/lib64`、`/lib`、`/lib64` 中的系统工具与库、读取 `/etc/ld.so.cache` 和使用 `/dev/null`。命令环境包含系统 `PATH`、locale 和项目内临时目录设置。`--sandbox=strict` 仅授予项目内的文件系统权限，命令及其依赖也须能从项目内运行。

运行目录须放在项目外。长任务恢复时会沿用提交时的沙箱模式，声明的验收命令也受同一限制。需要私有验收时，可以收集产物后单独运行验收器。此沙箱限制文件打开、目录列举和内容写入。网络访问及部分文件元数据仍由宿主系统权限控制。

### 环境变量

| 变量                      | 用途                                                  |
|---------------------------|-------------------------------------------------------|
| `MINIPAW_HOME`            | 运行目录（默认 `$HOME/.minipaw`）                   |
| `MINIPAW_WORKSPACE`       | 旧版运行目录变量，优先于 `MINIPAW_HOME`                |
| `MINIPAW_PROJECT_DIR`     | 项目目录，命令前的 `--project` 优先                    |
| `MINIPAW_SQLITE_PATH`     | SQLite 文件路径，相对路径以运行目录为基准                                   |
| `MINIPAW_ALLOW_EXEC`      | `exec.run` 总开关                                     |
| `MINIPAW_EXEC_ALLOWLIST`  | 允许执行的命令名列表（逗号分隔）                       |
| `MINIPAW_TELEGRAM_TOKEN`  | Bot token（覆盖配置文件）                              |
| `MINIPAW_TELEGRAM_CHATS`  | 允许的 chat id 列表（逗号分隔）                        |
| `MINIPAW_LLM_PROVIDER/URL/MODEL/API_KEY` | 配置文件未设置 primary 时的备选配置             |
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
