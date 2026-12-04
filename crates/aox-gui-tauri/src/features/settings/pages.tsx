import { useEffect, useMemo, useRef, useState } from 'react'
import { Check, Copy, RotateCcw } from 'lucide-react'
import type { SettingView, SettingValue } from '../../backend/types'
import { Button } from '../../components/ui/Button'
import {
  Input,
  LabeledRow,
  Segmented,
  Select,
  Slider,
  Switch,
} from '../../components/ui/Controls'
import { useSettingsEntry, useSettingsSection } from '../../core/settingsSearch'
import { cn } from '../../lib/cn'
import { humanize } from '../../lib/text'
import { settingGroupMeta, settingMeta } from '../../i18n/en'
import { useDockStore } from '../dock/dockStore'
import {
  activePalette,
  COLOR_TOKENS,
  DENSITY_PRESETS,
  resolvedMode,
  useThemeStore,
  type ColorToken,
} from '../../core/theme'
import { CODE_THEMES, highlightPreview } from '../../lib/shiki'
import { PERMISSION_MODES, modelLabel, providerLabel, selectionOf } from '../../lib/catalog'
import { permissionModeOf, useSessionStore } from '../../stores/sessionStore'
import { usePrefsStore } from '../../stores/prefsStore'
import { useCopy } from '../../lib/useCopy'
import { t } from '../../i18n/en'

export function PageSection({
  title,
  description,
  children,
}: {
  title: string
  description?: string
  children: React.ReactNode
}) {
  return (
    <section className="mt-[var(--gap-7)] first:mt-0">
      <h3 className="text-xl-ui font-semibold text-primary">{title}</h3>
      {description ? (
        <p className="mt-[var(--gap-1)] max-w-[calc(var(--space)*160)] text-sm-ui leading-[1.45] text-secondary">
          {description}
        </p>
      ) : null}
      <div className="mt-[var(--gap-4)]">{children}</div>
    </section>
  )
}

function Empty({ children }: { children: React.ReactNode }) {
  return (
    <div className="rounded-[var(--r-md)] border border-dashed border-subtle px-[var(--gap-3)] py-[var(--gap-3)] text-sm-ui text-tertiary">
      {children}
    </div>
  )
}

export function GeneralPage() {
  const config = useThemeStore((state) => state.config)
  const update = useThemeStore((state) => state.update)
  const transcriptView = usePrefsStore((state) => state.transcriptView)
  const setTranscriptView = usePrefsStore((state) => state.setTranscriptView)
  const requestReset = useDockStore((state) => state.requestReset)
  const locale = useSessionStore((state) => state.locale)
  const version = useSessionStore((state) => state.version)

  return (
    <div>
      <PageSection
        title={t.general}
        description="Application-wide preferences. Everything visual is controlled from Appearance."
      >
        <LabeledRow
          label={t.theme}
          description="Follow the operating system or pin a theme. The choice applies immediately."
        >
          <Segmented
            value={config.mode}
            onChange={(mode) => update({ mode })}
            options={[
              { value: 'dark', label: 'Dark' },
              { value: 'light', label: 'Light' },
              { value: 'system', label: t.followSystem },
            ]}
          />
        </LabeledRow>
        <LabeledRow label={t.defaultTranscriptView} description={t.defaultTranscriptHint}>
          <Segmented
            value={transcriptView}
            onChange={setTranscriptView}
            options={[
              { value: 'normal', label: t.normal },
              { value: 'thinking', label: t.thinking },
              { value: 'verbose', label: t.verbose },
            ]}
          />
        </LabeledRow>
        <LabeledRow
          label={t.language}
          description="Set ui.locale in the AOX config file. The GUI follows the configured locale."
        >
          <span className="text-sm-ui text-secondary">{locale}</span>
        </LabeledRow>
        <LabeledRow label="Version">
          <span className="text-sm-ui text-secondary">{version || 'Not available'}</span>
        </LabeledRow>
        <LabeledRow
          label="Pane layout"
          description="Move and split panes freely. This restores the default arrangement."
        >
          <Button size="sm" onClick={requestReset}>
            <RotateCcw size={13} /> Reset layout
          </Button>
        </LabeledRow>
      </PageSection>
    </div>
  )
}

