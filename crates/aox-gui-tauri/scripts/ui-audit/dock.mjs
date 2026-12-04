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

const read = () =>
  page.evaluate(() => {
    const api = window.__dock
    const describe = (group) => {
      const box = group.api.boundingBox
      return {
        id: group.id,
        panels: group.panels.map((panel) => panel.id),
        floating: group.api.location.type === 'floating',
        maximized: group.api.isMaximized(),
        locked: group.api.locked,
        hidden: group.header.hidden,
        box: box ? { x: box.left, y: box.top, width: box.width, height: box.height } : null,
      }
    }
    return {
      groups: api.groups.map(describe),
      panels: api.panels.map((panel) => ({
        id: panel.id,
        group: panel.group.id,
        floating: panel.group.api.location.type === 'floating',
      })),
      json: api.toJSON(),
    }
  })

async function load() {
  await page.goto(`${BASE}/?audit=1&theme=dark`)
  await page.waitForTimeout(2200)
}

await load()
const dockOffset = await page.evaluate(() => {
  const rect = document.querySelector('[data-ui="dock"]').getBoundingClientRect()
  return { x: rect.x, y: rect.y }
})
const initial = await read()
check('five groups: chat and four panes', initial.groups.length === 5, JSON.stringify(initial.groups.map((g) => g.id)))
check(
  'chat group is locked and has no header',
  initial.groups.some((g) => g.panels.includes('chat') && g.locked && g.hidden),
)
const chat = initial.groups.find((g) => g.panels.includes('chat'))
const terminal = initial.groups.find((g) => g.panels.includes('terminal'))
const browserGroup = initial.groups.find((g) => g.panels.includes('browser'))
check('terminal sits right of chat', terminal.box.x > chat.box.x + chat.box.width - 2)
check('terminal column is wider than browser column', terminal.box.width > browserGroup.box.width + 100)
check('browser above files', initial.groups.find((g) => g.panels.includes('files')).box.y > browserGroup.box.y + 10)

// Sash drag: the first wide vertical sash between chat and the terminal column.
const sashes = await page.locator('[data-ui="sash"]').evaluateAll((nodes) =>
  nodes.map((node) => {
    const rect = node.getBoundingClientRect()
    return { x: rect.x, y: rect.y, width: rect.width, height: rect.height }
  }),
)
const vertical = sashes.filter((sash) => sash.height > 300 && sash.width < 12).sort((a, b) => a.x - b.x)[0]
if (vertical) {
  const before = await read()
  await page.mouse.move(vertical.x + vertical.width / 2, vertical.y + vertical.height / 2)
  await page.mouse.down()
  await page.mouse.move(vertical.x + vertical.width / 2 + 48, vertical.y + vertical.height / 2, { steps: 10 })
  await page.mouse.up()
  await page.waitForTimeout(250)
  const after = await read()
  const beforeChat = before.groups.find((g) => g.panels.includes('chat')).box.width
  const afterChat = after.groups.find((g) => g.panels.includes('chat')).box.width
  check('sash drag resizes both neighbors', Math.abs(afterChat - beforeChat) > 20, `${beforeChat} -> ${afterChat}`)
} else {
  check('sash drag resizes both neighbors', false, 'no vertical sash found')
}

// Titlebar toggle closes and re-opens Files at the same box.
await page.getByRole('button', { name: 'Files', exact: true }).click()
await page.waitForTimeout(400)
const closed = await read()
check('titlebar toggle closes the pane', !closed.panels.some((panel) => panel.id === 'files'))
await page.getByRole('button', { name: 'Files', exact: true }).click()
await page.waitForTimeout(500)
const reopened = await read()
const filesGroup = reopened.groups.find((group) => group.panels.includes('files'))
check('titlebar toggle re-opens the pane', Boolean(filesGroup))
check(
  're-opened pane returns to the bottom-right slot',
  filesGroup && filesGroup.box.x > terminal.box.x + 10 && filesGroup.box.y > 400,
  JSON.stringify(filesGroup?.box),
)

