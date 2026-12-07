import { useEffect, useRef, useState } from 'react'
import { Plus, X } from 'lucide-react'
import { Terminal } from '@xterm/xterm'
import { FitAddon } from '@xterm/addon-fit'
import { WebglAddon } from '@xterm/addon-webgl'
import '@xterm/xterm/css/xterm.css'
import { backend } from '../../backend'
import { IconButton } from '../../components/ui/Button'
import { t, tr } from '../../i18n'
import { ptyBus } from '../../lib/ptyBus'
import { resolvedMode, useThemeStore } from '../../core/theme'

function token(name: string, fallback = ''): string {
  if (typeof window === 'undefined') return fallback
  const value = getComputedStyle(document.documentElement).getPropertyValue(name).trim()
  return value || fallback
}

// Theme colors are exported by the shell as CSS variables; transparent keeps
// xterm silent if a token is genuinely absent.
function color(name: string): string {
  return token(name) || 'transparent'
}

const SHELLS: { value: string; label: string }[] = [
  { value: '', label: tr("Default shell") },
  { value: 'powershell.exe', label: 'PowerShell' },
  { value: 'cmd.exe', label: tr("Command Prompt") },
  { value: 'bash.exe', label: 'Bash' },
  { value: 'wsl.exe', label: 'WSL' },
]

function TerminalInstance({
  project,
  shell,
  visible,
}: {
  project: string
  shell: string
  visible: boolean
}) {
  const host = useRef<HTMLDivElement>(null)
  const termRef = useRef<Terminal | null>(null)
  const fitRef = useRef<FitAddon | null>(null)
  const ptyRef = useRef<number | null>(null)
  const config = useThemeStore((state) => state.config)
  const mode = resolvedMode(config.mode)

  useEffect(() => {
    const element = host.current
    if (!element) return
    let disposed = false
    const term = new Terminal({
      cursorBlink: true,
      scrollback: 8_000,
      fontFamily: token('--font-mono', 'Consolas, monospace'),
      fontSize: parseFloat(token('--code-size', '13')) || 13,
      lineHeight: 1.38,
      allowProposedApi: true,
      theme: {
        background: color('--bg-canvas'),
        foreground: color('--text-primary'),
        cursor: color('--text-primary'),
        selectionBackground: color('--bg-selected'),
        black: color('--bg-canvas'),
        red: color('--diff-del'),
        green: color('--diff-add'),
        yellow: color('--ctx-prompt'),
        blue: color('--accent-focus'),
        magenta: color('--accent-mode'),
        cyan: color('--ctx-system-tools'),
        white: color('--text-primary'),
      },
    })
    const fit = new FitAddon()
    term.loadAddon(fit)
    termRef.current = term
    fitRef.current = fit
    term.open(element)
    element
      .querySelector('.xterm-helper-textarea')
      ?.setAttribute('aria-label', tr("Terminal input"))
    try {
      term.loadAddon(new WebglAddon())
    } catch {
      // Canvas renderer remains available.
    }
    try {
      fit.fit()
    } catch {
      // A hidden tab fits when it becomes visible.
    }

    let id: number | null = null
    const cleanups: (() => void)[] = []
    void (async () => {
      try {
        const pty = await backend.ptyOpen(
          project,
          Math.max(term.cols, 20),
          Math.max(term.rows, 5),
          shell || undefined,
        )
        if (disposed) {
          await backend.ptyClose(pty)
          return
        }
        id = pty
        ptyRef.current = pty
        cleanups.push(ptyBus.onData(pty, (data) => term.write(data)))
        cleanups.push(
          ptyBus.onExit(pty, (code) => {
            term.write(
              `\r\n${
                code === null
                  ? tr("[process exited]")
                  : tr("[process exited: {code}]", { code })
              }\r\n`,
            )
          }),
        )
        const input = term.onData((data) => {
          void backend.ptyWrite(pty, data)
        })
        cleanups.push(() => input.dispose())
        const observer = new ResizeObserver(() => {
          try {
            fit.fit()
            void backend.ptyResize(pty, term.cols, term.rows)
          } catch {
            // A disposed terminal ignores resize.
          }
        })
        observer.observe(element)
        cleanups.push(() => observer.disconnect())
      } catch (error) {
        term.write(
          `\r\n${tr("[failed to start shell: {error}]", { error: String(error) })}\r\n`,
        )
      }
    })()

    return () => {
      disposed = true
      cleanups.forEach((cleanup) => cleanup())
      if (id !== null) void backend.ptyClose(id)
      ptyRef.current = null
      term.dispose()
      termRef.current = null
      fitRef.current = null
    }
  }, [project, shell])

  useEffect(() => {
    if (!visible) return
    const term = termRef.current
    if (!term) return
    term.options.fontFamily = token('--font-mono', 'Consolas, monospace')
    term.options.fontSize = parseFloat(token('--code-size', '13')) || 13
    term.options.theme = {
      background: color('--bg-canvas'),
      foreground: color('--text-primary'),
      cursor: color('--text-primary'),
      selectionBackground: color('--bg-selected'),
      black: color('--bg-canvas'),
      red: color('--diff-del'),
      green: color('--diff-add'),
      yellow: color('--ctx-prompt'),
      blue: color('--accent-focus'),
      magenta: color('--accent-mode'),
      cyan: color('--ctx-system-tools'),
      white: color('--text-primary'),
    }
    requestAnimationFrame(() => {
      try {
        fitRef.current?.fit()
        if (ptyRef.current !== null) {
          void backend.ptyResize(ptyRef.current, term.cols, term.rows)
        }
      } catch {
        // Ignore a hidden terminal.
      }
    })
  }, [config, mode, visible])

  return (
    <div
      ref={host}
      className={visible ? 'h-full w-full bg-canvas px-[var(--gap-2)] py-[var(--gap-2)]' : 'hidden'}
    />
  )
}

