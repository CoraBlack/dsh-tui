# dsh-tui 架构

本文档描述 dsh-tui 客户端的软件架构：Rust TUI 进程如何驱动 DeepSeek
Harness 运行时，wrapper 插件桥如何在不修改 vender 的前提下补全交互能力，
以及 TUI 如何响应协议事件与终端输入。

## 1. 总览

```
┌─────────────────────────────┐         ┌────────────────────────────────────┐
│  dsh-tui-bin (Rust, TUI)    │  stdio  │  node runtime (cordis 组合)          │
│                             │  NDJSON │                                      │
│  crossterm 事件线程          │◄───────►│  sdk-jsonrpc-server (SDK 服务)       │
│  tokio 主循环 (select)       │  JSON-RPC│  dsh 插件列表 (bare 名)              │
│  HarnessClient (子进程管理)   │         │    ├─ agent-spine / llm / bash / fs │
│  SessionStore / fold 层      │         │    ├─ approval / ask-user           │
│  ConversationView (渲染)     │  loopback│    └─ tui-bridge.mjs (wrapper 桥)   │
│                             │◄──HTTP──►│        端口 → configs/.bridge-port  │
└─────────────────────────────┘         └────────────────────────────────────┘
```

- **TUI 进程**（`crates/`）通过 stdio 上的 JSON-RPC 与 runtime 通信
  （`initialize` / `session/prompt` / `shutdown`；通知 `session.event`、
  `session.status`、`subagent.*`）。
- **runtime 进程**是 node 启动的 cordis 组合：dsh 插件列表 + wrapper 的
  `tui-bridge`。组合文件、桥插件、插件注册表都在 wrapper 的 `configs/`。
