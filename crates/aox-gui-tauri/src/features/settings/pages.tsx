import { useEffect, useMemo, useRef, useState } from 'react'
import {
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Eye,
  EyeOff,
  Plus,
  RotateCcw,
  Trash2,
  X,
} from 'lucide-react'
import type {
  MarketPluginView,
  McpConfigView,
  McpOAuthView,
  McpServerView,
  PermissionMode,
  PermissionRuleView,
  PluginView,
  ProviderCatalogView,
  ProviderModelInput,
  ProviderTestView,
  ProviderView,
  ScannedModelView,
  SettingView,
  SettingValue,
  UpdateInfoView,
  AgentDefaultsView,
  SkillView,
  CommandView,
  FontFamilyView,
} from '../../backend/types'
import { backend } from '../../backend'
import { BypassConfirm } from '../../components/ui/BypassConfirm'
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
import { settingGroupMeta, settingMeta, tr } from '../../i18n'
import { useDockStore } from '../dock/dockStore'
import {
  activePalette,
  COLOR_TOKENS,
  DEFAULT_THEME,
  DENSITY_PRESETS,
  resolvedMode,
  useThemeStore,
  type ColorToken,
} from '../../core/theme'
import { CODE_THEMES, highlightPreview } from '../../lib/shiki'
import {
  PERMISSION_MODES,
  effortLabel,
  formatTokens,
  modelLabel,
  normalizeEffortValue,
  providerLabel,
  selectionOf,
} from '../../lib/catalog'
import { ReasoningEffortPicker } from '../composer/StatusMenus'
import { effectivePermissionMode, useSessionStore } from '../../stores/sessionStore'
import { usePrefsStore } from '../../stores/prefsStore'
import { useUiStore } from '../../stores/uiStore'
import { confirmDialog } from '../../stores/dialogStore'
import { useCopy } from '../../lib/useCopy'
import { loadSystemFonts } from '../../lib/fonts'
import { FontPicker } from '../../components/ui/FontPicker'
import {
  LOCALE_STORAGE_KEY,
  t,
  uiLocale,
  type UiLocale,
} from '../../i18n'