function CodePreview({ theme }: { theme: string }) {
  const [preview, setPreview] = useState<{ html: string; background: string } | null>(null)
  useEffect(() => {
    let cancelled = false
    highlightPreview(theme)
      .then((value) => !cancelled && setPreview(value))
      .catch(() => !cancelled && setPreview(null))
    return () => {
      cancelled = true
    }
  }, [theme])
  return (
    <div
      className="code-preview overflow-hidden rounded-[var(--r-sm)] border border-subtle"
      style={{ background: preview?.background ?? 'var(--bg-pane)' }}
    >
      {preview ? (
        <div dangerouslySetInnerHTML={{ __html: preview.html }} />
      ) : (
        <div className="h-[calc(var(--space)*18.5)]" />
      )}
    </div>
  )
}

const COLOR_GROUPS: { title: string; tokens: ColorToken[] }[] = [
  {
    title: 'Surfaces',
    tokens: [
      'bg-canvas',
      'bg-sidebar',
      'bg-pane',
      'bg-raised',
      'bg-hover',
      'bg-selected',
      'bg-popover',
      'bg-inline-code',
      'scrim',
    ],
  },
  { title: 'Borders', tokens: ['border-subtle', 'border-default', 'border-strong'] },
  { title: 'Text', tokens: ['text-primary', 'text-secondary', 'text-tertiary'] },
  { title: 'Accents', tokens: ['accent-focus', 'accent-mode', 'brand'] },
  { title: 'Diff', tokens: ['diff-add', 'diff-del', 'diff-add-bg', 'diff-del-bg'] },
  {
    title: 'Context',
    tokens: [
      'ctx-messages',
      'ctx-mcp',
      'ctx-system-tools',
      'ctx-prompt',
      'ctx-neutral',
      'ctx-buffer',
      'ctx-free',
    ],
  },
  { title: 'Effects', tokens: ['shadow-popover'] },
]

function ColorRow({ token }: { token: ColorToken }) {
  const config = useThemeStore((state) => state.config)
  const setColor = useThemeStore((state) => state.setColor)
  const palette = activePalette(config)
  const value = palette[token]
  const hex = /^#[0-9a-f]{6}$/i.test(value)
  return (
    <div className="flex items-center gap-[var(--gap-2)] py-[calc(var(--space)*0.75)]">
      <span className="w-[calc(var(--space)*44)] shrink-0 truncate text-xs-ui text-secondary">
        {humanize(token)}
      </span>
      {hex ? (
        <input
          type="color"
          aria-label={token}
          value={value}
          onChange={(event) => setColor(token, event.target.value)}
          className="h-[calc(var(--space)*5.5)] w-[calc(var(--space)*7.5)] shrink-0 cursor-default rounded-[var(--r-sm)] border border-subtle bg-transparent p-0"
        />
      ) : (
        <span className="w-[calc(var(--space)*7.5)] shrink-0" />
      )}
      <input
        value={value}
        onChange={(event) => setColor(token, event.target.value)}
        aria-label={`${token} value`}
        className="h-[calc(var(--space)*6.5)] min-w-0 flex-1 rounded-[var(--r-sm)] border border-subtle bg-canvas px-[var(--gap-1)] font-mono text-xs-ui text-primary focus:border-[var(--accent-focus)]"
      />
    </div>
  )
}

