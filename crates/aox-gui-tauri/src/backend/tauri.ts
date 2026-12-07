import { Channel, invoke } from '@tauri-apps/api/core'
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
  ModelSelection,
  OpenSessionResult,
  MarketPluginView,
  McpOAuthView,
  McpServerView,
  ModelUpdateInput,
  PendingMcpView,
  PermissionMode,
  PermissionRuleView,
  PluginView,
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
  TeamBoardView,
  UpdateInfoView,
  SkillView,
  CommandView,
  AgentDefaultsView,
  AgentDefaultsInput,
  McpConfigView,
  SettingValue,
  UserAnswer,
  WorktreeView,
} from './types'

export class TauriBackend implements AgentBackend {
  async bootstrap(knownProjects?: string[]): Promise<Bootstrap> {
    return invoke<Bootstrap>('bootstrap', { known_projects: knownProjects ?? [] })
  }

  async listProjectSessions(project: string): Promise<SessionSummary[]> {
    return invoke<SessionSummary[]>('list_project_sessions', { project })
  }

  async openSession(
    project: string,
    sessionId: string | null,
    readOnly = false,
  ): Promise<OpenSessionResult> {
    return invoke<OpenSessionResult>('open_session', {
      project,
      session_id: sessionId,
      read_only: readOnly,
    })
  }

  async closeSession(sessionId: string): Promise<void> {
    await invoke('close_session', { session_id: sessionId })
  }

  async deleteSession(project: string, sessionId: string): Promise<SessionSummary[]> {
    return invoke<SessionSummary[]>('delete_session', {
      project,
      session_id: sessionId,
    })
  }

  async renameSession(
    project: string,
    sessionId: string,
    title: string | null,
  ): Promise<SessionSummary[]> {
    return invoke<SessionSummary[]>('rename_session', {
      project,
      session_id: sessionId,
      title,
    })
  }

  async archiveSession(
    project: string,
    sessionId: string,
    archived: boolean,
  ): Promise<SessionSummary[]> {
    return invoke<SessionSummary[]>('archive_session', {
      project,
      session_id: sessionId,
      archived,
    })
  }

  async pinSession(
    project: string,
    sessionId: string,
    pinned: boolean,
  ): Promise<SessionSummary[]> {
    return invoke<SessionSummary[]>('pin_session', {
      project,
      session_id: sessionId,
      pinned,
    })
  }

  async pruneSessions(
    project: string,
    keep: string | null,
    retentionDays: number,
    dryRun: boolean,
  ): Promise<PrunePreview> {
    return invoke<PrunePreview>('prune_sessions', {
      project,
      keep,
      retention_days: retentionDays,
      dry_run: dryRun,
    })
  }

  async searchSessions(
    project: string,
    query: string,
    limit = 20,
  ): Promise<SessionSearchHit[]> {
    return invoke<SessionSearchHit[]>('search_sessions', { project, query, limit })
  }

  async forkSession(project: string, sessionId: string): Promise<SessionSummary> {
    return invoke<SessionSummary>('fork_session', {
      project,
      session_id: sessionId,
    })
  }

  async forkSessionAt(
    project: string,
    sessionId: string,
    messageId: string,
  ): Promise<SessionSummary> {
    return invoke<SessionSummary>('fork_session_at', {
      project,
      session_id: sessionId,
      message_id: messageId,
    })
  }

  async send(
    sessionId: string,
    text: string,
    mode: 'now' | 'queue',
    attachments?: string[],
  ): Promise<void> {
    await invoke('send_message', {
      session_id: sessionId,
      text,
      mode,
      attachments: attachments ?? [],
    })
  }

  async interrupt(sessionId: string): Promise<void> {
    await invoke('interrupt_session', { session_id: sessionId })
  }

  async respondApproval(
    sessionId: string,
    requestId: string,
    decision: 'allow_once' | 'allow_always' | 'deny' | 'cancel',
  ): Promise<void> {
    await invoke('respond_approval', {
      session_id: sessionId,
      request_id: requestId,
      decision,
    })
  }

  async respondQuestion(
    sessionId: string,
    callId: string,
    answers: UserAnswer[] | null,
  ): Promise<void> {
    await invoke('respond_question', {
      session_id: sessionId,
      call_id: callId,
      answers,
    })
  }