function localizeDiagnosticCount(value: string | undefined): string | undefined {
  if (!value) return value
  const match = /^(\d+) (server|plugin)s?$/.exec(value)
  if (!match) return value
  return match[2] === 'server'
    ? tr("{count} servers", { count: match[1] })
    : tr("{count} plugins", { count: match[1] })
}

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
  const version = useSessionStore((state) => state.version)
  const savedEndpoint = usePrefsStore((state) => state.updateEndpoint)
  const savedPubkey = usePrefsStore((state) => state.updatePubkey)
  const setUpdateConfig = usePrefsStore((state) => state.setUpdateConfig)
  const [localeError, setLocaleError] = useState<string | null>(null)
  const [endpoint, setEndpoint] = useState(savedEndpoint)
  const [pubkey, setPubkey] = useState(savedPubkey)
  const [updateInfo, setUpdateInfo] = useState<UpdateInfoView | null>(null)
  const [updateError, setUpdateError] = useState<string | null>(null)
  const [checkingUpdate, setCheckingUpdate] = useState(false)
  const [updateChecked, setUpdateChecked] = useState(false)

  const checkForUpdate = async () => {
    setUpdateError(null)
    setUpdateInfo(null)
    setUpdateConfig(endpoint.trim(), pubkey.trim())
    setCheckingUpdate(true)
    try {
      setUpdateInfo(await backend.checkUpdate(endpoint.trim(), pubkey.trim()))
      setUpdateChecked(true)
    } catch (error) {
      setUpdateError(String(error))
    } finally {
      setCheckingUpdate(false)
    }
  }

  const installAvailableUpdate = async () => {
    setUpdateError(null)
    try {
      await backend.installUpdate(endpoint.trim(), pubkey.trim())
      useSessionStore
        .getState()
        .notify('info', tr("Update installed. Restart AOX if the app did not restart itself."))
    } catch (error) {
      setUpdateError(String(error))
    }
  }

  const changeLocale = async (next: UiLocale) => {
    setLocaleError(null)
    localStorage.setItem(LOCALE_STORAGE_KEY, next)
    try {
      await backend.setUiLocale(next)
    } catch (error) {
      setLocaleError(String(error))
      return
    }
    window.location.reload()
  }

  return (
    <div>
      <PageSection
        title={t.general}
        description={tr("Application-wide preferences. Everything visual is controlled from Appearance.")}
      >
        <LabeledRow
          label={t.theme}
          description={tr("Follow the operating system or pin a theme. The choice applies immediately.")}
        >
          <Segmented
            value={config.mode}
            onChange={(mode) => update({ mode })}
            options={[
              { value: 'dark', label: tr("Dark") },
              { value: 'light', label: tr("Light") },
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
          description={tr("Writes ui.locale in the AOX config and reloads the window.")}
        >
          <div className="flex flex-col items-end gap-[var(--gap-1)]">
            <Segmented
              value={uiLocale}
              onChange={(value) => void changeLocale(value as UiLocale)}
              options={[
                { value: 'en-US', label: tr("English") },
                { value: 'zh-CN', label: '简体中文' },
              ]}
            />
            {localeError ? (
              <span className="text-xs-ui text-[var(--diff-del)]">{localeError}</span>
            ) : null}
          </div>
        </LabeledRow>
        <LabeledRow label={tr("Version")}>
          <span className="text-sm-ui text-secondary">{version || tr("Not available")}</span>
        </LabeledRow>
        <LabeledRow
          label={tr("Pane layout")}
          description={tr("Move and split panes freely. This restores the default arrangement.")}
        >
          <Button size="sm" onClick={requestReset}>
            <RotateCcw size={13} /> {tr("Reset layout")}
          </Button>
        </LabeledRow>
      </PageSection>
      <PageSection
        title={tr("Updates")}
        description={tr("Point AOX at a Tauri update manifest and the matching public key. Release artifacts are verified before installation.")}
      >
        <div className="flex flex-col gap-[var(--gap-1)]">
          <Input
            value={endpoint}
            onChange={(event) => setEndpoint(event.target.value)}
            placeholder="https://releases.example.com/aox/{{target}}/{{current_version}}"
            aria-label={tr("Update endpoint")}
          />
          <Input
            value={pubkey}
            onChange={(event) => setPubkey(event.target.value)}
            placeholder={tr("Minisign public key")}
            aria-label={tr("Update public key")}
            className="font-mono text-xs-ui"
          />
        </div>
        <div className="mt-[var(--gap-2)] flex flex-wrap items-center gap-[var(--gap-1)]">
          <Button
            size="sm"
            disabled={checkingUpdate || !endpoint.trim() || !pubkey.trim()}
            onClick={() => void checkForUpdate()}
          >
            {checkingUpdate ? tr("Checking…") : tr("Check for updates")}
          </Button>
          <Button size="sm" variant="ghost" onClick={() => setUpdateConfig(endpoint.trim(), pubkey.trim())}>
            {tr("Save update config")}
          </Button>
          {updateInfo ? (
            <>
              <span className="text-xs-ui text-[var(--diff-add)]">
                {tr("{version} is available (current {current})", {
                  version: updateInfo.version,
                  current: updateInfo.current_version,
                })}
              </span>
              <Button size="sm" variant="primary" onClick={() => void installAvailableUpdate()}>
                {tr("Install update")}
              </Button>
            </>
          ) : null}
          {checkingUpdate ? null : updateInfo === null && !updateError ? (
            <span className="text-xs-ui text-tertiary">
              {updateChecked ? tr("AOX is up to date.") : tr("No update has been checked yet.")}
            </span>
          ) : null}
        </div>
        {updateInfo?.body ? (
          <pre className="mt-[var(--gap-1)] max-h-[calc(var(--space)*50)] overflow-y-auto whitespace-pre-wrap rounded-[var(--r-sm)] border border-subtle bg-canvas p-[var(--gap-2)] text-xs-ui text-secondary">
            {updateInfo.body}
          </pre>
        ) : null}
        {updateError ? (
          <div className="mt-[var(--gap-1)] text-xs-ui text-[var(--diff-del)]">{updateError}</div>
        ) : null}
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
    title: tr("Surfaces"),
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
  { title: tr("Borders"), tokens: ['border-subtle', 'border-default', 'border-strong'] },
  { title: tr("Text"), tokens: ['text-primary', 'text-secondary', 'text-tertiary'] },
  { title: tr("Accents"), tokens: ['accent-focus', 'accent-mode', 'brand'] },
  { title: tr("Diff"), tokens: ['diff-add', 'diff-del', 'diff-add-bg', 'diff-del-bg'] },
  {
    title: tr("Context"),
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
  { title: tr("Effects"), tokens: ['shadow-popover'] },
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
        aria-label={tr("{token} value", { token })}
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
  const [fonts, setFonts] = useState<FontFamilyView[]>([])
  const [fontsLoading, setFontsLoading] = useState(true)
  const [fontsError, setFontsError] = useState<string | null>(null)
  const mode = resolvedMode(config.mode)
  const palette = activePalette(config)

  useEffect(() => {
    let mounted = true
    void loadSystemFonts()
      .then((families) => {
        if (mounted) setFonts(families)
      })
      .catch((cause) => {
        if (mounted) setFontsError(String(cause))
      })
      .finally(() => {
        if (mounted) setFontsLoading(false)
      })
    return () => {
      mounted = false
    }
  }, [])

  const refreshFonts = () => {
    setFontsLoading(true)
    setFontsError(null)
    void loadSystemFonts(true)
      .then(setFonts)
      .catch((cause) => setFontsError(String(cause)))
      .finally(() => setFontsLoading(false))
  }

  return (
    <div>
      <PageSection
        title={t.codeAppearance}
        description={tr("Code themes apply to transcript code blocks, diffs, and the terminal.")}
      >
        <div className="grid grid-cols-2 gap-[var(--gap-3)]">
          <div>
            <div className="mb-[var(--gap-1)] text-sm-ui font-medium text-primary">{tr("Dark theme")}</div>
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
            <div className="mb-[var(--gap-1)] text-sm-ui font-medium text-primary">{tr("Light theme")}</div>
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
            description={tr("Choose a system or bundled family. Monospaced families are listed first; safe fallbacks are appended automatically.")}
          >
            <FontPicker
              value={config.monoFont}
              fonts={fonts}
              loading={fontsLoading}
              error={fontsError}
              onRefresh={refreshFonts}
              preferMonospaced
              onChange={(family) => update({ monoFont: family })}
              placeholder={t.codeFontPlaceholder}
              ariaLabel={t.font}
              className="w-[calc(var(--space)*60)]"
            />
          </LabeledRow>
          <LabeledRow label={t.fontSize}>
            <Select
              value={String(config.codeSize)}
              onChange={(value) => update({ codeSize: Number(value) })}
              options={[...new Set([11, 12, 13, 14, 15, 16, 18, config.codeSize])]
                .sort((left, right) => left - right)
                .map((size) => ({
                  value: String(size),
                  label: `${size} px${size === DEFAULT_THEME.codeSize ? ` (${t.defaultSize})` : ''}`,
                }))}
              className="w-[calc(var(--space)*40)]"
            />
          </LabeledRow>
        </div>
      </PageSection>

      <PageSection
        title={tr("Typography")}
        description={tr("UI chrome uses the sans family; assistant prose keeps the serif family for Latin text while Chinese text follows the UI font when the prose family has no Chinese glyphs.")}
      >
        <LabeledRow
          label={tr("UI font")}
          description={tr("Applies to the interface; assistant Chinese text uses it when the prose family has no Chinese glyphs.")}
        >
          <FontPicker
            value={config.uiFont}
            fonts={fonts}
            loading={fontsLoading}
            error={fontsError}
            onRefresh={refreshFonts}
            onChange={(family) => update({ uiFont: family })}
            placeholder="Inter Variable"
            ariaLabel={tr("UI font")}
            className="w-[calc(var(--space)*60)]"
          />
        </LabeledRow>
        <LabeledRow label={tr("UI font size")}>
          <Select
            value={String(config.uiSize)}
            onChange={(value) => update({ uiSize: Number(value) })}
            options={[...new Set([12, 13, 14, 15, 16, 17, config.uiSize])]
              .sort((left, right) => left - right)
              .map((size) => ({
                value: String(size),
                label: `${size} px`,
              }))}
            className="w-[calc(var(--space)*35)]"
          />
        </LabeledRow>
        <LabeledRow
          label={tr("Prose font")}
          description={tr("Latin prose uses this family; Chinese text follows the UI font when this family has no Chinese glyphs.")}
        >
          <FontPicker
            value={config.proseFont}
            fonts={fonts}
            loading={fontsLoading}
            error={fontsError}
            onRefresh={refreshFonts}
            onChange={(family) => update({ proseFont: family })}
            placeholder="Source Serif 4 Variable"
            ariaLabel={tr("Prose font")}
            className="w-[calc(var(--space)*60)]"
          />
        </LabeledRow>
        <LabeledRow label={tr("Prose font size")}>
          <Select
            value={String(config.proseSize)}
            onChange={(value) => update({ proseSize: Number(value) })}
            options={[...new Set([13, 14, 15, 16, 17, 18, config.proseSize])]
              .sort((left, right) => left - right)
              .map((size) => ({
                value: String(size),
                label: `${size} px`,
              }))}
            className="w-[calc(var(--space)*35)]"
          />
        </LabeledRow>
      </PageSection>

      <PageSection title={tr("Density and shape")} description={tr("Spacing and corner radii for every surface.")}>
        <LabeledRow label={tr("Density")}>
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
              ariaLabel={tr("Density")}
            />
          </div>
        </LabeledRow>
        <LabeledRow label={tr("Corner radius")}>
          <Slider
            value={config.radius}
            min={2}
            max={16}
            onChange={(value) => update({ radius: value })}
            format={(value) => `${value} px`}
            ariaLabel={tr("Corner radius")}
          />
        </LabeledRow>
      </PageSection>

      <PageSection title={tr("Layout")} description={tr("Window chrome that the shell measures itself.")}>
        <LabeledRow label={tr("Titlebar height")}>
          <Slider
            value={config.titlebarHeight}
            min={28}
            max={56}
            onChange={(value) => update({ titlebarHeight: value })}
            format={(value) => `${value} px`}
            ariaLabel={tr("Titlebar height")}
          />
        </LabeledRow>
        <LabeledRow label={tr("Sidebar width")}>
          <Slider
            value={config.sidebarWidth}
            min={220}
            max={380}
            onChange={(value) => update({ sidebarWidth: value })}
            format={(value) => `${value} px`}
            ariaLabel={tr("Sidebar width")}
          />
        </LabeledRow>
        <LabeledRow label={tr("Composer max width")}>
          <Slider
            value={config.composerMaxWidth}
            min={560}
            max={1200}
            step={10}
            onChange={(value) => update({ composerMaxWidth: value })}
            format={(value) => `${value} px`}
            ariaLabel={tr("Composer max width")}
          />
        </LabeledRow>
        <LabeledRow label={tr("Composer max height")}>
          <Slider
            value={config.composerMaxHeight}
            min={120}
            max={480}
            step={10}
            onChange={(value) => update({ composerMaxHeight: value })}
            format={(value) => `${value} px`}
            ariaLabel={tr("Composer max height")}
          />
        </LabeledRow>
        <LabeledRow label={tr("Chat min width")}>
          <Slider
            value={config.chatMinWidth}
            min={320}
            max={640}
            step={10}
            onChange={(value) => update({ chatMinWidth: value })}
            format={(value) => `${value} px`}
            ariaLabel={tr("Chat min width")}
          />
        </LabeledRow>
      </PageSection>

      <PageSection
        title={tr("Colors")}
        description={tr("Editing the {mode} palette. Switch theme mode in General to edit the other one.", { mode })}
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
            <RotateCcw size={13} /> {tr("Reset colors")}
          </Button>
          <Button size="sm" onClick={() => void copy(exportTheme())}>
            {copied ? <Check size={13} /> : <Copy size={13} />}
            {copied ? t.copied : tr("Copy theme JSON")}
          </Button>
          <Button size="sm" variant="danger" onClick={resetAll}>
            {tr("Reset all appearance")}
          </Button>
        </div>
        <div className="mt-[var(--gap-3)]">
          <div className="mb-[var(--gap-1)] text-xs-ui text-tertiary">
            {tr("Import a theme JSON exported from another AOX window:")}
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
              {tr("Import theme")}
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
  if (status === 'saving') return <span className="text-xs-ui text-tertiary">{tr("Saving…")}</span>
  if (status === 'saved') {
    return (
      <span className="flex items-center gap-[calc(var(--space)*0.75)] text-xs-ui text-[var(--diff-add)]">
        <Check size={12} /> {tr("Saved")}
      </span>
    )
  }
  return <span className="text-xs-ui text-[var(--diff-del)]">{tr("Not saved")}</span>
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
      {tr("Restart required")}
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
          {tr("Reset to default")}
        </Button>
        {dirty ? (
          <Button size="sm" variant="ghost" onClick={() => setDraft(external)}>
            {tr("Revert")}
          </Button>
        ) : null}
        {dirty ? (
          <Button size="sm" variant="primary" onClick={() => void save()}>
            {tr("Save")}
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
      setError(tr("Enter a number"))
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
          ? tr("{low}–{high}", { low, high })
          : low !== null
            ? tr("at least {low}", { low })
            : tr("at most {high}", { high })
      setError(tr("Must be {range}{unit}", { range, unit: duration ? ' s' : '' }))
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
          options={setting.choices.map((choice) => ({
            value: choice,
            label:
              PERMISSION_MODES.find((entry) => entry.value === choice)?.label ??
              tr(humanize(choice)),
          }))}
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

function AgentDefaultsSection() {
  const [defaults, setDefaults] = useState<AgentDefaultsView | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)
  const [saved, setSaved] = useState(false)

  useEffect(() => {
    let cancelled = false
    backend
      .globalAgentDefaults()
      .then((view) => {
        if (!cancelled) setDefaults(view)
      })
      .catch((cause) => {
        if (!cancelled) setError(String(cause))
      })
    return () => {
      cancelled = true
    }
  }, [])

  const update = (patch: Partial<AgentDefaultsView>) => {
    if (!defaults) return
    setDefaults({ ...defaults, ...patch })
    setSaved(false)
  }

  const save = async () => {
    if (!defaults) return
    setSaving(true)
    setError(null)
    try {
      setDefaults(await backend.globalSaveAgentDefaults(defaults))
      setSaved(true)
      useSessionStore.getState().notify('info', tr("Agent defaults saved to the user config."))
    } catch (cause) {
      setError(String(cause))
    } finally {
      setSaving(false)
    }
  }

  return (
    <PageSection
      title={tr("Saved defaults")}
      description={tr("Global defaults written to the user config. New sessions use them; an open session keeps its runtime values until changed.")}
    >
      {!defaults ? (
        <Empty>{error ?? tr("Loading agent defaults…")}</Empty>
      ) : (
        <>
          <LabeledRow label={tr("Maximum steps")} description={tr("Steps allowed per turn.")}>
            <Input
              type="number"
              value={defaults.max_steps}
              onChange={(event) => update({ max_steps: Number(event.target.value) })}
              className="w-[calc(var(--space)*30)] text-right tabular-nums"
            />
          </LabeledRow>
          <LabeledRow label={tr("Maximum retries")} description={tr("Retries for a failed model request.")}>
            <Input
              type="number"
              value={defaults.max_retries}
              onChange={(event) => update({ max_retries: Number(event.target.value) })}
              className="w-[calc(var(--space)*30)] text-right tabular-nums"
            />
          </LabeledRow>
          <LabeledRow label={tr("Idle timeout (ms)")} description={tr("Silence before a model request is aborted.")}>
            <Input
              type="number"
              value={defaults.idle_timeout_ms}
              onChange={(event) => update({ idle_timeout_ms: Number(event.target.value) })}
              className="w-[calc(var(--space)*30)] text-right tabular-nums"
            />
          </LabeledRow>
          <LabeledRow label={tr("System prompt")} description={tr("Empty uses the built-in sectioned prompt.")}>
            <textarea
              value={defaults.system_prompt ?? ''}
              onChange={(event) =>
                update({ system_prompt: event.target.value.trim() ? event.target.value : null })
              }
              rows={3}
              className="w-[calc(var(--space)*140)] rounded-[var(--r-sm)] border border-border bg-raised p-[var(--gap-2)] text-sm-ui text-primary focus:border-[var(--accent-focus)]"
            />
          </LabeledRow>
          <LabeledRow label={tr("Auto-compaction")} description={tr("Summarize old history before the window fills.")}>
            <Switch
              checked={defaults.compaction_enabled}
              onCheckedChange={(checked) => update({ compaction_enabled: checked })}
              ariaLabel={tr("Auto-compaction")}
            />
          </LabeledRow>
          <LabeledRow label={tr("Compaction trigger tokens")} description={tr("Empty uses the model window.")}>
            <Input
              type="number"
              value={defaults.compaction_trigger_tokens ?? ''}
              onChange={(event) =>
                update({
                  compaction_trigger_tokens:
                    event.target.value === '' ? null : Number(event.target.value),
                })
              }
              className="w-[calc(var(--space)*30)] text-right tabular-nums"
            />
          </LabeledRow>
          <LabeledRow label={tr("Compaction retain percent")} description={tr("Share of the window kept after compaction.")}>
            <Input
              type="number"
              value={defaults.compaction_retain_percent}
              onChange={(event) =>
                update({ compaction_retain_percent: Number(event.target.value) })
              }
              className="w-[calc(var(--space)*30)] text-right tabular-nums"
            />
          </LabeledRow>
          <LabeledRow label={tr("Compaction summary tokens")} description={tr("Output budget for the summary request.")}>
            <Input
              type="number"
              value={defaults.compaction_max_summary_tokens}
              onChange={(event) =>
                update({ compaction_max_summary_tokens: Number(event.target.value) })
              }
              className="w-[calc(var(--space)*30)] text-right tabular-nums"
            />
          </LabeledRow>
          <div className="flex items-center justify-end gap-[var(--gap-2)] border-t border-subtle py-[var(--gap-2)]">
            {saved ? <span className="text-xs-ui text-[var(--diff-add)]">{tr("Saved")}</span> : null}
            {error ? <span className="text-xs-ui text-[var(--diff-del)]">{error}</span> : null}
            <Button size="sm" variant="primary" disabled={saving} onClick={() => void save()}>
              {saving ? tr("Saving…") : tr("Save defaults")}
            </Button>
          </div>
        </>
      )}
    </PageSection>
  )
}

export function AgentPage() {
  const settings = useSessionStore((state) => state.settings)
  const active = useSessionStore((state) => state.activeSessionId)
  const saveAgentDefaults = useSessionStore((state) => state.saveAgentDefaults)
  const groups = useMemo(() => {
    const map = new Map<string, SettingView[]>()
    for (const setting of settings?.settings ?? []) {
      map.set(setting.group, [...(map.get(setting.group) ?? []), setting])
    }
    return [...map.entries()]
  }, [settings])

  return (
    <div>
      <AgentDefaultsSection />
      {!active ? (
        <PageSection title={tr("Session runtime")}>
          <Empty>{tr("Open a session to edit its live runtime options.")}</Empty>
        </PageSection>
      ) : !settings ? (
        <PageSection title={tr("Session runtime")}>
          <Empty>{tr("The runtime option registry is unavailable for this session.")}</Empty>
        </PageSection>
      ) : groups.length === 0 ? (
        <PageSection title={tr("Session runtime")}>
          <Empty>{tr("No runtime options are exposed for this session.")}</Empty>
        </PageSection>
      ) : (
        <>
          <PageSection title={tr("Session runtime")} description={t.runtimeSettingsHint}>
            <div className="flex items-center gap-[var(--gap-2)] pb-[var(--gap-2)]">
              <Button size="sm" onClick={() => void saveAgentDefaults()}>
                {tr("Save live values as default")}
              </Button>
              <span className="text-xs-ui text-tertiary">
                {tr("Writes the active session's runtime values into the user config.")}
              </span>
            </div>
            {groups.map(([group, rows]) => (
              <div key={group}>
                <div className="mt-[var(--gap-3)] text-xs-ui font-medium uppercase tracking-[0.04em] text-tertiary">
                  {settingGroupMeta[group] ?? humanize(group)}
                </div>
                {rows.map((setting) => (
                  <RuntimeSetting key={setting.key} setting={setting} />
                ))}
              </div>
            ))}
          </PageSection>
        </>
      )}
    </div>
  )
}

export function PermissionsPage() {
  const setPermissionMode = useSessionStore((state) => state.setPermissionMode)
  const mode = useSessionStore(effectivePermissionMode)
  const active = useSessionStore((state) => state.activeSessionId)
  const running = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId]?.status === 'running' : false,
  )
  const [pendingBypass, setPendingBypass] = useState(false)
  const [rules, setRules] = useState<PermissionRuleView[]>([])
  const [ruleText, setRuleText] = useState('')
  const [ruleBehavior, setRuleBehavior] = useState<'allow' | 'ask' | 'deny'>('allow')

  const refreshRules = async () => {
    if (!active) return
    try {
      setRules(await backend.permissionRules(active))
    } catch {
      setRules([])
    }
  }

  useEffect(() => {
    void refreshRules()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active])
  const choose = (value: string) => {
    if (value === 'bypass_permissions' && mode !== 'bypass_permissions') {
      setPendingBypass(true)
      return
    }
    void setPermissionMode(value as PermissionMode, value === 'bypass_permissions')
  }
  return (
    <div>
      <PageSection title={t.permissions} description={tr("Approval behavior for tool calls in this session.")}>
        <LabeledRow label={t.permissionMode} description={tr("Applies to the active session immediately.")}>
          <Select
            value={mode}
            onChange={choose}
            disabled={running}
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
                {tr("Current")}
              </span>
            ) : null}
          </div>
        ))}
      </PageSection>
      <PageSection title={tr("Rules")} description={tr("Session rules win over config rules; config rules stay read-only here.")}>
        {!active ? (
          <Empty>{tr("Open a session to manage rules.")}</Empty>
        ) : (
          <>
            <div className="mb-[var(--gap-2)] flex items-center gap-[var(--gap-1)]">
              <Select
                value={ruleBehavior}
                onChange={(value) => setRuleBehavior(value as 'allow' | 'ask' | 'deny')}
                options={[
                  { value: 'allow', label: tr("Allow") },
                  { value: 'ask', label: tr("Ask") },
                  { value: 'deny', label: tr("Deny") },
                ]}
                className="w-[calc(var(--space)*24)]"
              />
              <Input
                placeholder={tr("Tool or Tool(pattern)")}
                value={ruleText}
                onChange={(event) => setRuleText(event.target.value)}
                className="min-w-0 flex-1"
              />
              <Button
                size="sm"
                variant="primary"
                disabled={!ruleText.trim()}
                onClick={() => {
                  if (!active) return
                  void backend
                    .addPermissionRule(active, ruleBehavior, ruleText.trim())
                    .then(() => {
                      setRuleText('')
                      return refreshRules()
                    })
                }}
              >
                {tr("Add rule")}
              </Button>
            </div>
            {rules.length === 0 ? <Empty>{tr("No permission rules.")}</Empty> : null}
            {rules.map((rule) => (
              <div
                key={`${rule.source}-${rule.text}-${rule.behavior}`}
                className="flex items-center gap-[var(--gap-2)] border-b border-subtle py-[var(--gap-1)] last:border-b-0"
              >
                <span className="w-[calc(var(--space)*18)] shrink-0 text-xs-ui uppercase text-tertiary">
                  {tr(rule.source)}
                </span>
                <span className="w-[calc(var(--space)*12)] shrink-0 text-xs-ui text-secondary">
                  {tr(rule.behavior)}
                </span>
                <span className="min-w-0 flex-1 truncate font-mono text-xs-ui text-primary">
                  {rule.text}
                </span>
                {rule.removable ? (

                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => {
                      if (!active) return
                      void backend
                        .removePermissionRule(active, rule.text)
                        .then(refreshRules)
                    }}
                  >
                    {tr("Remove")}
                  </Button>
                ) : null}
              </div>
            ))}
          </>
        )}
      </PageSection>

      <PageSection title={t.dangerZone}>
        <div className="rounded-[var(--r-md)] border border-[var(--diff-del)]/30 bg-[var(--diff-del-bg)] p-[var(--gap-3)] text-sm-ui leading-[1.45] text-secondary">
          {t.bypassWarning}
        </div>
      </PageSection>
      <BypassConfirm
        open={pendingBypass}
        onOpenChange={setPendingBypass}
        onConfirm={() => void setPermissionMode('bypass_permissions', true)}
      />
    </div>
  )
}

