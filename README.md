# dsh TUI 客户端（deepseek-client）

基于 [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness)（vendored 于 `vender/deepseek-harness`）的终端 UI 客户端，使用 **Ratatui + Rust** 技术栈。

- 技术方案：[docs/tui-client-proposal.md](docs/tui-client-proposal.md)
- 实施计划：[docs/tui-client-plan.md](docs/tui-client-plan.md)

## 当前状态（M0 + M1 完成）

**M0（脚手架与最小闭环）**

- `crates/dsh-wire` — SDK JSON-RPC 协议镜像（serde 类型 + NDJSON 传输 + JSON-RPC peer：请求关联/超时/通知分发/server→client 请求预留）
- `crates/dsh-client` — 高层客户端：运行时发现（`DSH_RUNTIME_DIR` → 默认 `vender/deepseek-harness`）、spawn + `initialize` 握手（失败重试一次）、`prompt`、事件流、dispose 阶梯（shutdown → stdin-EOF → SIGTERM/SIGKILL，Windows taskkill 失败时回退 `start_kill`）
- keyless 集成测试：真实运行时 + `llm-mock-server`

**M1（对话核心）**

- `dsh-client::session` — 事件 fold：消息列表、`assistant/chunk` 流式预览（提交点 `assistant/message` 取代）、工具调用关联、turn/step 计数、turn-end 原因、审批策略、未知事件规则（ignorable 跳过 / required 拒绝重建）、有界事件窗口
- `dsh-client::session_store` — 多会话路由（首见顺序）
- `dsh-tui` — App 状态机（Booting/Ready/Running/Quitting）、对话视图（窗口化滚动 + 滚动条 + 已提交 reasoning 暗色展示）、输入视图（tui-textarea 多行 + 历史）、状态栏、键位映射
- `dsh-tui-bin` — 交互式 TUI 模式（crossterm 事件线程 + tokio select + 30ms tick + Ctrl+C/信号退出，所有路径恢复终端并 dispose 运行时）；`--headless` 保留一次性模式
- 端到端：真实运行时 `reasoning_success` turn → fold → 渲染帧断言（reasoning + 最终文本）

M2 起：审批/取消/会话管理（依赖 vender 内协议扩展，见计划 M2）。

## 环境与构建

前置：Node `^22.19 || >=24`、pnpm 11.7、rustup stable、git。

```sh
# 1) 拉取并构建 harness 运行时（只需一次）
git submodule update --init --recursive
cd vender/deepseek-harness
corepack enable
pnpm install --config.confirmModulesPurge=false
pnpm run build:lib        # 产出 packages/examples/jsonrpc-demo/lib/bin.js

# 2) 构建 Rust 客户端
cd ../..
cargo build --workspace

# 3) 运行
# 交互式 TUI（需要 DEEPSEEK_API_KEY 或 mock 环境）：
cargo run -p dsh-tui-bin -- --cwd <工作目录>
# 一次性 headless（打印最终文本）：
cargo run -p dsh-tui-bin --headless -- --cwd <工作目录> "你的提示词"
```

TUI 键位：`Enter` 发送 / `Alt+Enter` 换行 / `↑↓` 输入历史 / `^U ^D` 滚动对话 / `End` 回到底部 / `^C` 退出。

### 本机沙箱注意事项

本机（DSH 沙箱）封锁 schannel TLS，cargo/git 无法直连外网。仓库内已配置 workaround：

- `scripts/cargo-mirror.mjs`：crates.io sparse registry 的纯 HTTP 本地镜像（Node 完成 TLS；对下划线路径做 404 回退）。启动：`node scripts/cargo-mirror.mjs 8788`
- `.cargo/config.toml`（已 gitignore）：`source.crates-io` → `sparse+http://127.0.0.1:8788/`
- `CARGO_HOME` 指向仓库内 `.cargo-home/`（用户目录不可写时使用）

正常网络环境可删除 `.cargo/config.toml` 与 `.cargo/` gitignore 条目。

## 测试

```sh
cargo test --workspace          # 单元 + keyless 集成测试
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

集成测试（`crates/dsh-tui-bin/tests/`）需要已构建的 harness（`bin.js`），缺失时自动跳过；keyless 场景由 `scripts/mock-llm-launcher.mjs` 驱动 mock 的**构建产物**库（tsx/esbuild 的 spawn 被沙箱封锁，不能走源码入口），无需真实密钥。日志统一写入 `.logs/`（gitignore）。

## 仓库结构

```text
vender/deepseek-harness/   # pinned submodule：运行时 + 协议扩展演进源（pnpm）
crates/dsh-wire/           # 协议镜像层（无依赖方向之外的耦合）
crates/dsh-client/         # 客户端层（进程管理 + RPC + 事件 fold）
crates/dsh-tui/            # 界面层（Ratatui，纯渲染）
crates/dsh-tui-bin/        # 二进制入口
docs/                      # 技术方案与实施计划
scripts/                   # 辅助脚本（cargo-mirror 等）
```

## Git 纪律

- vender 内改动在 vender 自己的 git 历史提交，wrapper 只更新 submodule 指针（单独提交）。
- 提交前 `git submodule status` 确认子模块干净。
