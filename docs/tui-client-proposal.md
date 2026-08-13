# dsh TUI 客户端技术方案（Ratatui / Rust）

> 面向 `vender/deepseek-harness`（DeepSeek Harness，简称 dsh）的终端 UI 客户端。
> 工具链：**Ratatui + Rust（已定）**。实施计划见 [tui-client-plan.md](tui-client-plan.md)；第 5.1 节保留 TS 方案的对比记录。
> 本文是技术方案，不是实现记录；决策落地后按仓库规则补 Agent Note。

## 1. 背景与目标

`vender/deepseek-harness` 是 DeepSeek Harness 的源码（pinned submodule）。它是一个插件化 agent 运行时：agent 循环、工具、会话、审批、持久化都已齐备，官方前端是浏览器 Web GUI（`dsh web`）。目标是在终端里提供同等的**人机交互层**：流式对话、工具调用可视化、审批、会话管理。

**目标**

- 一个独立的 Rust TUI 客户端进程，驱动 dsh 运行时完成完整对话闭环。
- 流式渲染 assistant 文本（token 级）、工具调用与结果、推理过程（reasoning）。
- 交互式审批（allow/reject）、提问（ask-user）、命令面板。
- 会话列表 / 恢复（复用 dsh 的持久化与查询能力）。
- 与官方 Web GUI 共享同一运行时能力，不复制 agent 循环。

**非目标**

- 不做 agent 循环、不做会话持久化、不做模型适配——全部由运行时提供。
- 不做浏览器前端；不改动 Web GUI 的 React 栈。
- 不删除会话（harness 持久化是 append-only，无删除路径；见 4.2 节 `session/delete`）。

## 2. 现状盘点：dsh 已提供的客户端接口

| 接口 | 位置 | 能力 | 对 TUI 的适配度 |
|---|---|---|---|
| SDK JSON-RPC | `packages/sdk/{protocol,server,client}` | stdio NDJSON JSON-RPC 2.0；`initialize` / `session/prompt` / `shutdown`；服务端推送 `session.event`（**全量 durable 会话日志信封**）、`session.status`（running/idle）、`subagent.started/finished`；仓库内已有 `examples/jsonrpc-agent` 完整组合 | ★★★★★ 主通道 |
| ACP | `packages/acp` | Agent Client Protocol；`session/prompt` / `session/cancel` / `session/request_permission`（一次性 allow/reject）；**只提交最终文本**（`agent_message_chunk` 按 committed message 发送） | ★★ 自动化专用；无流式、无会话恢复 |
| Web host + connection | `packages/host/webserver`、`packages/client/connection` | HTTP `/api` 桥 + WebSocket 下行流；React 客户端栈（slots、stores） | ★ 浏览器专用，TUI 不复用 |
| CLI / profile | `apps/cli` | `dsh --profile <name>`；profile = bundle 补丁层 + 用户 patch | ★★★ TUI 运行时以组合配置接入 |
| 会话查询 | `packages/session-query/*` | `listSessions` / `readSession` / `readSurface` / `filterSessions` / 搜索——**进程内服务**，未上 wire | ★★★★ 会话管理的数据源 |
| 持久化 | `packages/session/session-persistence{-jsonl,-sqlite}` | JSONL / SQLite 后端，语义检查点；**append-only，无删除路径** | ★★★★ 会话恢复的基础 |
| 审批 | `packages/interaction/user-approval` | `ctx.approval.request()` 瀑布 answerer；`ask`/`never` 策略；审计事件 `approval/asked|decided` 进会话日志；**无内置人类应答者**（Web GUI 就是那个应答者） | ★★★★ TUI 需实现自己的应答者 |
| 提问 | `packages/interaction/user-questions` | `ctx.userQuestions.ask()` + `registerProvider()`（每上下文一个 provider）；问题表单词汇（options/multiSelect/intent） | ★★★★ 桥接 provider 即可 wire 化 |

**事件词汇表（`session.event` 载荷，已核实 `packages/core/session/src/types.ts`）**：`user/message`、`assistant/chunk`（**token 级流式块，durable**）、`assistant/message`、`tool/call`、`tool/result`、`step/start`、`step/end`、`turn/start`、`turn/end`、`request/header`、`request/context`、`todo/write`；映射可声明合并扩展（如审批审计 `approval/asked`、`approval/decided`）。TUI 的渲染全部由这个信封驱动。

**差距分析（TUI 必需、wire 目前没有的）**

1. **无 mid-turn cancel**：SDK 协议没有取消方法（协议 README 明示）。
2. **无 server→client 请求**：传输层支持、服务端从不发送——协议 README 明示"为未来的审批流预留"。
3. **无会话列表/恢复方法**：`session-query` 只在进程内。
4. **无审批/提问的跨进程通道**：`user-approval` 的 answerer 与 `user-questions` 的 provider 都是进程内契约。