type DraftModel = {
  model: string
  displayName: string
  contextWindow: string
  maxOutputTokens: string
  imageInput: boolean
  defaultReasoning: string
  expanded: boolean
}

function protocolFromKind(kind: string): 'anthropic' | 'openai' {
  return kind === 'anthropic' || kind === 'anthropic-oauth' ? 'anthropic' : 'openai'
}

function draftModelFromScan(scanned: ScannedModelView): DraftModel {
  return {
    model: scanned.id,
    displayName: scanned.display_name ?? '',
    contextWindow: scanned.context_window ? String(scanned.context_window) : '',
    maxOutputTokens: scanned.max_output_tokens ? String(scanned.max_output_tokens) : '',
    imageInput: scanned.image_input ?? true,
    defaultReasoning: normalizeEffortValue(
      scanned.reasoning_efforts?.includes('high')
        ? 'high'
        : scanned.reasoning_efforts?.[0] ?? 'high',
    ),
    expanded: false,
  }
}

function toProviderModelInput(entry: DraftModel): ProviderModelInput {
  const ctx = Number(entry.contextWindow)
  const out = Number(entry.maxOutputTokens)
  return {
    model: entry.model.trim(),
    displayName: entry.displayName.trim() || undefined,
    contextWindow: Number.isFinite(ctx) && ctx > 0 ? Math.floor(ctx) : undefined,
    maxOutputTokens: Number.isFinite(out) && out > 0 ? Math.floor(out) : undefined,
    imageInput: entry.imageInput,
    reasoningEfforts: ['low', 'medium', 'high', 'xhigh', 'max'],
    defaultReasoning: normalizeEffortValue(entry.defaultReasoning),
  }
}

