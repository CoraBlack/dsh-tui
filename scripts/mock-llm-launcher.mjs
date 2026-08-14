// mock-llm-launcher.mjs — runs the built llm-mock-server library directly.
//
// Why: `pnpm run mock:llm` loads the TypeScript source through tsx, whose
// esbuild service-worker spawn is blocked by the DSH sandbox (EPERM on Node
// child_process with piped stdio). This launcher drives the BUILT library
// (`packages/test-support/llm-mock-server/lib/index.js`) with plain node —
// no child processes, no tsx. It prints the same `ready` JSONL record the CLI
// emits, then stays up until SIGTERM/SIGINT.
//
// Usage: node scripts/mock-llm-launcher.mjs [--port N] [--api-key K]
//        [--sequence a,b,c] [--repeat-last] [--seed N] [--success-text T]
//        [--reasoning-text T] [--tool-name N] [--tool-arguments JSON]
//        [--chunk-delay-ms N]

import { startMockLlmServer } from '../vender/deepseek-harness/packages/test-support/llm-mock-server/lib/index.js'

function argValue(args, name) {
  const i = args.indexOf(name)
  return i >= 0 ? args[i + 1] : undefined
}

const argv = process.argv.slice(2)
const options = {
  host: '127.0.0.1',
  port: Number(argValue(argv, '--port') ?? 0),
  apiKey: argValue(argv, '--api-key'),
  sequence: (argValue(argv, '--sequence') ?? 'success').split(','),
  repeatLast: argv.includes('--repeat-last'),
  randomSeed: argValue(argv, '--seed') === undefined ? undefined : Number(argValue(argv, '--seed')),
  ...(argValue(argv, '--success-text') === undefined ? {} : { successText: argValue(argv, '--success-text') }),
  ...(argValue(argv, '--reasoning-text') === undefined ? {} : { reasoningText: argValue(argv, '--reasoning-text') }),
  ...(argValue(argv, '--tool-name') === undefined ? {} : { toolName: argValue(argv, '--tool-name') }),
  ...(argValue(argv, '--tool-arguments') === undefined ? {} : { toolArguments: argValue(argv, '--tool-arguments') }),
  ...(argValue(argv, '--chunk-delay-ms') === undefined ? {} : { chunkDelayMs: Number(argValue(argv, '--chunk-delay-ms')) }),
}

const server = await startMockLlmServer(options)
console.log(JSON.stringify({
  type: 'ready',
  baseURL: `${server.baseURL}/v1`,
  randomSeed: server.randomSeed,
}))

let closing = false
async function shutdown() {
  if (closing) return
  closing = true
  await server.close()
  process.exit(0)
}
process.on('SIGTERM', shutdown)
process.on('SIGINT', shutdown)
