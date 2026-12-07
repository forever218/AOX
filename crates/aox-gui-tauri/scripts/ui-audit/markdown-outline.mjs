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

const body = Array.from(
  { length: 60 },
  (_, index) => `Paragraph ${index + 1} fills the preview so the outline can scroll.`,
).join('\n\n')
const readme = [
  'Title line one',
  'Title line two',
  '========',
  '',
  '# Root',
  '',
  '## Section A',
  '',
  '\t# tabbed code',
  '',
  '## a &amp; b',
  '',
  '## Foo',
  '## Foo-1',
  '## Foo',
  '',
  body,
  '',
].join('\n')
const longLine = `alpha ${'beta gamma delta '.repeat(40)}omega`

const browser = await chromium.launch({ channel: 'chrome' })
const context = await browser.newContext({
  viewport: { width: 1400, height: 500 },
  deviceScaleFactor: 1,
  colorScheme: 'dark',
})
const page = await context.newPage()
page.setDefaultTimeout(20_000)
await page.goto(`${BASE}/?fixture=workspace&theme=dark`)
await page.waitForTimeout(2200)
await page.evaluate(() => window.__AOX__?.ui.getState().setContextOpen(false))
await page.evaluate(
  async ({ readmeText, line }) => {
    const { backend } = await import('/src/backend/index.ts')
    const original = backend.readFile.bind(backend)
    backend.readFile = async (project, path) => {
      const preview = await original(project, path)
      if (preview.kind === 'text' && path.toLowerCase().endsWith('readme.md')) {
        preview.text = readmeText
        preview.size = readmeText.length
      }
      if (preview.kind === 'text' && path.toLowerCase().endsWith('cargo.toml')) {
        preview.text = `first\n${line}\nlast\n`
        preview.size = preview.text.length
      }
      return preview
    }
  },
  { readmeText: readme, line: longLine },
)

await page.locator('[data-ui="files-tree"] button').filter({ hasText: 'README.md' }).first().click()
await page.waitForTimeout(1100)
const headings = await page.evaluate(() => {
  const nodes = [
    ...document.querySelectorAll(
      '[data-ui="file-preview-markdown"] h1, [data-ui="file-preview-markdown"] h2',
    ),
  ]
  return {
    entries: nodes.map((node) => `${node.tagName}:${node.id}:${node.textContent}`),
    ids: nodes.map((node) => node.id),
  }
})
check(
  'outline ids are namespaced and unique',
  headings.ids.every((id) => id.startsWith('preview-heading-')) &&
    new Set(headings.ids).size === headings.ids.length &&
    !headings.ids.includes('root'),
  JSON.stringify(headings.ids),
)
check(
  'multi-line setext headings anchor on their first line',
  headings.entries.includes(
    'H1:preview-heading-title-line-one-title-line-two:Title line one\nTitle line two',
  ),
  JSON.stringify(headings.entries),
)
check(
  'setext, ATX, duplicate, and entity headings coexist',
  headings.ids.includes('preview-heading-root') &&
    headings.ids.includes('preview-heading-foo') &&
    headings.ids.includes('preview-heading-foo-1') &&
    headings.ids.includes('preview-heading-foo-2'),
  JSON.stringify(headings.ids),
)

await page.locator('button[aria-label="Outline"]').click()
await page.waitForTimeout(300)
const outline = await page.evaluate(() =>
  [...document.querySelectorAll('[data-ui="menu"] [role="menuitem"]')].map((node) =>
    node.textContent?.trim(),
  ),
)
check(
  'outline decodes entities and skips tab-indented code',
  outline.includes('a & b') && !outline.includes('tabbed code'),
  JSON.stringify(outline),
)
check(
  'outline labels keep duplicate headings distinct in the menu',
  outline.filter((label) => label === 'Foo').length === 2 && outline.includes('Foo-1'),
  JSON.stringify(outline),
)
await page.getByRole('menuitem', { name: 'Root', exact: true }).click()
await page.waitForTimeout(600)
const scroll = await page.evaluate(() => {
  const heading = document.getElementById('preview-heading-root')
  const scroller = heading?.closest('.scrollbar-visible')
  return {
    found: Boolean(heading),
    appRoot: document.getElementById('root')?.tagName ?? null,
    scrollTop: scroller ? Math.round(scroller.scrollTop) : null,
  }
})
check(
  'outline scrolls to the heading without colliding with the app root',
  scroll.found && scroll.appRoot === 'DIV' && scroll.scrollTop > 0,
  JSON.stringify(scroll),
)

