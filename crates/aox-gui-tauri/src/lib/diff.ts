import type { DiffLine, DiffView } from '../backend/types'

export function parseUnifiedDiff(text: string, truncated = false): DiffView {
  const lines: DiffLine[] = []
  let oldLine = 0
  let newLine = 0
  for (const raw of text.split('\n')) {
    if (
      raw.startsWith('diff --git') ||
      raw.startsWith('index ') ||
      raw.startsWith('--- ') ||
      raw.startsWith('+++ ') ||
      raw.startsWith('new file mode') ||
      raw.startsWith('deleted file mode')
    ) {
      continue
    }
    const hunk = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(raw)
    if (hunk) {
      oldLine = Number(hunk[1])
      newLine = Number(hunk[2])
      continue
    }
    if (raw.startsWith('+')) {
      lines.push({ kind: 'add', text: raw.slice(1), new_line: newLine })
      newLine += 1
    } else if (raw.startsWith('-')) {
      lines.push({ kind: 'remove', text: raw.slice(1), old_line: oldLine })
      oldLine += 1
    } else if (raw.startsWith(' ')) {
      lines.push({
        kind: 'context',
        text: raw.slice(1),
        old_line: oldLine,
        new_line: newLine,
      })
      oldLine += 1
      newLine += 1
    }
  }
  return { path: '', lines, truncated }
}