export function AppearancePage() {
  const config = useThemeStore((state) => state.config)
  const update = useThemeStore((state) => state.update)
  const resetColors = useThemeStore((state) => state.resetColors)
  const resetAll = useThemeStore((state) => state.resetAll)
  const exportTheme = useThemeStore((state) => state.exportTheme)
  const importTheme = useThemeStore((state) => state.importTheme)
  const codeThemeDark = usePrefsStore((state) => state.codeThemeDark)
  const codeThemeLight = usePrefsStore((state) => state.codeThemeLight)
  const setCodeTheme = usePrefsStore((state) => state.setCodeTheme)
  const { copied, copy } = useCopy()
  const [importText, setImportText] = useState('')
  const mode = resolvedMode(config.mode)
  const palette = activePalette(config)

  return (
    <div>
      <PageSection
        title={t.codeAppearance}
        description="Code themes apply to transcript code blocks, diffs, and the terminal."
      >
        <div className="grid grid-cols-2 gap-[var(--gap-3)]">
          <div>
            <div className="mb-[var(--gap-1)] text-sm-ui font-medium text-primary">Dark theme</div>
            <Select
              value={codeThemeDark}
              onChange={(value) => setCodeTheme('dark', value)}
              options={CODE_THEMES.map((theme) => ({
                value: theme,
                label: humanize(theme),
              }))}
            />
            <div className="mt-[var(--gap-2)]">
              <CodePreview theme={codeThemeDark} />
            </div>
          </div>
          <div>
            <div className="mb-[var(--gap-1)] text-sm-ui font-medium text-primary">Light theme</div>
            <Select
              value={codeThemeLight}
              onChange={(value) => setCodeTheme('light', value)}
              options={CODE_THEMES.map((theme) => ({
                value: theme,
                label: humanize(theme),
              }))}
            />
            <div className="mt-[var(--gap-2)]">
              <CodePreview theme={codeThemeLight} />
            </div>
          </div>
        </div>
        <div className="mt-[var(--gap-2)]">
          <LabeledRow
            label={t.font}
            description="Any locally installed monospace family. Fallbacks are appended automatically."
          >
            <Input
              value={config.monoFont}
              onChange={(event) => update({ monoFont: event.target.value })}
              placeholder={t.codeFontPlaceholder}
              className="w-[calc(var(--space)*60)]"
            />
          </LabeledRow>
          <LabeledRow label={t.fontSize}>
            <Select
              value={String(config.codeSize)}
              onChange={(value) => update({ codeSize: Number(value) })}
              options={[11, 12, 13, 14, 15, 16, 18].map((size) => ({
                value: String(size),
                label: `${t.defaultSize} · ${size} px`,
              }))}
              className="w-[calc(var(--space)*40)]"
            />
          </LabeledRow>
        </div>
      </PageSection>

      <PageSection
        title="Typography"
        description="UI chrome uses the sans family; assistant prose uses the serif family."
      >
        <LabeledRow label="UI font">
          <Input
            value={config.uiFont}
            onChange={(event) => update({ uiFont: event.target.value })}
            placeholder="Inter Variable"
            className="w-[calc(var(--space)*60)]"
          />
        </LabeledRow>
        <LabeledRow label="UI font size">
          <Select
            value={String(config.uiSize)}
            onChange={(value) => update({ uiSize: Number(value) })}
            options={[12, 13, 14, 15, 16, 17].map((size) => ({
              value: String(size),
              label: `${size} px`,
            }))}
            className="w-[calc(var(--space)*35)]"
          />
        </LabeledRow>
        <LabeledRow label="Prose font">
          <Input
            value={config.proseFont}
            onChange={(event) => update({ proseFont: event.target.value })}
            placeholder="Source Serif 4 Variable"
            className="w-[calc(var(--space)*60)]"
          />
        </LabeledRow>
        <LabeledRow label="Prose font size">
          <Select
            value={String(config.proseSize)}
            onChange={(value) => update({ proseSize: Number(value) })}
            options={[13, 14, 15, 16, 17, 18].map((size) => ({
              value: String(size),
              label: `${size} px`,
            }))}
            className="w-[calc(var(--space)*35)]"
          />
        </LabeledRow>
      </PageSection>

      <PageSection title="Density and shape" description="Spacing and corner radii for every surface.">
        <LabeledRow label="Density">
          <div className="flex flex-col items-end gap-[var(--gap-1)]">
            <Segmented
              value={
                DENSITY_PRESETS.find((preset) => Math.abs(preset.value - config.density) < 0.001)
                  ?.id ?? 'custom'
              }
              onChange={(id) => {
                const preset = DENSITY_PRESETS.find((entry) => entry.id === id)
                if (preset) update({ density: preset.value })
              }}
              options={DENSITY_PRESETS.map((preset) => ({
                value: preset.id,
                label: preset.label,
              }))}
            />
            <Slider
              value={config.density}
              min={0.85}
              max={1.25}
              step={0.01}
              onChange={(value) => update({ density: value })}
              format={(value) => `${value.toFixed(2)}×`}
              ariaLabel="Density"
            />
          </div>
        </LabeledRow>
        <LabeledRow label="Corner radius">
          <Slider
            value={config.radius}
            min={2}
            max={16}
            onChange={(value) => update({ radius: value })}
            format={(value) => `${value} px`}
            ariaLabel="Corner radius"
          />
        </LabeledRow>
      </PageSection>

      <PageSection title="Layout" description="Window chrome that the shell measures itself.">
        <LabeledRow label="Titlebar height">
          <Slider
            value={config.titlebarHeight}
            min={28}
            max={56}
            onChange={(value) => update({ titlebarHeight: value })}
            format={(value) => `${value} px`}
            ariaLabel="Titlebar height"
          />
        </LabeledRow>
        <LabeledRow label="Sidebar width">
          <Slider
            value={config.sidebarWidth}
            min={220}
            max={380}
            onChange={(value) => update({ sidebarWidth: value })}
            format={(value) => `${value} px`}
            ariaLabel="Sidebar width"
          />
        </LabeledRow>
        <LabeledRow label="Composer max width">
          <Slider
            value={config.composerMaxWidth}
            min={560}
            max={1200}
            step={10}
            onChange={(value) => update({ composerMaxWidth: value })}
            format={(value) => `${value} px`}
            ariaLabel="Composer max width"
          />
        </LabeledRow>
        <LabeledRow label="Composer max height">
          <Slider
            value={config.composerMaxHeight}
            min={120}
            max={480}
            step={10}
            onChange={(value) => update({ composerMaxHeight: value })}
            format={(value) => `${value} px`}
            ariaLabel="Composer max height"
          />
        </LabeledRow>
        <LabeledRow label="Chat min width">
          <Slider
            value={config.chatMinWidth}
            min={320}
            max={640}
            step={10}
            onChange={(value) => update({ chatMinWidth: value })}
            format={(value) => `${value} px`}
            ariaLabel="Chat min width"
          />
        </LabeledRow>
      </PageSection>

      <PageSection
        title="Colors"
        description={`Editing the ${mode} palette. Switch theme mode in General to edit the other one.`}
      >
        {COLOR_GROUPS.map((group) => (
          <div key={group.title} className="mb-[var(--gap-3)]">
            <div className="mb-[var(--gap-1)] text-xs-ui font-medium uppercase tracking-[0.04em] text-tertiary">
              {group.title}
            </div>
            <div className="rounded-[var(--r-md)] border border-subtle bg-canvas px-[var(--gap-2)] py-[var(--gap-1)]">
              {group.tokens.map((token) => (
                <ColorRow key={token} token={token} />
              ))}
            </div>
          </div>
        ))}
        <div className="flex flex-wrap items-center gap-[var(--gap-2)]">
          <Button size="sm" onClick={resetColors}>
            <RotateCcw size={13} /> Reset colors
          </Button>
          <Button size="sm" onClick={() => void copy(exportTheme())}>
            {copied ? <Check size={13} /> : <Copy size={13} />}
            {copied ? t.copied : 'Copy theme JSON'}
          </Button>
          <Button size="sm" variant="danger" onClick={resetAll}>
            Reset all appearance
          </Button>
        </div>
        <div className="mt-[var(--gap-3)]">
          <div className="mb-[var(--gap-1)] text-xs-ui text-tertiary">
            Import a theme JSON exported from another AOX window:
          </div>
          <textarea
            value={importText}
            onChange={(event) => setImportText(event.target.value)}
            placeholder='{"mode":"dark",…}'
            className="text-code h-[calc(var(--space)*22.5)] w-full resize-none rounded-[var(--r-md)] border border-subtle bg-canvas p-[var(--gap-2)] text-primary"
          />
          <div className="mt-[var(--gap-1)] flex justify-end">
            <Button
              size="sm"
              disabled={!importText.trim()}
              onClick={() => {
                if (importTheme(importText)) setImportText('')
              }}
            >
              Import theme
            </Button>
          </div>
        </div>
      </PageSection>
    </div>
  )
}

