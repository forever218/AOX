export interface MarkdownHeading {
  level: number
  text: string
  id: string
  line: number
}

export interface MarkdownOutline {
  headings: MarkdownHeading[]
  idsByLine: Record<number, string>
}

export const EMPTY_OUTLINE: MarkdownOutline = { headings: [], idsByLine: {} }

const ATX_HEADING = /^ {0,3}(#{1,6})[ \t]+(.*?)(?:[ \t]+#+[ \t]*)?$/
const SETEXT_UNDERLINE = /^ {0,3}(=+|-+)[ \t]*$/
const FENCE_LINE = /^ {0,3}(`{3,}|~{3,})(.*)$/
const INLINE_CODE = /(`+)([\s\S]*?)\1/g
const ESCAPED = /\\([\\`*_{}\[\]()#+\-.!>~|])/g
const ENTITY = /&(?:#(\d+)|#x([0-9a-f]+)|([a-z][a-z0-9]+));/gi

const NAMED_ENTITIES: Record<string, string> = {
  amp: '&',
  lt: '<',
  gt: '>',
  quot: '"',
  apos: "'",
  nbsp: ' ',
  copy: '©',
  reg: '®',
  trade: '™',
  mdash: '—',
  ndash: '–',
  hellip: '…',
  times: '×',
  divide: '÷',
  laquo: '«',
  raquo: '»',
  ldquo: '“',
  rdquo: '”',
  lsquo: '‘',
  rsquo: '’',
}

function decodeEntity(match: string, decimal: string, hex: string, name: string): string {
  if (decimal || hex) {
    const value = decimal ? Number(decimal) : Number.parseInt(hex, 16)
    if (value > 0 && value <= 0x10ffff) {
      try {
        return String.fromCodePoint(value)
      } catch {
        return match
      }
    }
    return match
  }
  return NAMED_ENTITIES[name.toLowerCase()] ?? match
}

function decodeEntities(text: string): string {
  return text.includes('&') ? text.replace(ENTITY, decodeEntity) : text
}

function canStartSetextText(line: string): boolean {
  if (!line.trim()) return false
  if (/^ {0,3}\t/.test(line) || /^ {4,}/.test(line)) return false
  if (/^ {0,3}(?:=+|-+)[ \t]*$/.test(line)) return false
  const text = line.replace(/^ {0,3}/, '')
  if (/^#{1,6}(?:[ \t]|$)/.test(text)) return false
  if (/^(?:[-*+]|\d{1,9}[.)])(?:[ \t]|$)/.test(text)) return false
  if (/^(?:>|`{3,}|~{3,}|<|\|)/.test(text)) return false
  if (/^(?:[-*_][ \t]*){3,}$/.test(text)) return false
  return true
}

function stripInlineMarkdown(text: string): string {
  const spans: string[] = []
  let output = text.replace(INLINE_CODE, (_match, _ticks: string, content: string) => {
    spans.push(content)
    return `\u0000${spans.length - 1}\u0000`
  })
  output = output
    .replace(ESCAPED, '$1')
    .replace(/<((?:https?|mailto):[^>\s]+)>/g, '$1')
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/!\[([^\]]*)\]\[[^\]]*\]/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/\[([^\]]+)\]\[[^\]]*\]/g, '$1')
    .replace(/<[^>]*>/g, '')
    .replace(/\*\*([^*]+)\*\*/g, '$1')
    .replace(/(?<![\p{L}\p{N}])__([^_]+)__(?![\p{L}\p{N}])/gu, '$1')
    .replace(/\*([^*]+)\*/g, '$1')
    .replace(/(?<![\p{L}\p{N}])_([^_]+)_(?![\p{L}\p{N}])/gu, '$1')
    .replace(/~~([^~]+)~~/g, '$1')
  output = decodeEntities(output)
  output = output.replace(/\u0000(\d+)\u0000/g, (_match, index: string) => spans[Number(index)] ?? '')
  return output.replace(/[ \t]+/g, ' ').trim()
}

function slugify(text: string): string {
  const slug = text
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s_-]/gu, '')
    .trim()
    .replace(/\s+/g, '-')
    .replace(/-+/g, '-')
    .replace(/^-+|-+$/g, '')
  return slug || 'section'
}

interface Fence {
  marker: string
  length: number
}

function openFence(line: string): Fence | null {
  const match = FENCE_LINE.exec(line)
  if (!match) return null
  const marker = match[1]
  if (marker[0] === '`' && match[2].includes('`')) return null
  return { marker: marker[0], length: marker.length }
}

function closesFence(line: string, fence: Fence): boolean {
  const match = FENCE_LINE.exec(line)
  if (!match) return false
  return (
    match[1][0] === fence.marker &&
    match[1].length >= fence.length &&
    match[2].trim() === ''
  )
}

export function parseMarkdownOutline(text: string): MarkdownOutline {
  const lines = text.split('\n')
  const headings: MarkdownHeading[] = []
  const idsByLine: Record<number, string> = {}
  const usedIds = new Set<string>()
  let fence: Fence | null = null

  const addHeading = (lineIndex: number, level: number, raw: string) => {
    const label = stripInlineMarkdown(raw) || raw
    const base = `preview-heading-${slugify(label)}`
    let id = base
    let suffix = 1
    while (usedIds.has(id)) {
      id = `${base}-${suffix}`
      suffix += 1
    }
    usedIds.add(id)
    headings.push({ level, text: label, id, line: lineIndex + 1 })
    idsByLine[lineIndex + 1] = id
  }

  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index]
    if (fence) {
      if (closesFence(line, fence)) fence = null
      continue
    }
    const opening = openFence(line)
    if (opening) {
      fence = opening
      continue
    }

    const atx = ATX_HEADING.exec(line)
    if (atx) {
      const raw = atx[2].trim()
      if (raw) addHeading(index, atx[1].length, raw)
      continue
    }

    const setext = SETEXT_UNDERLINE.exec(lines[index + 1] ?? '')
    if (setext && canStartSetextText(line)) {
      let start = index
      while (start > 0 && canStartSetextText(lines[start - 1])) start -= 1
      const raw = lines
        .slice(start, index + 1)
        .map((entry) => entry.trim())
        .join(' ')
      addHeading(start, setext[1][0] === '=' ? 1 : 2, raw)
      index += 1
    }
  }

  return { headings, idsByLine }
}