这四点全部落在 harness 源码内，而 dsh 处于 pre-release（无兼容承诺、可自由演进），因此**协议扩展是方案的主线**，而非绕过。

## 3. 总体架构

### 3.1 进程模型

```
┌───────────────────────────────┐  stdio JSON-RPC (NDJSON)  ┌──────────────────────────────┐
│  dsh-tui（Rust 前端进程）       │ ◄────────────────────────► │  dsh runtime（Node 子进程）    │
│  ┌─────────────────────────┐  │  initialize               │  cordis.yml 组合:              │
│  │ Ratatui UI（立即模式渲染）│  │  session/prompt           │    agent-spine +               │
│  │ 会话列表/对话/审批面板/输入 │  │  session/cancel*          │    dsh-sdk-jsonrpc-server +    │
│  ├─────────────────────────┤  │  session/list* / read*    │    dsh-user-approval +         │
│  │ 客户端状态层（纯 Rust）    │  │  ◄── session.event* 流    │    dsh-user-questions +        │
│  │ 事件 fold/会话窗口/审批队列 │  │  ◄── session.status* 流   │    dsh-sdk-interaction-bridge* │
│  └─────────────────────────┘  │  ◄── interaction/request*  │    dsh-session-query-sqlite*   │
└───────────────────────────────┘                             └──────────────────────────────┘
```

- **前端进程（Rust）**：只做呈现与人类交互。tokio 事件循环聚合三类输入——crossterm 终端事件（键盘/鼠标/尺寸变化）、协议通知（`session.event` 等）、tick 定时器（流式重绘节拍）。每个会话持有事件窗口与 fold 状态；把 `session.event` 折叠成可渲染的对话模型（消息、工具调用、reasoning），**立即模式**：每次事件/输入后按脏标记重绘一帧。
- **运行时子进程（Node）**：由 TUI 负责 spawn（复用 `dsh-sdk-client` 的 dispose 阶梯语义：协议 `shutdown` → stdin-EOF → SIGTERM → SIGKILL，用 Rust 重实现），或连接外部已启动的 `dsh-jsonrpc-agent`（`$DSH_CORDIS_CONFIG` 指定组合）。运行时组合必须遵守 **stdout 即协议**：stdout 只走 JSON-RPC 帧，日志走 stderr。
- 一个前端可持有多个会话（多会话 tab），`session.event` 按 sessionId 路由到各自窗口。

### 3.2 运行时组合（cordis.yml）

运行时组合直接以仓库里现成的 [`examples/jsonrpc-agent/cordis.yml`](../vender/deepseek-harness/examples/jsonrpc-agent/cordis.yml) 为基线（spine + `dsh-sdk-jsonrpc-server` + DeepSeek 适配器 + bash/fs/subprocess 能力 + JSONL 持久化 + 子代理 + 压缩），TUI 版在此基础上调整：

```yaml
# tui 运行时组合（在 examples/jsonrpc-agent/cordis.yml 之上）
- id: sdk-jsonrpc-server
  name: '@deepseek-ai/dsh-sdk-jsonrpc-server'   # 已有：serve SDK 客户端
- id: agent-spine
  name: '@deepseek-ai/dsh-agent-spine-demo'     # 已有：loop/tools/session/…（无 UI、无 executor）
- id: sessions
  name: '@deepseek-ai/dsh-session-persistence-jsonl'   # 已有：会话持久化
- id: approval
  name: '@deepseek-ai/dsh-user-approval'        # 新增：审批 seam
- id: user-questions
  name: '@deepseek-ai/dsh-user-questions'       # 新增：提问 seam（Service Definition）
- id: tui-interaction-bridge
  name: '@deepseek-ai/dsh-sdk-interaction-bridge'      # 新增（扩展包）：审批/提问 → wire
- id: session-query
  name: '@deepseek-ai/dsh-session-query-sqlite'        # 新增：会话列表（M3）
```

要点：stdout 只走 JSON-RPC 帧（该文件头部注释即此约定）；`agent-spine-demo` 是 executor-less/UI-less spine，持久化与审批由应用组合显式添加（与 headless/web profile 的做法一致）。

### 3.3 数据流（一次对话）

1. TUI `initialize`（携带 workspace cwd、provider/model 路由、可选 maxTokens；响应携带能力公告，见 4.5）。
2. 用户输入 → `session/prompt`（返回 durable enqueue 的 `messageId`）。
3. 运行时把每个 durable 事实作为 `session.event` 推送（`user/message` → `assistant/chunk` 流式 → `tool/call`/`tool/result` → `turn/end` …），TUI 增量 fold 并渲染。
4. `session.status: idle` → 本轮结束。
5. 审批路径（扩展后）：工具请求 → `user-approval` seam → bridge answerer 转为 `interaction/request`（server→client）→ TUI 弹审批面板 → 用户 allow/reject → `interaction/answer` → bridge 回填 `allowed-once`/`rejected` → 模型只看到工具结果（审计事件 `approval/asked|decided` 照常入日志，log-only）。
6. 提问路径：`dsh-tool-ask-user` → `ctx.userQuestions.ask()` → bridge provider 转为 `interaction/request`（kind=question）→ TUI 渲染问题表单 → `interaction/answer` 带回 `{answers:[...]}` → seam 经工具结果路径回到模型。

