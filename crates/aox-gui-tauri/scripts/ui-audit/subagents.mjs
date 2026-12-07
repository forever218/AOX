import fs from 'node:fs/promises'
import { chromium } from 'playwright'

const BASE = process.env.AUDIT_BASE ?? 'http://localhost:1420'
const OUT = process.env.AUDIT_OUT ?? 'docs/ui-audit'
const results = []
const failures = []

function check(name, condition, detail) {
  results.push({ name, ok: Boolean(condition), detail })
  if (!condition) failures.push({ name, detail })
  console.log(`${condition ? 'ok' : 'FAIL'} ${name}${detail ? ` — ${detail}` : ''}`)
}

const browser = await chromium.launch({ channel: 'chrome' })
const context = await browser.newContext({
  viewport: { width: 1706, height: 959 },
  deviceScaleFactor: 1,
  colorScheme: 'dark',
})
const page = await context.newPage()
page.setDefaultTimeout(15_000)
await page.goto(`${BASE}/?audit=1&fixture=transcript&theme=dark`)
await page.waitForTimeout(2200)

const paneOpen = () =>
  page.evaluate(() => Boolean(window.__dock?.getPanel('subagents')))
const closePane = async () => {
  await page.locator('[data-ui="titlebar"] button[aria-label="Subagents"]').click()
  await page.waitForTimeout(400)
}
const openPane = async () => {
  await page.locator('[data-ui="titlebar"] button[aria-label="Subagents"]').click()
  await page.waitForTimeout(500)
}

check(
  'subagent pane starts closed',
  !(await paneOpen()) &&
    (await page.locator('[data-ui="titlebar"] button[aria-label="Subagents"]').count()) === 1,
)

await openPane()
const initial = await page.evaluate(() => {
  const pane = document.querySelector('[data-ui="subagents-pane"]')
  return {
    open: Boolean(window.__dock?.getPanel('subagents')),
    text: pane?.textContent?.replace(/\s+/g, ' ').trim() ?? '',
    cards: [...(pane?.querySelectorAll('[data-ui="subagent-card"]') ?? [])].map((node) =>
      node.querySelector('span')?.textContent?.trim(),
    ),
    details: pane?.querySelectorAll('[data-ui="subagent-detail"]').length ?? 0,
    title: window.__dock?.getPanel('subagents')?.title ?? null,
  }
})
check(
  'titlebar button opens the docked subagent pane',
  initial.open && initial.title === 'Subagents' && initial.cards.length === 2,
  JSON.stringify(initial),
)
check(
  'panel separates running and completed subagents',
  initial.text.includes('Running') &&
    initial.text.includes('Completed') &&
    initial.text.includes('probe-explore') &&
    initial.text.includes('probe-review'),
  initial.text.slice(0, 240),
)
check('subagent cards are collapsed by default', initial.details === 0, JSON.stringify({ details: initial.details }))

const collapsedCards = await page.evaluate(() => {
  const pane = document.querySelector('[data-ui="subagents-pane"]')
  return [...(pane?.querySelectorAll('[data-ui="subagent-card"]') ?? [])].map((node) =>
    Math.round(node.getBoundingClientRect().height),
  )
})
check(
  'collapsed cards are compact single-line rows',
  collapsedCards.length === 2 && collapsedCards.every((height) => height <= 44),
  JSON.stringify(collapsedCards),
)
await fs.mkdir(`${OUT}/after`, { recursive: true })
await page.locator('[data-ui="subagents-pane"]').screenshot({
  path: `${OUT}/after/subagents-panel-collapsed.png`,
})

await page
  .locator('[data-ui="subagent-card"]')
  .filter({ hasText: 'probe-explore' })
  .locator('button')
  .first()
  .click()