// Float from the pane menu, then dock back.
const filesHeader = page.locator('.dv-groupview').filter({ has: page.locator('.dv-tab', { hasText: 'Files' }) })
await filesHeader.locator('button[aria-label="More"]').first().click()
await page.getByRole('menuitem', { name: 'Float pane' }).click()
await page.waitForTimeout(500)
const floating = await read()
check('float creates a floating group', floating.groups.some((group) => group.floating))
const floatBox = floating.groups.find((group) => group.floating)?.box
check('floating group stays inside the window', Boolean(floatBox) && floatBox.x >= 0 && floatBox.y >= 0)
await page.getByRole('button', { name: 'Dock back' }).first().click()
await page.waitForTimeout(500)
const docked = await read()
check('dock back removes the floating group', docked.groups.every((group) => !group.floating))

// Maximize and restore from the pane header.
const terminalView = page.locator('.dv-groupview').filter({ has: page.locator('.dv-tab', { hasText: 'Terminal' }) })
await terminalView.locator('button[aria-label="Expand"]').click()
await page.waitForTimeout(400)
const maximized = await read()
check('expand maximizes the pane group', maximized.groups.some((group) => group.maximized))
await terminalView.locator('button[aria-label="Collapse"]').click()
await page.waitForTimeout(400)
const restored = await read()
check('collapse restores the layout', restored.groups.every((group) => !group.maximized))

// Drag Files to the right half of Terminal: overlay then split.
const filesTab = page.locator('.dv-tab').filter({ hasText: 'Files' }).first()
const terminalBox = (await read()).groups.find((group) => group.panels.includes('terminal')).box
const tabBox = await filesTab.boundingBox()
let overlayBox = null
if (tabBox && terminalBox) {
  await page.mouse.move(tabBox.x + tabBox.width / 2, tabBox.y + tabBox.height / 2)
  await page.mouse.down()
  await page.mouse.move(tabBox.x + tabBox.width / 2 + 30, tabBox.y + tabBox.height / 2, { steps: 5 })
  await page.mouse.move(
    dockOffset.x + terminalBox.x + terminalBox.width * 0.85,
    dockOffset.y + terminalBox.y + terminalBox.height / 2,
    { steps: 14 },
  )
  await page.waitForTimeout(250)
  overlayBox = await page.evaluate(() => {
    const node = document.querySelector(
      '[data-dock-overlay], .dv-drop-target-anchor, .dv-drop-target-selection',
    )
    if (!node) return null
    const rect = node.getBoundingClientRect()
    return { x: rect.x, y: rect.y, width: rect.width, height: rect.height }
  })
  await page.mouse.up()
  await page.waitForTimeout(450)
}
check(
  'drag shows a drop overlay over the target half',
  Boolean(overlayBox) &&
    terminalBox &&
    Math.abs(overlayBox.width - terminalBox.width / 2) < 12 &&
    overlayBox.x > dockOffset.x + terminalBox.x + terminalBox.width * 0.3,
  JSON.stringify(overlayBox),
)
const split = await read()
const splitFiles = split.groups.find((group) => group.panels.includes('files'))
const splitTerminal = split.groups.find((group) => group.panels.includes('terminal'))
check(
  'drop splits the terminal group',
  Boolean(splitFiles && splitTerminal) &&
    splitFiles.box.x >= splitTerminal.box.x + splitTerminal.box.width - 6 &&
    splitFiles.box.y === splitTerminal.box.y,
  JSON.stringify({ terminal: splitTerminal?.box, files: splitFiles?.box }),
)

// Chat center never accepts a tab.
const beforeChatDrop = await read()
const filesTab2 = page.locator('.dv-tab').filter({ hasText: 'Files' }).first()
const chatBox = beforeChatDrop.groups.find((group) => group.panels.includes('chat')).box
const tab2 = await filesTab2.boundingBox()
if (tab2 && chatBox) {
  await page.mouse.move(tab2.x + tab2.width / 2, tab2.y + tab2.height / 2)
  await page.mouse.down()
  await page.mouse.move(tab2.x + tab2.width / 2 + 30, tab2.y + tab2.height / 2, { steps: 5 })
  await page.mouse.move(
    dockOffset.x + chatBox.x + chatBox.width / 2,
    dockOffset.y + chatBox.y + chatBox.height / 2,
    { steps: 14 },
  )
  await page.waitForTimeout(200)
  await page.mouse.up()
  await page.waitForTimeout(350)
}
const chatAfter = await read()
check(
  'chat never accepts a tab drop',
  chatAfter.groups.find((group) => group.panels.includes('chat')).panels.length === 1,
)

