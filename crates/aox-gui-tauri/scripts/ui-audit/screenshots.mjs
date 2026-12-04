import fs from 'node:fs/promises'
import { chromium } from 'playwright'

const BASE = process.env.AUDIT_BASE ?? 'http://localhost:1420'
const OUT = process.argv[2] ?? 'docs/ui-audit/after'
const sizes = (process.env.AUDIT_SIZES ?? '1706x959')
  .split(',')
  .map((entry) => entry.trim().split('x').map(Number))
const themes = (process.env.AUDIT_THEMES ?? 'dark').split(',').map((entry) => entry.trim())
const only = process.env.AUDIT_SCENES
  ? new Set(process.env.AUDIT_SCENES.split(',').map((entry) => entry.trim()))
  : null

const scenes = [
  ['new-session', 'new-session'],
  ['idle', 'idle'],
  ['transcript', 'transcript'],
  ['approval', 'approval'],
  ['question', 'question'],
  ['error', 'error'],
  ['empty', 'empty'],
  ['long', 'long'],
  ['workspace', 'workspace'],
  ['pane-error', 'pane-error'],
  ['settings-appearance', 'settings-appearance'],
  ['settings-general', 'settings-general'],
  ['settings-agent', 'settings-agent'],
  ['settings-permissions', 'settings-permissions'],
  ['settings-system', 'settings-system'],
  ['settings-connectors', 'settings-connectors'],
  ['settings-developer', 'settings-developer'],
  ['settings-plugins', 'settings-plugins'],
].filter(([name]) => !only || only.has(name))

await fs.mkdir(OUT, { recursive: true })
const browser = await chromium.launch({ channel: 'chrome' })
for (const [width, height] of sizes) {
  for (const theme of themes) {
    const context = await browser.newContext({
      viewport: { width, height },
      deviceScaleFactor: 1,
      colorScheme: theme,
    })
    const page = await context.newPage()
    for (const [name, fixture] of scenes) {
      await page.goto(`${BASE}/?audit=1&fixture=${fixture}&theme=${theme}`)
      await page.waitForTimeout(1700)
      await page.screenshot({
        path: `${OUT}/${theme}-${width}x${height}-${name}.png`,
      })
      console.log(`shot ${theme} ${width}x${height} ${name}`)
    }
    await context.close()
  }
}
await browser.close()
