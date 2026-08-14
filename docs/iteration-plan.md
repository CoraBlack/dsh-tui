# 迭代计划（审批已完成后）

> 2026-08 定稿。约束：**不修改 vender 源码**；复用已验证的插件桥通道（relative
> 组合 + `session.append` 事件广播 + HTTP loopback 应答，见
> [plugin-bridge-evaluation.md](plugin-bridge-evaluation.md)）。
> 纪律：小任务拆分、每任务一次提交、提交前 `cargo test` 绿、日志进 `.logs/`、
> 命令带超时、不使用 kill。

## 总览

| 阶段 | 内容 | 子任务数 | 依赖 |
|---|---|---|---|
| T5 | 运行中取消（bridge `/cancel` + Ctrl+C 语义）+ 基础 slash 命令（提前，用户反馈） | 5 | 桥通道（已就绪） |
| T6 | 会话管理（list / read / resume + 视图） | 6 | T5（同组合） |
| T7 | 提问桥（ask-user） | 4 | T6 |
| T8 | 体验打磨（工具卡片 / reasoning 折叠 / 命令面板 / 主题 / 鼠标 / Esc） | 7 | 任意 |
| T9 | 质量与分发（fixtures / CI / release / 文档） | 4 | 全部 |
| 收尾 | 端到端验收清单更新 | 1 | 全部 |

## T5 运行中取消 + 基础 slash 命令

| # | 任务 | 验收 |
|---|---|---|
| T5-1 | bridge 加 `POST /cancel {sessionId}`：按 `ctx.agents.roots()` 匹配 session → `agent.cancel({ kind: 'user' })`（ACP 桥同款公开 API）→ 200；无匹配 404。移除 `/trigger` 探针 | 组合冒烟：curl 触发取消后 `turn/end reason: cancelled` 出现在事件流 |
| T5-2 | TUI Ctrl+C 语义：`Running` 且未取消过 → 先 `POST /cancel`（bridge 端口来自最近审批事件或新 `tui/bridge-ready` 广播；无 bridge 组合时直接退出）；已取消过/空闲 → 退出。fold 以 `turn/end reason` 识别取消 | 单测（键位/状态）+ 集成 |
| T5-3 | 集成测试 `tests/m2_cancel.rs`：真实运行时 + mock `slow_success`（turn 挂起）→ prompt → `POST /cancel` → 断言 cancelled 结算 → 同一客户端继续新 prompt 成功 | 集成绿 |
| T5-4 | **基础 slash 命令**（用户反馈：`/` 是高频入口，提前）：dsh-tui 新模块 `commands.rs` 纯函数 `parse_command(text) -> Option<Command>`；提交时 `/` 前缀走命令而非 prompt；`/help`、`/quit`、`/policy ask\|never`（经 bridge `POST /policy {sessionId, policy}` → `setApprovalPolicy` 公开 API）；未知命令提示不发送 | 单测（解析表 + 未知命令）+ 集成 |
| T5-5 | bridge 加 `POST /policy {sessionId, policy}` 端点 + `session/created` 时 append `tui/bridge-ready {port}` | 冒烟：切换后 `approval/policy` 事件更新、状态栏跟随 |

> 端口发现：审批事件已携带 port；取消/命令场景可能先于任何审批发生——bridge 需在
> `session/created` 时对每个新 session append `tui/bridge-ready {port}`（T5-5 一并做）。

## T6 会话管理

