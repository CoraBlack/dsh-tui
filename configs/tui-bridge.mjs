// tui-bridge.mjs — wrapper-owned cordis plugin: routes approval requests to
// the TUI over a loopback HTTP channel and streams them back as durable
// session events; cancels a live agent's active turn or switches its approval
// policy on demand; broadcasts its loopback port once per created session.
// Composed by configs/tui.cordis.yml; no vendored source is modified.
// Endpoints: POST /answer {interactionId, decision} — resolve a pending
// approval (allow|reject); POST /cancel {sessionId} — abort the live agent's
// active turn ({kind:'user'} cancel cause); POST /policy {sessionId, policy}
// — switch the agent's approval policy (ask|never) via the service API.
// Discovery: each created session receives a `tui/bridge-ready {port}` event.

import { createServer } from 'node:http'
import { randomUUID } from 'node:crypto'

export const name = 'tui-bridge'
export const inject = ['agents', 'approval']

const APPROVAL_POLICIES = new Set(['ask', 'never'])

export async function apply(ctx) {
  // interactionId -> resolve(ApprovalOutcome)
  const pending = new Map()

  const server = createServer((req, res) => {
    let body = ''
    req.on('data', (chunk) => { body += chunk })
    req.on('end', () => {
      if (req.url === '/cancel' && req.method === 'POST') {
        void (async () => {
          try {
            const { sessionId } = JSON.parse(body)
            const agent = [...ctx.agents.roots()].find((candidate) => String(candidate.session.id) === sessionId)
            if (agent === undefined) {
              res.writeHead(404)
              res.end('no live agent for session')
              return
            }
            agent.cancel({ kind: 'user' })
            res.writeHead(200)
            res.end('ok')
          } catch (error) {
            res.writeHead(500)
            res.end(error instanceof Error ? error.message : String(error))
          }
        })()
        return
      }
      if (req.url === '/policy' && req.method === 'POST') {
        void (async () => {
          try {
            const { sessionId, policy } = JSON.parse(body)
            if (!APPROVAL_POLICIES.has(policy)) {
              res.writeHead(400)
              res.end('policy must be "ask" or "never"')
              return
            }
            const agent = [...ctx.agents.roots()].find((candidate) => String(candidate.session.id) === sessionId)
            if (agent === undefined) {
              res.writeHead(404)
              res.end('no live agent for session')
              return
            }
            ctx.approval.setPolicy(agent, policy)
            res.writeHead(200)
            res.end('ok')
          } catch (error) {
            res.writeHead(500)
            res.end(error instanceof Error ? error.message : String(error))
          }
        })()
        return
      }
      try {
        const { interactionId, decision } = JSON.parse(body)
        const resolve = pending.get(interactionId)
        if (resolve === undefined) {
          res.writeHead(404)
          res.end('unknown interaction')
          return
        }
        pending.delete(interactionId)
        resolve(decision === 'allow' ? 'allowed-once' : 'rejected')
        res.writeHead(200)
        res.end('ok')
      } catch (error) {
        res.writeHead(400)
        res.end(error instanceof Error ? error.message : String(error))
      }
    })
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  const port = server.address().port

  // Terminal answerer: the approval seam's waterfall listener chain stops
  // here (no next() call) for every request in this runtime.
  const answerer = async (req, next) => {
    const session = req.agent.session
    const interactionId = `tui-${randomUUID()}`
    const outcome = new Promise((resolve) => pending.set(interactionId, resolve))
    session.append('tui/approval-request', {
      interactionId,
      port,
      sessionId: String(session.id),
      toolName: req.toolName,
      callId: req.callId ?? null,
      reason: req.reason ?? null,
    })
    return outcome
  }
  ctx.on('approval/request', answerer)

  // Port discovery: each created session carries the bridge's loopback port
  // as a durable `tui/bridge-ready` event, so the TUI can cancel or answer
  // before any approval request exists.
  ctx.on('session/created', (session) => {
    session.append('tui/bridge-ready', {
      port,
      sessionId: String(session.id),
    })
  })

  return () => {
    server.close()
  }
}
