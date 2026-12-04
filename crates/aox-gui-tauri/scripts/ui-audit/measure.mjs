import fs from 'node:fs/promises'
import { chromium } from 'playwright'

const BASE = process.env.AUDIT_BASE ?? 'http://localhost:1420'
const SPEC = process.env.AUDIT_SPEC ?? 'docs/ui-audit/spec-measurements.json'
const OUT = process.env.AUDIT_OUT ?? 'docs/ui-audit'
const WIDTH = Number(process.env.AUDIT_WIDTH ?? 1706)
const HEIGHT = Number(process.env.AUDIT_HEIGHT ?? 959)

const spec = JSON.parse(await fs.readFile(SPEC, 'utf8'))
const browser = await chromium.launch({ channel: 'chrome' })
const context = await browser.newContext({
  viewport: { width: WIDTH, height: HEIGHT },
  deviceScaleFactor: 1,
  colorScheme: 'dark',
})
const page = await context.newPage()
const deviations = []
const report = []

for (const entry of spec) {
  await page.goto(`${BASE}/?audit=1&fixture=${entry.scene}&theme=dark`)
  await page.waitForTimeout(1500)
  for (const check of entry.checks) {
    const values = await page.evaluate(({ selector, props }) => {
      const node = document.querySelector(selector)
      if (!node) return null
      const style = getComputedStyle(node)
      const result = {}
      for (const prop of props) result[prop] = style[prop]
      return result
    }, { selector: check.selector, props: Object.keys(check.props) })
    if (!values) {
      deviations.push({
        scene: entry.scene,
        selector: check.selector,
        property: '*',
        expected: check.props,
        actual: 'missing',
      })
      continue
    }
    for (const [prop, expected] of Object.entries(check.props)) {
      const actual = Number.parseFloat(values[prop])
      const delta = Math.round((actual - expected) * 100) / 100
      report.push({ scene: entry.scene, selector: check.selector, property: prop, expected, actual })
      if (Number.isNaN(actual) || Math.abs(actual - expected) > 2) {
        deviations.push({
          scene: entry.scene,
          selector: check.selector,
          property: prop,
          expected,
          actual,
        })
      }
    }
  }
}

await fs.writeFile(`${OUT}/measure.json`, JSON.stringify({ report, deviations }, null, 2))
console.log(`measured ${report.length} properties; ${deviations.length} deviations`)
for (const deviation of deviations) {
  console.log(
    `${deviation.scene} ${deviation.selector} ${deviation.property}: expected ${deviation.expected}, got ${deviation.actual}`,
  )
}
await browser.close()