export function ProvidersPage() {
  const active = useSessionStore((state) => state.activeSessionId)
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const appCatalog = useSessionStore((state) => state.catalog)
  const testProvider = useSessionStore((state) => state.testProvider)
  const [globalCatalog, setGlobalCatalog] = useState<ProviderCatalogView | undefined>(appCatalog)
  const [loading, setLoading] = useState(true)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [result, setResult] = useState<ProviderTestView | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)

  // Simplified Add Provider form
  const [protocol, setProtocol] = useState<'anthropic' | 'openai'>('anthropic')
  const [baseUrl, setBaseUrl] = useState('')
  const [apiKey, setApiKey] = useState('')
  const [showKey, setShowKey] = useState(false)
  const [displayName, setDisplayName] = useState('')
  const [manualModel, setManualModel] = useState('')
  const [draftModels, setDraftModels] = useState<DraftModel[]>([])
  const [scannedModels, setScannedModels] = useState<ScannedModelView[]>([])
  const [scanFilter, setScanFilter] = useState('')
  const [scanning, setScanning] = useState(false)
  const [savingProvider, setSavingProvider] = useState(false)
  const [makeDefault, setMakeDefault] = useState(true)

  // Existing provider edit & scan state
  const [editingProvider, setEditingProvider] = useState<{
    id: string
    protocol: 'anthropic' | 'openai'
    displayName: string
    baseUrl: string
    apiKey: string
    showKey: boolean
  } | null>(null)
  const [providerScan, setProviderScan] = useState<{
    providerId: string
    models: ScannedModelView[]
    filter: string
  } | null>(null)
  const [scanningProviderId, setScanningProviderId] = useState<string | null>(null)
  const [addingModelFor, setAddingModelFor] = useState<Record<string, string>>({})
  const [modelEdit, setModelEdit] = useState<{
    provider: string
    key: string
    model: string
    displayName: string
    contextWindow: string
    maxOutputTokens: string
    imageInput: boolean
    defaultReasoning: string
  } | null>(null)

  const catalog = globalCatalog ?? snapshot?.catalog ?? appCatalog

  const applyCatalog = (view: ProviderCatalogView) => {
    setGlobalCatalog(view)
    setLoadError(null)
    useSessionStore.setState({ catalog: view })
    if (active) {
      void useSessionStore.getState().reloadCatalog()
    }
  }

  const refreshGlobal = async () => {
    setLoading(true)
    setLoadError(null)
    try {
      const view = await backend.globalProviders()
      applyCatalog(view)
    } catch (cause) {
      setLoadError(String(cause))
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    let cancelled = false
    setLoading(true)
    backend
      .globalProviders()
      .then((view) => {
        if (!cancelled) {
          setGlobalCatalog(view)
          setLoadError(null)
        }
      })
      .catch((cause) => {
        if (!cancelled) setLoadError(String(cause))
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [])

  const runTest = async (provider: string) => {
    if (!active) {
      setError(tr("Open a session to run a live provider connection test. Editing remains global."))
      return
    }
    setBusy(provider)
    setError(null)
    try {
      setResult(await testProvider(provider))
    } catch (cause) {
      setError(String(cause))
    } finally {
      setBusy(null)
    }
  }

  const scanNewModels = async () => {
    setError(null)
    setNotice(null)
    setScanning(true)
    try {
      const found = await backend.globalProviderScanModels({
        protocol,
        baseUrl: baseUrl.trim() || undefined,
        apiKey: apiKey.trim() || undefined,
      })
      setScannedModels(found)
      setScanFilter('')
      setNotice(
        found.length > 0
          ? tr("Scanned {count} models.", { count: found.length })
          : tr("No models returned by endpoint."),
      )
    } catch (cause) {
      setError(String(cause))
    } finally {
      setScanning(false)
    }
  }

  const addDraftModel = (entry: DraftModel) => {
    const id = entry.model.trim()
    if (!id) return
    setDraftModels((current) => {
      if (current.some((item) => item.model === id)) return current
      return [...current, { ...entry, model: id }]
    })
  }

  const toggleScannedDraftModel = (scanned: ScannedModelView) => {
    setDraftModels((current) => {
      const exists = current.some((item) => item.model === scanned.id)
      if (exists) {
        return current.filter((item) => item.model !== scanned.id)
      }
      return [...current, draftModelFromScan(scanned)]
    })
  }

  const addManualDraftModel = () => {
    const trimmed = manualModel.trim()
    if (!trimmed) return
    addDraftModel({
      model: trimmed,
      displayName: '',
      contextWindow: '',
      maxOutputTokens: '',
      imageInput: true,
      defaultReasoning: 'high',
      expanded: false,
    })
    setManualModel('')
  }

  const saveNewProvider = async () => {
    const pendingManual = manualModel.trim()
    const combined =
      pendingManual && !draftModels.some((entry) => entry.model === pendingManual)
        ? [
            ...draftModels,
            {
              model: pendingManual,
              displayName: '',
              contextWindow: '',
              maxOutputTokens: '',
              imageInput: true,
              defaultReasoning: 'high',
              expanded: false,
            },
          ]
        : draftModels
    setError(null)
    setNotice(null)
    setSavingProvider(true)
    try {
      const view = await backend.globalProviderSave({
        protocol,
        displayName: displayName.trim() || undefined,
        baseUrl: baseUrl.trim() || undefined,
        apiKey: apiKey.trim() || undefined,
        models: combined.map(toProviderModelInput),
        makeDefault,
      })
      applyCatalog(view)
      setBaseUrl('')
      setApiKey('')
      setDisplayName('')
      setManualModel('')
      setDraftModels([])
      setScannedModels([])
      setNotice(tr("Provider settings saved."))
    } catch (cause) {
      setError(String(cause))
    } finally {
      setSavingProvider(false)
    }
  }

  const scanExistingProvider = async (provider: ProviderView) => {
    setError(null)
    setNotice(null)
    setScanningProviderId(provider.id)
    try {
      const found = await backend.globalProviderScanModels({
        protocol: protocolFromKind(provider.kind),
        baseUrl: provider.base_url,
        providerId: provider.id,
      })
      setProviderScan({ providerId: provider.id, models: found, filter: '' })
      setNotice(
        found.length > 0
          ? tr("Scanned {count} models.", { count: found.length })
          : tr("No models returned by endpoint."),
      )
    } catch (cause) {
      setError(String(cause))
    } finally {
      setScanningProviderId(null)
    }
  }

  const addModelToExistingProvider = async (
    providerId: string,
    input: ProviderModelInput,
  ) => {
    setError(null)
    setNotice(null)
    try {
      const view = await backend.globalUpdateModel({
        provider: providerId,
        key: input.model,
        model: input.model,
        displayName: input.displayName,
        contextWindow: input.contextWindow,
        maxOutputTokens: input.maxOutputTokens,
        imageInput: input.imageInput,
        reasoningEfforts: input.reasoningEfforts ?? ['low', 'medium', 'high', 'xhigh', 'max'],
        defaultReasoning: input.defaultReasoning ?? 'high',
      })
      applyCatalog(view)
      setNotice(tr("Provider settings saved."))
    } catch (cause) {
      setError(String(cause))
    }
  }

  const filteredDraftScanned = scannedModels.filter((item) => {
    const q = scanFilter.trim().toLowerCase()
    if (!q) return true
    return (
      item.id.toLowerCase().includes(q) ||
      (item.display_name ?? '').toLowerCase().includes(q)
    )
  })

  return (
    <div>
      <PageSection
        title={tr("Providers")}
        description={tr("Global user configuration. These providers apply to new sessions and can be edited without opening a conversation; credentials are never echoed back.")}
      >
        <div className="mb-[var(--gap-3)] flex justify-end">
          <Button
            size="sm"
            variant="ghost"
            onClick={() => void refreshGlobal()}
          >
            {tr("Reload catalog")}
          </Button>
        </div>

        {loadError ? (
          <div className="mb-[var(--gap-3)] flex items-center justify-between gap-[var(--gap-2)] rounded-[var(--r-md)] border border-[var(--diff-del)]/40 bg-[var(--diff-del-bg)] p-[var(--gap-2)] text-xs-ui text-[var(--diff-del)]">
            <span className="min-w-0 flex-1">
              {tr("Failed to load providers: {error}", { error: loadError })}
            </span>
            <Button size="sm" variant="ghost" onClick={() => void refreshGlobal()}>
              {tr("Retry")}
            </Button>
          </div>
        ) : null}

        <div className="mb-[var(--gap-4)] rounded-[var(--r-md)] border border-subtle p-[var(--gap-3)]">
          <div className="mb-[var(--gap-2)] flex items-center justify-between gap-[var(--gap-2)]">
            <div className="text-xs-ui font-medium uppercase tracking-[0.04em] text-tertiary">
              {tr("Add provider")}
            </div>
            <Segmented
              value={protocol}
              onChange={(next) => setProtocol(next)}
              ariaLabel={tr("Protocol")}
              options={[
                { value: 'anthropic', label: tr("Anthropic") },
                { value: 'openai', label: tr("OpenAI") },
              ]}
            />
          </div>

          <div className="grid grid-cols-1 gap-[var(--gap-2)] sm:grid-cols-2">
            <div>
              <div className="mb-[calc(var(--space)*0.75)] text-xs-ui text-secondary">
                {tr("API Endpoint")}
              </div>
              <Input
                placeholder={
                  protocol === 'anthropic'
                    ? 'https://api.anthropic.com'
                    : 'https://api.openai.com/v1'
                }
                value={baseUrl}
                onChange={(event) => setBaseUrl(event.target.value)}
                aria-label={tr("API Endpoint")}
              />
            </div>
            <div>
              <div className="mb-[calc(var(--space)*0.75)] text-xs-ui text-secondary">
                {tr("API Key")}
              </div>
              <div className="flex items-center gap-[var(--gap-1)]">
                <Input
                  type={showKey ? 'text' : 'password'}
                  autoComplete="off"
                  placeholder={tr("API Key (optional for local endpoints)")}
                  value={apiKey}
                  onChange={(event) => setApiKey(event.target.value)}
                  aria-label={tr("API Key")}
                  className="min-w-0 flex-1"
                />
                <Button
                  size="sm"
                  variant="ghost"
                  aria-label={showKey ? 'Hide key' : 'Show key'}
                  onClick={() => setShowKey((prev) => !prev)}
                >
                  {showKey ? <EyeOff size={14} /> : <Eye size={14} />}
                </Button>
              </div>
            </div>
          </div>

          <div className="mt-[var(--gap-2)]">
            <Input
              placeholder={tr("Display name (optional)")}
              value={displayName}
              onChange={(event) => setDisplayName(event.target.value)}
              aria-label={tr("Display name (optional)")}
            />
          </div>

          <div className="mt-[var(--gap-3)] border-t border-subtle pt-[var(--gap-3)]">
            <div className="flex flex-wrap items-center gap-[var(--gap-2)]">
              <Button
                size="sm"
                variant="ghost"
                disabled={scanning}
                onClick={() => void scanNewModels()}
              >
                {scanning ? tr("Scanning…") : tr("Scan available models")}
              </Button>
              <div className="flex min-w-[200px] flex-1 items-center gap-[var(--gap-1)]">
                <Input
                  placeholder={tr("Model name (e.g. deepseek-chat)")}
                  value={manualModel}
                  onChange={(event) => setManualModel(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === 'Enter') {
                      event.preventDefault()
                      addManualDraftModel()
                    }
                  }}
                  aria-label={tr("Model name (e.g. deepseek-chat)")}
                  className="min-w-0 flex-1"
                />
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={!manualModel.trim()}
                  onClick={addManualDraftModel}
                >
                  <Plus size={14} /> {tr("Add")}
                </Button>
              </div>
            </div>

            {scannedModels.length > 0 ? (
              <div className="mt-[var(--gap-2)] rounded-[var(--r-sm)] border border-subtle bg-canvas p-[var(--gap-2)]">
                <div className="mb-[var(--gap-1)] flex items-center justify-between gap-[var(--gap-2)]">
                  <span className="text-xs-ui font-medium text-secondary">
                    {tr("Scanned models ({count})", { count: scannedModels.length })}
                  </span>
                  {scannedModels.length > 5 ? (
                    <Input
                      value={scanFilter}
                      onChange={(event) => setScanFilter(event.target.value)}
                      placeholder={tr("Filter scanned models…")}
                      className="h-[calc(var(--space)*6.5)] max-w-[220px] text-xs-ui"
                    />
                  ) : null}
                </div>
                <div className="flex max-h-[160px] flex-wrap gap-[var(--gap-1)] overflow-y-auto">
                  {filteredDraftScanned.map((scanned) => {
                    const selected = draftModels.some((item) => item.model === scanned.id)
                    return (
                      <button
                        key={scanned.id}
                        type="button"
                        onClick={() => toggleScannedDraftModel(scanned)}
                        className={cn(
                          'inline-flex items-center gap-[var(--gap-1)] rounded-[var(--r-sm)] border px-[var(--gap-2)] py-[calc(var(--space)*0.75)] text-xs-ui transition-colors',
                          selected
                            ? 'border-[var(--accent-focus)] bg-selected text-primary'
                            : 'border-subtle bg-raised text-secondary hover:bg-hover hover:text-primary',
                        )}
                      >
                        {selected ? <Check size={12} className="text-[var(--accent-focus)]" /> : <Plus size={12} />}
                        <span className="font-mono">{scanned.id}</span>
                        {scanned.context_window ? (
                          <span className="text-tertiary">
                            {formatTokens(scanned.context_window)}
                          </span>
                        ) : null}
                      </button>
                    )
                  })}
                </div>
              </div>
            ) : null}

            {draftModels.length > 0 ? (
              <div className="mt-[var(--gap-2)] flex flex-col gap-[var(--gap-1)]">
                <div className="text-xs-ui font-medium text-tertiary">
                  {tr("Selected models ({count})", { count: draftModels.length })}
                </div>
                {draftModels.map((entry) => (
                  <div
                    key={entry.model}
                    className="rounded-[var(--r-sm)] border border-subtle bg-canvas p-[var(--gap-2)]"
                  >
                    <div className="flex items-center justify-between gap-[var(--gap-2)]">
                      <div className="min-w-0 flex-1">
                        <span className="truncate font-mono text-sm-ui text-primary">
                          {entry.model}
                        </span>
                        <span className="ml-[var(--gap-2)] text-xs-ui text-tertiary">
                          {entry.contextWindow ? `${entry.contextWindow} ${tr("ctx")} · ` : ''}
                          {effortLabel(entry.defaultReasoning)}
                        </span>
                      </div>
                      <div className="flex shrink-0 items-center gap-[var(--gap-1)]">
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() =>
                            setDraftModels((current) =>
                              current.map((item) =>
                                item.model === entry.model
                                  ? { ...item, expanded: !item.expanded }
                                  : item,
                              ),
                            )
                          }
                        >
                          {entry.expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                          {entry.expanded ? tr("Hide advanced") : tr("Advanced")}
                        </Button>
                        <Button
                          size="sm"
                          variant="ghost"
                          aria-label={tr("Remove")}
                          onClick={() =>
                            setDraftModels((current) =>
                              current.filter((item) => item.model !== entry.model),
                            )
                          }
                        >
                          <X size={13} />
                        </Button>
                      </div>
                    </div>

                    {entry.expanded ? (
                      <div className="mt-[var(--gap-2)] grid grid-cols-1 gap-[var(--gap-3)] border-t border-subtle pt-[var(--gap-2)] sm:grid-cols-2">
                        <div>
                          <div className="mb-[var(--gap-1)] text-xs-ui font-medium text-secondary">
                            {tr("Thinking intensity")}
                          </div>
                          <div className="rounded-[var(--r-sm)] border border-subtle bg-popover p-[var(--gap-1)]">
                            <ReasoningEffortPicker
                              compact
                              value={entry.defaultReasoning}
                              onChange={(effort) =>
                                setDraftModels((current) =>
                                  current.map((item) =>
                                    item.model === entry.model
                                      ? { ...item, defaultReasoning: effort }
                                      : item,
                                  ),
                                )
                              }
                            />
                          </div>
                        </div>
                        <div className="flex flex-col gap-[var(--gap-2)]">
                          <Input
                            value={entry.contextWindow}
                            onChange={(event) =>
                              setDraftModels((current) =>
                                current.map((item) =>
                                  item.model === entry.model
                                    ? { ...item, contextWindow: event.target.value }
                                    : item,
                                ),
                              )
                            }
                            placeholder={tr("Context window (optional, default 200000)")}
                          />
                          <Input
                            value={entry.maxOutputTokens}
                            onChange={(event) =>
                              setDraftModels((current) =>
                                current.map((item) =>
                                  item.model === entry.model
                                    ? { ...item, maxOutputTokens: event.target.value }
                                    : item,
                                ),
                              )
                            }
                            placeholder={tr("Max output tokens (optional, default 8192)")}
                          />
                          <Input
                            value={entry.displayName}
                            onChange={(event) =>
                              setDraftModels((current) =>
                                current.map((item) =>
                                  item.model === entry.model
                                    ? { ...item, displayName: event.target.value }
                                    : item,
                                ),
                              )
                            }
                            placeholder={tr("Display name (optional)")}
                          />
                          <label className="flex items-center justify-between gap-[var(--gap-2)] text-xs-ui text-secondary">
                            <span>{tr("Image input (vision)")}</span>
                            <Switch
                              checked={entry.imageInput}
                              onCheckedChange={(checked) =>
                                setDraftModels((current) =>
                                  current.map((item) =>
                                    item.model === entry.model
                                      ? { ...item, imageInput: checked }
                                      : item,
                                  ),
                                )
                              }
                            />
                          </label>
                        </div>
                      </div>
                    ) : null}
                  </div>
                ))}
              </div>
            ) : null}
          </div>

          <div className="mt-[var(--gap-3)] flex flex-wrap items-center justify-between gap-[var(--gap-2)]">
            <label className="flex items-center gap-[var(--gap-1)] text-xs-ui text-secondary">
              <input
                type="checkbox"
                checked={makeDefault}
                onChange={(event) => setMakeDefault(event.target.checked)}
              />
              {tr("Make default")}
            </label>
            <Button
              size="sm"
              variant="primary"
              disabled={
                savingProvider ||
                (draftModels.length === 0 && !manualModel.trim() && !baseUrl.trim() && !apiKey.trim())
              }
              onClick={() => void saveNewProvider()}
            >
              {savingProvider ? tr("Saving…") : tr("Save provider")}
            </Button>
          </div>
        </div>

        {notice ? (
          <div className="mb-[var(--gap-2)] text-xs-ui text-[var(--diff-add)]">{notice}</div>
        ) : null}
        {error ? (
          <div className="mb-[var(--gap-2)] text-xs-ui text-[var(--diff-del)]">{error}</div>
        ) : null}

        {loading && !catalog ? (
          <Empty>{tr("Loading the user provider catalog…")}</Empty>
        ) : null}

        {catalog && catalog.failures.length > 0 ? (
          <div className="mb-[var(--gap-3)] rounded-[var(--r-md)] border border-[var(--diff-del)]/40 bg-[var(--diff-del-bg)] p-[var(--gap-2)] text-xs-ui text-[var(--diff-del)]">
            {catalog.failures.map((failure) => (
              <div key={failure.provider}>
                {failure.provider}: {failure.message}
              </div>
            ))}
          </div>
        ) : null}

        <div className="flex flex-col gap-[var(--gap-3)]">
          {(catalog?.providers ?? []).map((provider) => {
            const isEditing = editingProvider?.id === provider.id
            const activeScan =
              providerScan?.providerId === provider.id ? providerScan : null
            const manualForProvider = addingModelFor[provider.id] ?? ''
            return (
              <div
                key={provider.id}
                className="rounded-[var(--r-md)] border border-subtle p-[var(--gap-3)]"
              >
                <div className="flex flex-wrap items-start justify-between gap-[var(--gap-3)]">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-[var(--gap-2)]">
                      <span className="truncate text-sm-ui font-medium text-primary">
                        {provider.display_name}
                      </span>
                      <span className="rounded-full border border-subtle px-[var(--gap-1)] text-xs-ui text-tertiary">
                        {protocolFromKind(provider.kind) === 'anthropic'
                          ? tr("Anthropic")
                          : tr("OpenAI")}
                      </span>
                      <span
                        className={cn(
                          'rounded-full px-[var(--gap-1)] text-xs-ui',
                          provider.status === 'ready'
                            ? 'text-[var(--diff-add)]'
                            : 'text-[var(--diff-del)]',
                        )}
                      >
                        {tr(provider.status)}
                      </span>
                    </div>
                    <div className="mt-[calc(var(--space)*0.5)] text-xs-ui text-tertiary">
                      {tr("Endpoint")}:{' '}
                      <span className="font-mono text-secondary">
                        {provider.base_url ?? tr("Default endpoint")}
                      </span>{' '}
                      ·{' '}
                      {tr("Credential: {status}", {
                        status: provider.credential.configured
                          ? tr("configured")
                          : tr("missing"),
                      })}
                      {provider.credential.masked ? ` · ${provider.credential.masked}` : ''}
                    </div>
                  </div>
                  <div className="flex shrink-0 flex-wrap items-center gap-[var(--gap-1)]">
                    <Button
                      size="sm"
                      variant="ghost"
                      disabled={scanningProviderId === provider.id}
                      onClick={() => void scanExistingProvider(provider)}
                    >
                      {scanningProviderId === provider.id ? tr("Scanning…") : tr("Scan models")}
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      disabled={!active || busy === provider.id}
                      title={!active ? tr("Open a session to run a live connection test.") : undefined}
                      onClick={() => void runTest(provider.id)}
                    >
                      {busy === provider.id ? tr("Testing…") : tr("Test")}
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() =>
                        setEditingProvider(
                          isEditing
                            ? null
                            : {
                                id: provider.id,
                                protocol: protocolFromKind(provider.kind),
                                displayName: provider.display_name,
                                baseUrl: provider.base_url ?? '',
                                apiKey: '',
                                showKey: false,
                              },
                        )
                      }
                    >
                      {tr("Edit")}
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => {
                        void confirmDialog({
                          title: tr("Remove provider"),
                          description: tr("Remove provider {provider} and its configured models?", {
                            provider: provider.display_name,
                          }),
                          confirmLabel: tr("Remove"),
                          danger: true,
                        }).then((confirmed) => {
                          if (!confirmed) return
                          void backend
                            .globalProviderRemove(provider.id)
                            .then(applyCatalog)
                            .catch((cause) => setError(String(cause)))
                        })
                      }}
                    >
                      {tr("Remove")}
                    </Button>
                  </div>
                </div>

                {isEditing && editingProvider ? (
                  <div className="mt-[var(--gap-2)] rounded-[var(--r-sm)] border border-subtle bg-canvas p-[var(--gap-2)]">
                    <div className="mb-[var(--gap-2)] flex items-center justify-between gap-[var(--gap-2)]">
                      <span className="text-xs-ui font-medium text-secondary">{tr("Protocol")}</span>
                      <Segmented
                        value={editingProvider.protocol}
                        onChange={(next) =>
                          setEditingProvider({ ...editingProvider, protocol: next })
                        }
                        options={[
                          { value: 'anthropic', label: tr("Anthropic") },
                          { value: 'openai', label: tr("OpenAI") },
                        ]}
                      />
                    </div>
                    <div className="grid grid-cols-1 gap-[var(--gap-2)] sm:grid-cols-2">
                      <Input
                        value={editingProvider.baseUrl}
                        onChange={(event) =>
                          setEditingProvider({ ...editingProvider, baseUrl: event.target.value })
                        }
                        placeholder={tr("API Endpoint")}
                      />
                      <div className="flex items-center gap-[var(--gap-1)]">
                        <Input
                          type={editingProvider.showKey ? 'text' : 'password'}
                          autoComplete="off"
                          value={editingProvider.apiKey}
                          onChange={(event) =>
                            setEditingProvider({ ...editingProvider, apiKey: event.target.value })
                          }
                          placeholder={
                            provider.credential.configured
                              ? tr("Replace API key (leave blank to keep)")
                              : tr("API Key")
                          }
                          className="min-w-0 flex-1"
                        />
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() =>
                            setEditingProvider({
                              ...editingProvider,
                              showKey: !editingProvider.showKey,
                            })
                          }
                        >
                          {editingProvider.showKey ? <EyeOff size={14} /> : <Eye size={14} />}
                        </Button>
                      </div>
                      <Input
                        value={editingProvider.displayName}
                        onChange={(event) =>
                          setEditingProvider({
                            ...editingProvider,
                            displayName: event.target.value,
                          })
                        }
                        placeholder={tr("Display name (optional)")}
                      />
                    </div>
                    <div className="mt-[var(--gap-2)] flex justify-end gap-[var(--gap-1)]">
                      <Button size="sm" variant="ghost" onClick={() => setEditingProvider(null)}>
                        {tr("Cancel")}
                      </Button>
                      <Button
                        size="sm"
                        variant="primary"
                        onClick={() => {
                          void backend
                            .globalProviderSave({
                              id: editingProvider.id,
                              protocol: editingProvider.protocol,
                              displayName: editingProvider.displayName.trim() || undefined,
                              baseUrl: editingProvider.baseUrl.trim() || undefined,
                              apiKey: editingProvider.apiKey.trim() || undefined,
                              models: [],
                              makeDefault: false,
                            })
                            .then((view) => {
                              applyCatalog(view)
                              setEditingProvider(null)
                              setNotice(tr("Provider settings saved."))
                            })
                            .catch((cause) => setError(String(cause)))
                        }}
                      >
                        {tr("Save")}
                      </Button>
                    </div>
                  </div>
                ) : null}

                {result?.provider === provider.id ? (
                  <div
                    className={cn(
                      'mt-[var(--gap-2)] text-xs-ui',
                      result.reachable ? 'text-[var(--diff-add)]' : 'text-[var(--diff-del)]',
                    )}
                  >
                    {result.reachable ? tr("Reachable") : tr("Unreachable")}: {result.message}
                  </div>
                ) : null}

                {activeScan ? (
                  <div className="mt-[var(--gap-2)] rounded-[var(--r-sm)] border border-subtle bg-canvas p-[var(--gap-2)]">
                    <div className="mb-[var(--gap-1)] flex items-center justify-between gap-[var(--gap-2)]">
                      <span className="text-xs-ui font-medium text-secondary">
                        {tr("Scanned models ({count})", { count: activeScan.models.length })}
                      </span>
                      <div className="flex items-center gap-[var(--gap-1)]">
                        {activeScan.models.length > 5 ? (
                          <Input
                            value={activeScan.filter}
                            onChange={(event) =>
                              setProviderScan({ ...activeScan, filter: event.target.value })
                            }
                            placeholder={tr("Filter scanned models…")}
                            className="h-[calc(var(--space)*6.5)] max-w-[180px] text-xs-ui"
                          />
                        ) : null}
                        <Button size="sm" variant="ghost" onClick={() => setProviderScan(null)}>
                          <X size={13} />
                        </Button>
                      </div>
                    </div>
                    <div className="flex max-h-[150px] flex-wrap gap-[var(--gap-1)] overflow-y-auto">
                      {activeScan.models
                        .filter((item) => {
                          const q = activeScan.filter.trim().toLowerCase()
                          return (
                            !q ||
                            item.id.toLowerCase().includes(q) ||
                            (item.display_name ?? '').toLowerCase().includes(q)
                          )
                        })
                        .map((scanned) => {
                          const already = provider.models.some((m) => m.key === scanned.id)
                          return (
                            <button
                              key={scanned.id}
                              type="button"
                              disabled={already}
                              onClick={() =>
                                void addModelToExistingProvider(
                                  provider.id,
                                  toProviderModelInput(draftModelFromScan(scanned)),
                                )
                              }
                              className={cn(
                                'inline-flex items-center gap-[var(--gap-1)] rounded-[var(--r-sm)] border px-[var(--gap-2)] py-[calc(var(--space)*0.75)] text-xs-ui transition-colors',
                                already
                                  ? 'border-subtle bg-selected text-tertiary opacity-70'
                                  : 'border-subtle bg-raised text-secondary hover:bg-hover hover:text-primary',
                              )}
                            >
                              {already ? <Check size={12} /> : <Plus size={12} />}
                              <span className="font-mono">{scanned.id}</span>
                            </button>
                          )
                        })}
                    </div>
                  </div>
                ) : null}

                <div className="mt-[var(--gap-2)] border-t border-subtle pt-[var(--gap-2)]">
                  <div className="mb-[var(--gap-1)] flex items-center justify-between gap-[var(--gap-2)]">
                    <span className="text-xs-ui font-medium uppercase tracking-[0.04em] text-tertiary">
                      {tr("Models")}
                    </span>
                    <div className="flex items-center gap-[var(--gap-1)]">
                      <Input
                        value={manualForProvider}
                        onChange={(event) =>
                          setAddingModelFor((current) => ({
                            ...current,
                            [provider.id]: event.target.value,
                          }))
                        }
                        onKeyDown={(event) => {
                          if (event.key === 'Enter' && manualForProvider.trim()) {
                            event.preventDefault()
                            const name = manualForProvider.trim()
                            setAddingModelFor((current) => ({ ...current, [provider.id]: '' }))
                            void addModelToExistingProvider(provider.id, {
                              model: name,
                              reasoningEfforts: ['low', 'medium', 'high', 'xhigh', 'max'],
                              defaultReasoning: 'high',
                            })
                          }
                        }}
                        placeholder={tr("Add model")}
                        className="h-[calc(var(--space)*6.5)] w-[200px] text-xs-ui"
                      />
                      <Button
                        size="sm"
                        variant="ghost"
                        disabled={!manualForProvider.trim()}
                        onClick={() => {
                          const name = manualForProvider.trim()
                          if (!name) return
                          setAddingModelFor((current) => ({ ...current, [provider.id]: '' }))
                          void addModelToExistingProvider(provider.id, {
                            model: name,
                            reasoningEfforts: ['low', 'medium', 'high', 'xhigh', 'max'],
                            defaultReasoning: 'high',
                          })
                        }}
                      >
                        <Plus size={13} /> {tr("Add")}
                      </Button>
                    </div>
                  </div>

                  {provider.models.map((model) => {
                    const isDefault =
                      catalog?.default?.provider === provider.id &&
                      catalog?.default?.model === model.key
                    const isExpanded =
                      modelEdit?.provider === provider.id && modelEdit?.key === model.key
                    return (
                      <div
                        key={model.key}
                        className="border-b border-subtle py-[var(--gap-1)] text-xs-ui last:border-b-0"
                      >
                        <div className="flex items-center justify-between gap-[var(--gap-2)]">
                          <div className="min-w-0 flex-1">
                            <div className="flex flex-wrap items-center gap-[var(--gap-1)]">
                              <span className="font-medium text-primary">{model.display_name}</span>
                              {model.key !== model.display_name ? (
                                <span className="font-mono text-tertiary">{model.key}</span>
                              ) : null}
                              {isDefault ? (
                                <span className="rounded-full border border-subtle bg-hover px-[var(--gap-1)] text-[11px] text-secondary">
                                  {tr("Default")}
                                </span>
                              ) : null}
                            </div>
                            <div className="text-tertiary">
                              {formatTokens(model.context_window)} {tr("ctx")} ·{' '}
                              {formatTokens(model.max_output_tokens)} {tr("out")} ·{' '}
                              {model.image_input ? tr("vision") : tr("text")}
                              {model.default_reasoning
                                ? ` · ${effortLabel(model.default_reasoning)}`
                                : ''}
                            </div>
                          </div>
                          <div className="flex shrink-0 items-center gap-[var(--gap-1)]">
                            {!isDefault ? (
                              <Button
                                size="sm"
                                variant="ghost"
                                onClick={() => {
                                  void backend
                                    .globalSetDefaultModel(
                                      provider.id,
                                      model.key,
                                      model.default_reasoning ?? null,
                                    )
                                    .then(() => refreshGlobal())
                                    .catch((cause) => setError(String(cause)))
                                }}
                              >
                                {tr("Set as default")}
                              </Button>
                            ) : null}
                            <Button
                              size="sm"
                              variant="ghost"
                              onClick={() =>
                                setModelEdit(
                                  isExpanded
                                    ? null
                                    : {
                                        provider: provider.id,
                                        key: model.key,
                                        model: model.model,
                                        displayName: model.display_name,
                                        contextWindow: String(model.context_window),
                                        maxOutputTokens: String(model.max_output_tokens),
                                        imageInput: model.image_input,
                                        defaultReasoning: normalizeEffortValue(
                                          model.default_reasoning ?? 'high',
                                        ),
                                      },
                                )
                              }
                            >
                              {isExpanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                              {isExpanded ? tr("Hide advanced") : tr("Advanced")}
                            </Button>
                            <Button
                              size="sm"
                              variant="ghost"
                              aria-label={tr("Remove")}
                              onClick={() => {
                                void backend
                                  .globalRemoveModel(provider.id, model.key)
                                  .then(applyCatalog)
                                  .catch((cause) => setError(String(cause)))
                              }}
                            >
                              <Trash2 size={13} />
                            </Button>
                          </div>
                        </div>

                        {isExpanded && modelEdit ? (
                          <div className="mt-[var(--gap-2)] rounded-[var(--r-sm)] border border-subtle bg-canvas p-[var(--gap-2)]">
                            <div className="grid grid-cols-1 gap-[var(--gap-3)] sm:grid-cols-2">
                              <div>
                                <div className="mb-[var(--gap-1)] text-xs-ui font-medium text-secondary">
                                  {tr("Thinking intensity")}
                                </div>
                                <div className="rounded-[var(--r-sm)] border border-subtle bg-popover p-[var(--gap-1)]">
                                  <ReasoningEffortPicker
                                    compact
                                    value={modelEdit.defaultReasoning}
                                    onChange={(effort) =>
                                      setModelEdit({ ...modelEdit, defaultReasoning: effort })
                                    }
                                  />
                                </div>
                              </div>
                              <div className="flex flex-col gap-[var(--gap-2)]">
                                <Input
                                  value={modelEdit.model}
                                  onChange={(event) =>
                                    setModelEdit({ ...modelEdit, model: event.target.value })
                                  }
                                  placeholder={tr("Upstream model")}
                                  aria-label={tr("Upstream model")}
                                />
                                <Input
                                  value={modelEdit.displayName}
                                  onChange={(event) =>
                                    setModelEdit({ ...modelEdit, displayName: event.target.value })
                                  }
                                  placeholder={tr("Display name")}
                                  aria-label={tr("Model display name")}
                                />
                                <Input
                                  value={modelEdit.contextWindow}
                                  onChange={(event) =>
                                    setModelEdit({ ...modelEdit, contextWindow: event.target.value })
                                  }
                                  placeholder={tr("Context window")}
                                  aria-label={tr("Context window")}
                                />
                                <Input
                                  value={modelEdit.maxOutputTokens}
                                  onChange={(event) =>
                                    setModelEdit({
                                      ...modelEdit,
                                      maxOutputTokens: event.target.value,
                                    })
                                  }
                                  placeholder={tr("Max output tokens")}
                                  aria-label={tr("Max output tokens")}
                                />
                                <label className="flex items-center justify-between gap-[var(--gap-2)] text-xs-ui text-secondary">
                                  <span>{tr("Image input (vision)")}</span>
                                  <Switch
                                    checked={modelEdit.imageInput}
                                    onCheckedChange={(checked) =>
                                      setModelEdit({ ...modelEdit, imageInput: checked })
                                    }
                                  />
                                </label>
                              </div>
                            </div>
                            <div className="mt-[var(--gap-2)] flex justify-end gap-[var(--gap-1)]">
                              <Button size="sm" variant="ghost" onClick={() => setModelEdit(null)}>
                                {tr("Cancel")}
                              </Button>
                              <Button
                                size="sm"
                                variant="primary"
                                disabled={!modelEdit.model.trim()}
                                onClick={() => {
                                  const contextWindow = Number(modelEdit.contextWindow)
                                  const maxOutputTokens = Number(modelEdit.maxOutputTokens)
                                  void backend
                                    .globalUpdateModel({
                                      provider: modelEdit.provider,
                                      key: modelEdit.key,
                                      model: modelEdit.model.trim(),
                                      displayName: modelEdit.displayName.trim() || undefined,
                                      contextWindow:
                                        Number.isFinite(contextWindow) && contextWindow > 0
                                          ? Math.floor(contextWindow)
                                          : undefined,
                                      maxOutputTokens:
                                        Number.isFinite(maxOutputTokens) && maxOutputTokens > 0
                                          ? Math.floor(maxOutputTokens)
                                          : undefined,
                                      imageInput: modelEdit.imageInput,
                                      reasoningEfforts: ['low', 'medium', 'high', 'xhigh', 'max'],
                                      defaultReasoning: normalizeEffortValue(
                                        modelEdit.defaultReasoning,
                                      ),
                                    })
                                    .then((view) => {
                                      applyCatalog(view)
                                      setModelEdit(null)
                                      setNotice(tr("Provider settings saved."))
                                    })
                                    .catch((cause) => setError(String(cause)))
                                }}
                              >
                                {tr("Save model")}
                              </Button>
                            </div>
                          </div>
                        ) : null}
                      </div>
                    )
                  })}
                </div>
              </div>
            )
          })}
        </div>
      </PageSection>
    </div>
  )
}