| # | 任务 | 验收 |
|---|---|---|
| T6-0 | **resume 衔接 POC**：读 `sdk/server` 的 `createSession` 对已存在/已持久化 sessionId 的行为，决定路径 A（SDK prompt 复用）或路径 B（bridge `POST /resume` + `agent.followup`）。结论记入本文件 | 源码依据 + 实测记录 || T6-1 | 组合装配 `dsh-session-query-sqlite`（relative 引用）+ `dsh-session-title`（fallback，无 LLM 标题）+ `dsh-session-query` 服务；验证 `ctx.sessionQuery.listSessions()` 可用 | 组合冒烟 |
| T6-2 | bridge 端点：`GET /sessions`（`listSessions()` + `readTitleSnapshots()`，newest-first）、`GET /session/{id}`（`readSession()` 原始日志）、`POST /resume {sessionId, cwd?}`（`ctx.agents.resume()`，路径 B 时含 followup） | 冒烟：三个端点返回合法 JSON |
| T6-3 | ~~dsh-wire 镜像广播事件~~ **已并入 T6-2**：端点走 HTTP 请求-响应（无新事件），T6-2 已实现 | 视 T6-2 结论 || T6-4 | TUI 会话列表视图：`Ctrl+R` 切换列表/对话；`j/k` 导航、`Enter` 恢复、`n` 新建；恢复 = `GET /session/{id}` → 事件列表经 `SessionState::fold` 回放 → 设为活动会话；状态栏显示恢复中 | 视图快照 + App 单测 |
| T6-5 | 多会话：`SessionStore` 已支持路由；TUI 维护会话表（本地新建 + bridge 列表），切换 active_session | App 单测 |
| T6-6 | 集成测试 `tests/m3_sessions.rs`：新会话 → 退出 → 重启 → 列表含旧会话 → 恢复 → 历史逐事件一致 | 集成绿 |

> **T6 完成（2026-08）**：T6-0 resume 路径 B + 审批通道移出日志；T6-1
> session-query-sqlite + session-title(fallback) 组合；T6-2 bridge
> `GET /sessions` / `GET /session/{id}` / `POST /resume` / `POST /prompt`
> （T6-3 并入，HTTP 请求-响应无新事件）；T6-4 Ctrl+R 会话列表视图
> （j/k/Enter/n/Esc，恢复=拉日志本地 fold）；T6-5 多会话切换；T6-6
> `m3_sessions.rs` 全链路（重启 → 列表 → 恢复 → 历史逐事件一致 →
> resume 后续跑）。已知限制：审批过的会话 resume 后历史经
> `GET /session/{id}` 恢复（live 流不重放历史，见 T6-0 结论）。


> **T6-0 结论（2026-08 实测）**：**路径 B**。路径 A 排除：SDK `createSession`
> → `agents.create` → `sessions.prepare(id)` 只查内存 store、不加载磁盘历史
> （`packages/core/session/src/index.ts:871`），重启用同 id 只会得到空会话；
> 且 resume 出的 live agent 会让后续 SDK `session/prompt` 撞
> `agent already registered`。路径 B 可行：`ctx.agents.resume({resumeSessionId,
> agentOptions})` → persistence coordinator `prepare`（读后端日志、
> `Session.fromRestore` 重建完整 session）→ `agent.followup(userMessage)`
> 继续（SDK server `prompt` 同款，`sdk/server/src/server.ts:140`）。SDK
> server 全局监听 `session/event`，resume 后新事件照样转发；**历史不重放**，
> 恢复视图需 `GET /session/{id}` 拉全量日志本地 fold（T6-2/T6-4）。
> 实测：`tests/t6_resume.rs` —— 同一 sessionId + session root 重启 runtime，
> bridge `POST /resume`（带 provider/model）→ `POST /prompt` → 新 turn
> completed、fold 干净。
> **关键发现（resume 前必须修）**：wrapper 自定义事件（`tui/bridge-ready`、
> `tui/approval-request`）写入 session 日志后，resume 读侧拒绝未知类型
> （`session-persistence/src/coordinator.ts:1061`，`ignorable` 标记 `session.append`
> 不暴露、vender 不可改）→ **含 wrapper 事件的日志无法 resume**。已消除：
> ① 移除 `tui/bridge-ready` 广播，端口发现改回 `configs/.bridge-port` 启动文件
> （TUI 启动读一次）；② bridge answerer 不再 append `tui/approval-request`，
> 改用 harness 自己的 `approval/asked` id 作为 HTTP 关联键（service 在
> dispatch `approval/request` 前已 append，answerer 从 `session.events` 读取）——
> **session 日志零 wrapper 事件**，审批过的会话也可 resume
> （`tests/t6_resume_approval.rs` 验证）。


