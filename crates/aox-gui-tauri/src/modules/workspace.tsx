import { Bot, FolderTree, GitCompare, Globe, TerminalSquare } from 'lucide-react'
import { registry } from '../core/modules'
import { t } from '../i18n'
import { BrowserPane } from '../features/workspace/BrowserPane'
import { DiffPane } from '../features/workspace/DiffPane'
import { FilesPane } from '../features/workspace/FilesPane'
import { SubagentsPane } from '../features/subagents/SubagentsPane'
import { TerminalPane } from '../features/workspace/TerminalPane'

export function registerWorkspaceModule() {
  registry.register({
    id: 'workspace',
    title: t.workspace,
    panes: [
      {
        id: 'terminal',
        title: t.terminal,
        icon: TerminalSquare,
        defaultSlot: 'top-left',
        Component: TerminalPane,
      },
      {
        id: 'diff',
        title: t.diff,
        icon: GitCompare,
        defaultSlot: 'bottom-left',
        Component: DiffPane,
      },
      {
        id: 'browser',
        title: t.browser,
        icon: Globe,
        defaultSlot: 'top-right',
        Component: BrowserPane,
      },
      {
        id: 'files',
        title: t.files,
        icon: FolderTree,
        defaultSlot: 'bottom-right',
        Component: FilesPane,
      },
      {
        id: 'subagents',
        title: t.subagents,
        icon: Bot,
        defaultSlot: 'top-right',
        Component: SubagentsPane,
      },
    ],
  })
}
