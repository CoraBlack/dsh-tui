// t7-questions-smoke.mjs — T7-1 smoke: boots the SAME tui.cordis.yml and
// proves the ask-user channel: ctx.userQuestions.ask() blocks, the bridge
// exposes the pending question over GET /questions, POST /answer-question
// resolves it, and ask() returns the human's answer. Plain node, built libs.

import { boot } from '../vender/deepseek-harness/packages/boot/app-boot/lib/index.js'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { readFileSync } from 'node:fs'

const here = dirname(fileURLToPath(import.meta.url))
const configPath = join(here, '..', 'configs', 'tui.cordis.yml')
const portFile = join(here, '..', 'configs', '.bridge-port')

const ctx = await boot('t7-smoke', configPath)
try {
  const bridgePort = Number(readFileSync(portFile, 'utf8').trim())
  const base = `http://127.0.0.1:${bridgePort}`

  // Ask without an agent (the tool path supplies one; ask() works without).
  const askPromise = ctx.userQuestions.ask({
    questions: [{
      id: 'q1',
      question: 'Which provider should I use?',
      options: [{ label: 'mock-a' }, { label: 'mock-b' }],
    }],
  })

  // The bridge must expose the pending question.
  let pending = null
  for (let i = 0; i < 50 && pending === null; i++) {
    const response = await fetch(`${base}/questions`)
    const list = await response.json()
    if (list.pending?.length > 0) pending = list.pending[0]
    if (pending === null) await new Promise((resolve) => setTimeout(resolve, 100))
  }
  if (pending === null) throw new Error('GET /questions never surfaced the pending question')
  console.log(`GET /questions -> ${pending.questions.length} question(s), id=${pending.questions[0].id}`)

  // Answer it; the ask() promise must resolve with the same id.
  const answerResponse = await fetch(`${base}/answer-question`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ askId: pending.askId, answers: [{ id: 'q1', selected: ['mock-b'] }] }),
  })
  if (answerResponse.status !== 200) throw new Error(`answer-question -> ${answerResponse.status}`)
  const answer = await askPromise
  const selected = answer.answers[0]?.selected
  if (selected?.length !== 1 || selected[0] !== 'mock-b') {
    throw new Error(`unexpected answer: ${JSON.stringify(answer)}`)
  }
  console.log(`POST /answer-question -> 200, ask() resolved selected=[${selected[0]}]`)
  console.log(JSON.stringify({ ok: true }))
} finally {
  await ctx.fiber.dispose()
}
