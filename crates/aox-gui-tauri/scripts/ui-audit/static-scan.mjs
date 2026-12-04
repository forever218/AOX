import fs from 'node:fs/promises'
import path from 'node:path'

const OUT = process.env.AUDIT_OUT ?? 'docs/ui-audit'
const scans = [
  {
    id: 'raw-colors',
    pattern: /#[0-9a-fA-F]{3,8}\b/,
    include: () => true,
    exclude: new Set(['src/styles/tokens.css', 'src/core/theme.ts']),
    note: 'theme.ts is the runtime mirror of the token palette (reset/export).',
  },
  {
    id: 'raw-rgb',
    pattern: /rgba?\(|hsla?\(/,
    include: () => true,
    exclude: new Set(['src/styles/tokens.css', 'src/core/theme.ts']),
    note: 'theme.ts is the runtime mirror of the token palette (reset/export).',
  },
  {
    id: 'literal-radii',
    // 0 (dock reset) and 9999px (dots/scrollbar) are on the allowed scale.
    pattern: /rounded-\[[0-9]+px\]|border-radius:\s*(?!0\b|9999px)[0-9]/,
    include: () => true,
    exclude: new Set(['src/styles/tokens.css']),
    note: '',
  },
  {
    id: 'arbitrary-px',
    pattern: /\[[0-9]+px\]/,
    include: (file) => file.endsWith('.tsx'),
    exclude: new Set(),
    note: 'Component-local sizes; review each one.',
  },
  {
    id: 'native-outline',
    pattern: /outline:\s*none|outline-none|focus:outline-none/,
    include: () => true,
    exclude: new Set(),
    note: 'Each hit must be covered by the shared :focus-visible rule.',
  },
  {
    id: 'empty-handlers',
    pattern: /onClick=\{\(\s*\)\s*=>\s*\{\s*\}\}|onClick=\{undefined\}/,
    include: () => true,
    exclude: new Set(),
    note: '',
  },
  {
    id: 'swallowed-errors',
    pattern: /catch\s*(\([^)]*\))?\s*\{\s*\}|\.catch\(\(\)\s*=>\s*\{\s*\}\)/,
    include: () => true,
    exclude: new Set(),
    note: '',
  },
  {
    id: 'inline-styles',
    pattern: /style=\{\{/,
    include: (file) => file.endsWith('.tsx'),
    exclude: new Set(),
    note: 'Allowed only for dynamic values the theme engine cannot express.',
  },
  {
    id: 'z-index',
    pattern: /z-\[?[0-9]{3,}|zIndex:\s*[0-9]{3,}/,
    include: () => true,
    exclude: new Set(),
    note: '',
  },
  {
    id: 'todo',
    pattern: /TODO|FIXME|not implemented|unimplemented/,
    include: () => true,
    exclude: new Set(),
    note: '',
  },
]

async function walk(dir) {
  const entries = await fs.readdir(dir, { withFileTypes: true })
  const files = []
  for (const entry of entries) {
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) files.push(...(await walk(full)))
    else if (/\.(ts|tsx|css)$/.test(entry.name)) files.push(full.replaceAll('\\', '/'))
  }
  return files
}

const files = await walk('src')
const report = {}
for (const scan of scans) {
  const hits = []
  for (const file of files) {
    if (!scan.include(file) || scan.exclude.has(file)) continue
    const content = await fs.readFile(file, 'utf8')
    content.split(/\r?\n/).forEach((line, index) => {
      if (scan.pattern.test(line)) hits.push(`${file}:${index + 1}: ${line.trim().slice(0, 160)}`)
    })
  }
  report[scan.id] = { note: scan.note, hits }
  console.log(`${scan.id}: ${hits.length}`)
}
await fs.mkdir(OUT, { recursive: true })
await fs.writeFile(`${OUT}/static-scan.json`, JSON.stringify(report, null, 2))
