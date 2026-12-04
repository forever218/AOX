import fs from 'node:fs/promises'
import { chromium } from 'playwright'

const CDP = process.env.AUDIT_CDP ?? 'http://127.0.0.1:9222'
const OUT = process.env.AUDIT_OUT ?? 'docs/ui-audit'
const results = []
const failures = []

function check(name, condition, detail) {
  results.push({ name, ok: Boolean(condition), detail })
  if (!condition) failures.push({ name, detail })
  console.log(`${condition ? 'ok' : 'FAIL'} ${name}${detail ? ` — ${detail}` : ''}`)
}

const browser = await chromium.connectOverCDP(CDP)
const page = browser.contexts().flatMap((context) => context.pages())[0]
if (!page) throw new Error('No WebView2 page found')
page.setDefaultTimeout(15_000)
await page.waitForTimeout(800)

// Packaged builds expose the audit handle only with ?audit=1.
if (!(await page.evaluate(() => Boolean(window.__dock)))) {
  await page.evaluate(() => {
    const url = new URL(window.location.href)
    url.searchParams.set('audit', '1')
    window.location.href = url.toString()
  })
  await page.waitForTimeout(2200)
}

check('native WebView2 host', await page.evaluate(() => '__TAURI_INTERNALS__' in window))
check('custom titlebar rendered', await page.locator('[data-ui="titlebar"]').count() === 1)
check('chat composer rendered', await page.locator('[data-ui="composer"]').count() === 1)

const nativeRead = await page.evaluate(async () => {
  const invoke = window.__TAURI_INTERNALS__.invoke
  const store = window.__AOX__?.sessions.getState()
  const project = store?.activeProject || store?.cwd || 'E:/AOX'
  const entries = await invoke('list_dir', { project, path: project })
  const file = entries.find(
    (entry) =>
      !entry.is_dir &&
      (/\.(d|md|txt|rs|toml|json|lock)$/i.test(entry.name) || entry.name === '.cargo-lock'),
  )
  if (!file) return { ok: false, error: 'no text file in project root' }
  const preview = await invoke('read_file', { project, path: file.path })
  let outside = ''
  try {
    await invoke('read_file', { project, path: 'C:/Windows/win.ini' })
    outside = 'no-error'
  } catch (error) {
    outside = String(error)
  }
  return {
    ok: preview.kind === 'text',
    name: file.name,
    kind: preview.kind,
    chars: preview.text?.length ?? 0,
    outside,
  }
})
check(
  'native read_file returns text and rejects outside paths',
  nativeRead.ok && nativeRead.outside.includes('outside'),
  JSON.stringify(nativeRead),
)

// Open every pane from the titlebar so the four-pane workspace exists.
for (const label of ['Terminal', 'Diff', 'Browser', 'Files']) {
  const button = page.locator(`[data-ui="titlebar"] button[aria-label="${label}"]`).first()
  if ((await button.count()) && (await button.getAttribute('aria-pressed')) !== 'true') {
    await button.click()
    await page.waitForTimeout(450)
  }
}
await page.waitForTimeout(600)

const read = () =>
  page.evaluate(() => {
    const api = window.__dock
    const dock = document.querySelector('[data-ui="dock"]').getBoundingClientRect()
    const describe = (group) => {
      const box = group.api.boundingBox
      return {
        id: group.id,
        panels: group.panels.map((panel) => panel.id),
        floating: group.api.location.type === 'floating',
        box: box ? { x: box.left, y: box.top, width: box.width, height: box.height } : null,
      }
    }
    return { dock: { x: dock.x, y: dock.y }, groups: api.groups.map(describe) }
  })

const initial = await read()
const ids = initial.groups.flatMap((group) => group.panels)
check(
  'all four panes exist in WebView2',
  ['terminal', 'diff', 'browser', 'files'].every((id) => ids.includes(id)),
  ids.join(','),
)

