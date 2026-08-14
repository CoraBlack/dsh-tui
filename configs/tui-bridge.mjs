// tui-bridge.mjs — wrapper-owned cordis plugin: routes approval requests to
// the TUI over a loopback HTTP channel and streams them back as durable
// session events; cancels a live agent's active turn, switches its approval
// policy, resumes persisted sessions, queues follow-up prompts, serves the
// session list + raw logs, and collects user-question answers. Composed by
// configs/tui.cordis.yml; no vendored source is modified.
// Endpoints: POST /answer {interactionId, decision} — resolve a pending
// approval (allow|reject); POST /cancel {sessionId} — abort the live agent's
// active turn ({kind:'user'} cancel cause); POST /policy {sessionId, policy}
// — switch the agent's approval policy (ask|never) via the service API;
// POST /resume {sessionId, provider?, model?, maxTokens?} — load a persisted
// session and resume an agent on it (T6-0 POC; path B);
// POST /prompt {sessionId, text} — queue a follow-up turn on a live agent;
// POST /rename {sessionId, title} — pin a session title via the session-title
// service (appends a known `session/title` event, user source);
// GET /sessions — newest-first session records with titles;
// GET /session/{id} — one session's complete raw event log;
// GET /questions — pending user questions (ask-user provider);
// POST /answer-question {askId, answers} — resolve a pending question.
// Port discovery: the loopback port is published to configs/.bridge-port at
// startup (before any session exists to broadcast on); approval events also
// carry it. Wrapper events must NOT be appended to session logs — the
// harness resume path refuses unknown event types (session-log version
// mechanism), so all bridge state flows over HTTP or known events.

