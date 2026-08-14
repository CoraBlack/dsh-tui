// tui-test-ask.mjs — wrapper-owned cordis plugin: test seam that turns the
// pre-execute decision for one named tool into a real approval ask, driving
// the genuine seam (`tools/pre-execute` → `approval/request` → bridge →
// answer) in integration tests. Inert unless `DSH_TEST_ASK_TOOL` names a
// tool; composed by configs/tui.cordis.yml alongside tui-bridge.mjs.

export const name = 'tui-test-ask'

export function apply(ctx) {
  const askTool = process.env.DSH_TEST_ASK_TOOL
  if (askTool === undefined || askTool.length === 0) return
  ctx.on('tools/pre-execute', async (exec, next) => {
    if (exec.name === askTool) {
      return { kind: 'ask', reason: `test seam asks for ${askTool}` }
    }
    return next()
  })
}