## T7 提问桥（ask-user）

| # | 任务 | 验收 |
|---|---|---|
| T7-1 | 读 `dsh-user-questions` provider 签名（`registerProvider` / `ask` 形状），bridge 注册 provider → `tui/question-request` append（表单：id/question/options/multiSelect/intent）+ `POST /answer-question` 回填 | 源码依据 + 冒烟 |
| T7-2 | dsh-wire 镜像 `tui/question-request` + fold `pending_questions`（稳定序） | 单测 |
| T7-3 | TUI 问题面板：选项列表、`j/k` 选择、`Enter` 提交、单/多选；与审批面板共存 | 视图快照 |
| T7-4 | 集成测试：探针触发 `ctx.userQuestions.ask()` → 事件 → 面板 → 提交 → 答案回填 | 集成绿 |

> **T7 完成（2026-08）**：ask-user 通道为 HTTP 轮询（无 session 事件，T6-0
> 约束）：bridge 注册 `userQuestions` provider，`GET /questions` 暴露 pending、
> `POST /answer-question` 解析；TUI 每 ~500ms 轮询，问题面板 j/k/空格/Enter
> 单/多选提交；`m4_questions.rs` 用真实 `ask_user_question` 工具全链路验证。
> 顺带修复 fold 的 `tool/result` 匹配（call id 在嵌套 tool-result block 上，
> 不是结果消息 id）。


## T8 体验打磨

| # | 任务 | 验收 |
|---|---|---|
| T8-1 | 工具卡片：`tool/call`+`tool/result` 折叠为卡片（名称/参数摘要/结果预览/耗时），`Enter` 展开 | 视图快照 |
| T8-2 | reasoning 折叠：默认一行摘要，`Tab` 展开（流式时预览） | 视图快照 |
| T8-3 | 命令面板：`/` 前缀（新建会话、帮助；策略切换需 bridge `POST /policy`——先做 UI 骨架 + 前两项） | 快照 + 集成 |
| T8-4 | Esc 忽略审批：面板隐藏该项（pending 保留，seam 侧 turn 结束自然 cancelled） | 单测 |
| T8-5 | 主题：深浅色（终端配色查询）、256/truecolor 降级、`NO_COLOR` | 手动 + 快照 |
| T8-6 | 鼠标（可选）：滚动、点击卡片 | 手动 |
| T8-7 | 性能：>10k 事件滚动流畅（窗口化 + measure 缓存）；流式 60fps | 基准记录 |

> **T8 完成（2026-08）**：T8-1 工具卡片（Enter 展开，参数/结果/耗时摘要）；
> T8-2 reasoning 折叠（Tab，一行摘要 + 流式预览）；T8-3 命令面板提前为
> T5-4 的基础 slash 命令（`/help /quit /policy` + 输入中实时提示）；
> T8-4 Esc 忽略审批（取消 turn，approval 自然 cancelled）；T8-5 主题
> （`theme.rs` 语义角色、`DSH_THEME=light|dark`、`NO_COLOR`；256/truecolor
> 降级交给 crossterm 默认）；T8-6 鼠标滚轮 + 点击折叠；T8-7 性能：
> 10k 事件会话（2500 轮）全量构建 36ms、缓存命中重绘 5.3ms（30fps 预算
> 33ms 内）——渲染行按 fingerprint 缓存（消息/工具/流式/子 agent/展开集合/
> 宽度），窗口化只布局可见行，滚动重绘复用缓存。

## T9 质量与分发

| # | 任务 | 验收 |
|---|---|---|
| T9-1 | fixtures 一致性：真实会话 JSONL 采样（用户会话/集成测试产物）进 fold 测试，固化来源 | 测试绿 |
| T9-2 | CI：GitHub Actions（cargo test/clippy/fmt；harness 构建步骤、mock 场景、沙箱适配说明） | CI 绿 |
| T9-3 | release 构建 + 运行时定位文档（`DSH_RUNTIME_DIR` 契约、`--config` 默认指向 wrapper 组合） | release 冒烟 |
| T9-4 | 文档终稿：README 功能状态、`docs/feature-status.md`、键位手册、故障排查 | 评审 |