function valueOf(value: SettingValue): string {
  return 'value' in value ? String(value.value) : ''
}

type SaveStatus = 'idle' | 'saving' | 'saved' | 'error'

function SaveHint({ status }: { status: SaveStatus }) {
  if (status === 'idle') return null
  if (status === 'saving') return <span className="text-xs-ui text-tertiary">Saving…</span>
  if (status === 'saved') {
    return (
      <span className="flex items-center gap-[calc(var(--space)*0.75)] text-xs-ui text-[var(--diff-add)]">
        <Check size={12} /> Saved
      </span>
    )
  }
  return <span className="text-xs-ui text-[var(--diff-del)]">Not saved</span>
}

function settingCopy(setting: SettingView): { label: string; description: string } {
  const meta = settingMeta[setting.label_key]
  return {
    label: meta?.label ?? humanize(setting.key.split('.').pop() ?? setting.key),
    description: meta?.description ?? '',
  }
}

function RestartTag() {
  return (
    <span className="rounded-[var(--r-sm)] bg-selected px-[var(--gap-1)] text-xs-ui font-normal text-tertiary">
      Restart required
    </span>
  )
}

function useSaveStatus() {
  const [status, setStatus] = useState<SaveStatus>('idle')
  const markSaved = () => {
    setStatus('saved')
    window.setTimeout(() => setStatus((current) => (current === 'saved' ? 'idle' : current)), 1500)
  }
  return { status, setStatus, markSaved }
}

