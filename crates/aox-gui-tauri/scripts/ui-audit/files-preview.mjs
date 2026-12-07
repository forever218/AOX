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
await page.goto(`${BASE}/?fixture=workspace&theme=dark`)
await page.waitForTimeout(2200)
await page.evaluate(() => window.__AOX__?.ui.getState().setContextOpen(false))

const tabGeometry = await page.evaluate(() => {
  const tab = [...document.querySelectorAll('.dv-tab')].find((node) =>
    node.textContent?.includes('Files'),
  )
  const inner = tab?.querySelector('.dv-react-part > div')?.getBoundingClientRect()
  const label = tab?.querySelector('.dv-react-part > div span')?.getBoundingClientRect()
  const rect = tab?.getBoundingClientRect()
  return rect && inner && label
    ? {
        tab: rect.y + rect.height / 2,
        inner: inner.y + inner.height / 2,
        label: label.y + label.height / 2,
      }
    : null
})
check(
  'dock tab label is vertically centered',
  tabGeometry &&
    Math.abs(tabGeometry.tab - tabGeometry.inner) < 1 &&
    Math.abs(tabGeometry.tab - tabGeometry.label) < 1,
  JSON.stringify(tabGeometry),
)

const defaultWidths = await page.evaluate(() => {
  const preview = document.querySelector('[data-ui="file-preview"]')?.getBoundingClientRect()
  const tree = document.querySelector('[data-ui="files-tree"]')?.getBoundingClientRect()
  return { preview: preview?.width ?? 0, tree: tree?.width ?? 0 }
})
await page.locator('[data-ui="files-tree"] button').filter({ hasText: 'Cargo.toml' }).first().click()
await page.waitForTimeout(800)
const narrowWrap = await page.evaluate(() => {
  const line = document.querySelector('[data-ui="file-preview"] .line')
  const scroller = document.querySelector('[data-ui="file-preview"] .scrollbar-visible')
  return line && scroller
    ? {
        whiteSpace: getComputedStyle(line).whiteSpace,
        overflow: scroller.scrollWidth - scroller.clientWidth,
      }
    : null
})
check(
  'default narrow preview wraps code instead of clipping it',
  defaultWidths.preview > 0 &&
    defaultWidths.preview < 380 &&
    narrowWrap &&
    narrowWrap.whiteSpace === 'pre-wrap' &&
    narrowWrap.overflow <= 1,
  JSON.stringify({ defaultWidths, narrowWrap }),
)

await page.evaluate(() => window.__dock.getPanel('files').group.api.maximize())
await page.waitForTimeout(400)
check('file pane has a list/preview splitter', (await page.locator('[data-ui="splitter"]').count()) === 1)

await page.getByRole('button', { name: 'List view' }).click()
await page.waitForTimeout(250)
const listState = await page.evaluate(() => ({
  pressed: document
    .querySelector('button[aria-label="List view"]')
    ?.getAttribute('aria-pressed'),
  hasReadme: [...document.querySelectorAll('[data-ui="files-tree"] button')].some(
    (node) => node.textContent?.includes('README.md'),
  ),
  hasFolder: [...document.querySelectorAll('[data-ui="files-tree"] button')].some(
    (node) => node.textContent?.includes('.cargo'),
  ),
}))
check(
  'list view is a real, state-backed file list',
  listState.pressed === 'true' && listState.hasReadme && listState.hasFolder,
  JSON.stringify(listState),
)
await page.getByRole('button', { name: 'Tree view' }).click()
await page.waitForTimeout(250)

await page.locator('[data-ui="files-tree"] button').filter({ hasText: 'README.md' }).first().click()
await page.waitForTimeout(900)
const markdown = await page.evaluate(() => {
  const panel = document.querySelector('[data-ui="file-preview"]')
  const view = panel?.querySelector('[data-ui="file-preview-markdown"]')
  return {
    hasView: Boolean(view),
    headings: [...(view?.querySelectorAll('h1, h2') ?? [])].map((node) => ({
      id: node.id,
      text: node.textContent,
    })),
    outline: Boolean(panel?.querySelector('button[aria-label="Outline"]')),
    rendered: panel
      ?.querySelector('button[aria-label="Rendered"]')
      ?.getAttribute('aria-pressed'),
    hasWrap: Boolean(panel?.querySelector('button[aria-label="Wrap lines"]')),
  }
})
check(
  'markdown opens rendered with heading anchors',
  markdown.hasView &&
    markdown.headings.length === 2 &&
    markdown.headings[0].id === 'preview-heading-aox' &&
    markdown.headings[1].id === 'preview-heading-desktop-shell',
  JSON.stringify(markdown),
)
check(
  'markdown toolbar offers raw/rendered and an outline',
  markdown.outline && markdown.rendered === 'true' && markdown.hasWrap === false,
  JSON.stringify(markdown),
)
await page.locator('[data-ui="file-preview"]').screenshot({
  path: `${OUT}/after/files-preview-markdown.png`,
})