import { createServer } from 'node:http'
import { randomUUID } from 'node:crypto'
import { writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

export const name = 'tui-bridge'
export const inject = ['agents', 'approval', 'sessionQuery', 'userQuestions', 'sessionTitle']

const APPROVAL_POLICIES = new Set(['ask', 'never'])

/** One identified user message in the shape `createUserMessage` produces. */
function userMessage(text) {
  return {
    id: randomUUID(),
    role: 'user',
    content: [{ type: 'text', text }],
    source: { kind: 'user' },
  }
}

export async function apply(ctx) {
  /** The live root agent for a session id, or undefined. */
  const liveAgent = (sessionId) =>
    [...ctx.agents.roots()].find((candidate) => String(candidate.session.id) === sessionId)

  // interactionId -> resolve(ApprovalOutcome)
  const pending = new Map()
  // askId -> { questions, resolve(AskUserQuestionAnswer) }
  const pendingQuestions = new Map()

  // The ask-user UI provider: pause the calling turn until the TUI posts an
  // answer over HTTP. No wrapper event touches the session log.
  ctx.userQuestions.registerProvider({
    async ask(request) {
      const askId = `tui-q-${randomUUID()}`
      const outcome = new Promise((resolve) => {
        pendingQuestions.set(askId, { questions: request.questions, resolve })
      })
      return outcome
    },
  })

  const server = createServer((req, res) => {
    let body = ''
    req.on('data', (chunk) => { body += chunk })
    req.on('end', () => {
      if (req.url === '/questions' && req.method === 'GET') {
        const pendingList = [...pendingQuestions.entries()].map(([askId, entry]) => ({
          askId,
          questions: entry.questions,
        }))
        const payload = JSON.stringify({ pending: pendingList })
        res.writeHead(200, {
          'content-type': 'application/json',
          'content-length': Buffer.byteLength(payload),
        })
        res.end(payload)
        return
      }
      if (req.url === '/answer-question' && req.method === 'POST') {
        void (async () => {
          try {
            const { askId, answers } = JSON.parse(body)
            const entry = pendingQuestions.get(askId)
            if (entry === undefined) {
              res.writeHead(404)
              res.end('unknown question')
              return
            }
            pendingQuestions.delete(askId)
            entry.resolve({ answers })
            res.writeHead(200)
            res.end('ok')
          } catch (error) {
            res.writeHead(500)
            res.end(error instanceof Error ? error.message : String(error))
          }
        })()
        return
      }
      if (req.url === '/cancel' && req.method === 'POST') {
        void (async () => {
          try {
            const { sessionId } = JSON.parse(body)
            const agent = liveAgent(sessionId)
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
            const agent = liveAgent(sessionId)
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
      if (req.url === '/resume' && req.method === 'POST') {
        void (async () => {
          try {
            const { sessionId, provider, model, maxTokens } = JSON.parse(body)
            if (typeof sessionId !== 'string' || sessionId.length === 0) {
              res.writeHead(400)
              res.end('sessionId must be a non-empty string')
              return
            }
            if (liveAgent(sessionId) !== undefined) {
              res.writeHead(409)
              res.end('session already live')
              return
            }
            const agentOptions = {
              ...provider === undefined ? {} : { provider },
              ...model === undefined ? {} : { model },
              ...maxTokens === undefined ? {} : { maxTokens },
            }
            await ctx.agents.resume({ resumeSessionId: sessionId, agentOptions })
            res.writeHead(200)
            res.end('ok')
          } catch (error) {
            res.writeHead(500)
            res.end(error instanceof Error ? error.message : String(error))
          }
        })()
        return
      }
      if (req.url === '/prompt' && req.method === 'POST') {
        void (async () => {
          try {
            const { sessionId, text } = JSON.parse(body)
            if (typeof text !== 'string' || text.trim().length === 0) {
              res.writeHead(400)
              res.end('text must be a non-empty string')
              return
            }
            const agent = liveAgent(sessionId)
            if (agent === undefined) {
              res.writeHead(404)
              res.end('no live agent for session')
              return
            }
            agent.followup(userMessage(text))
            res.writeHead(200)
            res.end('ok')
          } catch (error) {
            res.writeHead(500)
            res.end(error instanceof Error ? error.message : String(error))
          }
        })()
        return
      }
      if (req.url === '/rename' && req.method === 'POST') {
        void (async () => {
          try {
            const { sessionId, title } = JSON.parse(body)
            if (typeof sessionId !== 'string' || sessionId.length === 0) {
              res.writeHead(400)
              res.end('sessionId must be a non-empty string')
              return
            }
            if (typeof title !== 'string' || title.trim().length === 0) {
              res.writeHead(400)
              res.end('title must be a non-empty string')
              return
            }
            const agent = liveAgent(sessionId)
            if (agent === undefined) {
              res.writeHead(404)
              res.end('no live agent for session')
              return
            }
            // The service appends a known `session/title` event (user source),
            // pinning the title so automatic generation stops overriding it.
            ctx.sessionTitle.rename(agent.session, title)
            res.writeHead(200)
            res.end('ok')
          } catch (error) {
            res.writeHead(500)
            res.end(error instanceof Error ? error.message : String(error))
          }
        })()
        return
      }
      if (req.url === '/sessions' && req.method === 'GET') {
        void (async () => {
          try {
            const records = await ctx.sessionQuery.listSessions()
            const observations = await ctx.sessionQuery.readTitleSnapshots(
              records.map((record) => record.header.id),
            )
            const titles = new Map()
            for (const observation of observations) {
              if (observation.status === 'fulfilled') {
                titles.set(String(observation.sessionId), observation.value.title)
              }
            }
            const sessions = records.map((record) => ({
              id: String(record.header.id),
              createdAt: record.header.createdAt,
              live: record.live,
              persisted: record.persisted,
              title: titles.get(String(record.header.id))?.title ?? null,
            }))
            const payload = JSON.stringify({ sessions })
            res.writeHead(200, {
              'content-type': 'application/json',
              'content-length': Buffer.byteLength(payload),
            })
            res.end(payload)
          } catch (error) {
            res.writeHead(500)
            res.end(error instanceof Error ? error.message : String(error))
          }
        })()
        return
      }
      if (req.url.startsWith('/session/') && req.method === 'GET') {
        void (async () => {
          try {
            const sessionId = decodeURIComponent(req.url.slice('/session/'.length))
            const snapshot = await ctx.sessionQuery.readSession(sessionId)
            const payload = JSON.stringify({ session: snapshot.session, events: snapshot.events })
            res.writeHead(200, {
              'content-type': 'application/json',
              'content-length': Buffer.byteLength(payload),
            })
            res.end(payload)
          } catch (error) {
            res.writeHead(404)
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
  // Startup port discovery: before ANY session exists there is no
  // session/created event to broadcast on, yet the TUI may need to list or
  // resume sessions immediately. Publish the port to a file beside this
  // plugin as the boot-time channel; the per-session broadcast still carries
  // it for everything after the first session.
  writeFileSync(fileURLToPath(new URL('./.bridge-port', import.meta.url)), String(port))

  // Terminal answerer: the approval seam's waterfall listener chain stops
  // here (no next() call) for every request in this runtime. The correlation
  // id is the harness's OWN approval id (the last `approval/asked` in the
  // session log — the service appends it before dispatching the waterfall),
  // so NO wrapper event is written to the session log and resumed sessions
  // stay readable.
  const answerer = async (req, next) => {
    const session = req.agent.session
    const asked = [...session.events].reverse().find((event) => event.type === 'approval/asked')
    if (asked === undefined) {
      throw new Error('approval/request without a preceding approval/asked')
    }
    const interactionId = String(asked.data.id)
    const outcome = new Promise((resolve) => pending.set(interactionId, resolve))
    return outcome
  }
  ctx.on('approval/request', answerer)

  return () => {
    server.close()
  }
}
