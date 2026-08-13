# dsh TUI 客户端实施计划（Ratatui / Rust）

> 配套文档：[技术方案](tui-client-proposal.md)（架构、协议规格、选型记录）。
> 本文是**可执行的细碎计划**：每个任务都是原子交付单元，含文件级内容、验收命令与出口标准。
> 决策基线见第 0 节；vender 内任务遵循 harness 仓库纪律（Agent Note / snapshot / 100% coverage / doc-sync）。

## 0. 决策基线（已定，不再讨论）

| 项 | 决议 |
|---|---|
| 工具链 | Ratatui + Rust（cargo workspace，wrapper 仓库内） |
| 协议 | dsh SDK JSON-RPC（stdio NDJSON）；扩展方法在 vender 内实现 |
| 运行时 | `node <harness>/packages/examples/jsonrpc-demo/lib/bin.js <cordis.yml>`，组合基线 `examples/jsonrpc-agent/cordis.yml` |
| 运行时定位 | `DSH_RUNTIME_DIR` → `PATH` 中 `dsh` → vender 默认构建目录 |
| 事件渲染 | 只消费 durable 事件（`session.event`）；fold 规则对齐 web conversation-node 语义 |
| keyless 测试 | `llm-mock-server`（OpenAI 兼容，`DEEPSEEK_BASE_URL` 指向）+ 真实运行时子进程 |
| v1 范围 | 无 `expiresAt` 超时、无 `filterSessions`、无 `session/delete`（append-only 无删除路径） |

## 1. 环境与一次性准备

| # | 任务 | 验证 |
|---|---|---|
| P-1 | 安装 rustup stable + cargo；确认 `cargo --version` | `cargo --version` 输出 ≥1.8x |
| P-2 | 确认 Node ≥22.19：`node --version`；corepack 可用 | `corepack --version` |
| P-3 | 拉取并构建 harness：`git submodule update --init --recursive` → `cd vender/deepseek-harness && corepack enable && pnpm install && pnpm run build` | `vender/deepseek-harness/packages/examples/jsonrpc-demo/lib/bin.js` 存在 |
| P-4 | 冒烟：`node vender/deepseek-harness/packages/examples/jsonrpc-demo/lib/bin.js vender/deepseek-harness/examples/jsonrpc-agent/cordis.yml`（空 stdin 立即 EOF，应退出 0） | 退出码 0，stderr 无异常 |
| P-5 | 冒烟 mock LLM：`cd vender/deepseek-harness && pnpm run mock:llm -- --port 8000 --api-key mock-key --sequence success --repeat-last`（后台） | stdout 出现 `ready` 记录（含 `/v1` base URL） |

## 2. 目标工程结构

```text
deepseek-client/
├── vender/deepseek-harness/        # submodule：运行时 + 协议扩展演进源（pnpm）
├── docs/tui-client-proposal.md     # 技术方案（已定稿）
├── docs/tui-client-plan.md         # 本文档
├── Cargo.toml                      # workspace（resolver = "2"）
├── crates/
│   ├── dsh-wire/                   # 协议镜像层：serde 类型 + NDJSON 传输 + JSON-RPC 关联
│   │   └── src/{lib,types,transport,jsonrpc,error}.rs
│   ├── dsh-client/                 # 客户端层：运行时进程管理 + RPC 方法 + 订阅 + 会话 fold
│   │   └── src/{lib,launcher,runtime,client,session,interaction,error}.rs
│   ├── dsh-tui/                    # 界面层：App 状态机 + 视图 + 键位 + 主题（纯渲染）
│   │   └── src/{lib,app,keys,theme,event_loop}.rs
│   │   └── src/views/{conversation,input,statusbar,session_list,approval,command}.rs
│   └── dsh-tui-bin/                # 二进制入口：参数解析 + 运行时发现 + 信号处理
│       └── src/main.rs
├── configs/tui.cordis.yml          # 备选：wrapper 私有插件时启用；默认直接用 vender 的 examples/jsonrpc-agent/cordis.yml（M2 起由 vender 侧演进）
├── scripts/                        # 辅助脚本（mock 起停、fixtures 拉取）
└── tests/                          # 跨 crate 集成测试（spawn 真实运行时）
```