  async selectModel(
    sessionId: string,
    selection: ModelSelection,
    scope: 'session' | 'default' = 'session',
  ): Promise<void> {
    await invoke('select_model', {
      session_id: sessionId,
      provider: selection.provider,
      model: selection.model,
      reasoning_effort: selection.reasoning_effort ?? null,
      scope,
    })
  }

  async rewindLastTurn(sessionId: string): Promise<number> {
    return invoke<number>('rewind_last_turn', { session_id: sessionId })
  }

  async compactSession(sessionId: string): Promise<void> {
    await invoke('compact_session', { session_id: sessionId })
  }

  async editQueued(sessionId: string, messageId: string, text: string): Promise<void> {
    await invoke('edit_queued', { session_id: sessionId, message_id: messageId, text })
  }

  async removeQueued(sessionId: string, messageId: string): Promise<void> {
    await invoke('remove_queued', { session_id: sessionId, message_id: messageId })
  }

  async stopTask(sessionId: string, taskId: string): Promise<boolean> {
    return invoke<boolean>('stop_task', { session_id: sessionId, task_id: taskId })
  }

  async setWorkingDirectory(sessionId: string, path: string): Promise<string> {
    return invoke<string>('set_working_directory', { session_id: sessionId, path })
  }

  async continueInterrupted(sessionId: string): Promise<string | null> {
    return invoke<string | null>('continue_interrupted', { session_id: sessionId })
  }

  async exportDiagnostics(sessionId: string): Promise<string> {
    return invoke<string>('export_diagnostics', { session_id: sessionId })
  }

  async setAdditionalDirectories(sessionId: string, roots: string[]): Promise<string[]> {
    return invoke<string[]>('set_additional_directories', {
      session_id: sessionId,
      roots,
    })
  }

  async setProviderCredential(
    sessionId: string,
    provider: string,
    secret: string,
  ): Promise<void> {
    await invoke('set_provider_credential', {
      session_id: sessionId,
      provider,
      secret,
    })
  }

  async clearProviderCredential(sessionId: string, provider: string): Promise<void> {
    await invoke('clear_provider_credential', { session_id: sessionId, provider })
  }

  async testProvider(sessionId: string, provider: string): Promise<ProviderTestView> {
    return invoke<ProviderTestView>('test_provider', { session_id: sessionId, provider })
  }

  async reloadCatalog(sessionId: string): Promise<ProviderCatalogView | null> {
    return invoke<ProviderCatalogView | null>('reload_catalog', { session_id: sessionId })
  }

  async addProvider(sessionId: string, input: ProviderAddInput): Promise<void> {
    await invoke('provider_add', {
      session_id: sessionId,
      id: input.id,
      kind: input.kind,
      display_name: input.displayName ?? null,
      base_url: input.baseUrl ?? null,
      credential: input.credential ?? null,
      model_key: input.modelKey,
      model: input.model,
      make_default: input.makeDefault,
    })
  }

  async removeProvider(sessionId: string, provider: string): Promise<void> {
    await invoke('provider_remove', { session_id: sessionId, id: provider })
  }

  async updateModel(sessionId: string, input: ModelUpdateInput): Promise<void> {
    await invoke('provider_model_update', {
      session_id: sessionId,
      provider: input.provider,
      key: input.key,
      model: input.model,
      display_name: input.displayName ?? null,
      context_window: input.contextWindow ?? null,
      max_output_tokens: input.maxOutputTokens ?? null,
    })
  }

  async leavePlanMode(sessionId: string): Promise<PermissionMode> {
    return invoke<PermissionMode>('leave_plan_mode', { session_id: sessionId })
  }

  async setPermissionMode(
    sessionId: string,
    mode: PermissionMode,
    acknowledged = false,
  ): Promise<SettingsView> {
    return invoke<SettingsView>('set_permission_mode', {
      session_id: sessionId,
      mode,
      acknowledged,
    })
  }

  async permissionRules(sessionId: string): Promise<PermissionRuleView[]> {
    return invoke<PermissionRuleView[]>('permission_rules', { session_id: sessionId })
  }