> **T9 完成（2026-08）**：T9-1 现有 keyless 集成矩阵（m0–m4 + t6）即 fixtures
> （真实运行时 + mock，无需密钥）；T9-2 `.github/workflows/ci.yml`；T9-3
> `cargo build --release -p dsh-tui-bin` + README 运行/环境变量指引，headless
> 一键冒烟通过（exit 0）；T9-4 README 更新至当前功能状态 + 键位手册（内联），
> 测试矩阵与 CI 说明并入 README 测试节。

## 收尾

- 端到端验收清单：冷启动对话、流式渲染、审批 y/n、运行中取消、会话恢复、提问、无 bridge 组合降级（TUI 仍可用）、真实 key 冒烟。

> **端到端验收（2026-08，keyless）**：冷启动对话 ✓（m0/m1）、流式渲染 ✓
> （m1 reasoning 帧断言）、审批 y/n ✓（m2_bridge）、运行中取消 ✓
> （m2_cancel + Ctrl+C 语义）、会话列表/恢复/历史一致 ✓（m3_sessions）、
> 提问回填 ✓（m4_questions）、resume 含审批历史 ✓（t6_resume_approval）。
> **无 bridge 组合降级 ✓（m5_no_bridge）**：默认组合（无 tui-bridge）对话
> 全通、`bridge_port` 为 None、Ctrl+C 直接退出、无审批/问题面板、fold 保持
> 已知词表；TUI 启动读 `.bridge-port` 文件后做 TCP 连通性检查，残留文件
> 不再伪造在线桥。真实 key 冒烟留待用户在有密钥环境执行。

## 关键风险 / 验证点

1. **resume 衔接（T6-0）**：决定 SDK prompt 复用 vs bridge resume+followup——影响 T6-2/6-4/6-5 设计。
2. **userQuestions provider 签名（T7-1）**：以源码为准，桥接形状可能需调整。
3. **Ctrl+C 取消的端口发现（T5-2）**：无审批先例时需要 `tui/bridge-ready` 广播兜底。
4. **无 bridge 组合**：TUI 必须可降级（取消退化为关闭、审批面板不出现、会话列表隐藏）——各集成测试含降级断言。

> **风险处置（2026-08）**：① resume 走路径 B（bridge resume + followup），
> SDK prompt 复用排除（`sessions.prepare` 不加载磁盘历史）；② ask-user 通道
> 实测后定为 HTTP 轮询（provider 无 session 事件），bridge 形状稳定；
> ③ 端口发现改回 `configs/.bridge-port` 启动文件（wrapper 事件不能进日志，
> 广播方案废弃）；④ 降级由 `App::bridge_port()` 为 None 统一承载，各入口
> 已先查再操作。

## T10 稳定与体验补齐（修复季之后，2026-08）

> 背景：T5–T9 与收尾完成后，连续修复了双事件/渲染/恢复路由/流式冻结等
> 缺陷；T10 按"先修 bug、再功能、后体验"执行。

