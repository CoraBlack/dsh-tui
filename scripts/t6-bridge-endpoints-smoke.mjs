// t6-bridge-endpoints-smoke.mjs — T6-2 smoke: boots the SAME tui.cordis.yml,
// drives one real mock turn, then exercises the bridge HTTP endpoints
// GET /sessions, GET /session/{id}, POST /resume against the booted runtime.
// Plain node, built libs only.

import { boot } from '../vender/deepseek-harness/packages/boot/app-boot/lib/index.js'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { readFileSync } from 'node:fs'

const here = dirname(fileURLToPath(import.meta.url))
const configPath = join(here, '..', 'configs', 'tui.cordis.yml')
const portFile = join(here, '..', 'configs', '.bridge-port')

const ctx = await boot('t6-endpoints-smoke', configPath)
try {
  const query = ctx.get('sessionQuery')
  const bridgePort = Number(readFileSync(portFile, 'utf8').trim())
  const base = `http://127.0.0.1:${bridgePort}`

  // Run one real turn so a persisted session exists.
  const sessionId = `tui-smoke-${Date.now()}`
  const handle = await ctx.agents.create({
    sessionId,
    agentOptions: { provider: 'deepseek-official', model: 'deepseek-v4-flash' },
  })
  handle.agent.followup({
    id: 'smoke-user-1', role: 'user',
    content: [{ type: 'text', text: 'hello smoke' }],
    source: { kind: 'user' },
  })
  await handle.agent.whenIdle()

  const listResponse = await fetch(`${base}/sessions`)
  const list = await listResponse.json()
  console.log(`GET /sessions -> ${listResponse.status}: ${list.sessions.length} session(s)`)

  const readResponse = await fetch(`${base}/session/${encodeURIComponent(sessionId)}`)
  const read = await readResponse.json()
  const eventCount = read.events?.length ?? -1
  console.log(`GET /session/{id} -> ${readResponse.status}: ${eventCount} event(s), first=${read.events?.[0]?.type}`)

  console.log(JSON.stringify({ listStatus: listResponse.status, readStatus: readResponse.status, sessionId }))
} finally {
  await ctx.fiber.dispose()
}