export function ConnectorsPage() {
  const active = useSessionStore((state) => state.activeSessionId)
  const activeProject = useSessionStore((state) => state.activeProject)
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const [servers, setServers] = useState<McpServerView[]>([])
  const [oauth, setOauth] = useState<Record<string, McpOAuthView>>({})
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [globalServers, setGlobalServers] = useState<McpConfigView[]>([])
  const [mcpDraft, setMcpDraft] = useState({ name: '', command: '', url: '', args: '' })
  const [savingMcp, setSavingMcp] = useState(false)
  const pending = snapshot?.diagnostics.pending_mcp ?? []

  const refreshGlobal = async () => {
    setGlobalServers(await backend.globalMcpServers())
  }

  useEffect(() => {
    void refreshGlobal().catch((cause) => setError(String(cause)))
  }, [])

  const refresh = async () => {
    if (!active) return
    setError(null)
    try {
      setServers(await backend.mcpList(active))
    } catch (cause) {
      setError(String(cause))
    }
  }

  useEffect(() => {
    void refresh()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active])

  return (
    <div>
      <PageSection
        title={tr("Configured MCP servers")}
        description={tr("Global user configuration. New sessions load these servers; an open session keeps its live connections.")}
      >
        <div className="mb-[var(--gap-2)] grid grid-cols-2 gap-[var(--gap-1)]">
          <Input
            value={mcpDraft.name}
            onChange={(event) => setMcpDraft({ ...mcpDraft, name: event.target.value })}
            placeholder={tr("Server name")}
            aria-label={tr("MCP server name")}
          />
          <Input
            value={mcpDraft.command}
            onChange={(event) => setMcpDraft({ ...mcpDraft, command: event.target.value })}
            placeholder={tr("Command (stdio)")}
            aria-label={tr("MCP command")}
          />
          <Input
            value={mcpDraft.url}
            onChange={(event) => setMcpDraft({ ...mcpDraft, url: event.target.value })}
            placeholder={tr("URL (streamable HTTP)")}
            aria-label={tr("MCP URL")}
          />
          <Input
            value={mcpDraft.args}
            onChange={(event) => setMcpDraft({ ...mcpDraft, args: event.target.value })}
            placeholder={tr("Arguments, comma separated")}
            aria-label={tr("MCP arguments")}
          />
        </div>
        <div className="flex justify-end">
          <Button
            size="sm"
            variant="primary"
            disabled={
              savingMcp ||
              !mcpDraft.name.trim() ||
              (!mcpDraft.command.trim() && !mcpDraft.url.trim())
            }
            onClick={() => {
              setSavingMcp(true)
              void backend
                .globalMcpUpsert(
                  mcpDraft.name.trim(),
                  true,
                  mcpDraft.command.trim(),
                  mcpDraft.url.trim() || null,
                  mcpDraft.args
                    .split(',')
                    .map((value) => value.trim())
                    .filter(Boolean),
                )
                .then((entries) => {
                  setGlobalServers(entries)
                  setMcpDraft({ name: '', command: '', url: '', args: '' })
                })
                .catch((cause) => setError(String(cause)))
                .finally(() => setSavingMcp(false))
            }}
          >
            {tr("Add server")}
          </Button>
        </div>
        {globalServers.length === 0 ? (
          <Empty>{tr("No MCP servers are configured globally.")}</Empty>
        ) : (
          globalServers.map((server) => (
            <div
              key={server.name}
              className="flex items-start justify-between gap-[var(--gap-2)] border-b border-subtle py-[var(--gap-2)] last:border-b-0"
            >
              <div className="min-w-0">
                <div className="text-sm-ui font-medium text-primary">{server.name}</div>
                <div className="truncate text-xs-ui text-tertiary">
                  {server.command || server.url}
                  {server.args.length > 0 ? ` ${server.args.join(' ')}` : ''}
                  {server.enabled ? '' : tr(" · disabled")}
                </div>
              </div>
              <div className="flex shrink-0 gap-[var(--gap-1)]">
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => {
                    void backend
                      .globalMcpSetEnabled(server.name, !server.enabled)
                      .then(setGlobalServers)
                      .catch((cause) => setError(String(cause)))
                  }}
                >
                  {server.enabled ? tr("Disable") : tr("Enable")}
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => {
                    void backend
                      .globalMcpRemove(server.name)
                      .then(setGlobalServers)
                      .catch((cause) => setError(String(cause)))
                  }}
                >
                  {tr("Remove")}
                </Button>
              </div>
            </div>
          ))
        )}
      </PageSection>
      <PageSection title={tr("Session MCP servers")} description={tr("Live connection state for the active session.")}>
        {!active ? (
          <Empty>{tr("Open a session to inspect its live MCP connections.")}</Empty>
        ) : (
          <>
        <div className="mb-[var(--gap-2)] flex justify-end">
          <Button size="sm" variant="ghost" onClick={() => void refresh()}>
            {tr("Refresh")}
          </Button>
        </div>
        {error ? <div className="mb-[var(--gap-2)] text-xs-ui text-[var(--diff-del)]">{error}</div> : null}
        {pending.length > 0 ? (
          <div className="mb-[var(--gap-3)] rounded-[var(--r-md)] border border-[var(--accent-mode)]/40 bg-[var(--diff-add-bg)]/20 p-[var(--gap-2)]">
            <div className="mb-[var(--gap-1)] text-xs-ui font-medium uppercase tracking-[0.04em] text-tertiary">
              {tr("Pending project MCP servers")}
            </div>
            {pending.map((entry) => (
              <div key={`${entry.name}-${entry.digest}`} className="flex items-center gap-[var(--gap-2)] py-[calc(var(--space)*0.5)]">
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-sm-ui text-primary">{entry.name}</span>
                  <span className="block truncate text-xs-ui text-tertiary">{entry.reason}</span>
                </span>
                <Button
                  size="sm"
                  variant="primary"
                  onClick={() => {
                    void backend
                      .mcpApprove(activeProject, entry)
                      .then(refresh)
                      .catch((cause) => setError(String(cause)))
                  }}
                >
                  {tr("Approve")}
                </Button>
              </div>
            ))}
          </div>
        ) : null}
        {servers.length === 0 ? <Empty>{t.noConnectors}</Empty> : null}
        {servers.map((server) => (
          <div
            key={server.name}
            className="flex items-start justify-between gap-[var(--gap-3)] border-b border-subtle py-[var(--gap-2)] last:border-b-0"
          >
            <div className="min-w-0">
              <div className="truncate text-sm-ui font-medium text-primary">{server.name}</div>
              <div className="text-xs-ui text-secondary">
                {tr("{tools} tools · sandbox {sandbox}", {
                  tools: server.tools,
                  sandbox: tr(server.sandbox),
                })}
                {server.enabled ? '' : tr(" · disabled")}
                {server.error ? ` · ${server.error}` : ''}
              </div>
            </div>
            <div className="flex shrink-0 items-center gap-[var(--gap-1)]">
              <span
                className={cn(
                  'rounded-full px-[var(--gap-2)] py-[calc(var(--space)*0.25)] text-xs-ui',
                  server.connected
                    ? 'bg-[var(--diff-add-bg)] text-[var(--diff-add)]'
                    : 'bg-[var(--diff-del-bg)] text-[var(--diff-del)]',
                )}
              >
                {tr(server.state)}
              </span>
              <Button
                size="sm"
                variant="ghost"
                disabled={busy === server.name}
                onClick={() => {
                  setBusy(server.name)
                  void backend
                    .mcpSetEnabled(active, server.name, !server.enabled)
                    .then(refresh)
                    .finally(() => setBusy(null))
                }}
              >
                {server.enabled ? tr("Disable") : tr("Enable")}
              </Button>
              <Button
                size="sm"
                variant="ghost"
                disabled={busy === server.name}
                onClick={() => {
                  setBusy(server.name)
                  void backend
                    .mcpRestart(active, server.name)
                    .then(refresh)
                    .finally(() => setBusy(null))
                }}
              >
                {tr("Restart")}
              </Button>
              {server.needs_auth ? (
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => {
                    void backend
                      .mcpBeginOAuth(active, server.name)
                      .then((attempt) => {
                        setOauth((current) => ({ ...current, [server.name]: attempt }))
                        if (attempt.authorization_url) {
                          void backend.openExternal(attempt.authorization_url)
                        }
                      })
                      .catch((cause) => setError(String(cause)))
                  }}
                >
                  {oauth[server.name]?.phase
                    ? tr(oauth[server.name]!.phase)
                    : tr("Authorize")}
                </Button>
              ) : null}
            </div>
          </div>
        ))}
          </>
        )}
      </PageSection>
    </div>
  )
}