## 4. 协议扩展详细设计（核心章节）

### 4.0 设计原则

1. **沿用现有 wire 风格**：newline-delimited JSON-RPC 2.0、紧凑帧；类型注册进 `HarnessSdkRequestMap` / `HarnessSdkNotificationMap`；载荷复用 `dsh-session` 的 `SessionEvent` 与 `dsh-llm` 的 `ContentBlock` 词汇，不另造平行结构。
2. **实现位置**：方法在 `HarnessSdkJsonRpcServer`（`packages/sdk/server`）内实现；交互桥接是独立插件 `packages/sdk/interaction-bridge`（`@deepseek-ai/dsh-sdk-interaction-bridge`，归 `sdk/` 组——"drive Harness runtimes from another process" 的组语义）；类型与文档在 `packages/sdk/protocol`。
3. **错误码**：新增 closed union `SdkErrorCode`，经 JSON-RPC error 响应的 `data.code` 传递（对齐 `SessionQueryError.code` 的写法）；协议级错误（方法不存在）维持 `-32601`。
4. **能力公告替代版本协商**：pre-release 无版本协商（`serverInfo.version` 0.0.1 且未被校验）。扩展在 `initialize` 结果中新增可选 `capabilities: string[]`（如 `'session.cancel'`、`'interaction'`、`'session.query'`）。旧运行时无该字段 → TUI 按能力降级（见 4.5）。未知方法对旧客户端自然是 `-32601`。
5. **模型可见性纪律**：bridge 不新增任何模型可见输入。审批决策经 seam 的审计事件与工具结果路径；提问答案经 `user-questions` seam 既有路径。TUI 画什么、日志里就能重建什么（与 harness"model-visible ⟺ logged"一致）。
6. **不 bump `SESSION_FORMAT_VERSION`**：扩展只新增 wire 方法与交互通道，不改变会话日志结构。

### 4.1 基础：事件流（现状即满足，TUI 依赖）

- `session.event` 推送**每个** durable 事实，含 `assistant/chunk`（token 级流式）。TUI 无需扩展即可流式渲染。
- `session.status` 驱动状态行（running/idle）；`subagent.started/finished` 驱动子代理指示。
- 审批审计事件（`approval/asked`、`approval/decided`，由 `user-approval` 声明合并进事件映射）随流到达——TUI 可用于审批面板的只读回显与历史重建。
- 客户端 fold 规则：只消费 durable 事实；渲染可重建（web GUI conversation-node 语义的 Rust 版）。

### 4.2 新增 client→server 方法

#### `session/cancel`（M2）

| 项 | 规格 |
|---|---|
| params | `{ sessionId: Branded<SessionId> }` |
| result | `{}` |
| 语义 | 取消指定会话的在途 turn。对齐 ACP `session/cancel`：**只作用于寻址的 agent**，其 pending prompt 结算为 cancelled；其他会话不受影响。 |
| 幂等 | 对 idle/不存在会话是 no-op 成功 `{}`（对齐 ACP"unknown ids are no-ops"）；不产生 `TURN_NOT_ACTIVE` 错误。 |
| 联动 | 取消时：结算该 agent 所有 pending 的 `interaction/request`（发 `interaction/close`，reason=`cancelled`）；`session.status` 照常推送 idle。 |
| 与 dispose 的关系 | `session/cancel` 是**运行中取消**；客户端仍保留完整 dispose 阶梯（shutdown → EOF → SIGTERM → SIGKILL）作为兜底。 |

服务端实现：经 `ctx.agents` 的取消路径（ACP 桥已有同语义实现可参照）；错误：sessionId 格式非法 → `INVALID_PARAMS`。

#### `session/list`（M3）

| 项 | 规格 |
|---|---|
| params | `{}`（v1 不支持过滤；`filterSessions` 的过滤语义留待按需） |
| result | `{ sessions: SessionSummary[] }`；`SessionSummary = { sessionId, title?, createdAt, lastActiveAt?, status: 'running'\|'idle', parentSessionId?, source: 'live'\|'persisted' }` |
| 语义 | 桥 `ctx.sessionQuery.listSessions()`（newest-first、live 优先合并、克隆记录）。 |
| 错误 | 组合中无 `session-query` → `SESSION_QUERY_UNAVAILABLE`（TUI 隐藏会话列表并提示）；持久化不可读 → 透传 `SESSION_QUERY_PERSISTENCE_FAILED` 语义。 |

