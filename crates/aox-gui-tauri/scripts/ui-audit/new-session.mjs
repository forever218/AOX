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
await page.goto(`${BASE}/?fixture=new-session&theme=dark`)
await page.waitForTimeout(2200)

const initial = await page.evaluate(() => {
  const main = document.querySelector('[data-ui="main"]')
  const titlebar = document.querySelector('[data-ui="titlebar"]')
  const buttons = [...(main?.querySelectorAll('button') ?? [])]
  const environment = buttons.find((node) => node.textContent?.trim() === 'Choose environment')
  const projectCard = environment?.parentElement
  const rows = [...(projectCard?.querySelectorAll(':scope > button') ?? [])]
    .map((node) => node.textContent?.trim())
    .filter((text) => text && text !== 'Choose environment')
  return {
    sidebar: Boolean(document.querySelector('[data-ui="sidebar"]')),
    title:
      [...(titlebar?.querySelectorAll('span') ?? [])]
        .map((node) => node.textContent?.trim())
        .find((text) => text === 'New session') ?? null,
    titlebarText: titlebar?.textContent?.replace(/\s+/g, ' ').trim() ?? '',
    titlebarLabels: [...(titlebar?.querySelectorAll('button') ?? [])].map((node) =>
      node.getAttribute('aria-label'),
    ),
    rows,
    cardWidth: projectCard?.getBoundingClientRect().width ?? null,
    importText: buttons
      .map((node) => node.textContent?.trim())
      .find((text) => text?.startsWith('Import')),
  }
})
check(
  'sidebar is available on the new session screen',
  initial.sidebar,
  JSON.stringify({ sidebar: initial.sidebar }),
)
check(
  'titlebar keeps the full controls',
  initial.title === 'New session' &&
    ['Toggle sidebar', 'Terminal', 'Diff', 'Browser', 'Files', 'More', 'Minimize', 'Maximize', 'Close'].every(
      (label) => initial.titlebarLabels.includes(label),
    ) &&
    !initial.titlebarText.includes('E:'),
  JSON.stringify({ title: initial.title, labels: initial.titlebarLabels }),
)
check(
  'project rows show names only',
  initial.rows.length === 3 && initial.rows.every((row) => !row.includes('\\') && !/\d/.test(row)),
  JSON.stringify(initial.rows),
)
check('import banner uses the simplified label', initial.importText === 'Import 4 Claude Code CLI sessions', initial.importText)

await page.locator('[data-ui="titlebar"] button[aria-label="Toggle sidebar"]').click()
await page.waitForTimeout(350)
const collapsed = await page.evaluate(() => Boolean(document.querySelector('[data-ui="sidebar"]')))
check('titlebar toggle collapses the sidebar on the start screen', !collapsed, JSON.stringify({ collapsed }))
await page.locator('[data-ui="titlebar"] button[aria-label="Toggle sidebar"]').click()
await page.waitForTimeout(350)
const expanded = await page.evaluate(() => Boolean(document.querySelector('[data-ui="sidebar"]')))
check('titlebar toggle expands the sidebar again', expanded, JSON.stringify({ expanded }))

await page.locator('[data-ui="main"] button').filter({ hasText: 'rustapp' }).first().click()
await page.waitForTimeout(300)
const rustapp = await page.evaluate(() => {
  const main = document.querySelector('[data-ui="main"]')
  return {
    importText: [...main.querySelectorAll('button')]
      .map((node) => node.textContent?.trim())
      .find((text) => text?.startsWith('Import')),
  }
})
check('selecting a project updates the import count', rustapp.importText === 'Import 2 Claude Code CLI sessions', JSON.stringify(rustapp))

await page.locator('[data-ui="main"] button[aria-label="Close"]').click()
await page.waitForTimeout(300)
const dismissed = await page.evaluate(() => ({
  importText: [...(document.querySelector('[data-ui="main"]')?.querySelectorAll('button') ?? [])]
    .map((node) => node.textContent?.trim())
    .find((text) => text?.startsWith('Import')),
  sidebar: Boolean(document.querySelector('[data-ui="sidebar"]')),
}))
check('the dismiss button hides the import banner', dismissed.importText === undefined, JSON.stringify(dismissed))

await page.locator('[data-ui="main"] button').filter({ hasText: 'session-analyst' }).first().click()
await page.waitForTimeout(300)
const switched = await page.evaluate(() => ({
  importText: [...(document.querySelector('[data-ui="main"]')?.querySelectorAll('button') ?? [])]
    .map((node) => node.textContent?.trim())
    .find((text) => text?.startsWith('Import')),
}))
check('another project gets its own import banner', switched.importText === 'Import 1 Claude Code CLI session', JSON.stringify(switched))

await page.locator('[data-ui="main"] button').filter({ hasText: 'AOX' }).first().click()
await page.waitForTimeout(300)
await page.locator('[data-ui="main"] button').filter({ hasText: 'Import 4 Claude Code CLI sessions' }).click()
await page.waitForTimeout(1200)
const opened = await page.evaluate(() => ({
  sidebar: Boolean(document.querySelector('[data-ui="sidebar"]')),
  titlebarButtons: document.querySelector('[data-ui="titlebar"]')?.querySelectorAll('button').length ?? 0,
  active: window.__AOX__?.sessions.getState().activeSessionId ?? null,
  newSessionCard: [...(document.querySelector('[data-ui="main"]')?.querySelectorAll('button') ?? [])].some((node) =>
    node.textContent?.trim() === 'Choose environment',
  ),
}))
check(
  'the import banner opens the latest session and restores the full chrome',
  opened.sidebar && opened.active && opened.titlebarButtons > 3 && !opened.newSessionCard,
  JSON.stringify(opened),
)

await page.evaluate(() => window.__AOX__?.sessions.getState().startNewSession())
await page.waitForTimeout(600)
const returned = await page.evaluate(() => {
  const titlebar = document.querySelector('[data-ui="titlebar"]')
  return {
    sidebar: Boolean(document.querySelector('[data-ui="sidebar"]')),
    title:
      [...(titlebar?.querySelectorAll('span') ?? [])]
        .map((node) => node.textContent?.trim())
        .find((text) => text === 'New session') ?? null,
    importText: [...(document.querySelector('[data-ui="main"]')?.querySelectorAll('button') ?? [])]
      .map((node) => node.textContent?.trim())
      .find((text) => text?.startsWith('Import')),
  }
})
check(
  'starting a new session returns to the simplified screen',
  returned.sidebar &&
    returned.title === 'New session' &&
    returned.importText === 'Import 4 Claude Code CLI sessions',
  JSON.stringify(returned),
)
await fs.mkdir(OUT, { recursive: true })
await fs.writeFile(`${OUT}/new-session-results.json`, JSON.stringify({ results, failures }, null, 2))
console.log(`\n${results.length - failures.length}/${results.length} new session checks passed`)
await browser.close()
process.exit(failures.length ? 1 : 0)