interface TerminalTab {
  id: number
  shell: string
}

export function TerminalPane({ project }: { project: string }) {
  const [tabs, setTabs] = useState<TerminalTab[]>([{ id: 1, shell: '' }])
  const [active, setActive] = useState(1)
  const [shell, setShell] = useState('')
  const nextId = useRef(2)

  const addTab = () => {
    const id = nextId.current
    nextId.current += 1
    setTabs((current) => [...current, { id, shell }])
    setActive(id)
  }

  const closeTab = (id: number) => {
    setTabs((current) => {
      const next = current.filter((tab) => tab.id !== id)
      if (next.length === 0) {
        const replacement = { id: nextId.current, shell }
        nextId.current += 1
        setActive(replacement.id)
        return [replacement]
      }
      if (active === id) {
        setActive(next[next.length - 1].id)
      }
      return next
    })
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-[var(--toolbar-h)] shrink-0 items-center gap-[var(--gap-1)] border-b border-subtle px-[var(--gap-1)]">
        <div className="flex min-w-0 flex-1 items-center gap-[calc(var(--space)*0.5)] overflow-x-auto">
          {tabs.map((tab, index) => (
            <div
              key={tab.id}
              className={
                tab.id === active
                  ? 'flex items-center gap-[calc(var(--space)*0.5)] rounded-[var(--r-sm)] bg-selected px-[var(--gap-1)] text-sm-ui text-primary'
                  : 'flex items-center gap-[calc(var(--space)*0.5)] rounded-[var(--r-sm)] px-[var(--gap-1)] text-sm-ui text-secondary hover:bg-hover'
              }
            >
              <button
                type="button"
                className="whitespace-nowrap py-[calc(var(--space)*0.5)]"
                onClick={() => setActive(tab.id)}
              >
                {t.tabTerminal} {index + 1}
              </button>
              <button
                type="button"
                aria-label={t.closeTerminal}
                className="grid h-[calc(var(--space)*3.5)] w-[calc(var(--space)*3.5)] place-items-center rounded-full hover:bg-hover"
                onClick={() => closeTab(tab.id)}
              >
                <X size={10} />
              </button>
            </div>
          ))}
          <IconButton label={t.newTerminal} tooltip={t.newTerminal} onClick={addTab}>
            <Plus size={13} />
          </IconButton>
        </div>
        <select
          value={shell}
          onChange={(event) => setShell(event.target.value)}
          className="h-[calc(var(--space)*6)] rounded-[var(--r-sm)] border border-subtle bg-pane px-[var(--gap-1)] text-xs-ui text-secondary"
          aria-label={tr("Shell for new terminals")}
        >
          {SHELLS.map((entry) => (
            <option key={entry.value} value={entry.value}>
              {entry.label}
            </option>
          ))}
        </select>
      </div>
      <div className="relative min-h-0 flex-1">
        {tabs.map((tab) => (
          <TerminalInstance
            key={tab.id}
            project={project}
            shell={tab.shell}
            visible={tab.id === active}
          />
        ))}
      </div>
    </div>
  )
}