服务端注：`session-query` 是可选服务，用 `ctx.get('sessionQuery')` 探测（harness 规则：可选服务用 `ctx.get`）。

#### `session/read`（M3）

| 项 | 规格 |
|---|---|
| params | `{ sessionId }` |
| result | `{ sessionId, header, events: SessionEvent[] }`——**与 `session.event` 通知同信封**，客户端用同一 fold 函数回放历史 |
| 语义 | 桥 `readSession()`：完整 detached 原始日志，经过与 resume 相同的核心回放校验；**不**把会话进入 live store。 |
| 错误 | 不存在/损坏 → `SESSION_NOT_FOUND` / `SESSION_CORRUPT`（透传 session-query 语义）。 |

设计取舍：v1 返回完整原始日志（大会话靠 TUI 窗口化渲染消化，传输量可接受）；`readSurface`（折叠后表面）作为大日志优化备选，不进 v1。

#### `session/resume`（M3）

| 项 | 规格 |
|---|---|
| params | `{ sessionId, cwd? }` |
| result | `{ sessionId }` |
| 语义 | 桥 harness 内部 resume 路径：`readSession` 校验 → 进入 live store → 附加 agent（复用 server 现有的"gets or creates one agent per sessionId"）。resume 后 `session/prompt` 继续历史上下文。 |
| 幂等 | 已 live 的会话直接成功返回。 |

注意（来自 connection 包已知限制）：恢复"未附加"的会话可能创建 host 侧 agent 并给首次打开增加延迟——TUI 在恢复期间显示 loading 态。

#### `session/delete`（**v1 不做**）

harness 持久化是 append-only（写协调器、无删除 API）。`session/delete` 依赖先补 harness 删除能力，列为 deferred；TUI 会话列表 v1 不提供删除操作。

#### `interaction/answer`（M2）

| 项 | 规格 |
|---|---|
| params | `{ interactionId: Branded<InteractionId>, answer: ApprovalAnswer \| QuestionAnswer }`；`ApprovalAnswer = { kind: 'approval', decision: 'allow'\|'reject' }`；`QuestionAnswer = { kind: 'question', answers: [{ id, selected: string[], custom? }] }`（形状对齐 `AskUserQuestionAnswer`） |
| result | `{}` |
| 错误 | `INTERACTION_NOT_FOUND`（未知/已过期）、`INTERACTION_ALREADY_ANSWERED`、`INTERACTION_CLOSED`（已 cancelled/aborted） |
| 幂等 | 重复应答按错误返回，bridge 侧以首次为准。 |

### 4.3 新增 server→client 通道

#### `interaction/request`（server→client **请求**，M2）

为什么用请求而非纯通知：a) **liveness**——客户端必须回 ack（响应 `{}`），无应答者时 bridge 快速失败，把 approval 结算为 `unavailable`（seam 的 fail-closed 语义）；b) 显式关联生命周期。传输层本就支持 server→client 请求，Python SDK 的 responder surface 已预留。

| 字段 | 说明 |
|---|---|
| `interactionId` | branded，服务端铸造，`interaction/answer` 回带 |
| `kind` | `'approval'` \| `'question'` |
| `sessionId` / `agentId` | branded；agentId 用于 locality 校验与审计关联 |
| `tool?` | kind=approval 时：`{ name, reason?, callId? }`（seam 只携带这些；**不携带工具参数**——user-approval 现状） |
| `question?` | kind=question 时：`{ questions: [{ id, question, detail?, header?, options?, multiSelect?, intent? }] }`（形状对齐 `AskUserQuestionRequest`） |
| `expiresAt?` | 可选截止；v1 bridge 不强制超时，字段预留 |

#### `interaction/close`（server→client 通知，M2）

`{ interactionId, reason: 'cancelled' \| 'aborted' \| 'expired' }`——TUI 收到后清理面板。触发点：turn 被 `session/cancel` 取消（cancelled）、agent/会话销毁（aborted）、未来超时（expired）。`answered` 不需要（TUI 自己知道答过）。

### 4.4 运行时侧：`dsh-sdk-interaction-bridge` 插件

新包 `packages/sdk/interaction-bridge`，职责与纪律：

