# dsh TUI 客户端（deepseek-client）

基于 [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness)（vendored 于 `vender/deepseek-harness`）的终端 UI 客户端，使用 **Ratatui + Rust** 技术栈。

- 技术方案：[docs/tui-client-proposal.md](docs/tui-client-proposal.md)
- 实施计划：[docs/tui-client-plan.md](docs/tui-client-plan.md)

## 当前状态（M0–M8 / T6–T8 完成）

**M0（脚手架与最小闭环）**

- `crates/dsh-wire` — SDK JSON-RPC 协议镜像（serde 类型 + NDJSON 传输 + JSON-RPC peer：请求关联/超时/通知分发/server→client 请求预留）
- `crates/dsh-client` — 高层客户端：运行时发现（`DSH_RUNTIME_DIR` → 默认 `vender/deepseek-harness`）、spawn + `initialize` 握手（失败重试一次）、`prompt`、事件流、dispose 阶梯（shutdown → stdin-EOF → SIGTERM/SIGKILL，Windows taskkill 失败时回退 `start_kill`）
- keyless 集成测试：真实运行时 + `llm-mock-server`

**M1（对话核心）**

- `dsh-client::session` — 事件 fold：消息列表、`assistant/chunk` 流式预览（提交点 `assistant/message` 取代）、工具调用关联（`tool/result` 按嵌套 block 的 call id 匹配）、turn/step 计数、turn-end 原因、审批策略、未知事件规则（ignorable 跳过 / required 拒绝重建）、有界事件窗口
- `dsh-client::session_store` — 多会话路由 + `restore`（拉取日志本地 fold 回放）
- `dsh-tui` — App 状态机（Booting/Ready/Running/Quitting）、对话视图（窗口化滚动 + 滚动条 + 工具卡片 + reasoning 折叠）、输入视图（tui-textarea 多行 + 历史）、审批/问题/会话列表面板、状态栏、键位映射、主题（`theme.rs`）
- `dsh-tui-bin` — 交互式 TUI 模式（crossterm 事件线程 + tokio select + 30ms tick + 鼠标滚轮）；`--headless` 一次性模式

**M2–M8（bridge 能力，wrapper 插件桥，不改 vender 源码）**

- 审批：真实审批经 `approval/asked` 已知事件流到面板，y/n 回答走 bridge HTTP，Esc 忽略（取消 turn）
- 运行中取消：Ctrl+C 第一下 `POST /cancel`（`agent.cancel({kind:'user'})`），第二下退出
- slash 命令：`/help`、`/quit`、`/policy ask|never`（bridge `POST /policy`）+ 输入中实时提示
- 会话管理：`Ctrl+R` 列表（`GET /sessions` + 标题）、`Enter` 恢复（`GET /session/{id}` → 本地 fold）、`POST /resume` + `/prompt` 续跑；重启后会话可 resume（含审批历史的会话——wrapper 事件已全部移出 session 日志）
- 提问桥（ask-user）：模型 `ask_user_question` 阻塞 → TUI 每 ~500ms 轮询 `GET /questions` → 面板 j/k/空格/Enter 提交 → `POST /answer-question` 回填
- 体验：工具卡片（Enter 展开）、reasoning 折叠（Tab）、主题（`DSH_THEME=light|dark`、`NO_COLOR`）、鼠标滚轮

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

# 3) 链接 dsh 插件注册表（首次运行自动执行，也可手动）：
node scripts/link-dsh-plugins.mjs

# 4) 运行
# 交互式 TUI（未设置 DEEPSEEK_API_KEY 时启动会强制进入密钥输入界面，密钥仅本次运行有效）：
cargo run -p dsh-tui-bin -- --cwd <工作目录> --config configs/tui.cordis.yml
# 一次性 headless（打印最终文本；必须已设置 DEEPSEEK_API_KEY）：
cargo run -p dsh-tui-bin --headless -- --cwd <工作目录> --config configs/tui.cordis.yml "你的提示词"