**依赖方向**：`dsh-tui-bin → dsh-tui → dsh-client → dsh-wire`（单向，无环）。fold 与状态机在 `dsh-client::session`（无 UI 依赖，可单测）；视图只读状态。

**关键 crate 版本**（以 `cargo add` 时最新稳定为准，提交 Cargo.lock）：`ratatui`、`crossterm`、`tokio`（features: rt-multi-thread, process, io-util, sync, time, signal, macros）、`serde`/`serde_json`、`unicode-width`、`tui-textarea`（输入区，或自绘）、`tracing` + `tracing-subscriber`（日志走 stderr，绝不碰 stdout）。

**git 纪律**：wrapper 仓库首次提交 = 脚手架（docs + Cargo.toml + crates 骨架）；vender 内修改在 vender 自己的 git 历史里提交（或上游 PR），wrapper 只更新 submodule 指针，两个仓库各自独立提交，禁止混提。

## 3. 里程碑总览

| 阶段 | 内容 | 依赖 | 估算（人日） |
|---|---|---|---|
| M0 | 脚手架 + wire 传输 + 最小闭环（无 UI） | P 系列 | 2–3 |
| M1 | 事件 fold + Ratatui 对话视图 + 输入/状态栏 + 退出 | M0 | 4–6 |
| M2 | vender 协议扩展（cancel + interaction）+ bridge 插件 + Rust 审批面板 | M1 | 5–7（vender 3–4 + Rust 2–3） |
| M3 | vender 会话管理扩展（list/read/resume）+ 会话列表/恢复视图 | M2 | 4–5 |
| M4 | reasoning 折叠、工具卡片、命令面板、主题、鼠标、搜索 | M3 | 3–5 |
| M5 | 一致性测试、集成矩阵、单二进制分发、文档、CI | M4 | 2–3 |
| 合计 | | | **20–29** |

每阶段出口标准 = 该阶段全部任务验收命令绿 + 端到端验收路径对应条目通过。**任何阶段不得带红上提交**。

---

## 4. M0 — 脚手架与最小闭环

目标：`dsh-tui-bin` 能 spawn 运行时、握手、发一条 prompt、把最终文本打到 stdout、干净退出。

