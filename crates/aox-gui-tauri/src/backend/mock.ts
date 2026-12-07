import {
  bootstrap,
  catalog,
  DEMO_EMPTY_SESSION,
  DEMO_SESSION,
  demoSnapshot,
  emptySnapshot,
  filePreviews,
  fontFamilies,
  fsEntries,
  gitDiff,
  gitSummary,
  projects as fixtureProjects,
  queue,
  selection,
  settingsView,
} from './fixtures'
import type {
  AgentBackend,
  Bootstrap,
  DevServerView,
  FilePreview,
  FontFamilyView,
  FsEntry,
  GitFileDiff,
  GitSummary,
  GoalView,
  GuiEvent,
  GuiSnapshot,
  JobView,
  MarketPluginView,
  McpOAuthView,
  McpServerView,
  Message,
  ModelSelection,
  ModelSelectionRecord,
  ModelUpdateInput,
  OpenSessionResult,
  PendingMcpView,
  PermissionMode,
  PermissionRuleView,
  PluginView,
  ProjectInfo,
  ProviderAddInput,
  ProviderCatalogView,
  ProviderSaveInput,
  ProviderTestView,
  PrunePreview,
  ScannedModelView,
  ScheduleView,
  SessionSearchHit,
  SessionSummary,
  SettingsView,
  SettingValue,
  TeamBoardView,
  UpdateInfoView,
  SkillView,
  CommandView,
  AgentDefaultsView,
  AgentDefaultsInput,
  McpConfigView,
  UserAnswer,
  WorktreeView,
} from './types'

export function fixtureName(): string | null {
  if (typeof window === 'undefined') return null
  return new URLSearchParams(window.location.search).get('fixture')
}

type Timer = ReturnType<typeof setTimeout>

export class MockBackend implements AgentBackend {
  private handlers = new Set<(event: GuiEvent) => void>()
  private snapshots = new Map<string, GuiSnapshot>()
  private projects: ProjectInfo[] = structuredClone(fixtureProjects)
  private settings: SettingsView = settingsView()
  private timers = new Set<Timer>()
  private ptySeq = 1
  private newSeq = 1

  private emit(event: GuiEvent) {
    for (const handler of this.handlers) handler(event)
  }

  private later(fn: () => void, ms: number) {
    const timer = setTimeout(() => {
      this.timers.delete(timer)
      fn()
    }, ms)
    this.timers.add(timer)
    return timer
  }

  private clearTimers() {
    for (const timer of this.timers) clearTimeout(timer)
    this.timers.clear()
  }

  private store(id: string): GuiSnapshot {
    let snapshot = this.snapshots.get(id)
    if (!snapshot) {
      snapshot = emptySnapshot(id)
      this.snapshots.set(id, snapshot)
    }
    return snapshot
  }

  private publish(snapshot: GuiSnapshot) {
    // Snapshots are immutable render inputs. Publishing a fresh object keeps
    // reference-based subscribers honest; mutating in place would hide updates.
    const next = structuredClone(snapshot)
    this.snapshots.set(next.session_id, next)
    this.emit({ type: 'snapshot', session_id: next.session_id, snapshot: next })
  }

  async bootstrap(_knownProjects?: string[]): Promise<Bootstrap> {
    return { ...bootstrap(), projects: structuredClone(this.projects) }
  }

  async listProjectSessions(project: string): Promise<SessionSummary[]> {
    return this.projects.find((entry) => entry.path === project)?.sessions ?? []
  }

  async openSession(
    project: string,
    sessionId: string | null,
    _readOnly = false,
  ): Promise<OpenSessionResult> {
    const fixture = fixtureName()
    let id = sessionId
    if (!id) {
      id = `mock-${Date.now()}-${this.newSeq++}`
      const snapshot = emptySnapshot(id)
      snapshot.diagnostics.workspace = project
      snapshot.diagnostics.session_root = `${project}\\.aox\\sessions`
      this.snapshots.set(id, snapshot)
      const summary = this.newSummary(id, project)
      const target = this.projects.find((entry) => entry.path === project)
      if (target) target.sessions.unshift(summary)
      else this.projects.push({ path: project, name: project.split(/[\\/]/).pop() ?? project, sessions: [summary] })
      return { session_id: id, snapshot: structuredClone(snapshot) }
    }
    let snapshot = this.snapshots.get(id)
    if (!snapshot) {
      if (id === DEMO_SESSION) {
        snapshot = demoSnapshot({
          running: fixture === 'transcript' || fixture === 'workspace',
          question: fixture === 'question',
          approval: fixture === 'approval',
          error: fixture === 'error',
          long: fixture === 'long',
        })
      } else {
        snapshot = emptySnapshot(id)
      }
      this.snapshots.set(id, snapshot)
    }
    if ((fixture === 'transcript' || fixture === 'workspace') && id === DEMO_SESSION) {
      this.startDemoStream(id)
    }
    return { session_id: id, snapshot: structuredClone(snapshot) }
  }