1. **审批 answerer**：注册 `approval/request` 瀑布监听。只应答**本连接拥有**的 agent 的请求（locality 纪律：service-snapshot 的 `local` 标志 + 精确 agent 身份，照 ACP 桥的做法）；其余 `next()` 委托（Web GUI 共存的场景不抢答）。收到请求 → 发 `interaction/request`（kind=approval）→ 等 `interaction/answer` → 以 `allowed-once`/`rejected` 回填 seam。应答后不产生任何模型可见输入；审计事件由 seam 自行落日志。
2. **提问 provider**：`ctx.userQuestions.registerProvider(...)`（每上下文一个 provider；TUI 组合中无 Web provider，无冲突）。`ask(request)` 转发为 `interaction/request`（kind=question）→ `interaction/answer` 的 `answers` 直接回传。
3. **policy 纪律**：`never` 策略下 seam 在派发前直接拒绝（不产生交互请求），bridge 不干预；`approval/policy` 事件随事件流推送，TUI 状态栏直接展示。
4. **生命周期**：连接断开（客户端消失）→ 结算所有 pending interactions 为 `cancelled`（对齐 ACP 桥 teardown：先拒绝新工作、结算 pending、再处置 agent 句柄）；`interaction/close` 随之发出。
5. **配置**：无新增 Config（v1）；bridge 的可用性由组合决定（缺 seam 则对应能力不注册，fail loud 由 seam 契约承担）。

### 4.5 capabilities 公告与降级

`InitializeResult` 增加可选 `capabilities: string[]`（`'session.cancel'`、`'interaction'`、`'session.query'`）。TUI 启动握手后按能力裁剪 UI：

| 运行时能力 | TUI 行为 |
|---|---|
| 无 `session.cancel` | Ctrl+C 运行中直接走进程关闭（老行为）；状态栏提示 |
| 无 `interaction` | 审批面板降级为只读回显（`approval/asked` 事件仍可达），审批自动失败（seam fail-closed） |
| 无 `session.query` | 隐藏会话列表与恢复 |

旧客户端连新运行时：多出的 server→client 请求若无应答者，bridge 快速失败为 `unavailable`——行为仍正确（fail-closed）。

### 4.6 Rust 客户端协议镜像与一致性保障

Rust 侧没有类型共享，漂移是主要风险，三层缓解：

1. **serde 镜像类型**：`dsh-wire` crate 按 `packages/sdk/protocol` 的类型手工镜像（`SessionEvent` 用 `#[serde(tag=...)]` 枚举 + **未知事件容忍**：新增变体落到 `#[serde(other)]` 兜底，旧客户端遇新事件不崩溃、按通用块展示）。
2. **fixtures 一致性测试**：harness 的 keyless 快照 JSONL（会话日志与 JSON-RPC 转录）直接作为 Rust 测试 fixture 喂给 fold 与反序列化测试——协议改了什么，Rust 侧测试立刻红。
3. **跨语言对拍测试（可选，M5）**：同一运行时同时挂 TS 客户端与 Rust 客户端，断言两者观察到的事件序列一致。

（更激进的方案：在 harness 里加一个从 TS 协议类型生成 Rust 类型的生成器——复用 typert 的图遍历能力；成本高，列为 M4+ 选项，不阻塞主线。）

### 4.7 协议扩展的测试与门禁（harness 侧）

- **单元**：每个新方法的参数校验与错误码；bridge 三态（allow/reject/cancel）、locality（非本连接 agent 不抢答）、policy never、answer-after-close。
- **keyless snapshot**：扩展现有 JSON-RPC 场景驱动（`examples/jsonrpc-agent/tests`），录制含 `interaction/request → answer` 的完整转录，keyless 重放比对（对齐 ACP snapshot harness 的模式）。
- **门禁**：`test:coverage` per-file 100%（新增包同标准）；非平凡变更带 Agent Note；README/JSDoc 同步；`doc-sync` 绿。
- `SESSION_FORMAT_VERSION` 不 bump（不改日志结构）；`serverInfo.version` 维持 0.0.1，锚定 submodule 指针。

## 5. TUI 工具链选型（已定：Ratatui）

| 工具链 | 语言 | 优势 | 劣势 | 结论 |
|---|---|---|---|---|
| **Ratatui** | Rust | 立即模式与事件流 fold 天然契合；crossterm 跨平台（Windows Terminal 良好）；`TestBackend` 可测试性；单静态二进制；性能 | 无类型共享，需镜像协议（4.6 缓解）；异步与进程管理需 tokio | **选定** |
| Ink + React | TypeScript | 与 dsh 同语言、直接复用 `dsh-sdk-client` | 非完整 TUI 工具链（无面板/鼠标）；大滚动区性能需节流 | 备选（若未来要深度复用 TS 类型） |
| Bubble Tea | Go | 成熟组件（viewport/mouse/tabs） | 同跨语言成本；生态组件少于 Ratatui | 不推荐 |
| Textual | Python | 可与 Python SDK 配对 | 分发差；Python SDK 偏自动化 API | 不推荐 |

**技术栈明细**

- `ratatui`（立即模式渲染，crossterm 后端）+ `crossterm`（终端事件/原始模式/鼠标/尺寸）。
- `tokio`（async runtime：子进程 spawn、stdio 异步 IO、mpsc 通道、信号处理）。
- `serde` / `serde_json`（wire 镜像与 NDJSON 编解码）。
- `unicode-width`（CJK 宽字符布局——对话以中文为主，必须正确）。
- `tui-textarea`（输入区：多行、光标、粘贴、历史）。

