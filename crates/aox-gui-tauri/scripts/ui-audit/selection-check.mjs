import { chromium } from 'playwright'

const BASE = process.env.AUDIT_BASE ?? 'http://localhost:1420'
const results = []
function check(name, condition, detail) {
  results.push({ name, ok: Boolean(condition) })
  console.log(`${condition ? 'ok' : 'FAIL'} ${name}${detail ? ` — ${detail}` : ''}`)
}

const browser = await chromium.launch({ channel: 'chrome' })
const context = await browser.newContext({
  viewport: { width: 1706, height: 959 },
  colorScheme: 'dark',
})
const page = await context.newPage()
page.setDefaultTimeout(15_000)

await page.goto(`${BASE}/?fixture=new-session&theme=dark`)
await page.waitForSelector('[data-ui="status-bar"]')
await page.waitForTimeout(1200)
const bar = page.locator('[data-ui="status-bar"]')
const initial = await bar.innerText()
check('pre-session model is visible', initial.includes('DeepSeek V4.1 Flash 1017'), initial)
check('pre-session effort is visible', initial.includes('Max'), initial)
check('pre-session mode is visible', initial.includes('Auto'), initial)

await bar.locator('.statusbar-model').click()
await page.waitForSelector('[data-ui="popover"]')
await page.getByRole('button', { name: /Claude Sonnet 5\.5/ }).click()
await page.waitForTimeout(500)
const afterModel = await bar.innerText()
check('model can be chosen before a session', afterModel.includes('Claude Sonnet 5.5'), afterModel)

await bar.getByRole('button', { name: /Medium/ }).click()
await page.waitForSelector('[data-ui="menu"]')
await page.getByRole('menuitem', { name: /High/ }).click()
await page.waitForTimeout(400)
const afterEffort = await bar.innerText()
check('effort can be chosen before a session', afterEffort.includes('High'), afterEffort)

await bar.getByRole('button', { name: /Auto/ }).click()
await page.waitForSelector('[data-ui="menu"]')
await page.getByRole('menuitem', { name: /Bypass/ }).click()
await page.waitForSelector('[data-ui="dialog"]')
const dialog = await page.locator('[data-ui="dialog"]').innerText()
check('bypass asks for confirmation', dialog.includes('Enable bypass permissions?'), dialog)
await page.getByRole('button', { name: 'Enable bypass' }).click()
await page.waitForTimeout(500)
const afterBypass = await bar.innerText()
check('bypass can be selected before a session', afterBypass.includes('Bypass'), afterBypass)

await page.goto(`${BASE}/?fixture=empty&theme=dark`)
await page.waitForSelector('[data-ui="status-bar"]')
await page.waitForTimeout(1200)
const sessionBar = page.locator('[data-ui="status-bar"]')
await sessionBar.getByRole('button', { name: /Auto/ }).click()
await page.waitForSelector('[data-ui="menu"]')
await page.getByRole('menuitem', { name: /Accept edits/ }).click()
await page.waitForTimeout(500)
const afterEdit = await sessionBar.innerText()
check('mode can be switched inside a session', afterEdit.includes('Accept edits'), afterEdit)

await page.goto(`${BASE}/?fixture=transcript&theme=dark`)
await page.waitForSelector('[data-ui="status-bar"]')
await page.waitForTimeout(1500)
const runningBar = page.locator('[data-ui="status-bar"]')
const runningModelDisabled = await runningBar.locator('.statusbar-model').isDisabled()
check('model menu is disabled while running', runningModelDisabled)

await browser.close()
const failed = results.filter((entry) => !entry.ok)
console.log(`${results.length - failed.length}/${results.length} checks passed`)
process.exit(failed.length === 0 ? 0 : 1)