# 5) release 构建
cargo build --release -p dsh-tui-bin
```

> 插件组合：`configs/tui.cordis.yml` 复用 dsh 的插件列表（与
> `examples/jsonrpc-agent/cordis.yml` 同一批 `@deepseek-ai/*` bare 名），
> 并将 wrapper 的 `dsh-tui-bridge` 注册进 `configs/plugins.json` 注册表；
> `scripts/link-dsh-plugins.mjs` 把注册表物化为 `configs/node_modules`
> 的 junction/符号链接（bare 名从配置目录解析）。TUI 与集成测试在缺链时
> 自动执行链接步骤；不修改 vender 源码。

TUI 键位：`Enter` 发送（空输入且有工具卡片时展开最近卡片）/ `Alt+Enter` 换行 / `↑↓` 输入历史 / `^U ^D` 滚动 / `End` 回到底部 / `^C` 第一次取消运行中 turn、第二次退出 / `Tab` 展开/折叠 reasoning / `Ctrl+R` 会话列表（`j/k` 移动、`Enter` 恢复、`n` 新建、`Esc` 关闭）/ 审批面板 `y` 允许 `n` 拒绝 `Esc` 忽略 / 问题面板 `j/k` 移动、`空格` 多选切换、`Enter` 提交。鼠标滚轮滚动对话。

环境变量：`DSH_THEME=light|dark`（默认 dark）、`NO_COLOR=1`（禁用颜色）、`DSH_SESSION_ROOT`（会话持久化目录，默认 `./.sessions`）、`DSH_CWD`（bash/fs 工作目录）、`DEEPSEEK_API_KEY` / `DEEPSEEK_BASE_URL`。未设置 `DEEPSEEK_API_KEY` 时 TUI 启动会强制进入密钥输入界面（掩码显示，`Enter` 确认、`Esc` 退出，密钥仅注入本次运行的 runtime）。

### 配置文件（原生支持 dsh settings）

TUI 原生读取 dsh 的 settings 文档——`$DSH_HOME/settings.yaml`（默认 `~/.dsh/settings.yaml`，`.yml`/`.json` 亦可）的顶层 `tui:` section（与 dsh 其他 settings namespace 同构）；`$DSH_TUI_CONFIG` 可指向独立文档。支持项：`provider`、`model`、`maxTokens`、`theme`（dark|light）、`cwd`、`config`、`apiKey`、`apiKeyEnv`。优先级：CLI 参数 > 环境变量 > 配置文件 > 内置默认。示例见 `configs/settings.example.yaml`；文档损坏时报错并忽略（继续用默认值）。

### API 密钥（原生支持 dsh credentials）

TUI 按 dsh 的方式解析密钥（与 `llm-deepseek` 一致）：**`$DSH_HOME/.credentials.yaml`（默认 `~/.dsh/.credentials.yaml`）优先**——顶层是严格的 `ref: 值` 映射，默认 ref 名 `DEEPSEEK_API_KEY`（可用 `tui.apiKeyEnv` 改）；其次进程环境变量；再次 `tui.apiKey`（明文，不推荐）。三处都没有时才进入启动密钥输入界面（`--headless` 直接报错）。示例见 `configs/settings.example.yaml`；请保持 `.credentials.yaml` 仅属主可读（chmod 600）。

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

集成测试（`crates/dsh-tui-bin/tests/`）需要已构建的 harness（`bin.js`），缺失时自动跳过；keyless 场景由 `scripts/mock-llm-launcher.mjs` 驱动 mock 的**构建产物**库（tsx/esbuild 的 spawn 被沙箱封锁，不能走源码入口），无需真实密钥。日志统一写入 `.logs/`（gitignore）。测试矩阵：m0（roundtrip/空响应诊断）、m1（reasoning 渲染）、m2（审批 roundtrip / 取消 / 策略切换）、m3（会话列表/恢复/历史一致/resume）、m4（ask-user 回填）、t6（resume POC、审批历史 resume）。

CI：`.github/workflows/ci.yml`（fmt + clippy + 全量测试；harness 运行时先构建）。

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
