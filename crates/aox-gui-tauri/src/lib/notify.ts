// Best-effort OS notification. WebView2 may deny or ignore the request; the
// caller still has an in-app toast, so this must never throw.
export async function notifyDesktop(title: string, body: string): Promise<void> {
  try {
    if (typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
      const { invoke } = await import('@tauri-apps/api/core')
      await invoke('notify_desktop', { title, body })
      return
    }
    if (typeof Notification === 'undefined') return
    if (Notification.permission === 'default') {
      await Notification.requestPermission()
    }
    if (Notification.permission === 'granted') {
      new Notification(title, { body })
    }
  } catch {
    // Notification support is optional; the in-app toast already fired.
  }
}
