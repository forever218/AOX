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
await page.waitForTimeout(500)

// Packaged builds expose the audit handle only with ?audit=1.
if (!(await page.evaluate(() => Boolean(window.__AOX__)))) {
  await page.evaluate(() => {
    const url = new URL(window.location.href)
    url.searchParams.set('audit', '1')
    window.location.href = url.toString()
  })
  await page.waitForTimeout(2200)
}

const titlebar = await page.evaluate(() => {
  const header = document.querySelector('[data-ui="titlebar"]')
  const labels = [...header.querySelectorAll('button')].map((button) => button.getAttribute('aria-label'))
  return { drag: header.getAttribute('data-tauri-drag-region'), menu: labels.includes('Menu') }
})
check('native titlebar uses a deep drag region without the hamburger', titlebar.drag === 'deep' && !titlebar.menu, JSON.stringify(titlebar))

// Tauri's window plugin calls preventDefault on a drag-region mousedown; the
// invoke function itself is read-only, so defaultPrevented is the observable.
const drag = await page.evaluate(() => {
  const header = document.querySelector('[data-ui="titlebar"]')
  const rect = header.getBoundingClientRect()
  const point = { x: rect.left + rect.width * 0.55, y: rect.top + rect.height / 2 }
  const target = document.elementFromPoint(point.x, point.y)
  const blockedByControl = Boolean(target?.closest('button, a, input, select, textarea, [tabindex]'))
  const event = new MouseEvent('mousedown', {
    bubbles: true,
    composed: true,
    cancelable: true,
    button: 0,
    detail: 1,
    clientX: point.x,
    clientY: point.y,
  })
  target?.dispatchEvent(event)
  const button = header.querySelector('button[aria-label="Toggle sidebar"]')
  const buttonEvent = new MouseEvent('mousedown', {
    bubbles: true,
    composed: true,
    cancelable: true,
    button: 0,
    detail: 1,
  })
  button?.dispatchEvent(buttonEvent)
  return {
    target: target?.tagName,
    blockedByControl,
    dragPrevented: event.defaultPrevented,
    buttonPrevented: buttonEvent.defaultPrevented,
  }
})
check(
  'mousedown on the empty bar starts a native window drag',
  drag.dragPrevented && !drag.blockedByControl && !drag.buttonPrevented,
  JSON.stringify(drag),
)

const composer = await page.evaluate(() => {
  const box = (node) => {
    const rect = node.getBoundingClientRect()
    return { top: rect.top, bottom: rect.bottom, height: rect.height, center: (rect.top + rect.bottom) / 2 }
  }
  const root = document.querySelector('[data-ui="composer"]')
  const textarea = root.querySelector('textarea')
  return {
    root: box(root),
    minHeight: parseFloat(getComputedStyle(root).minHeight),
    text: box(textarea),
    buttons: [...root.querySelectorAll('button')].map(box),
  }
})
check(
  'native composer is compact and vertically centered',
  composer.root.height <= composer.minHeight + 2 &&
    Math.abs(composer.text.center - composer.root.center) <= 1 &&
    composer.buttons.every((button) => Math.abs(button.center - composer.root.center) <= 1),
  JSON.stringify(composer),
)

const dialog = await page.evaluate(async () => {
  const ui = window.__AOX__.ui.getState()
  ui.setSettingsOpen(true)
  await new Promise((resolve) => requestAnimationFrame(() => resolve()))
  const node = document.querySelector('[data-ui="dialog"]')
  const rect = node.getBoundingClientRect()
  const style = getComputedStyle(node)
  const first = {
    dx: Math.round(rect.left + rect.width / 2 - window.innerWidth / 2),
    dy: Math.round(rect.top + rect.height / 2 - window.innerHeight / 2),
    translate: style.translate,
    animation: style.animationName,
    opacity: style.opacity,
  }
  await new Promise((resolve) => setTimeout(resolve, 400))
  const settled = node.getBoundingClientRect()
  const settledStyle = getComputedStyle(node)
  ui.setSettingsOpen(false)
  return {
    first,
    settledDx: Math.round(settled.left + settled.width / 2 - window.innerWidth / 2),
    settledDy: Math.round(settled.top + settled.height / 2 - window.innerHeight / 2),
    settledTranslate: settledStyle.translate,
    settledOpacity: settledStyle.opacity,
  }
})
check(
  'native settings card enters from the window center',
  dialog.first.animation === 'dialog-in' &&
    Math.abs(dialog.first.dx) <= 1 &&
    Math.abs(dialog.first.dy) <= 7 &&
    dialog.settledDx === 0 &&
    dialog.settledDy === 0 &&
    Number(dialog.settledOpacity) === 1,
  JSON.stringify(dialog),
)

await fs.mkdir(OUT, { recursive: true })
await fs.writeFile(`${OUT}/native-shell.json`, JSON.stringify({ results, failures }, null, 2))
console.log(`\n${results.length - failures.length}/${results.length} native shell checks passed`)
await browser.close()
process.exit(failures.length ? 1 : 0)