  private newSummary(id: string, project: string): SessionSummary {
    const nowMs = Date.now()
    return {
      id,
      created_at: nowMs,
      updated_at: nowMs,
      cwd: project,
      message_count: 0,
      bytes: 0,
      origin: 'user',
      format_version: 5,
      delegation_depth: 0,
      interpretable: true,
      model: {
        provider_id: 'deepseek',
        provider_kind: 'anthropic',
        model_key: 'flash',
        upstream_model: 'deepseek-v4-1-flash-1017',
        reasoning_effort: 'max',
      },
    }
  }

  private startDemoStream(id: string) {
    const chunks = [
      '我先复核了 `OverlayStack::close_top()` 的输入路径，',
      '确认 `Esc` 现在只会交给栈顶表面，',
      '并且审批卡不会在重绘时被问题卡覆盖。',
      '接下来把 model picker 与 info panel 的组合也参数化进同一组测试。',
    ]
    let index = 0
    const tick = () => {
      if (index >= chunks.length) return
      this.emit({
        type: 'stream',
        session_id: id,
        text: chunks[index],
        reasoning: index === 0 ? '检查 overlay 栈顶与焦点恢复的时序。' : '',
        tool: null,
      })
      index += 1
      this.later(tick, 900)
    }
    this.later(tick, 700)
  }

  async closeSession(sessionId: string): Promise<void> {
    this.clearTimers()
    this.snapshots.delete(sessionId)
  }

  private sessionsOf(project: string): SessionSummary[] {
    return this.projects.find((entry) => entry.path === project)?.sessions ?? []
  }

  private setSessions(project: string, sessions: SessionSummary[]): SessionSummary[] {
    const target = this.projects.find((entry) => entry.path === project)
    if (target) target.sessions = sessions
    return sessions
  }

  async deleteSession(project: string, sessionId: string): Promise<SessionSummary[]> {
    this.snapshots.delete(sessionId)
    return this.setSessions(
      project,
      this.sessionsOf(project).filter((session) => session.id !== sessionId),
    )
  }

  async renameSession(
    project: string,
    sessionId: string,
    title: string | null,
  ): Promise<SessionSummary[]> {
    return this.setSessions(
      project,
      this.sessionsOf(project).map((session) =>
        session.id === sessionId
          ? { ...session, title: title?.trim() ? title : undefined }
          : session,
      ),
    )
  }

  async archiveSession(
    project: string,
    sessionId: string,
    archived: boolean,
  ): Promise<SessionSummary[]> {
    return this.setSessions(
      project,
      this.sessionsOf(project).map((session) =>
        session.id === sessionId ? { ...session, archived } : session,
      ),
    )
  }

  async pinSession(
    project: string,
    sessionId: string,
    pinned: boolean,
  ): Promise<SessionSummary[]> {
    return this.setSessions(
      project,
      this.sessionsOf(project).map((session) =>
        session.id === sessionId ? { ...session, pinned } : session,
      ),
    )
  }

  async pruneSessions(
    project: string,
    keep: string | null,
    _retentionDays: number,
    dryRun: boolean,
  ): Promise<PrunePreview> {
    const candidates = this.sessionsOf(project).filter(
      (session) => session.id !== keep && session.origin === 'user' && session.interpretable,
    )
    const preview: PrunePreview = {
      sessions: candidates,
      total_bytes: candidates.reduce((sum, session) => sum + session.bytes, 0),
    }
    if (!dryRun) {
      this.setSessions(
        project,
        this.sessionsOf(project).filter(
          (session) => !candidates.some((candidate) => candidate.id === session.id),
        ),
      )
    }
    return preview
  }