  async addPermissionRule(
    sessionId: string,
    behavior: 'allow' | 'ask' | 'deny',
    text: string,
  ): Promise<void> {
    await invoke('add_permission_rule', {
      session_id: sessionId,
      behavior,
      text,
    })
  }

  async removePermissionRule(sessionId: string, text: string): Promise<boolean> {
    return invoke<boolean>('remove_permission_rule', { session_id: sessionId, text })
  }

  async getSnapshot(sessionId: string): Promise<GuiSnapshot> {
    return invoke<GuiSnapshot>('get_snapshot', { session_id: sessionId })
  }

  async getSettings(sessionId: string): Promise<SettingsView> {
    return invoke<SettingsView>('get_settings', { session_id: sessionId })
  }

  async updateSetting(
    sessionId: string,
    key: string,
    value: SettingValue,
  ): Promise<SettingsView> {
    return invoke<SettingsView>('update_setting', {
      session_id: sessionId,
      key,
      value,
    })
  }

  async saveAgentDefaults(sessionId: string): Promise<void> {
    await invoke('save_agent_defaults', { session_id: sessionId })
  }

  async setUiLocale(locale: string): Promise<void> {
    await invoke('set_ui_locale', { locale })
  }

  async subscribe(handler: (event: GuiEvent) => void): Promise<() => void> {
    const channel = new Channel<GuiEvent>()
    channel.onmessage = handler
    await invoke('subscribe_events', { channel })
    return () => {}
  }

  async listDir(project: string, path: string): Promise<FsEntry[]> {
    return invoke<FsEntry[]>('list_dir', { project, path })
  }

  async searchFiles(project: string, query: string): Promise<FsEntry[]> {
    return invoke<FsEntry[]>('search_files', { project, query })
  }

  async readFile(project: string, path: string): Promise<FilePreview> {
    return invoke<FilePreview>('read_file', { project, path })
  }

  async gitSummary(project: string): Promise<GitSummary> {
    return invoke<GitSummary>('git_summary', { project })
  }

  async gitFileDiff(project: string, path: string): Promise<GitFileDiff> {
    return invoke<GitFileDiff>('git_file_diff', { project, path })
  }

  async listWorktrees(project: string): Promise<WorktreeView[]> {
    return invoke<WorktreeView[]>('list_worktrees', { project })
  }

  async createWorktree(
    project: string,
    name: string,
    base: string | null,
  ): Promise<WorktreeView> {
    return invoke<WorktreeView>('create_worktree', { project, name, base })
  }

  async removeWorktree(project: string, path: string, force: boolean): Promise<void> {
    await invoke('remove_worktree', { project, path, force })
  }

  async detectDevServers(): Promise<DevServerView[]> {
    return invoke<DevServerView[]>('detect_dev_servers')
  }

  async listSystemFonts(refresh = false): Promise<FontFamilyView[]> {
    return invoke<FontFamilyView[]>('list_system_fonts', { refresh })
  }

  async openExternal(url: string): Promise<void> {
    await invoke('open_external', { url })
  }

  async checkUpdate(endpoint: string, pubkey: string): Promise<UpdateInfoView | null> {
    return invoke<UpdateInfoView | null>('check_update', { endpoint, pubkey })
  }

  async installUpdate(endpoint: string, pubkey: string): Promise<void> {
    await invoke('install_update', { endpoint, pubkey })
  }

  async skillsList(project: string, trusted: boolean): Promise<SkillView[]> {
    return invoke<SkillView[]>('skills_list', { project, trusted })
  }

  async commandsList(project: string, trusted: boolean): Promise<CommandView[]> {
    return invoke<CommandView[]>('commands_list', { project, trusted })
  }

  async globalProviders(): Promise<ProviderCatalogView> {
    return invoke<ProviderCatalogView>('global_providers')
  }

  async globalProviderScanModels(input: {
    protocol: 'anthropic' | 'openai'
    baseUrl?: string
    apiKey?: string
    providerId?: string
  }): Promise<ScannedModelView[]> {
    return invoke<ScannedModelView[]>('global_provider_scan_models', {
      protocol: input.protocol,
      base_url: input.baseUrl ?? null,
      api_key: input.apiKey ?? null,
      provider_id: input.providerId ?? null,
    })
  }