await page.locator('button[aria-label="Outline"]').click()
await page.waitForTimeout(300)
const outline = await page.evaluate(() =>
  [...document.querySelectorAll('[data-ui="menu"] [role="menuitem"]')].map((node) =>
    node.textContent?.trim(),
  ),
)
check(
  'outline menu lists the document headings',
  outline.length === 2 && outline[0] === 'AOX' && outline[1] === 'Desktop shell',
  JSON.stringify(outline),
)
await page.keyboard.press('Escape')

await page.locator('button[aria-label="Raw text"]').click()
await page.waitForTimeout(900)
const code = await page.evaluate(() => {
  const panel = document.querySelector('[data-ui="file-preview"]')
  const block = panel?.querySelector('[data-ui="file-preview-code"]')
  const lines = [...(block?.querySelectorAll('.line') ?? [])]
  const pre = block?.querySelector('pre')
  const tops = lines.slice(0, 5).map((node) => node.getBoundingClientRect().top)
  return {
    hasBlock: Boolean(block),
    lines: lines.length,
    first: lines[0]?.textContent?.slice(0, 20) ?? '',
    language: [...(panel?.querySelectorAll('span') ?? [])]
      .map((node) => node.textContent?.trim())
      .find((text) => text === 'markdown'),
    lineHeight: pre ? Number.parseFloat(getComputedStyle(pre).lineHeight) : 0,
    gaps: tops.slice(1).map((top, index) => Math.round(top - tops[index])),
  }
})
check('README raw view renders highlighted code with line numbers', code.hasBlock && code.lines === 15, JSON.stringify(code))
check(
  'raw code lines are single-spaced',
  code.lineHeight === 18 && code.gaps.every((gap) => gap === code.lineHeight),
  JSON.stringify({ lineHeight: code.lineHeight, gaps: code.gaps }),
)
check('language badge is visible in a wide preview', code.language === 'markdown')
await page.locator('[data-ui="file-preview"]').screenshot({
  path: `${OUT}/after/files-preview-code.png`,
})

await page.locator('button[aria-label="Wrap lines"]').click()
await page.waitForTimeout(300)
const noWrap = await page.evaluate(() => {
  const panel = document.querySelector('[data-ui="file-preview"]')
  const line = panel?.querySelector('.line')
  return {
    dataWrap: panel?.getAttribute('data-wrap'),
    whiteSpace: line ? getComputedStyle(line).whiteSpace : null,
  }
})
check(
  'wrap toggle turns line wrapping off',
  noWrap.dataWrap === 'false' && noWrap.whiteSpace === 'pre',
  JSON.stringify(noWrap),
)
await page.locator('button[aria-label="Wrap lines"]').click()
await page.waitForTimeout(300)
const rewrapped = await page.evaluate(() => {
  const panel = document.querySelector('[data-ui="file-preview"]')
  const line = panel?.querySelector('.line')
  return {
    dataWrap: panel?.getAttribute('data-wrap'),
    whiteSpace: line ? getComputedStyle(line).whiteSpace : null,
  }
})
check(
  'wrap toggle turns line wrapping back on',
  rewrapped.dataWrap === 'true' && rewrapped.whiteSpace === 'pre-wrap',
  JSON.stringify(rewrapped),
)

async function toolbarFits(widths, mode) {
  const rows = await page.evaluate((targets) => {
    const panel = document.querySelector('[data-ui="file-preview"]')
    const header = panel?.firstElementChild
    if (!panel || !header) return []
    return targets.map((width) => {
      panel.style.width = `${width}px`
      panel.style.flex = '0 0 auto'
      const panelRect = panel.getBoundingClientRect()
      const buttons = [...header.querySelectorAll('button')].filter(
        (node) => getComputedStyle(node).display !== 'none',
      )
      const maxRight = Math.max(...buttons.map((node) => node.getBoundingClientRect().right))
      return {
        width,
        overflow: header.scrollWidth - header.clientWidth,
        clipped: Math.round((maxRight - panelRect.right) * 10) / 10,
      }
    })
  }, widths)
  check(
    `toolbar fits the ${mode} preview at every breakpoint`,
    rows.every((row) => row.overflow <= 1 && row.clipped <= 0.6),
    JSON.stringify(rows),
  )
}
const resetWidth = () =>
  page.evaluate(() => {
    const panel = document.querySelector('[data-ui="file-preview"]')
    if (!panel) return
    panel.style.width = ''
    panel.style.flex = ''
  })