export function PluginsPage() {
  const active = useSessionStore((state) => state.activeSessionId)
  const [plugins, setPlugins] = useState<PluginView[]>([])
  const [error, setError] = useState<string | null>(null)
  const [configValues, setConfigValues] = useState<Record<string, Record<string, string>>>({})
  const [marketQuery, setMarketQuery] = useState('')
  const [market, setMarket] = useState<MarketPluginView[]>([])

  const refresh = async () => {
    setError(null)
    try {
      setPlugins(await backend.pluginsList())
    } catch (cause) {
      setError(String(cause))
    }
  }

  useEffect(() => {
    void refresh()
  }, [])

  return (
    <div>
      <PageSection title={t.plugins} description={tr("Installed plugins and their granted surfaces.")}>
        <div className="mb-[var(--gap-2)] flex justify-end gap-[var(--gap-1)]">
          <Button
            size="sm"
            variant="ghost"
            onClick={() => {
              void import('@tauri-apps/plugin-dialog').then(async ({ open }) => {
                const selected = await open({
                  multiple: false,
                  filters: [{ name: tr("Plugin manifest"), extensions: ['json'] }],
                })
                if (typeof selected === 'string') {
                  void backend
                    .pluginInstall(selected)
                    .then(setPlugins)
                    .catch((cause) => setError(String(cause)))
                }
              })
            }}
          >
            {tr("Install plugin…")}
          </Button>
          <Button size="sm" variant="ghost" onClick={() => void refresh()}>
            {tr("Refresh")}
          </Button>
        </div>
        {error ? <div className="mb-[var(--gap-2)] text-xs-ui text-[var(--diff-del)]">{error}</div> : null}
        {plugins.length === 0 ? <Empty>{t.noPlugins}</Empty> : null}
        {plugins.map((plugin) => (
          <div key={plugin.id} className="border-b border-subtle py-[var(--gap-2)] last:border-b-0">
            <div className="flex items-start justify-between gap-[var(--gap-3)]">
              <div className="min-w-0">
                <div className="truncate text-sm-ui font-medium text-primary">
                  {plugin.name} <span className="text-xs-ui text-tertiary">v{plugin.version}</span>
                </div>
                <div className="text-xs-ui text-secondary">
                  {plugin.enabled ? tr("enabled") : tr("disabled")} · {tr("digest")}{' '}
                  {plugin.digest_ok ? tr("ok") : tr("invalid")} · {plugin.declared.tools ? tr("tools") + ' ' : ''}
                  {plugin.declared.commands ? tr("commands") + ' ' : ''}
                  {plugin.declared.skills ? tr("skills") + ' ' : ''}
                  {plugin.declared.hooks ? tr("hooks") + ' ' : ''}
                </div>
                {plugin.error ? (
                  <div className="text-xs-ui text-[var(--diff-del)]">{plugin.error}</div>
                ) : null}
                {plugin.user_config && plugin.user_config.length > 0 ? (
                  <div className="mt-[var(--gap-1)] flex flex-col gap-[var(--gap-1)]">
                    {plugin.user_config.map((field) => (
                      <div key={field.name} className="flex items-center gap-[var(--gap-1)]">
                        <span className="w-[calc(var(--space)*30)] truncate text-xs-ui text-tertiary">
                          {field.name}
                          {field.required ? ' *' : ''}
                        </span>
                        <Input
                          type={field.secret ? 'password' : 'text'}
                          placeholder={field.configured ? 'configured (leave blank to keep)' : ''}
                          value={configValues[plugin.id]?.[field.name] ?? ''}
                          onChange={(event) =>
                            setConfigValues((current) => ({
                              ...current,
                              [plugin.id]: {
                                ...(current[plugin.id] ?? {}),
                                [field.name]: event.target.value,
                              },
                            }))
                          }
                          className="min-w-0 flex-1"
                        />
                      </div>
                    ))}
                    <div className="flex justify-end">
                      <Button
                        size="sm"
                        variant="ghost"
                        disabled={!active}
                        onClick={() => {
                          if (!active) return
                          void backend
                            .pluginConfigure(active, plugin.id, configValues[plugin.id] ?? {})
                            .then(() => {
                              setConfigValues((current) => ({ ...current, [plugin.id]: {} }))
                              return refresh()
                            })
                            .catch((cause) => setError(String(cause)))
                        }}
                      >
                        {tr("Save config")}
                      </Button>
                    </div>
                  </div>
                ) : null}
              </div>
              <div className="flex shrink-0 items-center gap-[var(--gap-1)]">
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => {
                    void backend
                      .pluginEnable(plugin.id)
                      .then(setPlugins)
                      .catch((cause) => setError(String(cause)))
                  }}
                >
                  {tr("Enable")}
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={!plugin.enabled}
                  onClick={() => {
                    void backend
                      .pluginDisable(plugin.id)
                      .then(setPlugins)
                      .catch((cause) => setError(String(cause)))
                  }}
                >
                  {tr("Disable")}
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => {
                    void backend
                      .pluginUninstall(plugin.id)
                      .then(setPlugins)
                      .catch((cause) => setError(String(cause)))
                  }}
                >
                  {tr("Uninstall")}
                </Button>
              </div>
            </div>
          </div>
        ))}
        <div className="mt-[var(--gap-5)] rounded-[var(--r-md)] border border-subtle p-[var(--gap-2)]">
          <div className="mb-[var(--gap-1)] text-xs-ui font-medium uppercase tracking-[0.04em] text-tertiary">
            {tr("Plugin market")}
          </div>
          <div className="flex items-center gap-[var(--gap-1)]">
            <Input
              placeholder={tr("Search plugins")}
              value={marketQuery}
              onChange={(event) => setMarketQuery(event.target.value)}
              className="min-w-0 flex-1"
            />
            <Button
              size="sm"
              variant="ghost"
              disabled={!active}
              onClick={() => {
                if (!active) return
                void backend
                  .pluginMarketSearch(active, marketQuery)
                  .then(setMarket)
                  .catch((cause) => setError(String(cause)))
              }}
            >
              {tr("Search")}
            </Button>
          </div>
          {market.map((entry) => (
            <div key={entry.id} className="mt-[var(--gap-1)] flex items-center gap-[var(--gap-2)]">
              <span className="min-w-0 flex-1">
                <span className="block truncate text-sm-ui text-primary">{entry.name}</span>
                <span className="block truncate text-xs-ui text-tertiary">
                  {entry.id} · {entry.versions.join(', ')}
                  {entry.installed_version ? tr("· installed {version}", { version: entry.installed_version }) : ''}
                </span>
              </span>
              <Button
                size="sm"
                variant="ghost"
                disabled={!active || entry.versions.length === 0}
                onClick={() => {
                  if (!active || entry.versions.length === 0) return
                  void backend
                    .pluginMarketInstall(active, entry.id, entry.versions[0])
                    .then(setPlugins)
                    .catch((cause) => setError(String(cause)))
                }}
              >
                {tr("Install")}
              </Button>
              {entry.can_rollback ? (
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={!active}
                  onClick={() => {
                    if (!active) return
                    void backend
                      .pluginMarketRollback(active, entry.id)
                      .then(() => refresh())
                      .catch((cause) => setError(String(cause)))
                  }}
                >
                  {tr("Rollback")}
                </Button>
              ) : null}
            </div>
          ))}
        </div>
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