  async searchSessions(
    project: string,
    query: string,
    limit = 20,
  ): Promise<SessionSearchHit[]> {
    const needle = query.trim().toLowerCase()
    if (!needle) return []
    return this.sessionsOf(project)
      .filter((session) => (session.title ?? '').toLowerCase().includes(needle))
      .slice(0, limit)
      .map((summary) => ({ summary, snippet: summary.title }))
  }

  async forkSession(project: string, sessionId: string): Promise<SessionSummary> {
    const nowMs = Date.now()
    const id = `mock-fork-${nowMs}`
    const summary = this.newSummary(id, project)
    summary.parent = sessionId
    summary.origin = 'fork'
    summary.title = 'Forked session'
    const target = this.projects.find((entry) => entry.path === project)
    if (target) target.sessions.unshift(summary)
    this.snapshots.set(id, emptySnapshot(id))
    return summary
  }

  async send(
    sessionId: string,
    text: string,
    mode: 'now' | 'queue',
    _attachments?: string[],
  ): Promise<void> {
    const snapshot = this.store(sessionId)
    if (mode === 'queue' && snapshot.status === 'running') {
      snapshot.queue.next_turn.push({ id: `q-${Date.now()}`, text, target: 'next_turn' })
      this.publish(snapshot)
      return
    }
    const userMessage: Message = {
      id: `m-user-${Date.now()}`,
      role: 'user',
      source: { type: 'user' },
      content: [{ type: 'text', data: { text } }],
      created_at: Date.now(),
      is_error: false,
    }
    snapshot.conversation.messages = [...snapshot.conversation.messages, userMessage]
    snapshot.conversation.status = 'running'
    snapshot.status = 'running'
    this.publish(snapshot)

    const reply =
      '收到。我先按当前会话的权限模式检查工作区，再给出具体改动。' +
      (text.includes('test') || text.includes('测试')
        ? ' 测试会在改动完成后统一运行。'
        : '')
    let index = 0
    const step = () => {
      if (index < reply.length) {
        this.emit({
          type: 'stream',
          session_id: sessionId,
          text: reply.slice(index, index + 4),
          reasoning: '',
          tool: null,
        })
        index += 4
        this.later(step, 40)
        return
      }
      const streamed = this.snapshots.get(sessionId)
      if (!streamed) return
      streamed.conversation.messages = [
        ...streamed.conversation.messages,
        {
          id: `m-assistant-${Date.now()}`,
          role: 'assistant',
          source: { type: 'model', provider: 'deepseek', model: 'deepseek-v4-1-flash-1017' },
          content: [{ type: 'text', data: { text: reply } }],
          created_at: Date.now(),
          is_error: false,
        },
      ]
      streamed.conversation.status = 'idle'
      streamed.status = 'idle'
      this.publish(streamed)
    }
    this.later(step, 500)
  }

  async interrupt(sessionId: string): Promise<void> {
    this.clearTimers()
    const snapshot = this.store(sessionId)
    snapshot.conversation.status = 'idle'
    snapshot.status = 'idle'
    this.publish(snapshot)
  }

  async respondApproval(
    sessionId: string,
    _requestId: string,
    _decision: 'allow_once' | 'allow_always' | 'deny' | 'cancel',
  ): Promise<void> {
    const snapshot = this.store(sessionId)
    snapshot.conversation.pending_approval = undefined
    this.publish(snapshot)
  }

  async respondQuestion(
    sessionId: string,
    _callId: string,
    answers: UserAnswer[] | null,
  ): Promise<void> {
    const snapshot = this.store(sessionId)
    snapshot.conversation.pending_question = undefined
    if (answers) {
      const ask = snapshot.conversation.tool_cards.find((card) => card.name === 'ask_user')
      if (ask) {
        ask.status = 'succeeded'
        ask.output = `User answered the questions: ${JSON.stringify({ answers })}`
      }
    }
    this.publish(snapshot)
  }

  async selectModel(
    sessionId: string,
    value: ModelSelection,
    _scope: 'session' | 'default' = 'session',
  ): Promise<void> {
    const snapshot = this.store(sessionId)
    const provider = catalog.providers.find((entry) => entry.id === value.provider)
    const model = provider?.models.find((entry) => entry.key === value.model)
    const record: ModelSelectionRecord = {
      provider_id: value.provider,
      provider_kind: provider?.kind ?? value.provider,
      model_key: value.model,
      upstream_model: model?.model ?? value.model,
      reasoning_effort: value.reasoning_effort,
    }
    snapshot.selection = { selected: record, last_used: snapshot.selection.last_used, pending: true }
    snapshot.diagnostics.provider = value.provider
    snapshot.diagnostics.model = record.upstream_model
    this.publish(snapshot)
  }

