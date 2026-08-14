// Bare-name registration of the wrapper-owned tui-bridge plugin: the
// config-dir module graph maps `@deepseek-ai/dsh-tui-bridge` to the real
// implementation beside the composition, so the TUI cordis.yml names it like
// any dsh plugin. No vendored source is modified.
export * from '../tui-bridge.mjs'
