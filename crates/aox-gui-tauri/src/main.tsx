import ReactDOM from 'react-dom/client'
import '@fontsource-variable/inter'
import '@fontsource-variable/source-serif-4'
import '@fontsource/jetbrains-mono'
import './styles/tokens.css'
import './styles/base.css'
import './modules'
import App from './App'
import { installAudit } from './audit/instrument'
import { devFixture } from './backend'
import { applyTheme, useThemeStore } from './core/theme'
import { DOCK_STORAGE_KEY } from './features/dock/dockStore'
import { useSessionStore } from './stores/sessionStore'
import { usePrefsStore } from './stores/prefsStore'
import { useUiStore } from './stores/uiStore'

// Audit screenshots can pin the theme for this page load.
const themeOverride = new URLSearchParams(window.location.search).get('theme')
if (themeOverride === 'dark' || themeOverride === 'light') {
  useThemeStore.setState({ config: { ...useThemeStore.getState().config, mode: themeOverride } })
}
applyTheme(useThemeStore.getState().config)

// Fixture scenes must not inherit a previously docked layout.
if (devFixture()) localStorage.removeItem(DOCK_STORAGE_KEY)

const auditMode = new URLSearchParams(window.location.search).get('audit') === '1'

if (auditMode) installAudit()

if (import.meta.env.DEV || auditMode) {
  ;(window as unknown as Record<string, unknown>).__AOX__ = {
    sessions: useSessionStore,
    prefs: usePrefsStore,
    ui: useUiStore,
    theme: useThemeStore,
  }
}

ReactDOM.createRoot(document.getElementById('root') as HTMLElement).render(<App />)