  async rewindLastTurn(_sessionId: string): Promise<number> {
    return 0
  }

  async compactSession(_sessionId: string): Promise<void> {}

  async editQueued(_sessionId: string, _messageId: string, _text: string): Promise<void> {}

  async removeQueued(_sessionId: string, _messageId: string): Promise<void> {}

  async stopTask(_sessionId: string, _taskId: string): Promise<boolean> {
    return false
  }

  async setWorkingDirectory(sessionId: string, path: string): Promise<string> {
    const snapshot = this.store(sessionId)
    snapshot.diagnostics.workspace = path
    return path
  }

  async continueInterrupted(_sessionId: string): Promise<string | null> {
    return null
  }

  async exportDiagnostics(_sessionId: string): Promise<string> {
    return '{"mock": true}'
  }

  async setAdditionalDirectories(_sessionId: string, roots: string[]): Promise<string[]> {
    return roots
  }

  async setProviderCredential(
    _sessionId: string,
    _provider: string,
    _secret: string,
  ): Promise<void> {}

  async clearProviderCredential(_sessionId: string, _provider: string): Promise<void> {}

  async testProvider(_sessionId: string, provider: string): Promise<ProviderTestView> {
    return { provider, reachable: true, message: 'mock provider is reachable' }
  }

  async reloadCatalog(_sessionId: string): Promise<ProviderCatalogView | null> {
    return catalog
  }

  async addProvider(_sessionId: string, _input: ProviderAddInput): Promise<void> {}

  async removeProvider(_sessionId: string, _provider: string): Promise<void> {}

  async updateModel(_sessionId: string, _input: ModelUpdateInput): Promise<void> {}

  async leavePlanMode(sessionId: string): Promise<PermissionMode> {
    const snapshot = this.store(sessionId)
    snapshot.diagnostics.permission_mode = 'default'
    return 'default'
  }

  async setPermissionMode(
    sessionId: string,
    mode: PermissionMode,
    _acknowledged?: boolean,
  ): Promise<SettingsView> {
    const snapshot = this.store(sessionId)
    snapshot.diagnostics.permission_mode = mode
    const row = this.settings.settings.find((setting) => setting.key === 'permissions.mode')
    if (row) row.value = { kind: 'enum', value: mode }
    this.publish(snapshot)
    return structuredClone(this.settings)
  }

  async forkSessionAt(
    project: string,
    sessionId: string,
    _messageId: string,
  ): Promise<SessionSummary> {
    return this.forkSession(project, sessionId)
  }

  async getSnapshot(sessionId: string): Promise<GuiSnapshot> {
    return structuredClone(this.store(sessionId))
  }

  async getSettings(_sessionId: string): Promise<SettingsView> {
    return structuredClone(this.settings)
  }

  async updateSetting(
    _sessionId: string,
    key: string,
    value: SettingValue,
  ): Promise<SettingsView> {
    const row = this.settings.settings.find((setting) => setting.key === key)
    if (row) row.value = value
    return structuredClone(this.settings)
  }

  async saveAgentDefaults(_sessionId: string): Promise<void> {}

  async setUiLocale(_locale: string): Promise<void> {}

  async subscribe(handler: (event: GuiEvent) => void): Promise<() => void> {
    this.handlers.add(handler)
    return () => this.handlers.delete(handler)
  }

  async listDir(_project: string, path: string): Promise<FsEntry[]> {
    if (fixtureName() === 'pane-error') throw new Error('Unable to read the workspace: access denied.')
    return structuredClone(fsEntries[path] ?? [])
  }

  async searchFiles(_project: string, query: string): Promise<FsEntry[]> {
    const needle = query.toLowerCase()
    return Object.values(fsEntries)
      .flat()
      .filter((entry) => entry.name.toLowerCase().includes(needle))
      .slice(0, 60)
      .map((entry) => structuredClone(entry))
  }

