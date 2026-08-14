# dsh-tui — DeepSeek Harness 的终端 UI 客户端

> **⚠️ 正在开发中，未完善。** 本项目处于活跃开发阶段，尚未打磨完成：功能可能
> 不完整、布局可能变化、存在预期中的 bug。请自行承担使用风险——遇到问题欢迎
> 反馈。

本项目**由** DeepSeek Harness + DeepSeek **deepseek-v4-flash** 构建，**服务于**
DeepSeek Harness 运行时：一个 Ratatui + Rust 终端客户端，通过 JSON-RPC SDK
与一层薄薄的 wrapper **插件桥**驱动 [DeepSeek Harness](vender/deepseek-harness)
（vendored 子模块，固定 commit）。**不修改任何 vender 源码**——所有 wrapper
功能都位于 `configs/`、`crates/`、`scripts/` 层。

<p align="center">
  <img src="images/tui-display.png" alt="dsh-tui 截图" width="80%">
</p>

---

## 什么是 dsh-tui

dsh-tui 是 [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness)
（插件化 agent 框架）的交互式终端客户端。它通过 stdio 上的 JSON-RPC SDK
协议（`initialize` / `session/prompt` / 通知）与运行时通信，并把审批、取消、
会话管理、提问（ask-user）、流式渲染、markdown 等交互能力，通过 wrapper 自持的
桥插件组合进运行时——**vendored harness 保持原样**。

架构文档：[docs/architecture.md](docs/architecture.md)。

## 功能特性

- **对话** — 流式回复 + reasoning 预览、轻量 markdown（代码块/行内代码/加粗）、
  工具卡片（点击或 Enter 展开）、滚动 + 鼠标滚轮、10k 事件会话保持流畅。
- **审批** — 真实 `approval/asked` 请求进入面板；`y` 允许 / `n` 拒绝 /
  `Esc` 忽略（取消当前轮次），经桥回环应答。
- **取消** — `Ctrl+C` 取消运行中的轮次（`agent.cancel`），再次按下退出。
- **会话管理** — `Ctrl+R` 会话列表（标题、相对时间、live 置顶），`Enter` 恢复
  （完整历史回放），恢复的会话经桥续跑（`/resume` + `/prompt`），`/rename`
  钉住标题，`n` 新建会话。
- **提问（ask-user）** — 模型可暂停轮次向你提问；面板经 HTTP 轮询应答。
- **slash 命令** — `/help`、`/quit`、`/policy ask|never`、`/theme dark|light`、
  `/sessions`、`/rename <title>`。
- **配置** — 原生 dsh `settings.yaml`（`tui:` section）与 dsh credentials 文档
  （`~/.dsh/.credentials.yaml`）；任何来源都没有密钥时，启动显示掩码密钥输入界面。
- **输入** — 多行编辑器、跨重启持久化历史。

## 构建环境需求

| 依赖 | 版本 |
|---|---|
| Node.js | `^22.19 \|\| >=24` |
| pnpm | 11.7（`corepack enable`） |
| Rust | stable（rustup） |
| git | 任意较新版本 |

支持 Windows（运行时通过 `taskkill` 清理进程树；不可用时回退
`TerminateProcess`）。

## 构建

```sh
# 1) 拉取并构建 harness 运行时（只需一次）
git submodule update --init --recursive
cd vender/deepseek-harness
corepack enable
pnpm install --config.confirmModulesPurge=false
pnpm run build:lib        # 产出 packages/examples/jsonrpc-demo/lib/bin.js
cd ../..

# 2) 链接 dsh 插件注册表（缺失时 TUI 启动会自动执行）
node scripts/link-dsh-plugins.mjs

# 3) 构建 Rust 客户端
cargo build --workspace
```

## 使用

```sh
# 交互式 TUI（未配置密钥时进入密钥输入界面）
cargo run -p dsh-tui-bin -- --cwd <工作目录> --config configs/tui.cordis.yml

# 一次性 headless（打印最终文本；需已配置密钥）
cargo run -p dsh-tui-bin --headless -- --cwd <工作目录> --config configs/tui.cordis.yml "你的提示词"

# release 构建
cargo build --release -p dsh-tui-bin
```

### 命令行参数

```
dsh-tui-bin [OPTIONS] [PROMPT]

OPTIONS:
    --headless        一次性模式：提示词跑完打印最终文本（默认：TUI）
    --runtime-dir <dir>   harness 检出目录（默认：DSH_RUNTIME_DIR 或 vender/deepseek-harness）
    --config <file>       runtime cordis.yml（默认：<runtime-dir>/examples/jsonrpc-agent/cordis.yml，或进程旁的 configs/tui.cordis.yml）
    --cwd <dir>           会话工作目录（默认：当前目录）
    --provider <name>     provider 路由（默认：deepseek-official）
    --model <name>        模型名（默认：deepseek-v4-flash）
    --max-tokens <n>      可选输出 token 上限
    -h, --help            帮助
```

优先级：CLI 参数 > 环境变量 > 配置文件 > 内置默认。详见
[docs/architecture.md](docs/architecture.md#configuration-and-credentials)。

### 环境变量

`DSH_THEME=light|dark`（默认 dark）· `NO_COLOR=1` · `DSH_SESSION_ROOT`
（默认 `./.sessions`）· `DSH_CWD` · `DEEPSEEK_API_KEY` / `DEEPSEEK_BASE_URL`
· `DSH_HOME`（默认 `~/.dsh`）· `DSH_TUI_CONFIG`（显式 settings 文档）。

### 键位

`Enter` 发送（空输入且有完成的工具卡片时展开/折叠）· `Alt+Enter` 换行 ·
`↑↓` 输入历史 · `^U ^D` 滚动 · `End` 回到底部 · `Tab` 折叠 reasoning ·
`Ctrl+R` 会话列表（`j/k` 移动、`Enter` 恢复、`n` 新建、`Esc` 关闭）·
审批面板 `y`/`n`/`Esc` · 问题面板 `j/k`/`空格`/`Enter`/`Esc`（Esc 跳过）·
鼠标滚轮滚动、点击切换折叠卡片。

## 参与贡献

欢迎贡献。请遵守 wrapper 契约：

- **绝不修改 `vender/deepseek-harness`**——子模块必须保持原样（固定 commit）。
  新行为只进 wrapper 层（`configs/`、`crates/`、`scripts/`）。
- wrapper 功能不得向会话日志写入自定义事件——恢复路径必须能读取恢复的会话。
- 推送前请跑门禁：`cargo test --workspace`、
  `cargo clippy --workspace --all-targets -- -D warnings`、
  `cargo fmt --all -- --check`（集成测试还需已构建的 harness 与插件注册表链接）。
- 保持改动小而聚焦；一次提交一个逻辑变更。

## 许可证

MIT。