function TextSettingRow({
  setting,
  label,
  description,
  section,
}: {
  setting: SettingView
  label: string
  description: string
  section: string | null
}) {
  const updateSetting = useSessionStore((state) => state.updateSetting)
  const entryId = useSettingsEntry(section, label, description)
  const external = valueOf(setting.value)
  const [draft, setDraft] = useState(external)
  const { status, setStatus, markSaved } = useSaveStatus()

  useEffect(() => {
    setDraft(external)
  }, [external])

  const save = async (value = draft) => {
    setStatus('saving')
    const ok = await updateSetting(setting.key, { kind: 'text', value })
    if (ok) markSaved()
    else setStatus('error')
  }
  const dirty = draft !== external

  return (
    <div
      data-ui="settings-row"
      data-settings-entry={entryId}
      className="border-b border-subtle py-[var(--settings-row-py)] last:border-b-0"
    >
      <div className="flex items-start justify-between gap-[var(--gap-4)]">
        <div className="min-w-0 max-w-[calc(var(--space)*140)]">
          <div className="flex items-center gap-[var(--gap-2)] text-sm-ui font-medium text-primary">
            <span>{label}</span>
            {setting.hot === 'restart' ? <RestartTag /> : null}
          </div>
          {description ? (
            <p className="mt-[calc(var(--space)*0.5)] text-xs-ui leading-[1.45] text-secondary">{description}</p>
          ) : null}
        </div>
        <SaveHint status={status} />
      </div>
      <textarea
        aria-label={label}
        rows={6}
        value={draft}
        onChange={(event) => {
          setDraft(event.target.value)
          if (status !== 'idle') setStatus('idle')
        }}
        onKeyDown={(event) => {
          if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) {
            event.preventDefault()
            void save()
          }
        }}
        className="text-code mt-[var(--gap-2)] min-h-[calc(var(--space)*33)] w-full resize-y rounded-[var(--r-md)] border border-border bg-raised p-[var(--gap-2)] text-primary focus:border-[var(--accent-focus)]"
      />
      <div className="mt-[var(--gap-1)] flex items-center justify-end gap-[var(--gap-2)]">
        <Button
          size="sm"
          variant="ghost"
          disabled={draft.length === 0 && external.length === 0}
          onClick={() => {
            setDraft('')
            void save('')
          }}
        >
          Reset to default
        </Button>
        {dirty ? (
          <Button size="sm" variant="ghost" onClick={() => setDraft(external)}>
            Revert
          </Button>
        ) : null}
        {dirty ? (
          <Button size="sm" variant="primary" onClick={() => void save()}>
            Save
          </Button>
        ) : null}
      </div>
    </div>
  )
}