  async readFile(_project: string, path: string): Promise<FilePreview> {
    if (fixtureName() === 'pane-error') {
      throw new Error('Unable to read the file: access denied.')
    }
    const preview = filePreviews[path]
    if (!preview) throw new Error(`Preview unavailable for ${path}`)
    return structuredClone(preview)
  }

  async gitSummary(_project: string): Promise<GitSummary> {
    if (fixtureName() === 'pane-error') throw new Error('git status failed: not a repository')
    return structuredClone(gitSummary)
  }

  async gitFileDiff(_project: string, _path: string): Promise<GitFileDiff> {
    return { text: gitDiff, truncated: false }
  }

  async listWorktrees(_project: string): Promise<WorktreeView[]> {
    return []
  }

  async createWorktree(
    project: string,
    name: string,
    base: string | null,
  ): Promise<WorktreeView> {
    return {
      path: `${project}\\.aox\\worktrees\\${name}`,
      branch: `worktree-${name}`,
      base: base ?? 'HEAD',
      dirty: false,
      main: false,
    }
  }

  async removeWorktree(_project: string, _path: string, _force: boolean): Promise<void> {}

  async detectDevServers(): Promise<DevServerView[]> {
    return []
  }

  async listSystemFonts(_refresh = false): Promise<FontFamilyView[]> {
    return structuredClone(fontFamilies)
  }

  async openExternal(_url: string): Promise<void> {}

  async checkUpdate(_endpoint: string, _pubkey: string): Promise<UpdateInfoView | null> {
    return null
  }

  async installUpdate(_endpoint: string, _pubkey: string): Promise<void> {}

  async skillsList(_project: string, _trusted: boolean): Promise<SkillView[]> {
    return []
  }

  async commandsList(_project: string, _trusted: boolean): Promise<CommandView[]> {
    return []
  }

  async globalProviders(): Promise<ProviderCatalogView> {
    return structuredClone(catalog)
  }

  async globalProviderScanModels(_input: {
    protocol: 'anthropic' | 'openai'
    baseUrl?: string
    apiKey?: string
    providerId?: string
  }): Promise<ScannedModelView[]> {
    return [
      {
        id: 'claude-sonnet-4-6',
        display_name: 'Claude Sonnet 4.6',
        context_window: 200_000,
        max_output_tokens: 16_384,
        image_input: true,
        reasoning_efforts: ['low', 'medium', 'high', 'xhigh', 'max'],
      },
      {
        id: 'deepseek-v4-flash',
        display_name: 'DeepSeek V4 Flash',
        context_window: 1_000_000,
        max_output_tokens: 131_072,
        image_input: true,
        reasoning_efforts: ['low', 'high', 'max'],
      },
    ]
  }

  async globalProviderSave(_input: ProviderSaveInput): Promise<ProviderCatalogView> {
    return structuredClone(catalog)
  }

  async globalProviderAdd(_input: ProviderAddInput): Promise<ProviderCatalogView> {
    return structuredClone(catalog)
  }

  async globalProviderRemove(_provider: string): Promise<ProviderCatalogView> {
    return structuredClone(catalog)
  }

  async globalUpdateModel(_input: ModelUpdateInput): Promise<ProviderCatalogView> {
    return structuredClone(catalog)
  }

  async globalRemoveModel(_provider: string, _key: string): Promise<ProviderCatalogView> {
    return structuredClone(catalog)
  }

  async globalSetProviderCredential(
    _provider: string,
    _secret: string,
  ): Promise<ProviderCatalogView> {
    return structuredClone(catalog)
  }

  async globalClearProviderCredential(_provider: string): Promise<ProviderCatalogView> {
    return structuredClone(catalog)
  }

  async globalSetDefaultModel(
    _provider: string,
    _model: string,
    _reasoningEffort: string | null,
  ): Promise<void> {}

  async globalSetPermissionMode(_mode: PermissionMode): Promise<void> {}

  async globalAgentDefaults(): Promise<AgentDefaultsView> {
    return {
      max_steps: 100,
      max_retries: 3,
      idle_timeout_ms: 90_000,
      system_prompt: null,
      compaction_enabled: true,
      compaction_trigger_tokens: null,
      compaction_retain_percent: 16,
      compaction_max_summary_tokens: 20_000,
    }
  }

  async globalSaveAgentDefaults(patch: AgentDefaultsInput): Promise<AgentDefaultsView> {
    return patch
  }

  async globalMcpServers(): Promise<McpConfigView[]> {
    return []
  }