| # | 任务（文件级） | 验收 |
|---|---|---|
| M0-1 | 根 `Cargo.toml`（workspace members = 4 crates，resolver 2，release profile 优化）+ `.gitignore`（target/）+ `rust-toolchain.toml`（stable） | `cargo metadata` 通过；`cargo build --workspace` 空 crate 编译通过 |
| M0-2 | `dsh-wire/src/types.rs`：serde 镜像——`InitializeParams/Result`（含 `serverInfo.name/version`）、`SessionPromptParams/Result`（`messageId`）、`ShutdownParams`、通知载荷（`SessionEventNotification`、`SessionStatusNotification`、`SubagentStarted/FinishedNotification`）、`SessionEvent` 枚举（tagged，覆盖 12 个已知变体 + `#[serde(other)]` 兜底 + `content: Value` 保留原始载荷）、`ContentBlock` 基础形态（text/reasoning/tool_use/tool_result）、`SdkErrorCode`（M2 再扩） | `cargo test -p dsh-wire`：serde 往返 + 未知事件容忍用例绿 |
| M0-3 | `dsh-wire/src/transport.rs`：`LineTransport`——tokio `AsyncRead`/`AsyncWrite` 上按 `\n` 切帧（处理分片/粘包/CRLF），畸形 JSON 行忽略（对齐 TS 实现）；`close()` 只摘监听不毁流 | 单元测试：分片输入、一次多帧、畸形行跳过 |
| M0-4 | `dsh-wire/src/jsonrpc.rs`：`Message` 枚举（request/response/notification）；`Peer`——pending map（`HashMap<Id, oneshot>`）、`request()`（超时 + `JsonRpcResponseError` 透传 code/data）、`notify()`、通知分发（`mpsc` 广播）、**server→client 请求的 responder 注册表**（预留，M2 用） | 单元测试：乱序响应、超时、`-32601`/`-32603` 透传 |
| M0-5 | `dsh-client/src/launcher.rs`：运行时发现（`DSH_RUNTIME_DIR` → `PATH` 中 `dsh` → 默认 `vender/deepseek-harness`）；解析出 `node <...>/jsonrpc-demo/lib/bin.js <config>` 命令；config 默认 `vender/deepseek-harness/examples/jsonrpc-agent/cordis.yml`，可被 `--config`/`DSH_CORDIS_CONFIG` 覆盖 | 单测：三种发现顺序 + 缺失时报错信息可读 |
| M0-6 | `dsh-client/src/client.rs` + `error.rs`：`HarnessClient`——`start()`（spawn + 握手，失败 reap 重试一次）、`initialize(cwd, provider, model, max_tokens)`、`prompt(text) -> message_id`、`shutdown()`、`subscribe() -> EventStream`（session.event/status 合并流）、typed errors（`WireError/TimeoutError/TransportClosedError{exit_code, stderr_tail}`） | 单测：状态机（未握手拒绝调用、closed 后拒绝复用） |
| M0-7 | `dsh-client/src/process.rs`：dispose 阶梯——`shutdown`（1s）→ 写 stdin EOF（等待 6s）→ SIGTERM（3s）→ SIGKILL（Windows 用 `taskkill /F /T` 兜底）；`TransportClosedError` 携带退出码与 stderr 尾部 | 单测：假进程（`node -e` 脚本）逐级验证各阶梯触发与幂等 |
| M0-8 | `dsh-tui-bin/src/main.rs`：参数解析（`--runtime-dir`、`--config`、`--cwd`、`--provider`、`--model`、`--max-tokens`）；流程：spawn → initialize → prompt → 订阅打印事件摘要 → `session.status==idle` 后打印最终 assistant 文本 → shutdown | 集成测试（见 M0-9） |
| M0-9 | `tests/m0_roundtrip.rs`：keyless 集成——helper 启动 mock LLM（`pnpm run mock:llm -- --port <随机> --api-key mock-key --sequence success --repeat-last`，子进程，等 `ready` 行）；env：`DEEPSEEK_BASE_URL=http://127.0.0.1:<port>/v1`、`DEEPSEEK_API_KEY=mock-key`；spawn 真实运行时 → prompt("ping") → 断言收到 `user/message` + `assistant/chunk` + `assistant/message` + `turn/end`，且 `session.status` 出现 running→idle | `cargo test --test m0_roundtrip` 绿；子进程全部回收（`tasklist` 无残留 node） |
| M0-10 | 提交脚手架（wrapper git 首次提交：docs/ + Cargo.toml + crates + scripts/）；`README.md`（M0 段：环境、构建、运行命令） | `git status` 干净；README 含 `cargo run --bin dsh-tui-bin -- --cwd <dir>` 示例 |

**出口标准**：M0-1..M0-10 验收全过；`cargo clippy --workspace -- -D warnings` 与 `cargo fmt --check` 绿。

---

## 5. M1 — 对话核心 ✅ 已完成（2026-08，9 次提交）

目标：完整对话闭环——多行输入、流式渲染、状态栏、退出清理。

> 实现偏差（以代码为准）：① fold 的事件窗口按到达序保留（seq 排序/去重在 live 流中天然有序）；② 事件循环直接放在 `dsh-tui-bin`（`main.rs`），`dsh-tui` 只提供 `App`/`LoopEvent`；③ `session/cancel` 占位为 `Unsupported` 错误而非 no-op；④ M1-7 的"运行中 Ctrl+C"路径在 M2 前为直接关闭；⑤ harness 快照 JSONL fixtures 未接入（以合成事件 + 真实运行时集成测试覆盖）。