// Shiki in the packaged app proves the production CSP permits WASM.
await page.getByRole('button', { name: 'Settings', exact: true }).first().click()
await page.waitForTimeout(500)
const appearance = page.locator('nav button').filter({ hasText: 'Appearance' }).first()
if ((await appearance.count()) > 0) {
  await appearance.click()
  await page.waitForTimeout(1500)
}
const nativeHighlight = await page.evaluate(() => ({
  found: document.querySelectorAll('.code-preview .shiki').length,
}))
check(
  'native Shiki works under the packaged CSP',
  nativeHighlight.found > 0,
  JSON.stringify(nativeHighlight),
)
await page.keyboard.press('Escape')
await page.waitForTimeout(400)

const terminal = initial.groups.find((group) => group.panels.includes('terminal'))
const dockOffset = initial.dock
const filesTab = page.locator('.dv-tab').filter({ hasText: 'Files' }).first()
const tabBox = await filesTab.boundingBox()
let overlay = null
if (tabBox && terminal) {
  await page.mouse.move(tabBox.x + tabBox.width / 2, tabBox.y + tabBox.height / 2)
  await page.mouse.down()
  await page.mouse.move(tabBox.x + tabBox.width / 2 + 35, tabBox.y + tabBox.height / 2, { steps: 6 })
  await page.mouse.move(
    dockOffset.x + terminal.box.x + terminal.box.width * 0.85,
    dockOffset.y + terminal.box.y + terminal.box.height / 2,
    { steps: 14 },
  )
  await page.waitForTimeout(300)
  overlay = await page.evaluate(() => {
    const node = document.querySelector('[data-dock-overlay], .dv-drop-target-anchor')
    if (!node) return null
    const rect = node.getBoundingClientRect()
    return { x: rect.x, y: rect.y, width: rect.width, height: rect.height }
  })
  await page.mouse.up()
  await page.waitForTimeout(500)
}
check(
  'WebView2 drag shows the split overlay',
  Boolean(overlay) && Boolean(terminal) && Math.abs(overlay.width - terminal.box.width / 2) < 14,
  JSON.stringify(overlay),
)
const afterDrag = await read()
const splitFiles = afterDrag.groups.find((group) => group.panels.includes('files'))
const splitTerminal = afterDrag.groups.find((group) => group.panels.includes('terminal'))
check(
  'WebView2 drop splits the target group',
  Boolean(splitFiles && splitTerminal) &&
    splitFiles.box.x >= splitTerminal.box.x + splitTerminal.box.width - 6,
  JSON.stringify({ terminal: splitTerminal?.box, files: splitFiles?.box }),
)

// Every titlebar control is the topmost element at its center (no drag region overlay).
const hitTest = await page.evaluate(() => {
  const buttons = [...document.querySelectorAll('[data-ui="titlebar"] button')]
  return buttons
    .filter(
      (button) =>
        button.getBoundingClientRect().width > 0 &&
        !button.disabled &&
        button.getAttribute('aria-disabled') !== 'true',
    )
    .map((button) => {
      const rect = button.getBoundingClientRect()
      const top = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2)
      return {
        label: button.getAttribute('aria-label') ?? button.textContent?.trim().slice(0, 24),
        hit: Boolean(top && (top === button || button.contains(top))),
        appRegion: getComputedStyle(button).getPropertyValue('-webkit-app-region'),
      }
    })
})
check(
  'titlebar controls are not covered by a drag region',
  hitTest.every((entry) => entry.hit),
  JSON.stringify(hitTest.filter((entry) => !entry.hit)),
)
await page.screenshot({ path: `${OUT}/native-workspace.png` })

await fs.mkdir(OUT, { recursive: true })
await fs.writeFile(`${OUT}/native-smoke.json`, JSON.stringify({ results, failures }, null, 2))
console.log(`\n${results.length - failures.length}/${results.length} native checks passed`)
await browser.close()
process.exit(failures.length ? 1 : 0)