  async globalMcpUpsert(
    _name: string,
    _enabled: boolean,
    _command: string,
    _url: string | null,
    _args: string[],
  ): Promise<McpConfigView[]> {
    return []
  }

  async globalMcpSetEnabled(_name: string, _enabled: boolean): Promise<McpConfigView[]> {
    return []
  }

  async globalMcpRemove(_name: string): Promise<McpConfigView[]> {
    return []
  }

  async teamBoard(_project: string, _sessionId: string): Promise<TeamBoardView> {
    return { version: 0, tasks: [], messages: [], unread: {}, write_scope_warnings: {} }
  }

  async teamTaskAdd(
    _project: string,
    _sessionId: string,
    id: string,
    subject: string,
    description: string,
    dependencies: string[],
    writeScopes: string[],
  ): Promise<TeamBoardView> {
    return {
      version: 1,
      tasks: [
        {
          id,
          subject,
          description,
          status: 'pending',
          owner: null,
          dependencies,
          write_scopes: writeScopes,
          version: 1,
        },
      ],
      messages: [],
      unread: {},
      write_scope_warnings: {},
    }
  }

  async teamTaskClaim(
    _project: string,
    _sessionId: string,
    _id: string,
    _owner: string,
    _expectedVersion: number,
  ): Promise<TeamBoardView> {
    return this.teamBoard('', '')
  }

  async teamTaskComplete(
    _project: string,
    _sessionId: string,
    _id: string,
    _expectedVersion: number,
  ): Promise<TeamBoardView> {
    return this.teamBoard('', '')
  }

  async teamTaskReopen(
    _project: string,
    _sessionId: string,
    _id: string,
    _expectedVersion: number,
  ): Promise<TeamBoardView> {
    return this.teamBoard('', '')
  }

  async teamTaskReassign(
    _project: string,
    _sessionId: string,
    _id: string,
    _owner: string | null,
    _expectedVersion: number,
  ): Promise<TeamBoardView> {
    return this.teamBoard('', '')
  }

  async teamTaskEdit(
    _project: string,
    _sessionId: string,
    _id: string,
    _subject: string | null,
    _description: string | null,
    _writeScopes: string[] | null,
    _expectedVersion: number,
  ): Promise<TeamBoardView> {
    return this.teamBoard('', '')
  }

  async teamSend(
    _project: string,
    _sessionId: string,
    _from: string,
    _to: string,
    _body: string,
  ): Promise<TeamBoardView> {
    return this.teamBoard('', '')
  }

  async teamMarkRead(
    _project: string,
    _sessionId: string,
    _owner: string,
    _messageId: number,
  ): Promise<TeamBoardView> {
    return this.teamBoard('', '')
  }

  async jobsList(_sessionId: string): Promise<JobView[]> {
    return []
  }

  async jobKill(_sessionId: string, _jobId: string): Promise<void> {}

  async schedulesList(_sessionId: string): Promise<ScheduleView[]> {
    return []
  }

  async scheduleSetActive(
    _sessionId: string,
    scheduleId: string,
    active: boolean,
  ): Promise<ScheduleView> {
    return this.scheduleView(scheduleId, active ? 'active' : 'paused')
  }

  async scheduleRunNow(_sessionId: string, scheduleId: string): Promise<ScheduleView> {
    return this.scheduleView(scheduleId, 'active')
  }

  async scheduleDelete(_sessionId: string, _scheduleId: string): Promise<void> {}

  async scheduleCreate(
    _sessionId: string,
    title: string,
    prompt: string,
    afterSeconds: number | null,
    _everySeconds: number | null,
  ): Promise<ScheduleView> {
    return {
      ...this.scheduleView(`mock-schedule-${Date.now()}`, 'active'),
      title,
      prompt,
      timing: { kind: 'after', after_seconds: afterSeconds ?? 60 },
    }
  }

  async mcpList(sessionId: string): Promise<McpServerView[]> {
    return this.store(sessionId).diagnostics.mcp_servers
  }

  async mcpSetEnabled(_sessionId: string, _name: string, _enabled: boolean): Promise<void> {}

  async mcpRestart(_sessionId: string, _name: string): Promise<void> {}

  async mcpBeginOAuth(_sessionId: string, _name: string): Promise<McpOAuthView> {
    return { id: 'mock-oauth', phase: 'waiting-browser', authorization_url: null }
  }