| # | 任务（文件级） | 验收 |
|---|---|---|
| M1-1 ✅ | `dsh-client/src/session.rs`：`SessionState` fold——事件窗口（有界）、消息列表（user/message、assistant/message）、assistant 文本累积（`assistant/chunk` append + `assistant/message` 提交点取代预览）、tool call/result 关联表、step/turn 状态、reasoning 块分离、`approval/policy` 事件记录、未知事件规则（ignorable 跳过 / required 拒绝重建）、畸形载荷记 `protocol_error` 不 panic；`apply(&mut self, event)` 纯函数 | 8 单测绿；dsh-wire 同步补 `StreamChunk`/`TurnStart/End`/`Step`/`ToolResult` 载荷镜像（+2 测试） |
| M1-2 ✅ | `dsh-client/src/session_store.rs`：`SessionStore` 多会话路由（session.event/status、subagent 通知 → 首见顺序 fold 状态）；`status_of` 缺省 idle | 5 单测绿 |
| M1-3 ✅ | `dsh-tui/src/app.rs`：App 状态机（`Booting/Ready/Running/Quitting`）+ 脏标记 + `LoopEvent`（Terminal/Client/Tick） | 7 单测绿；ratatui 0.29 + crossterm 0.28.1 + tui-textarea 0.7 对齐（版本分裂会出两份 crate） |
| M1-4 ✅ | `dsh-tui/src/views/conversation.rs`：对话视图——wrap（WordWrapper 模拟行数）、窗口化滚动（offset 从最新内容起算，0 贴底）、滚动条、流式预览、工具单行摘要、已提交 reasoning 暗色展示 | 6 TestBackend 快照绿 |
| M1-5 ✅ | `dsh-tui/src/views/input.rs`：输入区（tui-textarea）——多行、`Enter` 发送 / `Alt+Enter` 换行、历史（↑↓，去重、上限 100）；提交 trim + 空拒 | 7 单测绿 |
| M1-6 ✅ | `dsh-tui/src/views/statusbar.rs` + `keys.rs`：状态栏（状态/会话/策略/告警/提示）；`KeyEvent → Action` 纯映射 | 10 单测绿 |
| M1-7 ✅ | `dsh-tui-bin` 交互模式：crossterm 事件线程 → mpsc；tokio select（终端事件/客户端事件/30ms tick/ctrl_c）；Submit 仅在 Ready 且显式标志时发送；所有退出路径恢复终端 + `client.close()`（协议 shutdown + dispose 阶梯）；`--headless` 保留 | 门禁绿 |
| M1-8 ✅ | `tests/common` 共享辅助 + `tests/m1_conversation.rs`：真实运行时 `reasoning_success` turn → App fold → ConversationView 渲染帧断言（流式 chunk、提交文本+reasoning、帧含两者） | 集成绿（真实运行） |
| M1-9 ✅ | 静态门禁 + README/计划更新 | 全绿（83 测试） |

**出口标准**：一条 prompt 从输入到流式渲染到 idle 全闭环；退出无悬挂；快照/集成测试绿。

---

## 6. M2 — 协议扩展·交互（vender + Rust）

### 6.1 vender 侧（在 `vender/deepseek-harness` 内实现，遵循仓库纪律）