export function SkillsPage() {
  const activeProject = useSessionStore((state) => state.activeProject)
  const trusted = useSessionStore((state) =>
    state.activeSessionId
      ? Boolean(state.snapshots[state.activeSessionId]?.diagnostics.workspace_trusted)
      : false,
  )
  const [skills, setSkills] = useState<SkillView[]>([])
  const [filter, setFilter] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)

  const refresh = async () => {
    if (!activeProject) return
    setLoading(true)
    setError(null)
    try {
      setSkills(await backend.skillsList(activeProject, trusted))
    } catch (cause) {
      setError(String(cause))
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    void refresh()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeProject, trusted])

  const visible = skills.filter((skill) => {
    const needle = filter.trim().toLowerCase()
    return (
      needle.length === 0 ||
      skill.name.toLowerCase().includes(needle) ||
      skill.description.toLowerCase().includes(needle)
    )
  })

  return (
    <div>
      <PageSection
        title={t.skills}
        description={tr("Skills are discovered from user and trusted project roots. The model invokes them by description; slash commands invoke them by name.")}
      >
        <div className="mb-[var(--gap-2)] flex items-center gap-[var(--gap-1)]">
          <Input
            value={filter}
            onChange={(event) => setFilter(event.target.value)}
            placeholder={tr("Filter skills")}
            aria-label={tr("Filter skills")}
            className="min-w-0 flex-1"
          />
          <Button size="sm" variant="ghost" disabled={loading} onClick={() => void refresh()}>
            {loading ? t.loading : t.refresh}
          </Button>
        </div>
        {error ? (
          <div className="mb-[var(--gap-2)] text-xs-ui text-[var(--diff-del)]">{error}</div>
        ) : null}
        {visible.length === 0 ? (
          <Empty>
            {skills.length === 0
              ? tr("No skills discovered in the user or project roots.")
              : tr("No skill matches the filter.")}
          </Empty>
        ) : (
          visible.map((skill) => (
            <div key={skill.name} className="border-b border-subtle py-[var(--gap-2)] last:border-b-0">
              <div className="flex flex-wrap items-center gap-[var(--gap-1)]">
                <span className="text-sm-ui font-medium text-primary">{skill.name}</span>
                <span className="rounded-full border border-subtle px-[var(--gap-1)] text-xs-ui text-tertiary">
                  {skill.user_invocable ? tr("slash") : tr("model-only")}
                </span>
                {skill.model_invocable ? null : (
                  <span className="rounded-full border border-subtle px-[var(--gap-1)] text-xs-ui text-tertiary">
                    {tr("not model-invoked")}
                  </span>
                )}
                {skill.model ? (
                  <span className="text-xs-ui text-tertiary">{tr("model: {model}", { model: skill.model })}</span>
                ) : null}
                {skill.effort ? (
                  <span className="text-xs-ui text-tertiary">
                    {tr("effort: {effort}", {
                      effort: tr(
                        skill.effort.charAt(0).toUpperCase() + skill.effort.slice(1),
                      ),
                    })}
                  </span>
                ) : null}
              </div>
              <div className="mt-[calc(var(--space)*0.5)] text-sm-ui text-secondary">
                {skill.description || t.noDescription}
              </div>
              {skill.allowed_tools.length > 0 ? (
                <div className="mt-[calc(var(--space)*0.5)] text-xs-ui text-tertiary">
                  {tr("allowed tools: {tools}", { tools: skill.allowed_tools.join(', ') })}
                </div>
              ) : null}
              <div className="mt-[calc(var(--space)*0.5)] truncate font-mono text-xs-ui text-tertiary">
                {skill.path}
              </div>
            </div>
          ))
        )}
      </PageSection>
    </div>
  )
}