  async mcpCancelOAuth(_sessionId: string, _name: string): Promise<void> {}

  async mcpApprove(_project: string, _pending: PendingMcpView): Promise<void> {}

  async permissionRules(_sessionId: string): Promise<PermissionRuleView[]> {
    return []
  }

  async addPermissionRule(
    _sessionId: string,
    _behavior: 'allow' | 'ask' | 'deny',
    _text: string,
  ): Promise<void> {}

  async removePermissionRule(_sessionId: string, _text: string): Promise<boolean> {
    return false
  }

  async mcpRevoke(_project: string, _name: string): Promise<void> {}

  async trustProject(_project: string, _trusted: boolean): Promise<void> {}

  async pluginsList(): Promise<PluginView[]> {
    return []
  }

  async pluginEnable(_id: string): Promise<PluginView[]> {
    return []
  }

  async pluginDisable(_id: string): Promise<PluginView[]> {
    return []
  }

  async pluginUninstall(_id: string): Promise<PluginView[]> {
    return []
  }

  async pluginInstall(_manifest: string): Promise<PluginView[]> {
    return []
  }

  async pluginConfigure(
    _sessionId: string,
    _id: string,
    _values: Record<string, string>,
  ): Promise<void> {}

  async pluginMarketSearch(
    _sessionId: string,
    _query: string,
  ): Promise<MarketPluginView[]> {
    return []
  }

  async pluginMarketInstall(
    _sessionId: string,
    _id: string,
    _version: string,
  ): Promise<PluginView[]> {
    return []
  }

  async pluginMarketRollback(
    _sessionId: string,
    _id: string,
  ): Promise<PluginView> {
    return {
      id: _id,
      name: _id,
      version: '0.0.0',
      enabled: false,
      digest_ok: true,
      executable: false,
      declared: {
        tools: false,
        resources: false,
        instructions: false,
        commands: false,
        skills: false,
        agents: false,
        hooks: false,
        lsp: false,
        prompt_sections: false,
        sandbox: 'none',
      },
      contributions: {
        commands: 0,
        skills: 0,
        agents: 0,
        hooks: 0,
        lsp: 0,
        prompt_sections: 0,
      },
    }
  }

  async goalCommand(
    _sessionId: string,
    _action: 'show' | 'create' | 'edit' | 'pause' | 'resume' | 'clear',
    _objective?: string | null,
    _maxGoalRounds?: number | null,
  ): Promise<GoalView | null> {
    return null
  }

  async setGoalRoundDriver(_sessionId: string, _enabled: boolean): Promise<void> {}

  private scheduleView(id: string, status: ScheduleView['status']): ScheduleView {
    const now = Date.now()
    return {
      id,
      title: 'Mock schedule',
      prompt: 'Run the mock task',
      timing: { kind: 'after', after_seconds: 60 },
      target: { kind: 'new', cwd: null },
      status,
      scheduled_at_ms: now,
      scheduled_at: new Date(now).toISOString(),
      created_at_ms: now,
      updated_at_ms: now,
      delivery_count: 0,
    }
  }

  async ptyOpen(
    _project: string,
    _cols: number,
    _rows: number,
    _shell?: string,
  ): Promise<number> {
    const id = this.ptySeq++
    const banner = [
      'Windows PowerShell 5.1',
      'Copyright (C) Microsoft Corporation. All rights reserved.',
      '',
      'PS E:\\AOX> ',
    ].join('\r\n')
    this.later(() => this.emit({ type: 'pty', id, data: banner }), 120)
    return id
  }

  async ptyWrite(id: number, data: string): Promise<void> {
    if (data.includes('\r')) {
      this.later(
        () =>
          this.emit({
            type: 'pty',
            id,
            data: `\r\n${data.trim()}\r\nPS E:\\AOX> `,
          }),
        30,
      )
    } else {
      this.later(() => this.emit({ type: 'pty', id, data }), 10)
    }
  }

  async ptyResize(_id: number, _cols: number, _rows: number): Promise<void> {}

  async ptyClose(id: number): Promise<void> {
    this.emit({ type: 'pty_exit', id, code: 0 })
  }
}

export function demoQueue() {
  return queue()
}

export function demoSelection() {
  return selection()
}

export { DEMO_SESSION, DEMO_EMPTY_SESSION }
