import fs from 'node:fs/promises'
import { chromium } from 'playwright'

const BASE = process.env.AUDIT_BASE ?? 'http://localhost:1420'
const OUT = process.env.AUDIT_OUT ?? 'docs/ui-audit'
const SCENES = (process.env.AUDIT_SCENES ?? 'new-session,workspace,settings-appearance').split(',')
const LIMIT = Number(process.env.AUDIT_LIMIT ?? 0)
const SEL =
  'button,[role=button],[role=menuitem],[role=tab],[role=switch],[role=checkbox],[role=option],a[href],input,select,textarea,[tabindex]:not([tabindex="-1"])'

await fs.mkdir(OUT, { recursive: true })
const browser = await chromium.launch({ channel: 'chrome' })
const context = await browser.newContext({
  viewport: { width: 1706, height: 959 },
  deviceScaleFactor: 1,
  colorScheme: 'dark',
})
const page = await context.newPage()
// Each crawl step must start from the same preferences, not from whatever the
// previous control persisted (sidebar toggles, dock layout, theme).
await page.addInitScript(() => localStorage.clear())
page.setDefaultTimeout(10_000)
const results = []

async function load(scene) {
  await page.goto(`${BASE}/?audit=1&fixture=${scene}&theme=dark`)
  await page.waitForTimeout(1300)
  // Fixture workspaces open the context popover; close it so controls under it
  // are not classified as occluded for the wrong reason.
  await page.evaluate(() => {
    const store = window.__AOX__?.ui
    if (store) store.getState().setContextOpen(false)
  })
  await page.waitForTimeout(120)
}

for (const scene of SCENES) {
  await load(scene)
  const count = await page.locator(SEL).count()
  const max = LIMIT > 0 ? Math.min(count, LIMIT) : count
  console.log(`crawl ${scene}: ${max}/${count} controls`)
  for (let index = 0; index < max; index += 1) {
    if (index > 0) await load(scene)
    const el = page.locator(SEL).nth(index)
    if ((await el.count()) === 0) continue
    await el.scrollIntoViewIfNeeded().catch(() => {})
    const info = await el.evaluate((node) => {
      const rect = node.getBoundingClientRect()
      const text = (node.getAttribute('aria-label') || node.textContent || '').trim()
      return {
        name: text.slice(0, 60),
        role: node.getAttribute('role') || node.tagName,
        nativePicker: node.tagName === 'INPUT' && node.type === 'color',
        x: rect.x + rect.width / 2,
        y: rect.y + rect.height / 2,
        w: rect.width,
        h: rect.height,
        disabled:
          node.disabled === true ||
          node.getAttribute('aria-disabled') === 'true' ||
          node.closest('[data-audit-skip]') !== null,
        skip: node.closest('[data-audit-skip]') !== null,
        visible: Boolean(rect.width && rect.height),
      }
    })
    if (!info.visible || info.skip || info.nativePicker) {
      const reason = info.skip ? 'audit-skip' : info.nativePicker ? 'native-picker' : 'not visible'
      console.log(`  skip: ${info.role} "${info.name}" (${reason})`)
      results.push({ scene, index, ...info, class: 'skipped', skipReason: reason })
      continue
    }
    if (info.disabled) {
      results.push({ scene, index, ...info, class: 'disabled' })
      continue
    }
    const behindOverlay = await el.evaluate((node) => {
      const dialog = document.querySelector('[role="dialog"][data-state="open"]')
      return Boolean(dialog && !dialog.contains(node))
    })
    if (behindOverlay) {
      results.push({ scene, index, ...info, class: 'behind-overlay' })
      continue
    }
    const topmost = await page.evaluate(
      ({ selector, at, x, y }) => {
        const node = document.querySelectorAll(selector)[at]
        const top = document.elementFromPoint(x, y)
        return Boolean(node && top && (node === top || node.contains(top) || top.contains(node)))
      },
      { selector: SEL, at: index, x: info.x, y: info.y },
    )
    if (!topmost) {
      results.push({ scene, index, ...info, class: 'occluded' })
      continue
    }
    const before = await page.evaluate(() => window.__audit.snapshot())
    const errorsBefore = await page.evaluate(() => window.__audit.log.errors.length)
    let clickError = ''
    try {
      await el.click({ timeout: 900 })
    } catch (error) {
      clickError = String(error)
    }
    await page.waitForTimeout(220)
    const after = await page.evaluate(() => window.__audit.snapshot())
    const errorsAfter = await page.evaluate(() => window.__audit.log.errors.length)
    const changed = JSON.stringify(before) !== JSON.stringify(after)
    const classification =
      errorsAfter > errorsBefore || clickError ? 'threw' : changed ? 'ok' : 'no-effect'
    results.push({
      scene,
      index,
      ...info,
      class: classification,
      clickError: clickError ? clickError.split('\n')[0] : undefined,
    })
    if (classification === 'no-effect' || classification === 'threw') {
      console.log(`  ${classification}: ${info.role} "${info.name}"`)
    }
  }
  await fs.writeFile(`${OUT}/inventory.json`, JSON.stringify(results, null, 2))
  await fs.writeFile(`${OUT}/inventory-${scene}.json`, JSON.stringify(results, null, 2))
}

const summary = {}
for (const result of results) summary[result.class] = (summary[result.class] ?? 0) + 1
console.log(JSON.stringify(summary, null, 2))
await fs.writeFile(`${OUT}/inventory-summary.json`, JSON.stringify(summary, null, 2))
await browser.close()