  async globalProviderSave(input: ProviderSaveInput): Promise<ProviderCatalogView> {
    return invoke<ProviderCatalogView>('global_provider_save', {
      id: input.id ?? null,
      protocol: input.protocol,
      display_name: input.displayName ?? null,
      base_url: input.baseUrl ?? null,
      api_key: input.apiKey ?? null,
      models: input.models.map((entry) => ({
        key: entry.key ?? null,
        model: entry.model,
        display_name: entry.displayName ?? null,
        context_window: entry.contextWindow ?? null,
        max_output_tokens: entry.maxOutputTokens ?? null,
        image_input: entry.imageInput ?? null,
        reasoning_efforts: entry.reasoningEfforts ?? null,
        default_reasoning: entry.defaultReasoning ?? null,
      })),
      make_default: input.makeDefault,
    })
  }

  async globalProviderAdd(input: ProviderAddInput): Promise<ProviderCatalogView> {
    return invoke<ProviderCatalogView>('global_provider_add', {
      id: input.id,
      kind: input.kind,
      display_name: input.displayName ?? null,
      base_url: input.baseUrl ?? null,
      credential: input.credential ?? null,
      model_key: input.modelKey,
      model: input.model,
      make_default: input.makeDefault,
    })
  }

  async globalProviderRemove(provider: string): Promise<ProviderCatalogView> {
    return invoke<ProviderCatalogView>('global_provider_remove', { id: provider })
  }

  async globalUpdateModel(input: ModelUpdateInput): Promise<ProviderCatalogView> {
    return invoke<ProviderCatalogView>('global_model_update', {
      provider: input.provider,
      key: input.key,
      model: input.model,
      display_name: input.displayName ?? null,
      context_window: input.contextWindow ?? null,
      max_output_tokens: input.maxOutputTokens ?? null,
      image_input: input.imageInput ?? null,
      reasoning_efforts: input.reasoningEfforts ?? null,
      default_reasoning: input.defaultReasoning ?? null,
    })
  }

  async globalRemoveModel(provider: string, key: string): Promise<ProviderCatalogView> {
    return invoke<ProviderCatalogView>('global_model_remove', { provider, key })
  }

  async globalSetProviderCredential(
    provider: string,
    secret: string,
  ): Promise<ProviderCatalogView> {
    return invoke<ProviderCatalogView>('global_set_provider_credential', {
      provider,
      secret,
    })
  }

  async globalClearProviderCredential(provider: string): Promise<ProviderCatalogView> {
    return invoke<ProviderCatalogView>('global_clear_provider_credential', { provider })
  }

  async globalSetDefaultModel(
    provider: string,
    model: string,
    reasoningEffort: string | null,
  ): Promise<void> {
    await invoke('global_set_default_model', {
      provider,
      model,
      reasoning_effort: reasoningEffort,
    })
  }

  async globalSetPermissionMode(mode: PermissionMode): Promise<void> {
    await invoke('global_set_permission_mode', { mode })
  }

  async globalAgentDefaults(): Promise<AgentDefaultsView> {
    return invoke<AgentDefaultsView>('global_agent_defaults')
  }

  async globalSaveAgentDefaults(patch: AgentDefaultsInput): Promise<AgentDefaultsView> {
    return invoke<AgentDefaultsView>('global_save_agent_defaults', { patch })
  }

  async globalMcpServers(): Promise<McpConfigView[]> {
    return invoke<McpConfigView[]>('global_mcp_servers')
  }

  async globalMcpUpsert(
    name: string,
    enabled: boolean,
    command: string,
    url: string | null,
    args: string[],
  ): Promise<McpConfigView[]> {
    return invoke<McpConfigView[]>('global_mcp_upsert', {
      name,
      enabled,
      command,
      url,
      args,
    })
  }

  async globalMcpSetEnabled(name: string, enabled: boolean): Promise<McpConfigView[]> {
    return invoke<McpConfigView[]>('global_mcp_set_enabled', { name, enabled })
  }

  async globalMcpRemove(name: string): Promise<McpConfigView[]> {
    return invoke<McpConfigView[]>('global_mcp_remove', { name })
  }