| # | 任务 | 验收 |
|---|---|---|
| M2-V1 | `packages/sdk/protocol`：新增类型——`SessionCancelParams`、`InteractionAnswerParams`（`ApprovalAnswer`/`QuestionAnswer`）、`InteractionRequest`（server→client request 载荷）、`InteractionCloseNotification`、`SdkErrorCode`（closed union：`INVALID_PARAMS`/`SESSION_NOT_FOUND`/`INTERACTION_NOT_FOUND`/`INTERACTION_ALREADY_ANSWERED`/`INTERACTION_CLOSED`/`SESSION_QUERY_UNAVAILABLE`…）；`InitializeResult` 增可选 `capabilities: string[]`；注册进 `HarnessSdkRequestMap`/`HarnessSdkNotificationMap` | `pnpm run typecheck` 绿；README 更新（协议方法表 + capabilities） |
| M2-V2 | `packages/sdk/server`：`HarnessSdkJsonRpcServer` 实现——`session/cancel`（对齐 ACP：只取消寻址 agent；idle/未知 no-op；联动结算 pending 交互并发 close）、`interaction/answer`（路由到 bridge 的 pending 表；错误码三态）、server→client `interaction/request` 发送（走传输层既有 responder 通道）、`interaction/close` 通知、`capabilities` 静态声明（`['session.cancel','interaction']`） | 单元测试：参数校验、错误码、幂等、close 联动；`test:coverage` 该包 per-file 100% |
| M2-V3 | 新包 `packages/sdk/interaction-bridge`（`@deepseek-ai/dsh-sdk-interaction-bridge`）：① approval answerer——`approval/request` 瀑布监听，**只应答本连接拥有的 agent**（service-snapshot `local` 标志 + 精确 agent 身份；否则 `next()` 委托）；转发 `interaction/request`，等 `interaction/answer` 回填 `allowed-once`/`rejected`；② 提问 provider——`ctx.userQuestions.registerProvider()`，`ask()` → `interaction/request(kind=question)` → 答案回传；③ 连接断开：结算全部 pending 为 `cancelled`（对齐 ACP 桥 teardown）；④ `never` 策略不干预（seam 已拒绝） | 单元：三态（allow/reject/cancel）、locality（非本连接不抢答）、answer-after-close、policy never；包注册进 workspace（`packages/README.md` 组表、tsconfig 聚合） |
| M2-V4 | 组合与快照：`examples/jsonrpc-agent/cordis.yml` 增补 `dsh-user-approval`、`dsh-user-questions`、`dsh-sdk-interaction-bridge`；扩展现有 JSON-RPC 场景驱动（`examples/jsonrpc-agent/tests`），录制含 `interaction/request → answer` 的转录；`dsh-sdk-client` 同步增补 `cancel()`/`answerInteraction()`/`onInteractionRequest`（TS 客户端与协议同 PR 演进） | `pnpm run test:snapshot` 绿；`pnpm run test:coverage` 绿；`pnpm run doc-sync` 绿 |
| M2-V5 | Agent Note（`.agents/notes/implemented/feature/2026-06-*-sdk-interaction-wire.md`）：交互通道设计、capabilities 决策、locality 纪律、错误码词汇；README/JSDoc 随改 | 笔记通过 `verify-agent-note-*`；`pnpm run doc-sync` 绿 |
| M2-V6 | vender 提交（独立 git 历史）→ wrapper `git submodule status` 确认新指针 → wrapper 单独提交指针更新 | 两个仓库各自干净 |

### 6.2 Rust 侧

| # | 任务 | 验收 |
|---|---|---|
| M2-R1 | `dsh-wire`：镜像 M2-V1 新类型（cancel/answer/interaction/close、`capabilities`、`SdkErrorCode` 扩展）；server→client 请求 responder 通道启用（M0-4 预留） | serde 往返测试；未知字段容忍 |
| M2-R2 | `dsh-client`：`cancel()`、`answer_interaction()`、`on_interaction_request` 回调注册、capabilities 解析与暴露；`session.status` 关联 cancel 结果（`cancelled` 结算） | 单测：方法参数序列化、回调分发、能力缺失降级 |
| M2-R3 | `dsh-tui/src/views/approval.rs`：审批面板——`interaction/request(kind=approval)` 弹出（工具名/reason），`y`/`n` → `answer_interaction`；`interaction/close` 清理；提问面板（kind=question：选项列表 + 自定义输入）；状态栏显示 policy（来自 `approval/policy` 事件） | 快照测试：面板渲染、y/n 应答、close 清理、question 选项渲染 |
| M2-R4 | 降级逻辑：capabilities 缺失时——运行中 Ctrl+C 直接走关闭；审批面板只读回显（`approval/asked` 事件）并提示"审批不可用" | 集成测试：连旧运行时（`--runtime-dir` 指向未扩展构建）行为正确 |
| M2-R5 | `tests/m2_interaction.rs`：keyless 集成——mock LLM 序列 `tool_call_success,success`；运行时组合启用审批（ask 策略 + 某工具要求审批；Windows 用 pwsh/fs 工具，Linux/macOS 用 bash）；断言：工具请求 → 面板出现 → `y` → `tool/result` 落日志；`n` → 拒绝结果；运行中 cancel → turn 结算 cancelled → 可继续新 prompt | 集成测试绿（Windows + Linux 各跑一遍） |

**出口标准**：审批/提问/取消三路径端到端可用；harness 侧门禁全绿；vender 与 wrapper 双仓库提交规范。

---

## 7. M3 — 会话管理

### 7.1 vender 侧

