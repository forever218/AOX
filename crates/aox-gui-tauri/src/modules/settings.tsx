import {
  Bot,
  Code2,
  Monitor,
  Palette,
  Plug,
  Puzzle,
  Settings2,
  ShieldCheck,
} from 'lucide-react'
import { registry } from '../core/modules'
import { t } from '../i18n/en'
import {
  AgentPage,
  AppearancePage,
  ConnectorsPage,
  DeveloperPage,
  GeneralPage,
  PermissionsPage,
  PluginsPage,
  SystemPage,
} from '../features/settings/pages'

export function registerSettingsModule() {
  registry.register({
    id: 'settings',
    title: t.settings,
    settings: [
      {
        id: 'general',
        group: 'Preferences',
        title: t.general,
        icon: Settings2,
        order: 10,
        Component: GeneralPage,
      },
      {
        id: 'appearance',
        group: 'Preferences',
        title: t.appearance,
        icon: Palette,
        order: 20,
        Component: AppearancePage,
      },
      {
        id: 'agent',
        group: 'Preferences',
        title: t.agent,
        icon: Bot,
        order: 30,
        Component: AgentPage,
      },
      {
        id: 'permissions',
        group: 'Preferences',
        title: t.permissions,
        icon: ShieldCheck,
        order: 40,
        Component: PermissionsPage,
      },
      {
        id: 'system',
        group: 'This computer',
        title: t.system,
        icon: Monitor,
        order: 50,
        Component: SystemPage,
      },
      {
        id: 'developer',
        group: 'This computer',
        title: t.developer,
        icon: Code2,
        order: 60,
        Component: DeveloperPage,
      },
      {
        id: 'connectors',
        group: 'Customize',
        title: t.connectors,
        icon: Plug,
        order: 70,
        Component: ConnectorsPage,
      },
      {
        id: 'plugins',
        group: 'Customize',
        title: t.plugins,
        icon: Puzzle,
        order: 80,
        Component: PluginsPage,
      },
    ],
  })
}
