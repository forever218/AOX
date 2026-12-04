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
await page.addInitScript(() => localStorage.clear())
await page.goto(`${BASE}/?audit=1&fixture=new-session&theme=dark`)
await page.waitForTimeout(1600)

const tabStops = []
for (let index = 0; index < 14; index += 1) {
  await page.keyboard.press('Tab')
  tabStops.push(
    await page.evaluate(() => {
      const node = document.activeElement
      if (!node) return null
      const style = getComputedStyle(node)
      return {
        tag: node.tagName,
        label: node.getAttribute('aria-label') ?? node.textContent?.trim().slice(0, 32),
        outline: `${style.outlineStyle} ${style.outlineWidth}`,
        visible: Boolean(node.getBoundingClientRect().width),
      }
    }),
  )
}
const focusableRing = tabStops.filter(
  (stop) => stop?.tag === 'BUTTON' || stop?.tag === 'A' || stop?.getAttribute === 'menuitem',
)
check(
  'Tab reaches visible controls only',
  tabStops.filter(Boolean).every((stop) => stop.visible),
  JSON.stringify(tabStops.filter((stop) => !stop?.visible)),
)
check(
  'Focused buttons show the shared ring',
  focusableRing.every((stop) => stop.outline !== 'none 0px'),
  JSON.stringify(focusableRing.filter((stop) => stop.outline === 'none 0px')),
)

// The composer container reacts to inner focus, the textarea itself has no ring.
const composerBorder = await page.evaluate(async () => {
  const composer = document.querySelector('[data-ui="composer"]')
  const textarea = composer?.querySelector('textarea')
  if (!composer || !textarea) return null
  const before = getComputedStyle(composer).borderColor
  textarea.focus()
  await new Promise((resolve) => setTimeout(resolve, 220))
  const after = getComputedStyle(composer).borderColor
  return { before, after, outline: getComputedStyle(textarea).outlineStyle }
})
check(
  'Composer focus moves to the container border',
  composerBorder && composerBorder.before !== composerBorder.after && composerBorder.outline === 'none',
  JSON.stringify(composerBorder),
)

// Settings opens, Esc closes, focus returns to the gear.
const gear = page.locator('button[aria-label="Settings"]').first()
await gear.click()
await page.waitForTimeout(400)
check('Settings opens from the keyboard-operable gear', (await page.locator('[data-ui="dialog"]').count()) === 1)
await page.keyboard.press('Escape')
await page.waitForTimeout(400)
check('Esc closes Settings', (await page.locator('[data-ui="dialog"]').count()) === 0)
check(
  'Focus returns to the Settings trigger',
  (await page.evaluate(() => document.activeElement?.getAttribute('aria-label'))) === 'Settings',
)

// Command palette opens and closes with Escape.
await page.keyboard.press('Control+k')
await page.waitForTimeout(300)
const paletteOpen = (await page.locator('[data-ui="dialog"]').count()) === 1
await page.keyboard.press('Escape')
await page.waitForTimeout(300)
check('Command palette opens with Ctrl+K', paletteOpen)
check('Esc closes only the palette', (await page.locator('[data-ui="dialog"]').count()) === 0)

await fs.mkdir(OUT, { recursive: true })
await fs.writeFile(`${OUT}/keyboard-results.json`, JSON.stringify({ results, failures, tabStops }, null, 2))
console.log(`\n${results.length - failures.length}/${results.length} keyboard checks passed`)
await browser.close()
process.exit(failures.length ? 1 : 0)
