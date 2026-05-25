# minipaw

> English: [README.md](README.md)

`minipaw` 是一个为**低功率、小模型部署场景**设计的高性能纯 Rust AI agent。在
本地跑不起前沿大模型的硬件上，它把三件事做扎实：

- **走 IM 接命令。** Telegram 是默认通道；任何 text-in/text-out 的 IM 传输都能
  套进同一套接入边界。
- **改代码。** 通过一小组结构化工具原语读、改、写、搜、构建、验证一个 Rust 项目
  （典型用例就是 minipaw 自己的源码）——不需要 shell 技巧。
- **自我进化。** 一个本地小 LLM（**primary**）扛日常流量；一个远端大 LLM
  （**advisor**）并行地"影子作答"，两边分歧被蒸馏成规则追加到 primary 的提示
  集。小模型在用户的真实任务上越用越熟，无需任何微调。

运行时默认是 std-only Rust。没有 async runtime、没有 GC、没有通用 JSON 库——
agent 层本身的开销近乎为零，所以硬件给的 CPU 和 token 预算几乎全部留给模型。

## 快速开始

```sh
cargo build --release
./install.sh                # 安装到 $HOME/.minipaw 并启动 onboarding
minipaw config check
minipaw task new "2 加 2 等于几？"
```

在 minipaw 自己的源码上用它（自我改进闭环）：

```sh
cd ~/git/sea/minipaw
minipaw run                 # CWD 有 Cargo.toml → project_root 自动检测
minipaw task new --subclass coding "run the tests"
```

## minipaw 做什么

### 1. IM 接命令

```sh
minipaw config telegram set --token '...' --chats '111111,222222'
minipaw config telegram pair 333333
minipaw telegram run
```

Telegram 通道只接受已配对的 chat id；配对要求登上 minipaw 宿主机执行 pair 命令。
显示 token 时做掩码。其它 IM 通道走同一套 gateway 抽象——实现一个
`AgentHandler` 注册进去就行（与 `ExecAgent`、`TelegramAgent` 并列）。

不接真 bot 也能端到端测——`gateway simulate` 从 stdin 读 gateway 事件：

```text
telegram <chat-id> <message>
agent <session-key> <message>
/quit
```

### 2. AI 辅助编程

把 minipaw 指向一个 Rust 项目（`--project <path>`，或者 CWD 里有 `Cargo.toml` 时
自动检测），它可以通过一套固定的结构化原语完成读、改、验证：

```text
EXEC: cat <path> --lines A:B    # 分页读,带 [lines A:B of N] 头
EXEC: grep <pattern> [<path>]   # 字面子串搜索,自动遍历目录树
EXEC: find <glob> [<path>]      # 按文件名匹配,支持 * 和 ?
EXEC: edit <path> [--all]       # 精确字符串原子改写
<<<OLD
<待替换的精确文本>
OLD
<<<NEW
<替换后的文本>
NEW
EXEC: write <path> [--force]    # 创建新文件,默认拒绝覆盖
<<<BODY
<文件内容>
BODY
```

内置六个 skill 覆盖典型 Rust 工作流：`cargo-check`、`cargo-test`、`cargo-fmt`、
`cargo-clippy --no-deps`、`git-status -s`、`git --no-pager diff`。首次运行会
自动写入 `<workspace>/skills/`。基于词项重叠的匹配让 `"run the tests"` 能直接
解析到 `cargo test`，不用显式拼命令。

`coding` 子类提示 overlay (`prompts/minihow.coding.md`) 在 `--subclass coding`
任务上叠加额外规则：先读再改、用结构化原语而非 shell、`DONE:` 之前先跑验证、
构建坏了不能 `DONE:`。

可选安全锁：设 `MINIPAW_CONFIRM_WRITES=1` 让每一次 `edit`/`write` 在应用前都
打印 unified diff 并等待操作员 y/N 确认。stdin 不是交互式时默认 deny——没人
能确认的话，拒绝比静默改动安全。

### 3. 自我进化