| # | 任务 | 验收 |
|---|---|---|
| M3-V1 | `packages/sdk/protocol`：`SessionListParams/Result`（`SessionSummary{sessionId,title?,createdAt,lastActiveAt?,status,parentSessionId?,source}`）、`SessionReadParams/Result`（header + `events: SessionEvent[]`）、`SessionResumeParams/Result`；`capabilities` 增 `'session.query'` | typecheck 绿；README 更新 |
| M3-V2 | `packages/sdk/server`：三个方法——`session/list`（`ctx.get('sessionQuery')` 探测，缺服务 → `SESSION_QUERY_UNAVAILABLE`）、`session/read`（桥 `readSession()`，透传 `SESSION_NOT_FOUND`/`SESSION_CORRUPT`）、`session/resume`（readSession 校验 → 进 live store → 附加 agent；已 live 幂等） | 单元 + 快照（`examples/jsonrpc-agent` 组合增 `dsh-session-query-sqlite`）+ coverage 100% |
| M3-V3 | Agent Note + README/JSDoc + `doc-sync`；vender 提交 → wrapper 指针更新 | 门禁绿；双仓库干净 |

### 7.2 Rust 侧

| # | 任务 | 验收 |
|---|---|---|
| M3-R1 | `dsh-wire`/`dsh-client`：`list_sessions()`、`read_session()`（返回 events 走同一 `SessionState::fold` 回放）、`resume_session()`；`SessionSummary` 类型 | 单测：回放 `read_session` 结果与 live 流 fold 结果一致 |
| M3-R2 | `dsh-tui/src/views/session_list.rs`：会话列表视图（标题/时间/状态；`j/k` 导航、`Enter` 恢复、`n` 新建；恢复期 loading 态）；`Ctrl+R` 切换 | 快照测试：列表渲染、导航、loading |
| M3-R3 | 降级：capabilities 无 `session.query` 时隐藏列表并提示 | 集成测试：旧运行时行为 |
| M3-R4 | `tests/m3_sessions.rs`：新建会话 → 退出 → 重启 → 列表含旧会话 → 恢复 → 历史完整渲染（事件数与顺序与退出前一致）；多会话并发事件路由 | 集成测试绿（持久化目录用临时 `DSH_SESSION_ROOT`） |

**出口标准**：会话列表/恢复闭环；恢复渲染与 live 渲染一致。

---

## 8. M4 — 体验打磨

| # | 任务 | 验收 |
|---|---|---|
| M4-1 | 工具卡片：`tool/call`+`tool/result` 折叠为卡片（名称/参数摘要/结果预览/耗时），`Enter` 展开/收起 | 快照测试 |
| M4-2 | reasoning 折叠：reasoning 块默认折叠为一行摘要，`Tab` 展开（流式期间可实时预览） | 快照测试 |
| M4-3 | 命令面板：`/` 或 `:` 前缀——新建会话、切换模型（`session/...` 无此方法 → 面板先支持"新建/恢复/切换 policy/帮助"；切换模型走 TUI 本地态 + 提示重启运行时） | 快照 + 集成 |
| M4-4 | 主题：深浅色自动（终端配色查询）、256/truecolor 降级、`NO_COLOR` 尊重 | 手动验收 + 快照（固定配色） |
| M4-5 | 鼠标（可选）：滚动、点击卡片展开（crossterm `MouseCapture`） | 手动验收 |
| M4-6 | 会话内搜索：`Ctrl+F` 本地文本过滤（fold 状态内匹配 + 高亮）；不做远端 `searchSessions` 扩展 | 快照测试 |
| M4-7 | 性能：长会话（>10k 事件）滚动流畅（窗口化 + measure 缓存）；流式 60fps 不丢帧 | 基准测试（`criterion` 或手动计时，记录基线） |

**出口标准**：日常可用——连续使用 1 小时无卡顿/无内存增长异常；全部键位有文档。

---

## 9. M5 — 质量与分发

