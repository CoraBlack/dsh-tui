# dsh-tui — a terminal UI client for DeepSeek Harness

[[中文 README](./README_ZH.md)]

> **⚠️ Work in progress.** This project is under active development and not
> yet polished: features may be incomplete, layouts may shift, and bugs are
> expected. Use at your own risk — and please report issues you hit.

Built **by** DeepSeek Harness + DeepSeek **deepseek-v4-flash** **for** the
DeepSeek Harness runtime: a Ratatui + Rust terminal client that drives the
[pinned DeepSeek Harness](vender/deepseek-harness) (vendored submodule,
commit-pinned) through its JSON-RPC SDK and a thin wrapper **plugin bridge**.
**No vendored source is modified** — every wrapper feature lives in the
`configs/` + `crates/` + `scripts/` layers.

<p align="center">
  <img src="images/tui-display.png" alt="dsh-tui screenshot" width="80%">
</p>

---

## What is dsh-tui?

dsh-tui is an interactive terminal client for
[DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness), the
plugin-based agent harness. It speaks the harness's JSON-RPC SDK protocol
(`initialize` / `session/prompt` / notifications) over stdio and layers the
interactive features — approvals, cancel, session management, ask-user
questions, streaming, markdown rendering — through a wrapper-owned bridge
plugin composed into the runtime, so **the vendored harness stays pristine**.

Architecture documentation: [docs/architecture.md](docs/architecture.md).

## Features

- **Conversation** — streaming replies with reasoning preview, light
  markdown (fenced code blocks, inline code, bold), tool cards
  (click/Enter to expand), scroll + mouse wheel, 10k-event sessions stay
  interactive.
- **Approvals** — real `approval/asked` requests surface in a panel; `y`
  allow / `n` reject / `Esc` ignore (cancels the turn), answered over the
  bridge loopback.
- **Cancel** — `Ctrl+C` cancels the running turn (`agent.cancel`), a second
  press quits.
- **Session management** — `Ctrl+R` session list (titles, relative age,
  live-first), `Enter` restore (full history replayed), resumed sessions
  continue through the bridge (`/resume` + `/prompt`), `/rename` pins a
  title, `n` starts fresh.
- **Ask-user questions** — the model can pause a turn to ask you; the panel
  answers over HTTP polling.
- **Slash commands** — `/help`, `/quit`, `/policy ask|never`, `/theme
  dark|light`, `/sessions`, `/rename <title>`.
- **Config** — native dsh `settings.yaml` (`tui:` section) and the dsh
  credentials document (`~/.dsh/.credentials.yaml`); a masked key-entry
  screen appears at startup when no key is configured anywhere.
- **Input** — multi-line editor, persistent history across runs.

## Environment requirements

| Dependency | Version |
|---|---|
| Node.js | `^22.19 \|\| >=24` |
| pnpm | 11.7 (via `corepack enable`) |
| Rust | stable (rustup) |
| git | any recent |

Windows is supported (the runtime disposes via `taskkill`; fallback to
`TerminateProcess` when unavailable).

## Build

```sh
# 1) Fetch and build the harness runtime (once)
git submodule update --init --recursive
cd vender/deepseek-harness
corepack enable
pnpm install --config.confirmModulesPurge=false
pnpm run build:lib        # produces packages/examples/jsonrpc-demo/lib/bin.js
cd ../..

# 2) Link the dsh plugin registry (auto-run at startup when missing)
node scripts/link-dsh-plugins.mjs

# 3) Build the Rust client
cargo build --workspace
```

## Usage

```sh
# Interactive TUI (a missing API key opens the key-entry screen)
cargo run -p dsh-tui-bin -- --cwd <workdir> --config configs/tui.cordis.yml

# One-shot headless (prints the final text; requires a configured key)
cargo run -p dsh-tui-bin --headless -- --cwd <workdir> --config configs/tui.cordis.yml "your prompt"

# Release build
cargo build --release -p dsh-tui-bin
```

### Command-line options

```
dsh-tui-bin [OPTIONS] [PROMPT]

OPTIONS:
    --headless        one-shot mode: prompt once, print the final text (default: TUI)
    --runtime-dir <dir>   harness checkout with a built lib (default: DSH_RUNTIME_DIR or vender/deepseek-harness)
    --config <file>       runtime cordis.yml (default: <runtime-dir>/examples/jsonrpc-agent/cordis.yml, or configs/tui.cordis.yml next to the process)
    --cwd <dir>           session working directory (default: current directory)
    --provider <name>     provider route (default: deepseek-official)
    --model <name>        model name (default: deepseek-v4-flash)
    --max-tokens <n>      optional output-token cap
    -h, --help            this help
```

Precedence: CLI flags > environment variables > config file > defaults.
See [docs/architecture.md](docs/architecture.md#configuration-and-credentials).

### Environment variables

`DSH_THEME=light|dark` (default dark) · `NO_COLOR=1` · `DSH_SESSION_ROOT`
(default `./.sessions`) · `DSH_CWD` · `DEEPSEEK_API_KEY` /
`DEEPSEEK_BASE_URL` · `DSH_HOME` (default `~/.dsh`) · `DSH_TUI_CONFIG`
(explicit settings document).

### Key bindings

`Enter` send (empty input + a completed tool card toggles it) ·
`Alt+Enter` newline · `↑↓` input history · `^U ^D` scroll · `End` bottom ·
`Tab` reasoning fold · `Ctrl+R` session list (`j/k` move, `Enter` restore,
`n` new, `Esc` close) · approval panel `y`/`n`/`Esc` · question panel
`j/k`/`Space`/`Enter`/`Esc` (Esc skips) · mouse wheel scrolls, click toggles
collapsible cards.

## Contributing

Contributions are welcome. Please keep the wrapper contract in mind:

- **Never modify `vender/deepseek-harness`** — the submodule must stay
  pristine (pinned commit). New behavior goes into the wrapper layers
  (`configs/`, `crates/`, `scripts/`).
- Every wrapper feature must not write custom events into session logs —
  resumed sessions must stay readable by the harness resume path.
- Run the gates before pushing: `cargo test --workspace`,
  `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo fmt --all -- --check` (integration tests also need the built
  harness and the plugin registry links).
- Keep changes small and focused; one logical change per commit.

## License

MIT.
