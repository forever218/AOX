import type { ComponentType } from 'react'
import type { LucideIcon } from 'lucide-react'
import type { AgentBackend } from '../backend/types'

/**
 * The shell is a slot host. A module contributes components to slots, settings
 * sections, workspace panes, commands, or an init hook. Built-in features and
 * future modules (for example a pet) use the same contract, so the shell does
 * not need to change when a module is added.
 */
export type SlotId =
  | 'titlebar.left'
  | 'titlebar.right'
  | 'sidebar.actions'
  | 'sidebar.sections'
  | 'sidebar.footer'
  | 'main.overlay'
  | 'composer.leading'
  | 'composer.actions'
  | 'statusbar.left'
  | 'statusbar.right'
  | 'settings.sections'
  | 'workspace.panes'
  | 'app.overlay'

export interface ModuleContext {
  backend: AgentBackend
  openSettings: (section?: string) => void
  notify: (level: 'info' | 'warning' | 'error', text: string) => void
}

export interface SettingsSectionModel {
  id: string
  group: string
  title: string
  icon?: LucideIcon
  order?: number
  Component: ComponentType
}

export type PaneSlot = 'top-left' | 'bottom-left' | 'top-right' | 'bottom-right'

export interface PaneModel {
  id: string
  title: string
  icon?: LucideIcon
  defaultSlot?: PaneSlot
  Component: ComponentType<{ project: string }>
}

export interface CommandModel {
  id: string
  title: string
  shortcut?: string
  run: (ctx: ModuleContext) => void | Promise<void>
}

export interface AppModule {
  id: string
  title?: string
  slots?: Partial<Record<SlotId, ComponentType[]>>
  settings?: SettingsSectionModel[]
  panes?: PaneModel[]
  commands?: CommandModel[]
  init?: (ctx: ModuleContext) => void | (() => void)
}

class ModuleRegistry {
  private items: AppModule[] = []

  register(module: AppModule) {
    const index = this.items.findIndex((entry) => entry.id === module.id)
    if (index >= 0) this.items[index] = module
    else this.items.push(module)
  }

  modules(): AppModule[] {
    return [...this.items]
  }

  slot(id: SlotId): ComponentType[] {
    return this.items.flatMap((module) => module.slots?.[id] ?? [])
  }

  settings(): SettingsSectionModel[] {
    return this.items
      .flatMap((module) => module.settings ?? [])
      .sort((a, b) => (a.order ?? 100) - (b.order ?? 100))
  }

  panes(): PaneModel[] {
    return this.items.flatMap((module) => module.panes ?? [])
  }

  pane(id: string): PaneModel | undefined {
    return this.panes().find((pane) => pane.id === id)
  }

  commands(): CommandModel[] {
    return this.items.flatMap((module) => module.commands ?? [])
  }
}

export const registry = new ModuleRegistry()

export function SlotHost({
  id,
  className,
  ...props
}: {
  id: SlotId
  className?: string
  [key: string]: unknown
}) {
  const components = registry.slot(id)
  if (components.length === 0) return null
  return (
    <div className={className} data-slot={id}>
      {components.map((Component, index) => (
        <Component key={`${id}-${index}`} {...props} />
      ))}
    </div>
  )
}
