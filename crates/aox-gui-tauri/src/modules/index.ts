import { registerSettingsModule } from './settings'
import { registerWorkspaceModule } from './workspace'

registerWorkspaceModule()
registerSettingsModule()

// Future modules (for example a pet system) register here. They can add
// slots, settings sections, panes, commands, and an init hook without any
// change to the shell. See core/modules.md.