minipaw 把每条输入分类为三种意图之一（`minihow` 要做事、`miniwhy` 要推理、
`miniwhat` 查静态事实），再按 `AdvisorMode` 路由：

| Mode      | 路由策略                       | Shadow 行为     |
|-----------|--------------------------------|-----------------|
| Training  | advisor 应答全部               | primary 作为 shadow 跑 |
| Trial     | 按 class 路由（可配）          | 未被路由的那一侧作为 shadow 跑 |
| Work      | 按 class 路由                  | 不跑 shadow     |

Training / Trial 模式下 shadow 并行执行；输出对比有非零分歧时触发
`adjust-meta`——advisor 提一条 directive（通常是 `RULE_APPEND`），追加到对应
class 的提示文件。每个 class 最多 24 条规则，防止 advisor 过度增改撑爆提示。

整个闭环**有界、确定、可审计**：生成的 proposal 落盘到
`<workspace>/proposals/<时间戳>-rule-append-<task>.md`；提示文件本身是纯 markdown，
操作员可以随时编辑或回滚 agent 学到的规则。

## 为什么这样设计

### 高性能

- Release profile：`lto = "fat"`、`opt-level = "z"`、`panic = "abort"`、
  strip symbols、单 codegen unit。
- 没有 async runtime；工具分发同步执行。延迟可预测，没有 thread-scheduler 开销。
- 历史用 `VecDeque` 有界、文件读默认 256 KB 上限可配、工具输出有上限。任务
  跑多长都不会让内存超出配置的边界。
- Progressive memory disclosure：调度器不会一股脑把完整历史塞进提示——先加载
  压缩的相关度索引，再按字节预算只取分最高的那几条详情。
- TLS 走 `rustls + ring`；没有 OpenSSL 的链接面。

### 低功率

- 默认 std-only。可选 feature (`sqlite`、`telegram`、`llm-http`、`tools-exec`、
  `compact-memory`) 只在设备需要的时候开。
- 没有 daemon、没有常驻 server。`gateway run` 是一个前台循环，结束就退出；
  和宿主机进程管理器怎么衔接由用户决定。
- 文件读写走 tempfile + rename 原子操作——半途断电也不会留半文件。

### 节省 token / 算力

- skill 升级短路掉 LLM：一条 `miniwhat`（"现在几点？"）匹配上注册的可执行
  skill 时直接升级到 `minihow` 解析成一条确定命令——除了分类外不消耗 LLM 调用。
- EXEC/DONE 步数上限（`MINIPAW_MAX_SESSION_STEPS`）封掉每个任务的最坏情况。
- 分页读 (`cat <path> --lines A:B`)：一段切片就够时不必把整个文件塞进上下文。
- 循环识别：完全相同的 EXEC 会被压制，LLM 拿到带 "loop suppressed" 标记的
  缓存结果，被迫重新规划而不是在原地打转。

### 适配小模型

- 结构化原语 > 提示词工程。一个跟着 overlay 走的小 primary 能稳定地改代码、
  搜代码、验证代码；开发过程反复看到的现象是：**一个没有这些原语的大 advisor**
  **会回退到 shell idiom（`sed -i`、`grep -E '\\s'`），偶尔答错；小 primary 配**
  **结构化工具反而更稳。**
- 每个 class 都可叠加 subclass overlay：`<workspace>/prompts/<class>.<subclass>.md`
  把场景化规则叠在基础提示上，零微调成本。
- 规则追加面向操作员可读：自调优闭环产出的都是小段纯 markdown，谁都能读、能
  改、能撤销 agent 学到的规则。

## 配置

运行时 workspace 是 `~/.minipaw/`（用 `MINIPAW_WORKSPACE` 或 `MINIPAW_HOME`
覆盖）。它存二进制、`minipaw.json`、提示、skills、memory。**目标项目** （文件
操作和 exec 的根目录）是另一个概念——按 `--project <path>` → `MINIPAW_PROJECT`
env → 检测到 `Cargo.toml` 的 `$PWD` → fallback 到 workspace 的顺序解析。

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