await page.locator('[data-ui="files-tree"] button').filter({ hasText: 'Cargo.toml' }).first().click()
await page.waitForTimeout(1000)
const wrap = await page.evaluate(() => {
  const panel = document.querySelector('[data-ui="file-preview"]')
  const line = panel?.querySelectorAll('[data-ui="file-preview-code"] .line')[1]
  if (!line) return null
  const range = document.createRange()
  range.selectNodeContents(line)
  const rows = new Map()
  for (const rect of range.getClientRects()) {
    const top = Math.round(rect.top)
    const left = Math.round(rect.left * 10) / 10
    const current = rows.get(top)
    if (current === undefined || left < current) rows.set(top, left)
  }
  return {
    wrap: panel.getAttribute('data-wrap'),
    rows: [...rows.entries()].sort((left, right) => left[0] - right[0]),
  }
})
check(
  'wrapped continuation rows align with the first row',
  wrap && wrap.wrap === 'true' && wrap.rows.length > 1 &&
    Math.abs(wrap.rows[0][1] - wrap.rows[1][1]) < 0.6,
  JSON.stringify(wrap),
)

const bigPage = await context.newPage()
bigPage.setDefaultTimeout(20_000)
await bigPage.goto(`${BASE}/?fixture=workspace&theme=dark`)
await bigPage.waitForTimeout(2200)
await bigPage.evaluate(() => window.__AOX__?.ui.getState().setContextOpen(false))
await bigPage.evaluate(async () => {
  const { backend } = await import('/src/backend/index.ts')
  const original = backend.readFile.bind(backend)
  backend.readFile = async (project, path) => {
    const preview = await original(project, path)
    if (preview.kind === 'text' && path.toLowerCase().endsWith('readme.md')) {
      preview.text = `# Big\n${'x'.repeat(60_000)}`
      preview.size = preview.text.length
    }
    return preview
  }
})
await bigPage.locator('[data-ui="files-tree"] button').filter({ hasText: 'README.md' }).first().click()
await bigPage.waitForTimeout(1200)
const big = await bigPage.evaluate(() => {
  const panel = document.querySelector('[data-ui="file-preview"]')
  const raw = panel?.querySelector('button[aria-label="Raw text"]')
  const rendered = panel?.querySelector('button[aria-label="Rendered"]')
  return {
    rawDisabled: raw?.disabled ?? null,
    renderedDisabled: rendered?.disabled ?? null,
    renderedView: Boolean(panel?.querySelector('[data-ui="file-preview-markdown"]')),
    pref: window.__AOX__?.prefs.getState().previewMarkdownRendered,
  }
})
check(
  'oversized markdown forces raw without leaving either view button active',
  big.rawDisabled === true && big.renderedDisabled === true && !big.renderedView,
  JSON.stringify(big),
)
await bigPage.evaluate(() => document.querySelector('button[aria-label="Raw text"]')?.click())
await bigPage.waitForTimeout(300)
const prefAfterClick = await bigPage.evaluate(
  () => window.__AOX__?.prefs.getState().previewMarkdownRendered,
)
check(
  'forced raw does not flip the global markdown preference',
  prefAfterClick === true,
  JSON.stringify({ prefAfterClick }),
)
await bigPage.locator('[data-ui="files-tree"] button').filter({ hasText: 'CHANGELOG.md' }).first().click()
await bigPage.waitForTimeout(1000)
const small = await bigPage.evaluate(() => ({
  rendered: Boolean(document.querySelector('[data-ui="file-preview-markdown"]')),
  pref: window.__AOX__?.prefs.getState().previewMarkdownRendered,
}))
check(
  'a normal markdown file still opens rendered afterwards',
  small.rendered && small.pref === true,
  JSON.stringify(small),
)

await fs.mkdir(OUT, { recursive: true })
await fs.writeFile(
  `${OUT}/markdown-outline-results.json`,
  JSON.stringify({ results, failures }, null, 2),
)
console.log(`\n${results.length - failures.length}/${results.length} markdown outline checks passed`)
await browser.close()
process.exit(failures.length ? 1 : 0)