await page.waitForTimeout(250)
const expanded = await page.evaluate(() => {
  const pane = document.querySelector('[data-ui="subagents-pane"]')
  return {
    details: pane?.querySelectorAll('[data-ui="subagent-detail"]').length ?? 0,
    text: pane?.textContent?.replace(/\s+/g, ' ').trim() ?? '',
  }
})
check(
  'expanding a card shows input, output, and recent tools',
  expanded.details === 1 &&
    expanded.text.includes('Input') &&
    expanded.text.includes('Map the docs tree') &&
    expanded.text.includes('Output') &&
    expanded.text.includes('list_dir'),
  JSON.stringify(expanded),
)
await page
  .locator('[data-ui="subagent-card"]')
  .filter({ hasText: 'probe-review' })
  .locator('button')
  .first()
  .click()
await page.waitForTimeout(250)
const completed = await page.evaluate(() => {
  const pane = document.querySelector('[data-ui="subagents-pane"]')
  return pane?.textContent?.replace(/\s+/g, ' ').trim() ?? ''
})
check(
  'completed cards expose their reported output',
  completed.includes('Probe result') &&
    completed.includes('Review the AOX desktop shell'),
  completed.slice(0, 260),
)
await page.locator('[data-ui="subagents-pane"]').screenshot({
  path: `${OUT}/after/subagents-panel-expanded.png`,
})

const marker = 'SUBAGENT-MARKER-SHOULD-NOT-RENDER'
await page.evaluate((text) => {
  const store = window.__AOX__.sessions
  const state = store.getState()
  const id = state.activeSessionId
  const snapshot = state.snapshots[id]
  const message = {
    id: 'subagent-notice-marker',
    role: 'user',
    source: { type: 'plugin', name: 'aox.subagent' },
    content: [{ type: 'text', data: { text } }],
    created_at: Date.now(),
    is_error: false,
  }
  const next = {
    ...snapshot,
    conversation: {
      ...snapshot.conversation,
      messages: [...snapshot.conversation.messages, message],
    },
  }
  store.setState({ snapshots: { ...state.snapshots, [id]: next } })
}, marker)
await page.waitForTimeout(500)
const transcriptText = await page.evaluate(
  () => document.querySelector('[data-ui="main"]')?.textContent ?? '',
)
check(
  'subagent notices are filtered out of the transcript',
  !transcriptText.includes(marker) && !transcriptText.includes('<task-notification>'),
  JSON.stringify({ markerVisible: transcriptText.includes(marker) }),
)

await closePane()
check('titlebar button closes the subagent pane', !(await paneOpen()))
await page.evaluate(() => {
  const store = window.__AOX__.sessions
  const state = store.getState()
  const id = state.activeSessionId
  const snapshot = state.snapshots[id]
  const subagent = {
    id: 'subagent-live-test',
    name: 'live-test',
    prompt: 'Auto-open the panel from a newly started subagent.',
    status: 'running',
    output: '',
    tool_uses: 0,
    duration_ms: 0,
    tokens: 0,
    last_activity: 'Starting',
    recent_tools: [],
    interrupted: false,
  }
  store.setState({
    snapshots: {
      ...state.snapshots,
      [id]: { ...snapshot, subagents: [...(snapshot.subagents ?? []), subagent] },
    },
  })
})
await page.waitForTimeout(800)
const auto = await page.evaluate(() => {
  const pane = document.querySelector('[data-ui="subagents-pane"]')
  return {
    open: Boolean(window.__dock?.getPanel('subagents')),
    text: pane?.textContent?.replace(/\s+/g, ' ').trim() ?? '',
    details: pane?.querySelectorAll('[data-ui="subagent-detail"]').length ?? 0,
  }
})
check(
  'a newly started subagent opens the pane automatically',
  auto.open && auto.text.includes('live-test') && auto.details === 0,
  JSON.stringify(auto),
)

await fs.mkdir(OUT, { recursive: true })
await fs.writeFile(`${OUT}/subagents-results.json`, JSON.stringify({ results, failures }, null, 2))
console.log(`\n${results.length - failures.length}/${results.length} subagent checks passed`)
await browser.close()
process.exit(failures.length ? 1 : 0)