| # | 任务 | 验收 |
|---|---|---|
| M5-1 | fixtures 一致性测试完善：把 harness 快照 JSONL 全量接入 Rust 测试矩阵（脚本定期同步 + 版本记录），协议变更时 Rust 侧第一时间红 | 同步脚本可重复执行；变更演练（改一个字段 → 测试红） |
| M5-2 | 集成矩阵：Windows + Linux（GitHub Actions：`cargo test/clippy/fmt` + harness 构建 + mock LLM 场景；真实 key 的 e2e 单独 workflow，自跳过） | CI 全绿 |
| M5-3 | 分发：`cargo build --release`；决定运行时捆绑（发布目录含 harness 构建产物 vs 外部依赖）并实现对应发现逻辑 | 打包后从干净环境可运行（mock 冒烟） |
| M5-4 | 文档：README（安装/配置/键位/故障排查）、架构说明（进程模型、事件流、扩展点）、`docs/` 与方案/计划交叉引用 | 文档评审通过 |
| M5-5 | 端到端验收路径 4 条全绿（见第 12 节）；性能基线记录 | 验收清单勾选 |

---

## 10. 测试策略（汇总）

| 层 | 手段 | 位置 |
|---|---|---|
| 协议镜像 | serde 往返、未知事件容忍、畸形输入 | `dsh-wire` 单测 |
| 客户端逻辑 | fold/状态机/错误路径/进程阶梯（假进程） | `dsh-client` 单测 |
| 视图 | ratatui `TestBackend` buffer 断言 | `dsh-tui` 单测 |
| 端到端（keyless） | 真实运行时 + `llm-mock-server`（`DEEPSEEK_BASE_URL` 指向） | `tests/` 集成 |
| 端到端（真实 key） | `DEEPSEEK_API_KEY` 存在时运行，否则跳过 | `tests/` 集成（M5 CI 单独 job） |
| 协议扩展（vender） | vitest 单元 + keyless 快照 + per-file 100% coverage + doc-sync | harness 既有门禁 |

**keyless 集成测试配方（所有阶段通用）**：

```sh
# 1) 起 mock（测试内自动完成；手动冒烟用）：
cd vender/deepseek-harness && pnpm run mock:llm -- --port 8000 --api-key mock-key --sequence success --repeat-last
# 2) 运行时组合里已读取的环境（examples/jsonrpc-agent/cordis.yml 的 !!js 表达式）：
DEEPSEEK_BASE_URL=http://127.0.0.1:8000/v1 DEEPSEEK_API_KEY=mock-key DSH_SESSION_ROOT=<临时目录>
# 3) 驱动：spawn bin → initialize → prompt → 断言事件与 idle
```

---

## 11. 执行纪律

1. **顺序执行**：任务按编号推进；前一任务验收不绿不进入下一任务；并行仅限无依赖项（如 M2-V1 与 M2-R1 前的类型清单评审）。
2. **vender 内任务**：先读对应包 README 与相关 Agent Note；非平凡改动必须带 Agent Note；`pnpm run test:coverage && pnpm run test:snapshot && pnpm run doc-sync && pnpm run typecheck && pnpm run lint` 全绿才提交。
3. **wrapper 内任务**：`cargo test --workspace && cargo clippy --workspace -- -D warnings && cargo fmt --check` 全绿才提交；提交粒度 = 一个任务。
4. **双仓库纪律**：vender 改动在 vender 提交 → wrapper 更新指针单独提交；禁止 wrapper 提交包含 vender 未提交的脏状态（提交前 `git submodule status` 检查）。
5. **文档随行**：每个里程碑更新 README 与 `docs/`；方案/计划文档与实际不符时以计划为准修订。
6. **失败处理**：环境相关失败（Windows/WSL/端口占用）先记录再排查，禁止静默改测试绕过；mock 行为序列按场景显式命名，不用随机模式做断言。

## 13. 执行记录与环境适配（M0 实测）

**本机（DSH 沙箱，Windows）环境事实**，后续 agent 直接复用：

1. **沙箱封锁 schannel TLS**：cargo/git/.NET 全部 `SEC_E_NO_CREDENTIALS`，Node 自带 TLS 正常。
   - 适配：`scripts/cargo-mirror.mjs`（Node 无依赖反向代理，把 crates.io sparse registry 以 `sparse+http://127.0.0.1:8787/` 暴露）+ `.cargo/config.toml`（已 gitignore）+ `CARGO_HOME` 指向仓库内 `.cargo-home/`（用户目录不可写）。正常网络机器删除 `.cargo/` 与 `.cargo-home/` 即可。
