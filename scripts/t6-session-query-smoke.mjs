// t6-session-query-smoke.mjs — T6-1 composition smoke: boots the SAME
// tui.cordis.yml the TUI uses, then proves the combined session-query
// service answers listSessions(). Runs with plain node against built libs;
// no tsx, no child processes.

import { boot } from '../vender/deepseek-harness/packages/boot/app-boot/lib/index.js'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'

const here = dirname(fileURLToPath(import.meta.url))
const configPath = join(here, '..', 'configs', 'tui.cordis.yml')

const ctx = await boot('t6-smoke', configPath)
try {
  const query = ctx.get('sessionQuery')
  if (query === undefined) {
    throw new Error('ctx.sessionQuery is not mounted — composition missing session-query-sqlite?')
  }
  const sessions = await query.listSessions()
  const summary = sessions.map((record) => ({
    id: String(record.header.id),
    createdAt: record.header.createdAt,
    live: record.live,
    persisted: record.persisted,
  }))
  console.log(JSON.stringify({ ok: true, sessionCount: sessions.length, sessions: summary }))
} finally {
  await ctx.fiber.dispose()
}
