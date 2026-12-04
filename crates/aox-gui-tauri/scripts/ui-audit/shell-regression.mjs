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

await page.goto(`${BASE}/?fixture=workspace&audit=1`)
await page.waitForTimeout(1800)

const titlebar = await page.evaluate(() => {
  const header = document.querySelector('[data-ui="titlebar"]')
  const labels = [...header.querySelectorAll('button')].map((button) => button.getAttribute('aria-label'))
  return {
    drag: header.getAttribute('data-tauri-drag-region'),
    labels,
    menu: labels.includes('Menu'),
  }
})
check(
  'titlebar is a deep drag region without the hamburger menu',
  titlebar.drag === 'deep' && !titlebar.menu,
  JSON.stringify(titlebar),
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
    text: box(textarea),
    buttons: [...root.querySelectorAll('button')].map(box),
    lineHeight: getComputedStyle(textarea).lineHeight,
  }
})
check(
  'single-line composer is 46px and the text is vertically centered',
  composer.root.height <= 47 &&
    Math.abs(composer.text.center - composer.root.center) <= 1 &&
    composer.buttons.every((button) => Math.abs(button.center - composer.root.center) <= 1) &&
    composer.lineHeight === '20px',
  JSON.stringify(composer),
)

async function sampleDialog(setter) {
  await page.evaluate((name) => {
    window.__AOX__.ui.getState()[name](true)
  }, setter)
  await page.waitForSelector('[data-ui="dialog"]')
  await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => resolve())))
  const first = await page.evaluate(() => {
    const dialog = document.querySelector('[data-ui="dialog"]')
    const rect = dialog.getBoundingClientRect()
    const style = getComputedStyle(dialog)
    return {
      dx: Math.round(rect.left + rect.width / 2 - window.innerWidth / 2),
      dy: Math.round(rect.top + rect.height / 2 - window.innerHeight / 2),
      translate: style.translate,
      animation: style.animationName,
      opacity: style.opacity,
    }
  })
  await page.waitForTimeout(400)
  const settled = await page.evaluate(() => {
    const dialog = document.querySelector('[data-ui="dialog"]')
    const rect = dialog.getBoundingClientRect()
    const style = getComputedStyle(dialog)
    return {
      dx: Math.round(rect.left + rect.width / 2 - window.innerWidth / 2),
      dy: Math.round(rect.top + rect.height / 2 - window.innerHeight / 2),
      translate: style.translate,
      opacity: style.opacity,
    }
  })
  await page.evaluate((name) => {
    window.__AOX__.ui.getState()[name](false)
  }, setter)
  await page.waitForTimeout(200)
  return { first, settled }
}

for (const [name, setter] of [
  ['settings', 'setSettingsOpen'],
  ['routines', 'setRoutinesOpen'],
  ['search', 'setSearchOpen'],
]) {
  const sample = await sampleDialog(setter)
  check(
    `${name} card entrance starts centered`,
    sample.first.animation === 'dialog-in' &&
      Math.abs(sample.first.dx) <= 1 &&
      Math.abs(sample.first.dy) <= 7 &&
      sample.settled.dx === 0 &&
      sample.settled.dy === 0 &&
      Number(sample.settled.opacity) === 1,
    JSON.stringify(sample),
  )
}

await fs.mkdir(OUT, { recursive: true })
await fs.writeFile(`${OUT}/shell-results.json`, JSON.stringify({ results, failures }, null, 2))
console.log(`\n${results.length - failures.length}/${results.length} shell checks passed`)
await browser.close()
process.exit(failures.length ? 1 : 0)