2. **harness 安装**：`pnpm install` 的 root postinstall（`install-lefthook.mjs`）在 submodule 布局下必失败（拒绝 `core.worktree` 在 common config 时启用 worktreeConfig）——这是**设计行为**，不是故障。设 `CI=true` 即可跳过（脚本第 692 行显式返回）。完整命令：
   `$env:CI='true'; pnpm install --config.confirmModulesPurge=false && pnpm run build:lib`
   （`confirmModulesPurge=false` 避免无 TTY 时 purge 确认失败；`build:lib` 即可产出 SDK 运行时，无需 `build:web`。）
3. **Windows dispose 阶梯**：taskkill 在沙箱被拒（Access denied）→ `process.rs` 实现为 taskkill 失败回退 `Child::start_kill()`（TerminateProcess），测试 `dispose_ladder_reaps_stubborn_child` 覆盖。
4. **后台任务易丢**：本会话中后台 job 注册表多次重置（job 丢失、node 进程成孤儿）。长任务（harness 构建、cargo 门禁）统一后台跑 + `*> logfile` 重定向，靠文件而非 job 输出收集结果；孤儿进程不 kill（用户约束），靠幂等重跑与锁自愈。
5. **M0 测试教训**：`cargo test` 卡死多为测试自身死锁——`responses_out_of_order` 顺序 await 与逆序响应互等（改 `tokio::join!`）、`close` 测试 `server.await` 等永不结束任务（改有界等待）、untagged 单例变体不匹配字符串（`SurfaceOp` 手写 Deserialize）。写并发/超时测试时先自查"谁在等谁"。

## 14. M1 执行记录（2026-08）

1. **版本分裂**：tui-textarea 0.7 依赖 ratatui ^0.29 / crossterm ^0.28，与 ratatui 0.30 + crossterm 0.29 并存会在树里出现**两份 crate**（Block/Widget/Input 类型全不兼容）。对齐方案：ratatui 0.29.0 + crossterm 0.28.1（`cargo tree -p dsh-tui | findstr ratatui` 排查）。
2. **ratatui 0.29/0.30 API 差异**：`Scrollbar` 是 `StatefulWidget`（按值传）；`Paragraph::line_count` 私有（0.30）→ 自实现 WordWrapper 行数模拟；`Text::height()` 无宽度参数。
3. **tui-textarea 0.7**：`TextArea::widget()` 已废弃（clippy 强制）→ 直接 `Widget::render(&textarea, ...)`；`Input::from(crossterm KeyEvent)` 在版本对齐后可用。
4. **镜像脚本缺陷**：cargo 请求下划线路径（`tu/i_/tui_textarea`），crates.io 真实索引是连字符（`tu/i-/tui-textarea`）→ 镜像 404 时做 `_`→`-` 回退；版本解析靠索引文件最新条目（tui-textarea 无 0.8，只能降级 ratatui）。
5. **测试数据要按真实载荷写**：`turn/end` 缺 `reason`、`approval/policy` 缺 `policy` 都会走"畸形载荷"路径而非被忽略——fold 的容错是特性，测试构造数据要符合协议。
6. **渲染方向感**：Paragraph 从顶部滚动，`scroll_offset`（距最新内容的行数）要反转 + clamp；空态判断需包含 `tool_calls`。
7. **日志卫生**（用户要求）：测试/门禁日志统一进 `.logs/`（gitignore），不再散落工作区根目录。

## 12. 端到端验收清单（最终）

- [ ] 冷启动：`dsh-tui-bin --cwd <dir>` → prompt → 流式渲染 → idle（keyless + 真实 key 各一次）
- [ ] 审批：ask 策略下工具请求弹面板 → allow/reject 后工具结果出现；never 下无面板、工具直接拒绝
- [ ] 会话：新建 → 退出 → 重启 → 列表 → 恢复 → 历史完整渲染（与退出前逐事件一致）
- [ ] 取消：运行中 Ctrl+C → `session/cancel` 生效 → 可继续新 prompt；无悬挂子进程
- [ ] 降级：连未扩展的旧运行时，各能力按 capabilities 降级且不崩溃
- [ ] 分发：release 构建从干净环境可运行（mock 冒烟）