export function CommandsPage() {
  const activeProject = useSessionStore((state) => state.activeProject)
  const trusted = useSessionStore((state) =>
    state.activeSessionId
      ? Boolean(state.snapshots[state.activeSessionId]?.diagnostics.workspace_trusted)
      : false,
  )
  const [commands, setCommands] = useState<CommandView[]>([])
  const [filter, setFilter] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)

  const refresh = async () => {
    if (!activeProject) return
    setLoading(true)
    setError(null)
    try {
      setCommands(await backend.commandsList(activeProject, trusted))
    } catch (cause) {
      setError(String(cause))
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    void refresh()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeProject, trusted])

  const visible = commands.filter((command) => {
    const needle = filter.trim().toLowerCase()
    return (
      needle.length === 0 ||
      command.name.toLowerCase().includes(needle) ||
      command.description.toLowerCase().includes(needle) ||
      command.aliases.some((alias) => alias.toLowerCase().includes(needle))
    )
  })

  return (
    <div>
      <PageSection
        title={t.commands}
        description={tr("Built-in commands, prompt commands, skills, panels, and MCP prompts available to the composer. Type / in the composer to run one.")}
      >
        <div className="mb-[var(--gap-2)] flex items-center gap-[var(--gap-1)]">
          <Input
            value={filter}
            onChange={(event) => setFilter(event.target.value)}
            placeholder={tr("Filter commands")}
            aria-label={tr("Filter commands")}
            className="min-w-0 flex-1"
          />
          <Button size="sm" variant="ghost" disabled={loading} onClick={() => void refresh()}>
            {loading ? t.loading : t.refresh}
          </Button>
        </div>
        {error ? (
          <div className="mb-[var(--gap-2)] text-xs-ui text-[var(--diff-del)]">{error}</div>
        ) : null}
        {visible.length === 0 ? (
          <Empty>
            {commands.length === 0
              ? tr("No commands discovered.")
              : tr("No command matches the filter.")}
          </Empty>
        ) : (
          visible.map((command) => (
            <div
              key={command.name}
              className="flex items-start justify-between gap-[var(--gap-2)] border-b border-subtle py-[var(--gap-2)] last:border-b-0"
            >
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-[var(--gap-1)]">
                  <span className="font-mono text-sm-ui text-primary">/{command.name}</span>
                  <span className="rounded-full border border-subtle px-[var(--gap-1)] text-xs-ui text-tertiary">
                    {tr(command.kind)}
                  </span>
                  {command.aliases.map((alias) => (
                    <span key={alias} className="text-xs-ui text-tertiary">
                      /{alias}
                    </span>
                  ))}
                  {command.hint ? (
                    <span className="font-mono text-xs-ui text-tertiary">{command.hint}</span>
                  ) : null}
                </div>
                <div className="mt-[calc(var(--space)*0.5)] text-sm-ui text-secondary">
                  {command.description}
                </div>
              </div>
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  useUiStore.getState().setComposerInsert(`/${command.name} `)
                  useUiStore.getState().setSettingsOpen(false)
                  useSessionStore.getState().notify('info', tr("Inserted /{command} into the composer.", { command: command.name }))
                }}
              >
                {tr("Insert")}
              </Button>
            </div>
          ))
        )}
      </PageSection>
    </div>
  )
}

export function SystemPage() {
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const cwd = useSessionStore((state) => state.cwd)
  const activeProject = useSessionStore((state) => state.activeProject)
  const sessionRoot = useSessionStore((state) => state.sessionRoot)
  const diagnostics = snapshot?.diagnostics
  const additionalDirectories = snapshot?.additional_directories ?? []
  const setAdditionalDirectories = useSessionStore(
    (state) => state.setAdditionalDirectories,
  )
  const [trusting, setTrusting] = useState(false)
  const [rootsDraft, setRootsDraft] = useState(additionalDirectories.join('\n'))
  const active = useSessionStore((state) => state.activeSessionId)
  const { copied, copy } = useCopy()

  useEffect(() => {
    setRootsDraft(additionalDirectories.join('\n'))
  }, [additionalDirectories])

  const setTrusted = async (trusted: boolean) => {
    setTrusting(true)
    try {
      await backend.trustProject(activeProject, trusted)
      useSessionStore
        .getState()
        .notify(
          'info',
          trusted
            ? tr("Project trusted. Reopen the session to load project config.")
            : tr("Project trust revoked. Reopen the session to apply."),
        )
    } catch (error) {
      useSessionStore.getState().notify('error', String(error))
    } finally {
      setTrusting(false)
    }
  }
  return (
    <div>
      <PageSection title={t.system} description={tr("Read-only facts about this computer and workspace.")}>
        <InfoRow label={t.workspaceLabel} value={diagnostics?.workspace ?? cwd} />
        <InfoRow label={t.sessionRoot} value={diagnostics?.session_root ?? sessionRoot} />
        <InfoRow
          label={t.permissionLabel}
          value={
            diagnostics
              ? (PERMISSION_MODES.find((entry) => entry.value === diagnostics.permission_mode)
                  ?.label ?? diagnostics.permission_mode)
              : undefined
          }
        />
        <InfoRow label={tr("Sandbox")} value={diagnostics ? tr(diagnostics.sandbox_mode) : undefined} />
        <InfoRow label={tr("Sandbox read")} value={diagnostics ? tr(diagnostics.sandbox_read) : undefined} />
        <InfoRow
          label={tr("Sandbox network")}
          value={diagnostics ? tr(diagnostics.sandbox_network) : undefined}
        />
        <InfoRow
          label={tr("Workspace trusted")}
          value={diagnostics ? tr(diagnostics.workspace_trusted ? "true" : "false") : undefined}
        />
        <div className="flex justify-end gap-[var(--gap-2)] border-b border-subtle py-[var(--gap-2)]">
          <Button
            size="sm"
            variant="ghost"
            disabled={trusting || !activeProject}
            onClick={() => void setTrusted(true)}
          >
            {tr("Trust project")}
          </Button>
          <Button
            size="sm"
            variant="ghost"
            disabled={trusting || !activeProject || !diagnostics?.workspace_trusted}
            onClick={() => void setTrusted(false)}
          >
            {tr("Revoke trust")}
          </Button>
        </div>
        <InfoRow
          label={tr("Read-only")}
          value={diagnostics ? tr(diagnostics.read_only ? "true" : "false") : undefined}
        />
        <div className="border-b border-subtle py-[var(--gap-2)]">
          <div className="mb-[var(--gap-1)] text-sm-ui text-secondary">
            {tr("Additional directories")}
          </div>
          <textarea
            value={rootsDraft}
            onChange={(event) => setRootsDraft(event.target.value)}
            placeholder={tr("One absolute or project-relative path per line")}
            rows={3}
            className="w-full rounded-[var(--r-sm)] border border-border bg-raised p-[var(--gap-2)] font-mono text-xs-ui text-primary focus:border-[var(--accent-focus)]"
          />
          <div className="mt-[var(--gap-1)] flex justify-end">
            <Button
              size="sm"
              variant="ghost"
              onClick={() => {
                const roots = rootsDraft
                  .split(/[\n,]+/)
                  .map((value) => value.trim())
                  .filter(Boolean)
                void setAdditionalDirectories(roots)
              }}
            >
              {tr("Apply directories")}
            </Button>
          </div>
        </div>
        <div className="flex items-center justify-between gap-[var(--gap-2)] border-b border-subtle py-[var(--gap-2)]">
          <div>
            <div className="text-sm-ui text-secondary">{tr("Diagnostic export")}</div>
            <div className="text-xs-ui text-tertiary">
              {tr("Redacted JSON with metrics, routes, and policy facts. No prompt or tool content.")}
            </div>
          </div>
          <Button
            size="sm"
            variant="ghost"
            disabled={!active}
            onClick={() => {
              if (!active) return
              void backend
                .exportDiagnostics(active)
                .then(copy)
                .catch((cause) => useSessionStore.getState().notify('error', String(cause)))
            }}
          >
            <Copy size={13} /> {copied ? t.copied : tr("Copy diagnostics")}
          </Button>
        </div>
        <InfoRow label={tr("Locale")} value={diagnostics?.locale} />
        <InfoRow
          label={tr("Disk free")}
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
      <PageSection title={t.developer} description={tr("Diagnostics for the active session.")}>
        <InfoRow label={tr("Version")} value={version} />
        <InfoRow label={tr("Session")} value={snapshot?.session_id} />
        <InfoRow label={tr("Provider")} value={diagnostics?.provider} />
        <InfoRow label={tr("Model")} value={diagnostics?.model} />
        <InfoRow label={tr("Base URL")} value={diagnostics?.base_url} />
        <InfoRow
          label={tr("Credential")}
          value={
            diagnostics ? tr(diagnostics.credential_present ? "true" : "false") : undefined
          }
        />
        <InfoRow
          label={tr("Policy source")}
          value={diagnostics ? tr(diagnostics.policy_source) : undefined}
        />
        <InfoRow label={tr("Policy rules")} value={diagnostics?.policy_rules} />
        <InfoRow label={tr("Trace")} value={diagnostics?.trace_path} />
        <InfoRow label="MCP" value={localizeDiagnosticCount(diagnostics?.mcp)} />
        <InfoRow label={tr("Plugins")} value={localizeDiagnosticCount(diagnostics?.plugins)} />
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
