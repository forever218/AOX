/** Strips the Windows verbatim prefix so the UI shows the path the user typed. */
export function normalizeProjectPath(path: string): string {
  let value = path.trim()
  if (value.toLowerCase().startsWith('\\\\?\\unc\\')) {
    value = `\\\\${value.slice(8)}`
  } else if (value.startsWith('\\\\?\\')) {
    value = value.slice(4)
  }
  if (value.length > 3) value = value.replace(/[\\/]+$/, '')
  return value
}

/** Windows paths are case-insensitive; separators are interchangeable. */
export function projectKey(path: string): string {
  return normalizeProjectPath(path).replace(/\//g, '\\').toLowerCase()
}

export function dedupeProjectPaths(paths: string[]): string[] {
  const seen = new Set<string>()
  const result: string[] = []
  for (const raw of paths) {
    if (!raw.trim()) continue
    const path = normalizeProjectPath(raw)
    const key = projectKey(path)
    if (seen.has(key)) continue
    seen.add(key)
    result.push(path)
  }
  return result
}

export function sameProject(left: string, right: string): boolean {
  return projectKey(left) === projectKey(right)
}