  async teamBoard(project: string, sessionId: string): Promise<TeamBoardView> {
    return invoke<TeamBoardView>('team_board', { project, session_id: sessionId })
  }

  async teamTaskAdd(
    project: string,
    sessionId: string,
    id: string,
    subject: string,
    description: string,
    dependencies: string[],
    writeScopes: string[],
  ): Promise<TeamBoardView> {
    return invoke<TeamBoardView>('team_task_add', {
      project,
      session_id: sessionId,
      id,
      subject,
      description,
      dependencies,
      write_scopes: writeScopes,
    })
  }

  async teamTaskClaim(
    project: string,
    sessionId: string,
    id: string,
    owner: string,
    expectedVersion: number,
  ): Promise<TeamBoardView> {
    return invoke<TeamBoardView>('team_task_claim', {
      project,
      session_id: sessionId,
      id,
      owner,
      expected_version: expectedVersion,
    })
  }

  async teamTaskComplete(
    project: string,
    sessionId: string,
    id: string,
    expectedVersion: number,
  ): Promise<TeamBoardView> {
    return invoke<TeamBoardView>('team_task_complete', {
      project,
      session_id: sessionId,
      id,
      expected_version: expectedVersion,
    })
  }

  async teamTaskReopen(
    project: string,
    sessionId: string,
    id: string,
    expectedVersion: number,
  ): Promise<TeamBoardView> {
    return invoke<TeamBoardView>('team_task_reopen', {
      project,
      session_id: sessionId,
      id,
      expected_version: expectedVersion,
    })
  }

  async teamTaskReassign(
    project: string,
    sessionId: string,
    id: string,
    owner: string | null,
    expectedVersion: number,
  ): Promise<TeamBoardView> {
    return invoke<TeamBoardView>('team_task_reassign', {
      project,
      session_id: sessionId,
      id,
      owner,
      expected_version: expectedVersion,
    })
  }

  async teamTaskEdit(
    project: string,
    sessionId: string,
    id: string,
    subject: string | null,
    description: string | null,
    writeScopes: string[] | null,
    expectedVersion: number,
  ): Promise<TeamBoardView> {
    return invoke<TeamBoardView>('team_task_edit', {
      project,
      session_id: sessionId,
      id,
      subject,
      description,
      write_scopes: writeScopes,
      expected_version: expectedVersion,
    })
  }

  async teamSend(
    project: string,
    sessionId: string,
    from: string,
    to: string,
    body: string,
  ): Promise<TeamBoardView> {
    return invoke<TeamBoardView>('team_send', {
      project,
      session_id: sessionId,
      from,
      to,
      body,
    })
  }

  async teamMarkRead(
    project: string,
    sessionId: string,
    owner: string,
    messageId: number,
  ): Promise<TeamBoardView> {
    return invoke<TeamBoardView>('team_mark_read', {
      project,
      session_id: sessionId,
      owner,
      message_id: messageId,
    })
  }

  async jobsList(sessionId: string): Promise<JobView[]> {
    return invoke<JobView[]>('jobs_list', { session_id: sessionId })
  }

  async jobKill(sessionId: string, jobId: string): Promise<void> {
    await invoke('job_kill', { session_id: sessionId, job_id: jobId })
  }

  async schedulesList(sessionId: string): Promise<ScheduleView[]> {
    return invoke<ScheduleView[]>('schedules_list', { session_id: sessionId })
  }

  async scheduleSetActive(
    sessionId: string,
    scheduleId: string,
    active: boolean,
  ): Promise<ScheduleView> {
    return invoke<ScheduleView>('schedule_set_active', {
      session_id: sessionId,
      schedule_id: scheduleId,
      active,
    })
  }

  async scheduleRunNow(sessionId: string, scheduleId: string): Promise<ScheduleView> {
    return invoke<ScheduleView>('schedule_run_now', {
      session_id: sessionId,
      schedule_id: scheduleId,
    })
  }

  async scheduleDelete(sessionId: string, scheduleId: string): Promise<void> {
    await invoke('schedule_delete', {
      session_id: sessionId,
      schedule_id: scheduleId,
    })
  }

