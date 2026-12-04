import { backend } from '../backend'
import { useUiStore } from '../stores/uiStore'
import { useSessionStore } from '../stores/sessionStore'
import { useDockStore } from '../features/dock/dockStore'

export const auditLog = {
  ipc: [] as string[],
  clipboard: [] as string[],
  errors: [] as string[],
}

let installed = false

function hash(text: string): string {
  let value = 0x811c9dc5
  for (let index = 0; index < text.length; index += 1) {
    value ^= text.charCodeAt(index)
    value = Math.imul(value, 0x01000193)
  }
  return (value >>> 0).toString(16)
}

export function installAudit() {
  if (installed) return
  installed = true

  const proto = Object.getPrototypeOf(backend) as Record<string, unknown>
  for (const name of Object.getOwnPropertyNames(proto)) {
    if (name === 'constructor') continue
    const original = (backend as unknown as Record<string, unknown>)[name]
    if (typeof original !== 'function') continue
    ;(backend as unknown as Record<string, unknown>)[name] = function patched(
      this: unknown,
      ...args: unknown[]
    ) {
      auditLog.ipc.push(name)
      try {
        const result = (original as (...input: unknown[]) => unknown).apply(this, args)
        if (result && typeof (result as Promise<unknown>).then === 'function') {
          return (result as Promise<unknown>).catch((error: unknown) => {
            auditLog.errors.push(`${name}: ${String(error)}`)
            throw error
          })
        }
        return result
      } catch (error) {
        auditLog.errors.push(`${name}: ${String(error)}`)
        throw error
      }
    }
  }

  const clipboard = navigator.clipboard
  if (clipboard) {
    const writeText = clipboard.writeText.bind(clipboard)
    Object.defineProperty(clipboard, 'writeText', {
      configurable: true,
      value: async (text: string) => {
        auditLog.clipboard.push(text)
        return writeText(text)
      },
    })
  }

  window.addEventListener('error', (event) => {
    auditLog.errors.push(event.message)
  })
  window.addEventListener('unhandledrejection', (event) => {
    auditLog.errors.push(String(event.reason))
  })

  ;(window as unknown as Record<string, unknown>).__audit = {
    log: auditLog,
    snapshot: () => {
      const dock = (window as unknown as { __dock?: { toJSON?: () => unknown } }).__dock
      const session = useSessionStore.getState()
      const focused = document.activeElement
      return {
        dom: hash(document.body.innerHTML),
        focus: focused
          ? `${focused.tagName}:${focused.getAttribute('aria-label') ?? focused.textContent?.trim().slice(0, 40) ?? ''}`
          : '',
        inputs: Array.from(document.querySelectorAll('input, textarea, select'))
          .map((node) => {
            const input = node as HTMLInputElement
            return `${input.tagName}:${input.type}:${input.value}`
          })
          .join('|'),
        rootStyle:
          (document.documentElement.getAttribute('style') ?? '') +
          '|' +
          (document.documentElement.dataset.theme ?? ''),
        overlays: useUiStore.getState().overlayStack.slice(),
        activeSession: session.activeSessionId,
        sessionStatus: session.activeSessionId
          ? (session.snapshots[session.activeSessionId]?.status ?? null)
          : null,
        snapshotCount: Object.keys(session.snapshots).length,
        toasts: session.toasts.length,
        dock: useDockStore.getState().panes.slice(),
        dockLayout: dock?.toJSON ? JSON.stringify(dock.toJSON()) : '',
        theme: document.documentElement.dataset.theme ?? '',
        ipc: auditLog.ipc.length,
        clipboard: auditLog.clipboard.length,
        errors: auditLog.errors.length,
      }
    },
    reset: () => {
      auditLog.ipc.length = 0
      auditLog.clipboard.length = 0
      auditLog.errors.length = 0
    },
  }
}
