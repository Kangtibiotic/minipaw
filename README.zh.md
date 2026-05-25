# minipaw

> English: [README.md](README.md)

`minipaw` 是一个基于 Rust 的 AI agent，围绕**双层 LLM 拓扑**构建。
**primary** 模型承担日常请求；**advisor** 模型在并行的"影子"通道上对同一请求
独立作答并产出分歧记录。agent 对外暴露一组结构化源码操作原语、一套 IM 风格
的接入边界，以及一个由分歧驱动的闭环——把两层之间的不一致蒸馏为对本地提示
集的增量修正。

层级分配与模型规模无关：任一层都可以是本地小模型、便宜的远端模型（如
`deepseek-v4-flash`）、或前沿级远端模型（如 `deepseek-v4-pro`、GPT-5、Claude
Opus）。minipaw 的价值——确定性原语、有界资源占用、可审计的提示演进——在
不同层级组合下保持一致。

## 快速开始

```sh
cargo build --release
./install.sh                # 安装到 $HOME/.minipaw 并启动 onboarding
minipaw config check
minipaw task new "2 加 2 等于几？"
```

在 Rust 源码树上运行（自助改进场景）：

```sh
cd ~/git/sea/minipaw
minipaw run                 # CWD 有 Cargo.toml → project_root 自动检测
minipaw task new --subclass coding "run the tests"
```

## 能力

### IM 接入控制面

minipaw 把 Telegram（以及类似的 IM 传输）当成一等客户端通道，而非附加功能。
通过宿主 shell 注册的已配对 chat id 即为会话身份；后续 text-in/text-out 走与
CLI 输入相同的 gateway。

```sh
minipaw config telegram set --token '...' --chats '111111,222222'
minipaw config telegram pair 333333
minipaw telegram run
```

配对动作必须登上宿主机执行，因此即便 bot token 泄露也无法单方面纳入新的操作
员。`config telegram show` 显示时对 token 做掩码。其它 IM 通道通过实现
`AgentHandler` trait 并在启动时与 `ExecAgent`、`TelegramAgent` 一同注册即可
接入。

不接真实 bot 也能端到端测试——`gateway simulate` 从 stdin 读取 gateway 事件：

```text
telegram <chat-id> <message>
agent <session-key> <message>
```

### 源码操作原语

minipaw 指向一个项目（`--project <path>`、`MINIPAW_PROJECT`，或者 CWD 中存在
`Cargo.toml` 时自动检测）后，对外暴露一组固定的结构化原语。每个原语通过
EXEC/DONE 循环调度，并在 `coding` 子类提示 overlay 中有权威说明，LLM 据此调用。

```text
EXEC: cat <path> --lines A:B    分页读;输出带 [lines A:B of N] 头部
EXEC: grep <pattern> [<path>]   字面子串搜索;自动遍历;跳过 .git/、target/ 等
EXEC: find <glob> [<path>]      按文件名匹配,支持 * 和 ?
EXEC: edit <path> [--all]       精确字符串原子替换
<<<OLD
<待替换的精确文本>
OLD
<<<NEW
<替换后文本>
NEW
EXEC: write <path> [--force]    创建新文件;默认拒绝覆盖
<<<BODY
<文件内容>
BODY
```

`edit` 要求 `OLD` 块恰好匹配一次（或加 `--all` 匹配全部）；零匹配或非唯一匹配
返回结构化错误，避免出现意外结果。`write` 默认拒绝覆盖已有文件，需显式
`--force`；其主要用途是新文件创建。两者都通过目标目录下的 tempfile + rename
实现原子写入。

内置六个 skill 覆盖标准 Rust 工作流，首次启动时自动安装：`cargo-check`、
`cargo-test`、`cargo-fmt`、`cargo-clippy --no-deps`、`git-status -s`、
`git --no-pager diff`。分类器的词项重叠匹配让 `"run the tests"` 这种自然语言
请求能直接解析到 `cargo test`，无需显式命令语法。

设置 `MINIPAW_CONFIRM_WRITES=1` 且 stdin 是 TTY 时，每一次 `edit`/`write` 都会
先显示 unified diff 预览并等待 `[y/N]` 确认。stdin 不是交互式时默认 deny——
没人能响应时，拒绝比静默生效更安全。

### 分歧驱动的提示演进

每条输入被分类为三种意图之一——`minihow`（动作 / 计算 / 实时系统状态）、
`miniwhy`（推理 / 解释）、`miniwhat`（静态事实查询）——再按 `AdvisorMode`
路由到 primary 或 advisor：

| Mode      | 路由                                  | Shadow 行为                    | 自动规则追加 |
|-----------|---------------------------------------|--------------------------------|--------------|
| Training  | advisor 应答全部                      | primary 作为 shadow 跑          | 是           |
| Trial     | 按 class 路由（操作员可配）            | 未被路由的那一侧作为 shadow 跑   | 是（作为 proposal）|
| Work      | 按 class 路由                          | 不跑 shadow                     | 否           |
| Coding    | 只走 advisor；跳过分类                 | 不跑 shadow                     | 否           |

**Coding 模式**是人类驱动的自我改进闭环。操作员让 minipaw 读、改 minipaw
自身的 Rust 源码；每条请求都直接当作 `minihow` 动作路由到 advisor。primary
端的分类调用被跳过（操作员已经知道这是编程工作），不跑 shadow，关闭提示自动
变更——一个 coding session 期间，操作员才是事实标准，而非分歧闭环。除非操作
员显式传 `--subclass`，否则自动应用 `coding` subclass overlay。

