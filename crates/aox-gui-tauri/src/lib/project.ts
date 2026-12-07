import type { ProjectInfo } from '../backend/types'

export function projectLabel(
  project: Pick<ProjectInfo, 'path' | 'name'>,
  names: Record<string, string>,
): string {
  return names[project.path]?.trim() || project.name
}

export function activeProjects(
  projects: ProjectInfo[],
  archived: string[],
): ProjectInfo[] {
  return projects.filter((project) => !archived.includes(project.path))
}