**异步与事件循环**

```
crossterm 事件线程 ──► mpsc ──┐
协议通知（子进程 stdout）──► mpsc ──┼──► tokio::select! ──► 更新状态 ──► 脏标记 ──► ratatui draw()
tick 定时器（流式节拍 30ms）──►     ┘                              （立即模式：每帧全量重绘，增量在状态层）
```

- 输入与协议事件互不阻塞；渲染只在主循环同步执行。
- 流式渲染：`assistant/chunk` 到达即标脏；tick 保证未满帧时也有视觉刷新。
- 子进程管理：复用 dsh-sdk-client 的 dispose 阶梯语义（shutdown → stdin-EOF → SIGTERM → SIGKILL）；Windows 用 `taskkill` 兜底 SIGKILL 语义。

### 5.1 对比：TypeScript/Ink 方案的收益与成本（决策记录）

> 决策：**已选 Ratatui + Rust（2026-06）**。理由：全屏长驻 TUI 的主流生态在 Rust/Go 阵营（见下方 2026 生态事实）、终端原生体验与单二进制分发、以及用户偏好。本节保留 TS 方案分析作对比记录——若未来协议镜像成本成为主要矛盾，可重新评估。

**2026 生态事实（主流性参考）**：2026 年的四大 TUI 框架是 Bubble Tea（Go）、Ratatui（Rust）、Textual（Python）、Ink（JS/React）。全屏长驻型 TUI 应用的主流是 Rust 与 Go（lazygit/k9s/gum/posting 为 Go，atuin/slumber/yazi/bottom/gitui 为 Rust，helix 为 Rust 自研）；Ink 星标很高（约 35.6k，高于 Ratatui 约 19.1k）但主流用途是**交互式 CLI**（表单/向导），长驻全屏应用少，鼠标需第三方包。TS 侧的新动向是 SST 的 OpenTUI（Bun+Zig，约 9.4k）在补全屏短板，但生态尚早；Blessed 已停止维护。数据来源：[TUI 框架对比（2026-03 更新）](https://github.com/wistrand/melker/blob/main/agent_docs/tui-comparison.md)、[TUI Renaissance 2026](https://www.youngju.dev/blog/culture/2026-05-14-tui-development-ratatui-bubbletea-ink-textual-terminal-ui-renaissance-deep-dive-2026.en)。

**TS 的技术优势**

1. **端到端类型共享，漂移风险≈0**：`dsh-sdk-protocol` 的 wire 类型、`dsh-session` 的 `SessionEvent`、`dsh-llm` 的 `ContentBlock` 直接 import；协议扩展（M2/M3）与客户端在同一类型系统内，typecheck 在**编译期**强制 wire 一致性。Rust 方案第 4.6 节的"serde 镜像 + 未知事件容忍 + 跨语言对拍"三层防漂移机制整体不再需要。
2. **直接复用 `dsh-sdk-client`**：`HarnessClient`（initialize/prompt/订阅/typed errors：`JsonRpcResponseError`、`SdkProtocolError`、`TransportClosedError`…）与 dispose 阶梯（shutdown→stdin-EOF→SIGTERM→SIGKILL）已实现且有 harness 测试背书；该包 README 明言"为 repo 邻近的 TypeScript 消费者"而写——TUI 正是其目标场景。
3. **扩展工作单语言闭环**：bridge 插件、protocol 类型、server 方法、client 增量、TUI 界面全部 TS——一个 PR 可同时改协议与客户端；Rust 方案下同一改动要跨两仓库、两语言、两套纪律维护。
4. **测试基础设施复用**：vitest + keyless 快照重放 + `llm-mock-server` + 集成驱动模式直接沿用；TUI 视图测试有 `ink-testing-library`（渲染到字符串/模拟按键）；harness 的 JSONL fixtures 直接喂给客户端测试。
5. **工具链收敛**：Node/pnpm 本来就是运行时子进程的前置条件——TS 客户端**不引入新的运行时依赖**；无 cargo/clippy/fmt 双纪律、无双语言 CI、无 Cargo.toml。
6. **渲染语义迁移成本低**：Web 客户端的 conversation-node fold 语义与纯函数助手（如 `ui-primitives` 的 markdown 纯文本投影）是同语言参考实现，移植近乎零摩擦。

**成本降低（对照 Rust 计划的工作项，逐项映射）**

| Rust 计划工作项 | TS 方案对应 |
|---|---|
| `dsh-wire` crate（serde 镜像 + 传输 + JSON-RPC 关联 + 错误码 + 未知事件容忍） | 直接依赖 `dsh-sdk-protocol` / `dsh-sdk-client`，仅薄封装（估省 1–2k 行代码及其配套测试） |
| `dsh-client` crate（spawn/初始化/订阅/dispose 阶梯） | 复用 `HarnessClient`；`cancel`/`answer` 等新方法随 harness 扩展同 PR 落地 |
| M5 跨语言对拍测试 | 取消（类型共享使漂移风险≈0） |
| cargo/clippy/fmt 纪律、双工具链 CI | 统一 pnpm/vitest/oxlint |
| Windows 信号与进程清理（taskkill 兜底等） | 客户端 dispose 阶梯已处理 |

**TS 的代价（诚实列出）**

- **Ink 不是完整 TUI 工具链**：鼠标需第三方（`ink-mouse`）或手动 ANSI 序列；面板/视口组件需自建（`react-boxes` 或自绘）；高频 `assistant/chunk` 流式下的 React 重排需批处理 + 窗口化渲染。
- **分发弱于 Rust**：Node SEA / `bun compile` 可用，但体积与启动时间不如静态二进制；不过运行时子进程本就要求 Node 环境，客户端不新增硬依赖。
- **终端体验天花板**低于 Ratatui：精细布局、自定义 widget、极大会话的性能余量。

**结论**：若优先"最小成本快速交付 + 协议演进安全"，TS 明显占优；若优先"终端原生体验 + 单文件分发"，维持 Ratatui。混合方案（Rust TUI + TS sidecar 进程）不推荐——增加 IPC 复杂度且未消除镜像成本。

## 6. 界面与交互设计

**视图结构**

- **会话列表视图**：标题（来自 `session-title` 服务）、时间、状态；`j/k` 或方向键导航，`Enter` 恢复，`n` 新建。
- **对话视图**：按事件流 fold 渲染——`assistant/chunk` 流式追加文本、`tool/call`/`tool/result` 折叠为卡片（名称/参数/结果/耗时）、reasoning 默认折叠（`Tab` 展开）、审批/提问请求弹出底部面板。
- **输入区**：tui-textarea 多行输入（`Enter` 发送，`Alt+Enter` 换行），`/` 或 `:` 前缀命令面板（新建会话、切换模型、切换 approval 策略、帮助）。
- **状态栏**：当前会话、provider/model、approval 策略（ask/never）、连接状态（connected/running/idle）、子代理活动、能力降级提示。

**键位草案**

| 键 | 动作 |
|---|---|
| `Enter` / `Alt+Enter` | 发送 / 换行 |
| `Ctrl+C` | 空闲时退出；运行中先发 `session/cancel`（无能力则直接关闭） |
| `y` / `n` | 审批面板 allow / reject |
| `Tab` | 折叠/展开 reasoning |
| `Ctrl+P` | 命令面板 |
| `Ctrl+R` | 会话列表 |
| 鼠标（可选） | 滚动、点击工具卡片展开 |

**渲染正确性要求**

- 渲染只消费 durable 事件（`session.event`），不消费瞬时状态——TUI 画什么、日志里就能重建什么。
- 流式追加必须增量（append-only 文本块）；大会话滚动区窗口化渲染（只布局可见行），避免整帧 O(n) 文本布局。
- 多会话并发：事件按 sessionId 路由到各自窗口，`session.status` 驱动各自状态行。

## 7. 工程结构

```text
deepseek-client/
├── vender/deepseek-harness/     # pinned submodule：运行时（pnpm 构建）+ 协议扩展演进源
├── docs/tui-client-proposal.md  # 本文档
├── Cargo.toml                   # cargo workspace
├── crates/
│   ├── dsh-wire/                # 协议镜像：serde 类型 + NDJSON JSON-RPC 传输 + 错误码 + 能力枚举
│   ├── dsh-client/              # 高层客户端：spawn/initialize/prompt/cancel/answer/订阅/会话管理
│   ├── dsh-tui/                 # Ratatui 界面：视图/键位/输入区/主题（不依赖 dsh-client 之外的 IO）
│   └── dsh-tui-bin/             # 二进制入口：运行时定位、信号处理、事件循环装配
└── scripts/                     # 构建/运行辅助（定位 harness 构建产物、集成测试驱动）
```

**运行时（Node 侧）依赖与构建**

- harness 是私有 workspace，用 pnpm 构建：`cd vender/deepseek-harness && pnpm install && pnpm run build`。
- TUI 以 `dsh-jsonrpc-agent`（或 node `lib/bin.js` + cordis.yml）为子进程。定位顺序：`DSH_RUNTIME_DIR` 环境变量 → `PATH` 中的 `dsh` → 默认 vender 构建目录。
- 分发：`cargo build --release` 单二进制；运行时作为外部依赖（M5 决策是否捆绑运行时目录进发布包）。

**协议扩展的归属**

- wire 方法、bridge 插件在 vender 内正式演进（Agent Note + 快照 + 测试，见 4.7），wrapper 更新 submodule 指针消费；Rust 前端留在 wrapper。
- 若暂不动 vender：M1 纯用现有 SDK 能力交付（无 cancel/审批/会话列表），扩展按 4.2→4.3 顺序补——分期设计保证每阶段可交付。

## 8. 测试与质量

**Rust 前端（wrapper 内，cargo 纪律）**

- 单元：fold 逻辑、JSON-RPC 关联（request/response/notification）、错误路径（`cargo test`）。
- 视图快照：ratatui `TestBackend` 断言渲染 buffer（对话行、工具卡片、审批面板的文本布局）。
- 集成：spawn 真实运行时（keyless——harness 的 `llm-mock-server` 或快照重放），断言 TUI 状态与渲染输出。
- 静态：`cargo clippy`（deny warnings）+ `cargo fmt --check`。
- 跨语言对拍测试（M5，可选）：TS 与 Rust 客户端事件序列一致性（4.6-3）。

**协议扩展（vender 内，遵守 harness 纪律）**

- 见 4.7：单元 + keyless snapshot + per-file 100% coverage + Agent Note + `doc-sync`。

**验收路径（端到端）**

1. 冷启动运行时 → 发 prompt → `assistant/chunk` 流式渲染 → idle。
2. 审批策略 ask 下工具请求弹出面板 → allow/reject → 工具结果出现；`never` 下无面板、工具直接拒绝。
3. 新会话 → 退出 → 重启 → 会话列表 → 恢复 → 历史完整渲染。
4. 运行中 Ctrl+C → `session/cancel` 生效 → 可继续新 prompt。

## 9. 里程碑

| 阶段 | 内容 | 出口标准 |
|---|---|---|
| M0 集成 | cargo workspace；`dsh-wire` 传输层；运行时定位；`initialize`/`session/prompt` 跑通 | 一条 prompt 的最终文本出现在 TUI |
| M1 对话核心 | 事件 fold（含 `assistant/chunk` 流式）；Ratatui 对话视图/输入区/状态栏；退出清理 | 完整对话闭环（无审批场景）；视图快照测试绿 |
| M2 协议扩展·交互 | vender 内实现 `session/cancel` + `interaction/request/answer/close` + bridge 插件；Rust 侧取消与审批面板 | 审批面板可用；harness 快照测试绿 |
| M3 会话管理 | `session/list/read/resume` 扩展 + Rust 会话列表/恢复视图 | 恢复历史会话完整渲染 |
| M4 体验打磨 | reasoning 折叠、工具卡片、命令面板、主题、鼠标、搜索 | 日常可用 |
| M5 质量与分发 | 跨语言对拍、集成测试、单二进制打包、文档 | 验收路径全绿 |

## 10. 风险与开放问题

| 风险 | 影响 | 缓解 |
|---|---|---|
| Rust 镜像类型与 TS 协议漂移 | 解析失败/渲染错乱 | 4.6 三层缓解：serde 镜像 + fixtures 一致性测试 + 跨语言对拍；未知事件容忍 |
| SDK wire 无 cancel/审批/会话管理 | M2/M3 依赖 harness 扩展 | 分期交付；M1 零扩展；扩展在 vender 内按仓库纪律演进 |
| 异步/进程管理复杂度（tokio child 清理、Windows 信号） | 悬挂子进程/退出竞态 | 复用 dispose 阶梯语义；集成测试覆盖退出路径；Windows 用 taskkill 兜底 |
| Ratatui 生态（输入区、复杂布局需自绘） | 开发成本 | tui-textarea；自定义 widget 收敛在 dsh-tui 内 |
| 大滚动区/长文本性能 | 卡顿 | 窗口化渲染；脏标记；measure 缓存 |
| 运行时版本耦合 | 前端/运行时错配 | capabilities 公告 + 降级；锚定 submodule 指针 |
| 运行时组合的 Windows 差异 | bash 套件在 Windows 排除 | 运行时 cordis.yml 按平台选插件；Windows 上 pwsh 原生可用 |

**决策记录（2026-06，均已定，实施计划见 [tui-client-plan.md](tui-client-plan.md)）**

| 决策点 | 决议 |
|---|---|
| 工具链 | **Ratatui + Rust**（全屏 TUI 主流生态 + 终端原生体验 + 单二进制分发） |
| 运行时定位 | 查找顺序：`DSH_RUNTIME_DIR` → `PATH` 中 `dsh` → vender 默认构建目录；M5 决定发布包是否捆绑运行时 |
| `expiresAt` 超时 | **不进 v1**（字段预留；close 由 turn 结束/取消驱动） |
| `filterSessions` | **不进 v1**（`session/list` 以 `{}` 起步） |
| 跨语言对拍测试 | 不占里程碑；以"fixtures 一致性测试"（Rust 直接消费 harness 快照 JSONL）为常驻防线，对拍仅在漂移疑点时手动执行 |
| `session/delete` | v1 不做（harness 持久化 append-only，无删除路径） |