  async scheduleCreate(
    sessionId: string,
    title: string,
    prompt: string,
    afterSeconds: number | null,
    everySeconds: number | null,
  ): Promise<ScheduleView> {
    return invoke<ScheduleView>('schedule_create', {
      session_id: sessionId,
      title,
      prompt,
      after_seconds: afterSeconds,
      every_seconds: everySeconds,
    })
  }

  async mcpList(sessionId: string): Promise<McpServerView[]> {
    return invoke<McpServerView[]>('mcp_list', { session_id: sessionId })
  }

  async mcpSetEnabled(sessionId: string, name: string, enabled: boolean): Promise<void> {
    await invoke('mcp_set_enabled', { session_id: sessionId, name, enabled })
  }

  async mcpRestart(sessionId: string, name: string): Promise<void> {
    await invoke('mcp_restart', { session_id: sessionId, name })
  }

  async mcpBeginOAuth(sessionId: string, name: string): Promise<McpOAuthView> {
    return invoke<McpOAuthView>('mcp_begin_oauth', { session_id: sessionId, name })
  }

  async mcpCancelOAuth(sessionId: string, name: string): Promise<void> {
    await invoke('mcp_cancel_oauth', { session_id: sessionId, name })
  }

  async mcpApprove(project: string, pending: PendingMcpView): Promise<void> {
    await invoke('mcp_approve', { project, pending })
  }

  async mcpRevoke(project: string, name: string): Promise<void> {
    await invoke('mcp_revoke', { project, name })
  }

  async trustProject(project: string, trusted: boolean): Promise<void> {
    await invoke('trust_project', { project, trusted })
  }

  async pluginsList(): Promise<PluginView[]> {
    return invoke<PluginView[]>('plugins_list')
  }

  async pluginEnable(id: string): Promise<PluginView[]> {
    return invoke<PluginView[]>('plugin_enable', { id })
  }

  async pluginDisable(id: string): Promise<PluginView[]> {
    return invoke<PluginView[]>('plugin_disable', { id })
  }

  async pluginUninstall(id: string): Promise<PluginView[]> {
    return invoke<PluginView[]>('plugin_uninstall', { id })
  }

  async pluginInstall(manifest: string): Promise<PluginView[]> {
    return invoke<PluginView[]>('plugin_install', { manifest })
  }

  async pluginConfigure(
    sessionId: string,
    id: string,
    values: Record<string, string>,
  ): Promise<void> {
    await invoke('plugin_configure', { session_id: sessionId, id, values })
  }

  async pluginMarketSearch(
    sessionId: string,
    query: string,
  ): Promise<MarketPluginView[]> {
    return invoke<MarketPluginView[]>('plugin_market_search', {
      session_id: sessionId,
      query,
    })
  }

  async pluginMarketInstall(
    sessionId: string,
    id: string,
    version: string,
  ): Promise<PluginView[]> {
    return invoke<PluginView[]>('plugin_market_install', {
      session_id: sessionId,
      id,
      version,
    })
  }

  async pluginMarketRollback(sessionId: string, id: string): Promise<PluginView> {
    return invoke<PluginView>('plugin_market_rollback', {
      session_id: sessionId,
      id,
    })
  }

  async goalCommand(
    sessionId: string,
    action: 'show' | 'create' | 'edit' | 'pause' | 'resume' | 'clear',
    objective?: string | null,
    maxGoalRounds?: number | null,
  ): Promise<GoalView | null> {
    return invoke<GoalView | null>('goal_command', {
      session_id: sessionId,
      action,
      objective: objective ?? null,
      max_goal_rounds: maxGoalRounds ?? null,
    })
  }

  async setGoalRoundDriver(sessionId: string, enabled: boolean): Promise<void> {
    await invoke('set_goal_round_driver', { session_id: sessionId, enabled })
  }

  async ptyOpen(
    project: string,
    cols: number,
    rows: number,
    shell?: string,
  ): Promise<number> {
    return invoke<number>('pty_open', { project, cols, rows, shell: shell ?? null })
  }

  async ptyWrite(id: number, data: string): Promise<void> {
    await invoke('pty_write', { id, data })
  }

  async ptyResize(id: number, cols: number, rows: number): Promise<void> {
    await invoke('pty_resize', { id, cols, rows })
  }

  async ptyClose(id: number): Promise<void> {
    await invoke('pty_close', { id })
  }
}
