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

await page.goto(`${BASE}/?fixture=new-session`)
await page.waitForTimeout(1500)
const idle = await page.evaluate(() => {
  const buttons = [...document.querySelectorAll('[data-ui="status-bar"] button')]
  const model = buttons.find((button) => button.textContent?.includes('flash'))
  const permission = buttons.find((button) => button.textContent?.includes('Auto'))
  return {
    modelDisabled: model?.disabled ?? null,
    permissionDisabled: permission?.disabled ?? null,
    hints: [...document.querySelectorAll('[data-ui="status-bar"] span[title]')].map((node) =>
      node.getAttribute('title'),
    ),
  }
})
check(
  'new session shows disabled model/permission controls with hints',
  idle.modelDisabled === true &&
    idle.permissionDisabled === true &&
    idle.hints.some((hint) => hint?.includes('choose a model')) &&
    idle.hints.some((hint) => hint?.includes('change the permission mode')),
  JSON.stringify(idle),
)
await page.locator('[data-ui="status-bar"] button').filter({ hasText: 'Auto' }).first().click({ force: true }).catch(() => {})
await page.waitForTimeout(250)
check('disabled permission chip does not open a menu', (await page.locator('[role="menu"]').count()) === 0)

await page.goto(`${BASE}/?fixture=workspace`)
await page.waitForTimeout(1800)
await page.evaluate(() => window.__AOX__?.ui.getState().setContextOpen(false))
const permission = page.locator('[data-ui="status-bar"] button').filter({ hasText: 'Auto' }).first()
await permission.click()
await page.waitForTimeout(250)
const opened = (await page.locator('[role="menu"]').count()) === 1
await page.locator('[role="menuitem"]').filter({ hasText: 'Plan' }).first().click()
await page.waitForTimeout(500)
const applied = await page.evaluate(() => {
  const state = window.__AOX__?.sessions.getState()
  const row = state?.settings?.settings.find((entry) => entry.key === 'permissions.mode')
  return {
    chip: document.querySelector('[data-ui="status-bar"]')?.innerText.split('\n').slice(-1)[0],
    settings: row?.value,
    diagnostics: state?.snapshots[state.activeSessionId]?.diagnostics.permission_mode,
  }
})
check(
  'permission mode applies live and is shown immediately',
  opened && applied.chip === 'Plan' && applied.settings?.value === 'plan' && applied.diagnostics === 'plan',
  JSON.stringify(applied),
)

await fs.mkdir(OUT, { recursive: true })
await fs.writeFile(`${OUT}/statusbar-results.json`, JSON.stringify({ results, failures }, null, 2))
console.log(`\n${results.length - failures.length}/${results.length} status bar checks passed`)
await browser.close()
process.exit(failures.length ? 1 : 0)