- **vender/** 是固定 commit 的 DeepSeek Harness 子模块（`47f9438`），
  **绝不修改**；wrapper 的一切功能都建在 `configs/`、`crates/`、`scripts/`。

## 2. 目录结构

```
configs/                  # 运行时组合与 wrapper 插件
  tui.cordis.yml          # 组合：dsh 插件 bare 名列表 + tui-bridge
  plugins.json            # 插件注册表（dsh 插件列表 + dsh-tui-bridge 包）
  tui-bridge.mjs          # 桥插件实现（HTTP loopback）
  tui-test-ask.mjs        # 测试专用审批 seam
  tui-bridge-pkg/         # @deepseek-ai/dsh-tui-bridge 包源码（bare 注册）
  settings.example.yaml   # settings 文档示例
crates/
  dsh-wire/               # SDK 协议镜像（serde 类型 + NDJSON 传输）
  dsh-client/             # HarnessClient、事件折叠（SessionState/Store）、桥 HTTP 客户端
  dsh-tui/                # App 状态机、视图层（conversation/input/panels/…）、主题、markdown、配置
  dsh-tui-bin/            # 入口：TUI 主循环、headless、键位路由、密钥输入界面
scripts/
  link-dsh-plugins.mjs    # 物化插件注册表为 configs/node_modules 链接
  mock-llm-launcher.mjs   # 集成测试 mock LLM
vender/deepseek-harness/  # 固定 commit 子模块（只读）
```

## 3. dsh 插件桥（wrapper 侧，重点）

### 3.1 复用 dsh 插件列表 + 注册 dsh-bridge

`configs/tui.cordis.yml` 与 dsh 的 `examples/jsonrpc-agent/cordis.yml`
使用**同一批 `@deepseek-ai/*` bare 插件名**。cordis 的 bare 名从
**配置目录**（`configs/node_modules`）锚定解析，因此：

- `configs/plugins.json` 是插件注册表：21 个 dsh 包（路径指向
  `vender/...` 的包目录）+ wrapper 的 `@deepseek-ai/dsh-tui-bridge` 包
  （源码在 `configs/tui-bridge-pkg/`，re-export `tui-bridge.mjs` /
  `tui-test-ask.mjs`）。
- `scripts/link-dsh-plugins.mjs` 幂等地把注册表物化为
  `configs/node_modules/@deepseek-ai/<name>` 的 junction（Windows）/
  符号链接（unix）。
- TUI 启动（`ensure_dsh_plugin_links`）与集成测试缺链时自动执行链接；
  CI 显式执行。

### 3.2 桥端点

`configs/tui-bridge.mjs` 注入 `agents / approval / sessionQuery /
userQuestions / sessionTitle`，暴露 `127.0.0.1` loopback HTTP：

| 端点 | 职责 | 底层调用 |
|---|---|---|
| `POST /answer` | 审批应答（allow/reject） | 以 harness 自己的 `approval/asked` id 关联并 resolve |
| `POST /cancel` | 取消运行中 turn | `agent.cancel({kind:'user'})` |
| `POST /policy` | 切换审批策略 | `ctx.approval.setPolicy(agent, policy)` |
| `POST /resume` | 从持久化恢复会话 | `ctx.agents.resume({resumeSessionId, agentOptions})` |
| `POST /prompt` | 对 live agent 排队提示词 | `agent.followup(userMessage(text))` |
| `POST /rename` | 钉住会话标题 | `ctx.sessionTitle.rename(session, title)`（append 已知 `session/title` 事件） |
| `GET /sessions` | 会话列表（标题 + live/persisted） | `ctx.sessionQuery.listSessions()` + 标题快照 |
| `GET /session/{id}` | 原始事件日志 | `ctx.sessionQuery.readSession(id)` |
| `GET /questions` | pending ask-user 问题 | `ctx.userQuestions` provider 的 pending 表 |
| `POST /answer-question` | 提交问题答案（空答案=跳过） | resolve provider 的 ask |

live agent 匹配：`ctx.agents.roots()` 按 session id 精确匹配。

### 3.3 端口发现

桥在启动时把端口写入 `configs/.bridge-port`（组合文件旁）；TUI 启动时
轮询该文件并做 **TCP 连通性校验**（陈旧文件不能伪造在线桥），成功后存入
`App::bridge_port`。后续所有 HTTP 调用都走该端口；无桥组合时
`bridge_port == None`，相关功能降级（取消退化为退出、无审批/问题面板、
会话列表与 `/policy` 提示"no bridge"）。

### 3.4 关键约束：会话日志零 wrapper 事件

resume 读侧（`session-persistence` coordinator）拒绝未知事件类型，
且 `session.append` 不暴露 `ignorable` 标记——**任何 wrapper 自定义事件写进
会话日志都会让该会话无法恢复**。因此：

- 审批：bridge 不 append 自己的请求事件；answerer 从 `session.events` 里
  读取 harness 已 append 的 `approval/asked` id 作为 HTTP 关联键。
- ask-user：不走事件通道，改为 TUI 每 ~500ms 轮询 `GET /questions`。
- 重命名：只用 harness 已知的 `session/title` 事件（latest-wins）。

这是"桥接能力"与"会话可恢复"两不误的根本保证。

### 3.5 会话恢复与续跑（路径 B）

SDK `session/prompt` 对未知 id 会**新建空会话**（`sessions.prepare` 不加载
磁盘历史），因此恢复必须走桥：

1. `GET /session/{id}` 拉全量日志 → TUI 本地 `fold` 回放历史；
2. `POST /resume`（**必须带 provider/model 路由**——空路由会被
   agent-loop 以 "has no provider/model" 拒绝）；
3. 后续提示词经 `POST /prompt` 定向到恢复的 live agent（SDK server 全局
   订阅 `session/event`，新事件照常流向 TUI）。

TUI 侧用 `App::resumed_session` 记录"该会话走桥路由"，
`action_session_id()` 统一 prompt/cancel/policy 的目标会话。

## 4. TUI 响应（重点）

### 4.1 事件循环

`dsh-tui-bin` 主循环是 `tokio::select!`，五路输入：

- **terminal 事件**（crossterm 专用线程 → 无界 channel）：键位经
  `KeyEventKind::Press` 过滤（Windows 的 Release/Repeat 不再双触发），
  按上下文路由：会话列表 / 问题面板 / 审批面板 / 编辑器 / 命令；
- **client 事件流**：`HarnessClient::next_event()` → `App::apply_client_event`
  → fold 进 `SessionStore`，更新生命周期状态并标记重绘；
- **ticker**（30ms）：心跳重绘（流式分片在两次协议事件之间到达）、
  瞬时状态消息过期、~500ms 一次的 ask-user 轮询；
- **ctrl_c**：第一下 `POST /cancel`、第二下退出；
- **restore 结果通道**：恢复的日志抓取 + `/resume` 在 `spawn_blocking`
  worker 上执行（最坏 40s 不冻结 UI），带**代际计数**防止陈旧结果抢视图。

提交（Enter）在任意状态下立即排队（SDK `followup` / 桥 `/prompt` 都支持
入队），无 Ready 门——杜绝"运行中按 Enter 被静默锁定、轮次结束后自动发送"。

### 4.2 折叠层（fold）

`dsh-client::session` 把每个事件折叠进 `SessionState`：消息列表、流式预览
（`assistant/chunk` → 提交点 `assistant/message` 取代）、工具调用关联
（`tool/result` 按嵌套 block 的 call id 匹配）、turn/step 计数、
turn-end 原因、审批策略与审批请求、请求头、标题。未知事件：`ignorable`
跳过 / required 记为协议错误（重建拒绝）。`SessionStore` 按会话 id 路由，
`restore` 把拉取的日志逐事件 fold 成历史。

### 4.3 渲染管线

`ConversationView` 的分层：

1. **timeline 构建**：消息、完成的工具卡、子代理转录按事件 seq 交织成
   `TimelineBlock`；折叠目标（工具卡 / reasoning / 子代理）映射到行号，
   支持点击与键盘切换；
2. **指纹缓存**：已提交部分（消息 seq、工具完成标记、子代理状态、展开集、
   宽度）哈希成指纹，滚动-only 帧直接复用缓存行与换行计数；
3. **流式尾巴**：`state.streaming` 的内容**每帧新鲜构建**（chunk 到达不
   失效缓存，流式永不冻结），工具结果通过完成标记立即刷新；
4. **窗口化**：只布局可见行，10k 事件会话全量构建 ~37ms、缓存重绘 ~5ms。

assistant 正文经轻量 markdown 渲染（``` 代码块 / 行内 `code` / **bold**），
渲染边界统一 `sanitize`（剥离 ANSI 与控制字符）。

### 4.4 会话管理 UI

- `Ctrl+R`：拉 `GET /sessions`，覆盖层列表（live 置顶、标题按列宽截断、
  相对时间、持久化标记），`j/k` 移动、`Enter` 恢复、`n` 新建、`Esc` 关闭；
- `n`：`start_fresh_session()`（清 active + resumed）+ 视图重置；提交路径
  在发送前 `activate_session(client.session_id())`——避免 store 首个会话
  （旧会话）把新回复劫持出视野；
- 恢复为异步流程（见 3.5），期间状态栏提示 "restoring…"。

### 4.5 密钥与配置

- **密钥**：`~/.dsh/.credentials.yaml`（严格 `ref: 值` 映射，默认 ref
  `DEEPSEEK_API_KEY`，`tui.apiKeyEnv` 可改）> 进程环境 > `tui.apiKey`
  （明文兜底）；都没有 → 启动进入掩码密钥输入界面（仅注入本次 runtime）。
- **settings**：`$DSH_HOME/settings.yaml`（默认 `~/.dsh/settings.yaml`，
  `.yml`/`.json` 亦可）顶层 `tui:` section（`provider / model / maxTokens /
  theme / cwd / config / apiKey / apiKeyEnv`）；`$DSH_TUI_CONFIG` 指向独立
  文档。优先级：CLI > 环境变量 > 配置 > 默认。

## 5. 无 vender 修改（重点）

| 约束 | 实现 |
|---|---|
| 子模块零改动 | 全部功能位于 `configs/`、`crates/`、`scripts/`；插件经 bare 名 + 注册表引用，不 touch vender 文件 |
| 会话日志零 wrapper 事件 | 审批用 harness 自己的 `approval/asked` id；ask-user 走 HTTP 轮询；重命名用已知 `session/title` 事件 |
| 恢复必须可读 | resume 读侧只认已知词表，故 wrapper 不 append 任何自定义事件 |
| 干净指针 | 根仓库只记录子模块 gitlink；提交前 `git submodule status` 必须干净 |

**验证手段**：`git submodule status` 显示 pinned commit 且无 dirty；
集成测试（m0–m5、t6）全部基于真实 runtime + mock LLM，覆盖"恢复含审批
历史的会话仍可 resume"等关键场景。

## 6. 测试体系

- **单测**：各 crate 内嵌（fold 词表、渲染缓存/流式尾巴、命令解析、
  配置/密钥解析、视图行为）；
- **集成**（`crates/dsh-tui-bin/tests/`）：真实 runtime + `llm-mock-server`，
  覆盖对话/流式、审批、取消、策略、会话列表与恢复、resume 续跑、重命名、
  提问、无桥降级、新建会话；所有 spawn runtime 的测试经文件锁串行化
  （共享 `configs/.bridge-port`）；
- **CI**（`.github/workflows/ci.yml`）：harness 构建 → 插件注册表链接 →
  fmt / clippy / 全量测试。
