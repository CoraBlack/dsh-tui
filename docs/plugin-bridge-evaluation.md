# wrapper 插件桥可行性评估（不修改 vender）

> 2026-08。背景：用户禁止修改 `vender/deepseek-harness` 源码后，原"M2 协议扩展在
> vender 内实现"的方案不再成立。本文评估**纯 wrapper 侧**方案：用 cordis 公开扩展点
> 实现审批/提问桥，验证结论与后续实现路径。

## 结论

**可行。** wrapper 可以不改动任何 vendored 源码，用三个公开机制实现"TUI ↔ 运行时
交互通道"，POC 已端到端验证（真实运行时 + 真实审批 seam）：

| 机制 | 依据 | POC 验证 |
|---|---|---|
| 相对路径插件加载 | cordis loader：`name.startsWith('.')` 时 `import(new URL(name, ctx.baseUrl))`，baseUrl = 配置目录（`vendor/loader/src/config/tree.ts`） | ✅ 组合全部插件以 `../vender/deepseek-harness/packages/*/lib/index.js` 引用，激活成功 |
| 自定义会话事件 | `session.append(type, data)` 公开 API；类型层经 `SessionEventMap` 声明合并扩展（wrapper JS 插件直接调用，运行时仅校验 JSON 可序列化 + surface 约束） | ✅ `tui/approval-request` 事件成功 append，随 `session.event` 流推送，JSONL 明文可见 |
| approval answerer / userQuestions provider | `ctx.on('approval/request', ...)` 瀑布监听（终端 answerer 不调 `next()`）；`ctx.userQuestions.registerProvider(...)` | ✅ approval 路径闭环：`/trigger` → seam → answerer → 事件 → HTTP 答案 → `approval/decided allowed-once` |

## POC 资产（已提交）

- `configs/tui.cordis.yml` — 完整运行时组合：jsonrpc-agent 插件树全部改 **relative 引用**
  vender built lib（wrapper 无 bare 名解析），加 `user-approval`（ask 策略）与 `tui-bridge`。
- `configs/tui-bridge.mjs` — wrapper 插件：
  - 终端 answerer：`approval/request` → `session.append('tui/approval-request', {interactionId, port, toolName, callId, reason})` → 等答案
  - loopback HTTP server（127.0.0.1:随机端口）：`POST / {interactionId, decision}` 回填 `allowed-once`/`rejected`
  - `inject: ['agents', 'approval']`（cordis 属性代理要求显式注入）
  - POC 探针 `/trigger`（产品化时移除）
- 关键教训：
  - 插件**不导出 `Config`**（cordis 期望 standard-schema，空对象 `{}` 会崩 `Config["~standard"].validate`）
  - 插件模块必须是 **plain ESM**（运行时是 built node 进程，无 tsx loader；沙箱下 tsx 的 esbuild spawn 也被拦）
  - `ctx.agents` 是 registry 不是 Map（用 `ctx.agents.roots()`）
  - 审批只在 **escalated retry** 路径触发（bash 工具升权），mock 的 `tool_call_success` 不触发——POC 用 `/trigger` 探针直接驱动 seam

## 产品化实现路径（后续任务）

1. **bridge 端口广播**：启动时无 session 可 append——改为在首个交互请求事件里携带端口（现状），
   或 bridge 在 `session/created` 时对每个新 session append `tui/bridge-ready {port}`。
2. **提问桥**：`ctx.userQuestions.registerProvider` → 同样 append `tui/question-request` + HTTP 答案回填。
3. **TUI 侧**：
   - fold 镜像 `tui/approval-request` / `tui/question-request` / `tui/bridge-ready`（dsh-wire types + session.rs 分支）
   - 审批面板视图（M2-R3 原设计复用）：请求事件 → 面板 → `y/n` → HTTP POST 答案
   - 零依赖 HTTP POST（std TcpStream 手写；或加 `ureq` 依赖）
4. **安全边界**：loopback-only 绑定；interactionId 随机 UUID 防猜；TUI 与运行时同机（当前架构即同机）。
5. **取消**：`session/cancel` 仍依赖 server 方法（vender 内）——**不可用**；保持"运行中 Ctrl+C 关闭运行时"。
6. **会话列表/恢复**：`session-query` 是进程内服务，SDK 通道无对应方法——**不可用**；可评估 bridge 增加
   `tui/session-list` 事件 + HTTP 查询端点（复用 `ctx.sessionQuery.listSessions`，若组合装配该服务）。

## 明确不做的（受"不改 vender"约束）

- `session/cancel` / `interaction/answer` 等 wire 方法（server 源码内 switch 分发，插件无法扩展）
- server→client `interaction/request`（传输层 dead capability 未被激活）
- 会话查询 wire 方法