await toolbarFits([120, 160, 161, 190, 191], 'raw')
await resetWidth()
await page.locator('button[aria-label="Rendered"]').click()
await page.waitForTimeout(700)
await toolbarFits([120, 160, 161, 190, 191], 'rendered')
await resetWidth()

await page.locator('[data-ui="files-tree"] button').filter({ hasText: 'logo.svg' }).first().click()
await page.waitForTimeout(700)
const image = await page.evaluate(() => {
  const img = document.querySelector('[data-ui="file-preview-image"]')
  return img
    ? {
        src: img.getAttribute('src')?.slice(0, 24),
        naturalWidth: img.naturalWidth,
        naturalHeight: img.naturalHeight,
        complete: img.complete,
      }
    : null
})
check(
  'SVG image preview loads through a blob URL',
  image && image.complete && image.naturalWidth === 640 && image.naturalHeight === 400,
  JSON.stringify(image),
)
await page.locator('[data-ui="file-preview"]').screenshot({
  path: `${OUT}/after/files-preview-image.png`,
})

const tree = page.locator('[data-ui="files-tree"]')
const before = await tree.boundingBox()
const separator = page.locator('[data-ui="splitter"]').first()
const box = await separator.boundingBox()
if (box) {
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2)
  await page.mouse.down()
  await page.mouse.move(box.x + box.width / 2 + 140, box.y + box.height / 2, { steps: 10 })
  await page.mouse.up()
  await page.waitForTimeout(300)
}
const after = await tree.boundingBox()
const persisted = await page.evaluate(() => window.__AOX__?.prefs.getState().filesSplit)
check(
  'dragging the splitter resizes and persists the ratio',
  before && after && after.width > before.width + 80 && persisted > 0.42,
  JSON.stringify({ before: before?.width, after: after?.width, persisted }),
)

const focused = await page.evaluate(() => {
  const node = document.querySelector('[data-ui="splitter"]')
  node?.focus()
  return document.activeElement === node
})
await page.keyboard.press('ArrowLeft')
await page.keyboard.press('ArrowLeft')
await page.waitForTimeout(250)
const afterKeys = await page.evaluate(() => window.__AOX__?.prefs.getState().filesSplit)
check('splitter is keyboard operable', focused && afterKeys < persisted, JSON.stringify({ afterKeys }))

await page.reload()
await page.waitForTimeout(2200)
await page.evaluate(() => window.__AOX__?.ui.getState().setContextOpen(false))
await page.evaluate(() => window.__dock.getPanel('files').group.api.maximize())
await page.waitForTimeout(400)
const reloadedBasis = await page.evaluate(() => {
  const splitter = document.querySelector('[data-ui="splitter"]')
  const root = splitter?.parentElement
  const first = root?.firstElementChild
  return first ? getComputedStyle(first).flexBasis : null
})
const stored = await page.evaluate(() => window.__AOX__?.prefs.getState().filesSplit)
check(
  'split ratio survives a reload',
  Math.abs(Number.parseFloat(reloadedBasis) - stored * 100) < 2,
  JSON.stringify({ reloadedBasis, stored }),
)

await page.setViewportSize({ width: 900, height: 700 })
await page.reload()
await page.waitForTimeout(2200)
await page.evaluate(() => window.__AOX__?.ui.getState().setContextOpen(false))
const narrowLayout = await page.evaluate(() => {
  const files = document.querySelector('[data-ui="files-tree"]')?.closest('[data-ui="pane"]')
  const separator = document.querySelector('[data-ui="splitter"]')
  return {
    width: files?.getBoundingClientRect().width ?? 0,
    orientation: separator?.getAttribute('aria-orientation'),
  }
})
check(
  'narrow Files pane stacks the tree above the preview',
  narrowLayout.width < 300 && narrowLayout.orientation === 'horizontal',
  JSON.stringify(narrowLayout),
)

await fs.mkdir(OUT, { recursive: true })
await fs.writeFile(`${OUT}/files-preview-results.json`, JSON.stringify({ results, failures }, null, 2))
console.log(`\n${results.length - failures.length}/${results.length} file preview checks passed`)
await browser.close()
process.exit(failures.length ? 1 : 0)