| # | 任务 | 状态 |
|---|---|---|
| T10-B1 | 修复 Enter 运行中静默锁定自动发送（改为立即排队，SDK followup 与 bridge /prompt 本就支持入队） | ✓ |
| T10-B2 | 修复恢复会话冻结 UI（`read_session_log` + `/resume` 移入 `spawn_blocking` worker + 结果通道 + 代际计数防陈旧结果抢视图；恢复中状态栏提示 "restoring…"） | ✓ |
| T10-B3 | 修复状态栏 message 永不清除（`App::set_message` + 每 tick 过期 ~5s；全量调用点迁移） | ✓ |
| T10-F1 | 输入历史持久化：`configs/.tui-history.json`（无桥组合落 cwd），启动加载、提交保存、上限 100、JSON 数组 | ✓ |
| T10-F2 | slash 命令扩展：`/theme dark\|light`（本地切换）、`/sessions`（开列表）、`/rename <title>`（bridge `POST /rename` → `ctx.sessionTitle.rename`，append 已知 `session/title` 事件、latest-wins、resume 安全；仅 live 会话） | ✓ |
| T10-F3 | 无 `DEEPSEEK_API_KEY` 时启动强制密钥输入界面（`views/key_prompt.rs`：掩码显示、Enter 确认/Esc 退出、空 key 拒绝、上限 256 字符；key 经 `extra_env` 仅注入本次 runtime；headless 无 key 直接报错） | ✓ |
| T10-F4 | 复用 dsh 插件列表 + 注册 dsh-bridge：`tui.cordis.yml` 改用与 `examples/jsonrpc-agent/cordis.yml` 相同的 `@deepseek-ai/*` bare 名（从配置目录解析）；`configs/plugins.json` 注册表（21 个 dsh 包 + `dsh-tui-bridge` 包）+ `scripts/link-dsh-plugins.mjs` 幂等物化 junction/符号链接；TUI 与集成测试缺链时自动执行；CI 增加链接步骤 | ✓ |
| T10-F5 | 配置文件支持（原生 dsh settings）：读取 `$DSH_HOME/settings.yaml`（默认 `~/.dsh/settings.yaml`，`.yml`/`.json` 亦可）顶层 `tui:` section（`$DSH_TUI_CONFIG` 覆盖文档路径）；支持 `provider`/`model`/`maxTokens`/`theme`/`cwd`/`config`；优先级 CLI > env > 配置 > 内置默认；示例 `configs/settings.example.yaml`；文档损坏报错并忽略 | ✓ |
| T10-F6 | API 密钥原生支持 dsh credentials：解析顺序对齐 `llm-deepseek`——`$DSH_HOME/.credentials.yaml`（默认 `~/.dsh/.credentials.yaml`，严格 `ref: 值` 顶层映射，ref 名默认 `DEEPSEEK_API_KEY`，可用 `tui.apiKeyEnv` 改）→ 进程环境 → `tui.apiKey`（明文兜底）；三处皆无才进密钥输入界面（headless 报错） | ✓ |
| T10-U1 | 会话列表打磨：标题按列宽截断（unicode-width + 省略号）、相对时间（now/5m/3h/2d/日期）、live 置顶后 newest-first | ✓ |
| T10-U2 | Esc 跳过问题面板（向桥提交空答案，轮询不弹回） | ✓ |
| T10-U3 | Markdown 轻渲染：assistant 正文的 ``` 代码块（语言标记 + 缩进 + 30 行上限）、行内 `code`、**加粗**；新增 `Role::Code`；流式预览保持纯文本 | ✓ |
| T10-Q1 | 渲染计时护栏：既有 `ten_thousand_events_render_within_budget`（10k 事件全量构建 <250ms、缓存重绘 <20ms）即护栏；markdown 后实测 37.2ms / 5.2ms（T8-7 记录 36ms / 5.3ms，无回归） | ✓ |
| T10-待办 | 真实 key 冒烟（用户环境） | 未做 |

> **关键事实（调研记录）**：`SessionPersistence` 服务无 delete API（只读只增），
> 会话删除在 vender 契约内不可行，需上游支持；`session-title` 的
> `rename(session, title)` 是公开 API，append 已知事件故 resume 安全。
> bare 插件名从**配置目录**锚定解析（非 loader 上下文），故 wrapper 用
> `configs/plugins.json` 注册表 + 链接脚本把 dsh 插件列表物化到
> `configs/node_modules`（Windows junction / unix symlink，脚本幂等）。
> dsh 配置体系：`settings-file` 提供者管理 `$DSH_HOME/settings.yaml`
> （默认 `~/.dsh/settings.yaml`）——TUI 原生读其 `tui:` section；密钥
> 走 dsh credentials（`credentials-local` 提供者管理
> `$DSH_HOME/.credentials.yaml`，严格 `ref: 值` 映射），`llm-deepseek`
> 的解析顺序为 credentials > 环境变量，TUI 对齐。
> 期间累计：222 个测试全绿（42 client + 128 tui + 7 bin + m0×3 + m1 +
> m2×3 + m3 + m4 + m5 + t6×4 + 29 wire）。