| 变量                           | 用途                                                  |
|--------------------------------|-------------------------------------------------------|
| `MINIPAW_HOME`                 | 安装根目录（默认 `$HOME/.minipaw`）                   |
| `MINIPAW_WORKSPACE`            | 提示/skills/state 根（默认与 HOME 同）                |
| `MINIPAW_PROJECT`              | 文件操作和 exec 的目标项目目录                         |
| `MINIPAW_SQLITE_PATH`          | SQLite 存储文件路径                                    |
| `MINIPAW_MAX_FILE_BYTES`       | 单文件读/改/写上限（默认 256 KB）                      |
| `MINIPAW_MAX_SESSION_STEPS`    | EXEC/DONE 循环步数上限                                 |
| `MINIPAW_CONFIRM_WRITES`       | `1` 让 edit/write 在生效前等操作员 y/N                |
| `MINIPAW_ALLOW_EXEC`           | `exec.run` 总开关                                      |
| `MINIPAW_EXEC_ALLOWLIST`       | 允许执行的命令名列表（逗号分隔）                       |
| `MINIPAW_TELEGRAM_TOKEN`       | Bot token（覆盖配置文件）                              |
| `MINIPAW_TELEGRAM_CHATS`       | 允许的 chat id 列表（逗号分隔）                        |
| `MINIPAW_LLM_PROVIDER/URL/MODEL/API_KEY` | 用环境变量覆盖 primary 配置                 |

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
minipaw run [--project <path>]          交互式 REPL（minicore）
minipaw [--project <path>] task new <text> [--subclass <name>]
minipaw task list                       列出本进程的任务
minipaw task show <id>                  查看任务详情
minipaw memory get <key>                读取一个 fact
minipaw memory set <key> <value>        写入一个 fact
minipaw config check                    校验配置
minipaw onboarding                      交互式配置模型与通道

minipaw config advisor set ...          配置远端 advisor LLM
minipaw config advisor mode <m>         training | trial | work
minipaw config advisor route <class> <agent>
minipaw config advisor show
minipaw config advisor clear

minipaw config telegram set --token <t> --chats <ids>
minipaw config telegram pair <id>     |  unpair <id>  |  show

minipaw telegram run                    轮询 Telegram 并应答已配对 chat
minipaw gateway run                     前台 gateway（stdin + Telegram）
minipaw gateway simulate                从 stdin 读 gateway 事件（测试用）
minipaw uninstall [--keep-data|--remove-user-data|--purge]
```

REPL 里跳过 LLM 的直通指令：

```text
/ls [path]                  列目录
/read <path>                读文件（带长度上限）
/exec <program> [args...]   执行 allowlist 中的命令
/help, /quit, /exit
```

## 源码结构

```
src/
  minicore.rs       分类 → 路由 → run_session → shadow → 记录分歧
  planner.rs        分类器 + plan-step 启发式 + help 文本
  prompts.rs        class / subclass 提示渲染、规则追加
  adjustments.rs    解析 advisor directive，应用规则追加
  llm.rs            LlmClient trait + OpenAI 兼容 HTTP + offline mock
  tools.rs          fs.read / list / edit / write / grep / find、exec.run、
                    分页读、confirm hook
  skills.rs         markdown skill 注册表 + 模糊匹配 + bundle 自动安装
  memory.rs         内存存储 + 可选 SQLite + 渐进式索引
  channels/         Telegram 准入 + exec agent + IM 管道
  orchestration.rs  遗留的 heartbeat / pipeline / map-reduce 原语
  cli.rs            手写 argparse 派发
  config.rs         JSON+env 配置、project_root 解析、显示时脱敏

prompts/
  minihow.md / miniwhy.md / miniwhat.md       基础 class 提示
  minihow.coding.md                            coding subclass overlay
  adjust-meta.md                               advisor 自进化模板

skills/
  cargo-check.md / cargo-test.md / cargo-fmt.md / cargo-clippy.md
  git-status.md / git-diff.md
```

## License

MIT（见 `Cargo.toml`）。
