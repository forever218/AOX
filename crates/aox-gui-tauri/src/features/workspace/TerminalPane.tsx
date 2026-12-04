import { useEffect, useRef } from 'react'
import { Terminal } from '@xterm/xterm'
import { FitAddon } from '@xterm/addon-fit'
import { WebglAddon } from '@xterm/addon-webgl'
import '@xterm/xterm/css/xterm.css'
import { backend } from '../../backend'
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

export function TerminalPane({ project }: { project: string }) {
  const host = useRef<HTMLDivElement>(null)
  const termRef = useRef<Terminal | null>(null)
  const fitRef = useRef<FitAddon | null>(null)
  const config = useThemeStore((state) => state.config)
  const mode = resolvedMode(config.mode)

  useEffect(() => {
    const element = host.current
    if (!element) return
    let disposed = false
    const term = new Terminal({
      cursorBlink: true,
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
    try {
      term.loadAddon(new WebglAddon())
    } catch {
      // Canvas renderer remains available.
    }
    fit.fit()

    let id: number | null = null
    const cleanups: (() => void)[] = []
    void (async () => {
      try {
        const pty = await backend.ptyOpen(project, term.cols, term.rows)
        if (disposed) {
          await backend.ptyClose(pty)
          return
        }
        id = pty
        cleanups.push(ptyBus.onData(pty, (data) => term.write(data)))
        cleanups.push(
          ptyBus.onExit(pty, (code) => {
            term.write(`\r\n[process exited${code === null ? '' : `: ${code}`}]\r\n`)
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
        term.write(`\r\n[failed to start shell: ${String(error)}]\r\n`)
      }
    })()

    return () => {
      disposed = true
      cleanups.forEach((cleanup) => cleanup())
      if (id !== null) void backend.ptyClose(id)
      term.dispose()
      termRef.current = null
      fitRef.current = null
    }
  }, [project])

  useEffect(() => {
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
    try {
      fitRef.current?.fit()
    } catch {
      // Ignore a hidden terminal.
    }
  }, [config, mode])

  return <div ref={host} className="h-full w-full bg-canvas px-[var(--gap-2)] py-[var(--gap-2)]" />
}