Training 和 Trial 模式下，未被路由的那一侧并行执行同一任务。两侧输出相似度低
于阈值时触发 `adjust-meta` 流程：把当前任务和两侧输出送给 advisor，让它输出
一条 directive——通常是 `RULE_APPEND`——即"如果当时 primary 的提示里有这条
规则，它的答案就会和 advisor 一致"。解析通过的 directive 把一条编号规则追加
到对应 class 的提示文件（`prompts/<class>.md` 或其 subclass overlay）。每个
class 最多 24 条规则，防止提示无限增长。

整个闭环有界、可审、可撤销：

- 生成的 proposal 落盘至 `<workspace>/proposals/<时间戳>-rule-append-<task>.md`
- 提示文件本身是纯 markdown；操作员可随时手动覆盖学到的规则
- 相似度比较是确定性的（不用 LLM-as-judge）；分歧记录以结构化数据存储

## 工程属性

### 运行时开销低

运行时默认是 std-only Rust，单线程，无 async 执行器。工具分发同步执行，
EXEC/DONE 循环跑在调用线程。没有常驻 server 进程——`gateway run` 是一个前台
循环，结束即退出。

Release 构建使用 `lto = "fat"`、`opt-level = "z"`、`panic = "abort"`、单
codegen unit、strip symbols，目标是适配资源受限宿主机的紧凑二进制。TLS 通过
`rustls + ring`，不带 OpenSSL 链接面。

agent 层本身的 CPU 和 RAM 占用可忽略；推理要么跑在独立加速器上（本地模型），
要么走 HTTP 离开本进程（远端模型）。运行时的角色是把宿主机资源让给用户工作
负载，而不是和推理抢资源。

### 资源占用有界

- 历史用定容 `VecDeque` 持有
- 文件读默认 256 KB 上限（`MINIPAW_MAX_FILE_BYTES`），可向下收紧适配严格目标
- 工具输出按字节封顶，带显式截断标记
- EXEC/DONE 会话有步数上限（`MINIPAW_MAX_SESSION_STEPS`），防失控循环
- 内存访问遵循 progressive disclosure：先加载紧凑的相关度索引，再按字节预算
  只取分最高的几条详情；完整 transcript 永远不会被回放进提示

### 推理调用经济

- skill 升级短路掉 LLM：匹配上已注册可执行 skill 的 `miniwhat` 请求被升级为
  `minihow` 并通过确定命令解析，只需要分类那一次调用
- 分页读 (`cat <path> --lines A:B`)：能切片就不送整文件作上下文
- 循环抑制：连续相同的 EXEC 命令返回带标记的缓存结果，迫使模型重新规划而非
  原地打转
- 层级非对称路由：确定性意图类可固定到便宜那一层；复杂推理按需路由到 advisor

### 行为确定且可审计

- 文件编辑用精确字符串匹配 + 显式匹配数；不存在模糊或模型驱动的编辑
- 每次写入都走原子 tempfile + rename；不存在半应用状态
- 工具错误是结构化字符串，LLM 通过同一个 EXEC 通道消费成功和失败结果，没有
  另一套异常通路要绕
- 学到的规则是纯 markdown 文件；操作员可随时读、改、重排或删除，无需重编译

## 配置

**运行时 workspace** 是 `~/.minipaw/`（用 `MINIPAW_WORKSPACE` 或
`MINIPAW_HOME` 覆盖）。它存二进制、`minipaw.json`、提示、skills 和 memory。
**目标项目**——文件操作和 `exec.run` 解析相对路径的根目录——是另一个独立概念，
按以下顺序解析：

1. `--project <path>` CLI 标志
2. `MINIPAW_PROJECT` 环境变量
3. 当前工作目录，若其中包含 `Cargo.toml`
4. 回退到运行时 workspace

`~/.minipaw/minipaw.json`：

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

支持的 provider：`llamacpp`（任意 OpenAI 兼容本地服务）、`deepseek`、`offline`
（测试用的确定性 mock）。

### 环境变量

| 变量                           | 用途                                                   |
|--------------------------------|--------------------------------------------------------|
| `MINIPAW_HOME`                 | 安装根目录（默认 `$HOME/.minipaw`）                    |
| `MINIPAW_WORKSPACE`            | 提示 / skills / state 根（默认与 HOME 同）             |
| `MINIPAW_PROJECT`              | 文件操作和 exec 的目标项目目录                          |
| `MINIPAW_SQLITE_PATH`          | SQLite 存储文件路径                                     |
| `MINIPAW_MAX_FILE_BYTES`       | 单文件字节上限（默认 256 KB）                           |
| `MINIPAW_MAX_SESSION_STEPS`    | EXEC/DONE 循环步数上限                                  |
| `MINIPAW_CONFIRM_WRITES`       | `1` 让 edit/write 在生效前等操作员 y/N                 |
| `MINIPAW_ALLOW_EXEC`           | `exec.run` 总开关                                       |
| `MINIPAW_EXEC_ALLOWLIST`       | 允许执行的命令名列表（逗号分隔）                        |
| `MINIPAW_TELEGRAM_TOKEN`       | Bot token（覆盖配置文件）                               |
| `MINIPAW_TELEGRAM_CHATS`       | 允许的 chat id 列表（逗号分隔）                         |
| `MINIPAW_LLM_PROVIDER/URL/MODEL/API_KEY` | 用环境变量覆盖 primary 配置                  |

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
  adjustments.rs    解析 advisor directive、应用规则追加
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