// Esc during a drag cancels.
const beforeEsc = await read()
const escTab = page.locator('.dv-tab').filter({ hasText: 'Browser' }).first()
const escBox = await escTab.boundingBox()
if (escBox && terminalBox) {
  await page.mouse.move(escBox.x + escBox.width / 2, escBox.y + escBox.height / 2)
  await page.mouse.down()
  await page.mouse.move(escBox.x + escBox.width / 2 + 25, escBox.y + escBox.height / 2, { steps: 4 })
  await page.mouse.move(dockOffset.x + terminalBox.x + 40, dockOffset.y + terminalBox.y + 40, { steps: 10 })
  await page.keyboard.press('Escape')
  await page.mouse.up()
  await page.waitForTimeout(400)
}
const afterEsc = await read()
const arrangement = (state) =>
  JSON.stringify(
    state.groups
      .map((group) => ({ panels: group.panels.slice().sort(), box: group.box }))
      .sort((a, b) => a.box.x - b.box.x || a.box.y - b.box.y),
  )
check(
  'Esc cancels a drag without a layout change',
  arrangement(beforeEsc) === arrangement(afterEsc),
  arrangement(afterEsc),
)

// Persistence: wait for the debounce, reload, compare the dock tree.
await page.waitForTimeout(700)
const saved = await read()
await page.reload()
await page.waitForTimeout(2200)
const reloaded = await read()
check(
  'reload restores the same layout',
  arrangement(saved) === arrangement(reloaded) &&
    saved.groups.filter((group) => group.maximized).length ===
      reloaded.groups.filter((group) => group.maximized).length,
  arrangement(reloaded),
)

// Corrupted storage falls back to the default workspace.
await page.evaluate(() => {
  const key = Object.keys(localStorage).find((entry) => {
    const value = localStorage.getItem(entry) ?? ''
    return value.includes('"layout"') && value.includes('"lastGroup"')
  })
  if (key) localStorage.setItem(key, '{broken')
})
await page.reload()
await page.waitForTimeout(2200)
const fallback = await read()
check('corrupted layout falls back to chat + panes', fallback.groups.length >= 2 && fallback.panels.some((panel) => panel.id === 'chat'))

// Reset layout from the pane menu.
const resetHeader = page.locator('.dv-groupview').filter({ has: page.locator('.dv-tab', { hasText: 'Terminal' }) })
await resetHeader.locator('button[aria-label="More"]').first().click()
await page.getByRole('menuitem', { name: 'Reset layout' }).click()
await page.waitForTimeout(600)
const reset = await read()
check(
  'reset layout restores the reference arrangement',
  reset.groups.length === 5 &&
    reset.groups.find((group) => group.panels.includes('terminal')).box.x >
      reset.groups.find((group) => group.panels.includes('chat')).box.x,
)

// Keyboard alternative for docking and maximizing.
await page.locator('.dv-tab').filter({ hasText: 'Terminal' }).first().click()
await page.keyboard.press('Alt+Shift+ArrowLeft')
await page.waitForTimeout(500)
const movedByKey = await read()
const chatAfterKey = movedByKey.groups.find((group) => group.panels.includes('chat')).box
const terminalAfterKey = movedByKey.groups.find((group) => group.panels.includes('terminal')).box
check(
  'Alt+Shift+Left docks the active pane left of chat',
  terminalAfterKey.x < chatAfterKey.x,
  JSON.stringify({ chat: chatAfterKey, terminal: terminalAfterKey }),
)
await page.keyboard.press('Control+Shift+M')
await page.waitForTimeout(400)
const keyMax = await read()
check('Ctrl+Shift+M maximizes the focused group', keyMax.groups.some((group) => group.maximized))
await page.keyboard.press('Control+Shift+M')
await page.waitForTimeout(400)
const keyRestore = await read()
check('Ctrl+Shift+M restores the focused group', keyRestore.groups.every((group) => !group.maximized))

await fs.mkdir(OUT, { recursive: true })
await fs.writeFile(`${OUT}/dock-results.json`, JSON.stringify({ results, failures }, null, 2))
console.log(`\n${results.length - failures.length}/${results.length} dock checks passed`)
await browser.close()
process.exit(failures.length ? 1 : 0)