function RuntimeSetting({ setting }: { setting: SettingView }) {
  const updateSetting = useSessionStore((state) => state.updateSetting)
  const section = useSettingsSection()
  const { label, description } = settingCopy(setting)
  const duration = setting.key.endsWith('_ms')
  const factor = duration ? 1000 : 1
  const unit = duration ? 's' : ''
  const external = valueOf(setting.value)
  const toDisplay = (raw: string) => {
    const numeric = Number(raw)
    if (!Number.isFinite(numeric)) return raw
    if (!duration) return String(numeric)
    return String(Math.round((numeric / factor) * 10) / 10)
  }
  const [draft, setDraft] = useState(() => toDisplay(external))
  const draftRef = useRef(draft)
  draftRef.current = draft
  const { status, setStatus, markSaved } = useSaveStatus()
  const [error, setError] = useState<string | null>(null)
  const timer = useRef<number | null>(null)

  useEffect(() => {
    setDraft(toDisplay(external))
    setError(null)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [external])

  useEffect(
    () => () => {
      if (timer.current) window.clearTimeout(timer.current)
    },
    [],
  )

  const applyImmediate = async (value: SettingValue) => {
    setStatus('saving')
    setError(null)
    const ok = await updateSetting(setting.key, value)
    if (ok) markSaved()
    else setStatus('error')
  }

  const applyNumber = async (raw: string) => {
    if (timer.current) {
      window.clearTimeout(timer.current)
      timer.current = null
    }
    const numeric = Number(raw)
    if (!Number.isFinite(numeric) || raw.trim() === '') {
      setError('Enter a number')
      setStatus('error')
      return
    }
    const stored = Math.round(numeric * factor)
    const min = setting.min
    const max = setting.max
    if ((min !== undefined && stored < min) || (max !== undefined && stored > max)) {
      const low = min !== undefined ? toDisplay(String(min)) : null
      const high = max !== undefined ? toDisplay(String(max)) : null
      const range =
        low !== null && high !== null
          ? `${low}–${high}`
          : low !== null
            ? `at least ${low}`
            : `at most ${high}`
      setError(`Must be ${range}${duration ? ' s' : ''}`)
      setStatus('error')
      return
    }
    if (stored === Number(external)) {
      if (status !== 'idle') markSaved()
      return
    }
    setStatus('saving')
    setError(null)
    const ok = await updateSetting(setting.key, { kind: 'integer', value: stored })
    if (ok) markSaved()
    else setStatus('error')
  }

  const scheduleNumber = (raw: string) => {
    setDraft(raw)
    setError(null)
    if (timer.current) window.clearTimeout(timer.current)
    timer.current = window.setTimeout(() => void applyNumber(raw), 300)
  }

  if (setting.kind === 'text') {
    return (
      <TextSettingRow
        setting={setting}
        label={label}
        description={description}
        section={section}
      />
    )
  }

  return (
    <LabeledRow
      label={label}
      description={description}
      tag={setting.hot === 'restart' ? <RestartTag /> : undefined}
    >
      {setting.kind === 'bool' ? (
        <Switch
          checked={setting.value.kind === 'bool' && setting.value.value}
          onCheckedChange={(checked) => void applyImmediate({ kind: 'bool', value: checked })}
          ariaLabel={label}
        />
      ) : setting.kind === 'enum' ? (
        <Select
          value={external}
          onChange={(value) => void applyImmediate({ kind: 'enum', value })}
          options={setting.choices.map((choice) => ({ value: choice, label: humanize(choice) }))}
          className="w-[calc(var(--space)*55)]"
          ariaLabel={label}
        />
      ) : (
        <div className="flex flex-col items-end gap-[calc(var(--space)*0.5)]">
          <div className="flex items-center gap-[var(--gap-1)]">
            <Input
              type="number"
              aria-label={label}
              value={draft}
              min={setting.min !== undefined ? Number(toDisplay(String(setting.min))) : undefined}
              max={setting.max !== undefined ? Number(toDisplay(String(setting.max))) : undefined}
              step={duration ? 0.1 : 1}
              onChange={(event) => scheduleNumber(event.target.value)}
              onBlur={() => void applyNumber(draftRef.current)}
              onKeyDown={(event) => {
                if (event.key === 'Enter') {
                  event.preventDefault()
                  void applyNumber(draftRef.current)
                }
              }}
              className="w-[calc(var(--space)*30)] text-right tabular-nums"
            />
            {unit ? <span className="text-xs-ui text-tertiary">{unit}</span> : null}
            <SaveHint status={status} />
          </div>
          {error ? <span className="text-xs-ui text-[var(--diff-del)]">{error}</span> : null}
        </div>
      )}
    </LabeledRow>
  )
}

export function AgentPage() {
  const settings = useSessionStore((state) => state.settings)
  const active = useSessionStore((state) => state.activeSessionId)
  const groups = useMemo(() => {
    const map = new Map<string, SettingView[]>()
    for (const setting of settings?.settings ?? []) {
      map.set(setting.group, [...(map.get(setting.group) ?? []), setting])
    }
    return [...map.entries()]
  }, [settings])

  if (!active) {
    return <Empty>Open a session to edit its runtime options.</Empty>
  }
  if (!settings) {
    return <Empty>The runtime option registry is unavailable for this session.</Empty>
  }

  if (groups.length === 0) {
    return <Empty>No runtime options are exposed for this session.</Empty>
  }

  return (
    <div>
      <p className="mb-[var(--gap-3)] max-w-[calc(var(--space)*160)] text-sm-ui leading-[1.45] text-secondary">
        {t.runtimeSettingsHint}
      </p>
      {groups.map(([group, rows]) => (
        <PageSection key={group} title={settingGroupMeta[group] ?? humanize(group)}>
          {rows.map((setting) => (
            <RuntimeSetting key={setting.key} setting={setting} />
          ))}
        </PageSection>
      ))}
    </div>
  )
}

export function PermissionsPage() {
  const setPermissionMode = useSessionStore((state) => state.setPermissionMode)
  const mode = useSessionStore(permissionModeOf) ?? 'auto'
  return (
    <div>
      <PageSection title={t.permissions} description="Approval behavior for tool calls in this session.">
        <LabeledRow label={t.permissionMode} description="Applies to the active session immediately.">
          <Select
            value={mode}
            onChange={(value) => void setPermissionMode(value as never)}
            options={PERMISSION_MODES.map((entry) => ({
              value: entry.value,
              label: entry.label,
            }))}
            className="w-[calc(var(--space)*55)]"
          />
        </LabeledRow>
        {PERMISSION_MODES.map((entry) => (
          <div
            key={entry.value}
            className={cn(
              'flex items-start justify-between gap-[var(--gap-3)] border-b border-subtle py-[var(--gap-2)] last:border-b-0',
              entry.value === mode && 'text-primary',
            )}
          >
            <div>
              <div className="text-sm-ui font-medium text-primary">{entry.label}</div>
              <div className="text-xs-ui text-secondary">{entry.description}</div>
            </div>
            {entry.value === mode ? (
              <span className="rounded-full border border-[var(--accent-focus)] px-[var(--gap-2)] py-[calc(var(--space)*0.25)] text-xs-ui text-[var(--accent-focus)]">
                Current
              </span>
            ) : null}
          </div>
        ))}
      </PageSection>
      <PageSection title={t.dangerZone}>
        <div className="rounded-[var(--r-md)] border border-[var(--diff-del)]/30 bg-[var(--diff-del-bg)] p-[var(--gap-3)] text-sm-ui leading-[1.45] text-secondary">
          {t.bypassWarning}
        </div>
      </PageSection>
    </div>
  )
}

export function ConnectorsPage() {
  const servers = useSessionStore(
    (state) =>
      state.activeSessionId
        ? state.snapshots[state.activeSessionId]?.diagnostics.mcp_servers
        : undefined,
  ) ?? []
  if (servers.length === 0) {
    return (
      <div>
        <PageSection title={t.connectors} description="MCP servers configured for the active session.">
          <Empty>{t.noConnectors}</Empty>
        </PageSection>
      </div>
    )
  }
  return (
    <div>
      <PageSection title={t.connectors} description="MCP servers configured for the active session.">
        {servers.map((server) => (
          <div
            key={server.name}
            className="flex items-start justify-between gap-[var(--gap-3)] border-b border-subtle py-[var(--gap-2)] last:border-b-0"
          >
            <div className="min-w-0">
              <div className="truncate text-sm-ui font-medium text-primary">{server.name}</div>
              <div className="text-xs-ui text-secondary">
                {server.tools} tools · sandbox {server.sandbox}
                {server.error ? ` · ${server.error}` : ''}
              </div>
            </div>
            <span
              className={cn(
                'shrink-0 rounded-full px-[var(--gap-2)] py-[calc(var(--space)*0.25)] text-xs-ui',
                server.connected
                  ? 'bg-[var(--diff-add-bg)] text-[var(--diff-add)]'
                  : 'bg-[var(--diff-del-bg)] text-[var(--diff-del)]',
              )}
            >
              {server.state}
            </span>
          </div>
        ))}
      </PageSection>
    </div>
  )
}

export function PluginsPage() {
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const plugins = snapshot?.diagnostics.plugins ?? ''
  return (
    <div>
      <PageSection title={t.plugins} description="Plugins loaded for the active session.">
        {plugins && !/^0\b/.test(plugins) ? (
          <div className="text-sm-ui text-secondary">{plugins}</div>
        ) : (
          <Empty>{t.noPlugins}</Empty>
        )}
      </PageSection>
    </div>
  )
}

function InfoRow({ label, value }: { label: string; value: React.ReactNode }) {
  return (
    <div className="flex items-start justify-between gap-[var(--gap-3)] border-b border-subtle py-[var(--gap-2)] last:border-b-0">
      <span className="text-sm-ui text-secondary">{label}</span>
      <span className="max-w-[60%] truncate text-right font-mono text-xs-ui text-primary">
        {value ?? '—'}
      </span>
    </div>
  )
}

export function SystemPage() {
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const cwd = useSessionStore((state) => state.cwd)
  const sessionRoot = useSessionStore((state) => state.sessionRoot)
  const diagnostics = snapshot?.diagnostics
  return (
    <div>
      <PageSection title={t.system} description="Read-only facts about this computer and workspace.">
        <InfoRow label={t.workspaceLabel} value={diagnostics?.workspace ?? cwd} />
        <InfoRow label={t.sessionRoot} value={diagnostics?.session_root ?? sessionRoot} />
        <InfoRow label={t.permissionLabel} value={diagnostics?.permission_mode} />
        <InfoRow label="Sandbox" value={diagnostics?.sandbox_mode} />
        <InfoRow label="Sandbox read" value={diagnostics?.sandbox_read} />
        <InfoRow label="Sandbox network" value={diagnostics?.sandbox_network} />
        <InfoRow label="Workspace trusted" value={diagnostics ? String(diagnostics.workspace_trusted) : undefined} />
        <InfoRow label="Read-only" value={diagnostics ? String(diagnostics.read_only) : undefined} />
        <InfoRow label="Locale" value={diagnostics?.locale} />
        <InfoRow
          label="Disk free"
          value={
            diagnostics?.disk_free_bytes
              ? `${(diagnostics.disk_free_bytes / 1024 ** 3).toFixed(1)} GB`
              : undefined
          }
        />
      </PageSection>
    </div>
  )
}

export function DeveloperPage() {
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const version = useSessionStore((state) => state.version)
  const diagnostics = snapshot?.diagnostics
  return (
    <div>
      <PageSection title={t.developer} description="Diagnostics for the active session.">
        <InfoRow label="Version" value={version} />
        <InfoRow label="Session" value={snapshot?.session_id} />
        <InfoRow label="Provider" value={diagnostics?.provider} />
        <InfoRow label="Model" value={diagnostics?.model} />
        <InfoRow label="Base URL" value={diagnostics?.base_url} />
        <InfoRow label="Credential" value={diagnostics ? String(diagnostics.credential_present) : undefined} />
        <InfoRow label="Policy source" value={diagnostics?.policy_source} />
        <InfoRow label="Policy rules" value={diagnostics?.policy_rules} />
        <InfoRow label="Trace" value={diagnostics?.trace_path} />
        <InfoRow label="MCP" value={diagnostics?.mcp} />
        <InfoRow label="Plugins" value={diagnostics?.plugins} />
      </PageSection>
    </div>
  )
}

export function sessionModelLabel(): string {
  const snapshot = useSessionStore.getState().activeSessionId
    ? useSessionStore.getState().snapshots[useSessionStore.getState().activeSessionId!]
    : undefined
  const fallback = useSessionStore.getState().defaultModel
  const selection = selectionOf(snapshot?.selection, fallback)
  return `${modelLabel(snapshot?.catalog, selection)} · ${providerLabel(
    snapshot?.catalog,
    selection,
    snapshot?.diagnostics.provider,
  )}`
}
