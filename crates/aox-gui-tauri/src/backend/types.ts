// Mirrors the serde wire shapes of aox-api / aox-session / aox-types.
// Rust structs are serialized with their own snake_case field names.

export type SessionId = string
export type ToolCallId = string
export type ApprovalId = string

export type AgentStatus = 'idle' | 'running' | 'maintenance' | 'disposed'
export type PermissionMode =
  | 'auto'
  | 'default'
  | 'accept_edits'
  | 'plan'
  | 'bypass_permissions'
  | 'dont_ask'

export type ErrorCode = string

export interface AoxError {
  code: ErrorCode
  message_key: string
  detail?: string
}

export type MessageRole = 'system' | 'developer' | 'user' | 'assistant' | 'tool'

export type MessageSource =
  | { type: 'user' }
  | { type: 'system' }
  | { type: 'model'; provider: string; model: string }
  | { type: 'tool'; call_id: ToolCallId }
  | { type: 'plugin'; name: string }
  | { type: 'compact_checkpoint' }
  | { type: 'working_directory' }
  | { type: 'goal'; goal_id: string; revision: number; round: number }
  | { type: 'schedule'; schedule_id: string; occurrence_at_ms: number }

export type ContentBlock =
  | { type: 'text'; data: { text: string } }
  | { type: 'reasoning'; data: { text: string; signature?: string } }
  | { type: 'image'; data: { source: string; media_type: string } }
  | { type: 'file'; data: { path: string; media_type?: string } }
  | { type: 'image_ref'; data: { attachment: unknown } }
  | { type: 'file_ref'; data: { attachment: unknown } }
  | { type: 'tool_call'; data: { id: ToolCallId; name: string; arguments: string } }

export interface Message {
  id: string
  role: MessageRole
  source: MessageSource
  content: ContentBlock[]
  created_at: number
  is_error: boolean
}

export type ToolCardStatus = 'running' | 'succeeded' | 'failed' | 'denied' | 'aborted'
export type DiffKind = 'context' | 'add' | 'remove'

export interface DiffLine {
  kind: DiffKind
  text: string
  old_line?: number
  new_line?: number
}

export interface DiffView {
  path: string
  lines: DiffLine[]
  truncated: boolean
}

export interface ToolCardError {
  code: string
  kind: ErrorCode
  message: string
}

export interface ToolCardView {
  call_id: ToolCallId
  name: string
  turn: number
  step: number
  status: ToolCardStatus
  input: unknown
  output: string
  output_truncated: boolean
  error?: ToolCardError | null
  diff?: DiffView | null
}

export interface TokenUsage {
  input_tokens: number
  output_tokens: number
  cache_creation_input_tokens: number
  cache_read_input_tokens: number
  reasoning_tokens: number
}

export interface UserQuestionOption {
  label: string
  description: string
}

export interface UserQuestion {
  id: string
  header: string
  question: string
  options: UserQuestionOption[]
  multiSelect: boolean
}

export type QuestionIntent = 'plain' | 'plan_review' | 'approval'

export interface ApprovalView {
  id: ApprovalId
  call_id: ToolCallId
  tool_name: string
  reason: string
  input: unknown
  rule_preview: string
}

export interface QuestionView {
  call_id: ToolCallId
  intent: QuestionIntent
  detail?: string
  questions: UserQuestion[]
}

export interface GoalView {
  id: string
  revision: number
  objective: string
  phase: string
  blocked_reason?: unknown
  max_goal_rounds: number
  rounds_started: number
  created_at: number
  updated_at: number
  activation: unknown
}

export type TurnEndReason =
  | { kind: 'completed' }
  | { kind: 'interrupted' }
  | { kind: 'aborted'; reason: string }
  | { kind: 'blocked'; reason: string }
  | { kind: 'error'; code: string; message: string }
  | { kind: 'max_tokens' }
  | { kind: 'max_steps' }
  | { kind: 'max_turns' }
  | { kind: 'forked' }

export interface ConversationView {
  session_id: SessionId
  messages: Message[]
  status: AgentStatus
  last_error?: AoxError
  last_turn_end?: TurnEndReason
  queued_inputs: number
  usage: TokenUsage
  tool_cards: ToolCardView[]
  pending_approval?: ApprovalView
  pending_question?: QuestionView
  goal?: GoalView
}

export type QueueTarget = 'next_turn' | 'next_step'

export interface QueueEntry {
  id: string
  text: string
  target: QueueTarget
}

export interface QueueView {
  next_turn: QueueEntry[]
  next_step: QueueEntry[]
}

export interface ModelSelectionRecord {
  provider_id: string
  provider_kind: string
  model_key: string
  upstream_model: string
  reasoning_effort?: string
}

export interface ModelSelection {
  provider: string
  model: string
  reasoning_effort?: string
}

export interface SelectionView {
  selected?: ModelSelectionRecord
  last_used?: ModelSelectionRecord
  pending: boolean
  degraded?: string
}

export type ProviderStatus = 'ready' | 'credential_missing' | 'invalid'
export type ModelStatus = 'available' | 'unverified' | 'unavailable'
export type ModelSource = 'config' | 'builtin'

export interface ModelPriceView {
  input: number
  output: number
  cache_write: number
  cache_read: number
}

export interface CredentialInfo {
  configured: boolean
  source?: string
  writable: boolean
  masked?: string
}

export interface ModelView {
  key: string
  model: string
  display_name: string
  context_window: number
  max_output_tokens: number
  image_input: boolean
  reasoning_efforts: string[]
  default_reasoning?: string
  price?: ModelPriceView
  status: ModelStatus
  source: ModelSource
}

export interface ProviderView {
  id: string
  display_name: string
  kind: string
  base_url?: string
  auth: 'credential' | 'none'
  status: ProviderStatus
  credential: CredentialInfo
  models: ModelView[]
}

export interface CatalogFailure {
  provider: string
  message: string
}

export interface ProviderCatalogView {
  default?: ModelSelection
  fallback?: ModelSelection
  providers: ProviderView[]
  failures: CatalogFailure[]
}

export interface ProviderTestView {
  provider: string
  reachable: boolean
  message: string
}

export interface PendingMcpView {
  name: string
  digest: string
  reason: string
}

export interface PermissionRuleView {
  source: string
  behavior: 'allow' | 'ask' | 'deny'
  tool: string
  content?: string | null
  text: string
  removable: boolean
}

export interface McpOAuthView {
  id: string
  phase: string
  authorization_url?: string | null
  last_error?: string | null
}

export interface ScannedModelView {
  id: string
  display_name?: string
  context_window?: number
  max_output_tokens?: number
  image_input?: boolean
  reasoning_efforts?: string[]
}

export interface ProviderModelInput {
  key?: string
  model: string
  displayName?: string
  contextWindow?: number
  maxOutputTokens?: number
  imageInput?: boolean
  reasoningEfforts?: string[]
  defaultReasoning?: string
}

export interface ProviderSaveInput {
  id?: string
  protocol: 'anthropic' | 'openai'
  displayName?: string
  baseUrl?: string
  apiKey?: string
  models: ProviderModelInput[]
  makeDefault: boolean
}

export interface ModelUpdateInput {
  provider: string
  key: string
  model: string
  displayName?: string
  contextWindow?: number
  maxOutputTokens?: number
  imageInput?: boolean
  reasoningEfforts?: string[]
  defaultReasoning?: string | null
}

export interface ProviderAddInput {
  id: string
  kind: string
  displayName?: string
  baseUrl?: string
  credential?: string
  modelKey: string
  model: string
  makeDefault: boolean
}

export interface McpServerView {
  name: string
  connected: boolean
  state: string
  enabled: boolean
  needs_auth: boolean
  tools: number
  sandbox: string
  error?: string
  auth_url?: string
  oauth_phase?: string
}

export interface DiagnosticsView {
  session_id: SessionId
  provider: string
  model: string
  base_url?: string
  workspace: string
  session_root: string
  permission_mode: string
  sandbox_mode: string
  sandbox_read: string
  sandbox_network: string
  sandbox_unenforced: string
  workspace_trusted: boolean
  read_only: boolean
  api_key_env?: string
  mcp: string
  mcp_servers: McpServerView[]
  pending_mcp: { name: string; digest: string; reason: string }[]
  plugins: string
  policy_source: string
  policy_rules: number
  credential_present: boolean
  sandbox_available: boolean
  disk_free_bytes?: number
  locale: string
  trace_path?: string
}

export interface ToolMetric {
  calls: number
  failures: number
  total_ms: number
}

/** Mirrors aox_api::MetricsView. Context fields describe the latest model
 * request; the token counters are session totals. */
export interface MetricsView {
  turns_started: number
  turns_completed: number
  turns_failed: number
  turns_aborted: number
  steps: number
  tool_calls: number
  tool_failures: number
  approvals_asked: number
  approvals_allowed: number
  approvals_denied: number
  input_tokens: number
  output_tokens: number
  cache_tokens: number
  cache_creation_tokens: number
  cache_read_tokens: number
  cost_usd: number
  cost_known: boolean
  cache_breaks: number
  cache_break_reasons: Record<string, number>
  last_cache_break?: string | null
  auto_decisions: number
  auto_allowed: number
  auto_asked: number
  auto_denied: number
  token_histogram: Record<string, number>
  compactions: number
  errors: number
  last_error_code?: string | null
  provider_reachable?: boolean | null
  llm_ms: number
  tool_ms: number
  turn_ms: number
  turns_timed: number
  context_tokens: number
  context_window?: number | null
  context_percent: number
  context_breakdown: Record<string, number>
  ttft_ms: number
  ttft_samples: number
  last_ttft_ms?: number | null
  decode_ms: number
  last_decode_ms?: number | null
  tool_metrics: Record<string, ToolMetric>
}

export interface SubagentView {
  id: string
  name: string
  prompt: string
  status: string
  output: string
  tool_uses: number
  duration_ms: number
  tokens: number
  last_activity?: string | null
  recent_tools: string[]
  interrupted: boolean
}

export interface GuiSnapshot {
  session_id: SessionId
  as_of_seq: number
  status: AgentStatus
  conversation: ConversationView
  diagnostics: DiagnosticsView
  metrics: MetricsView
  working_directory: string
  additional_directories: string[]
  resume_state: 'balanced' | 'interrupted_turn'
  queue: QueueView
  selection: SelectionView
  catalog?: ProviderCatalogView
  notices: AoxError[]
  subagents?: SubagentView[]
}

export type SessionOrigin = 'user' | 'fork' | 'subagent'

export interface SessionSummary {
  id: SessionId
  created_at: number
  updated_at: number
  cwd: string
  parent?: SessionId
  title?: string
  message_count: number
  bytes: number
  origin: SessionOrigin
  format_version: number
  delegation_depth: number
  interpretable: boolean
  model?: ModelSelectionRecord
  archived?: boolean
  pinned?: boolean
}

export interface PrunePreview {
  sessions: SessionSummary[]
  total_bytes: number
}

export interface SessionSearchHit {
  summary: SessionSummary
  snippet?: string | null
}

export type SettingValue =
  | { kind: 'bool'; value: boolean }
  | { kind: 'integer'; value: number }
  | { kind: 'text'; value: string }
  | { kind: 'enum'; value: string }
  | { kind: 'null' }

export interface SettingView {
  key: string
  group: string
  label_key: string
  description_key: string
  kind: string
  hot: string
  value: SettingValue
  choices: string[]
  min?: number
  max?: number
  advanced: boolean
}

export interface SettingsView {
  settings: SettingView[]
}

export interface UserAnswer {
  id: string
  selected: string[]
  custom?: string
}

export interface Bootstrap {
  cwd: string
  projects: ProjectInfo[]
  locale: string
  theme: string
  version: string
  session_root: string
  default_model?: ModelSelection
  default_mode?: PermissionMode
  catalog?: ProviderCatalogView
}

export interface ProjectInfo {
  path: string
  name: string
  sessions: SessionSummary[]
}

export interface OpenSessionResult {
  session_id: SessionId
  snapshot: GuiSnapshot
}

export interface FsEntry {
  name: string
  path: string
  is_dir: boolean
  size: number
}

export type FilePreviewKind =
  | 'text'
  | 'image'
  | 'audio'
  | 'video'
  | 'pdf'
  | 'binary'
  | 'too_large'

export interface FilePreview {
  name: string
  path: string
  size: number
  mime: string
  kind: FilePreviewKind
  text?: string | null
  base64?: string | null
  truncated: boolean
}

export interface GitFileChange {
  path: string
  additions: number
  deletions: number
  status: 'modified' | 'added' | 'deleted' | 'renamed' | 'untracked'
}

export interface GitSummary {
  branch: string
  base: string
  files: GitFileChange[]
}

export interface GitFileDiff {
  text: string
  truncated: boolean
}

export interface UpdateInfoView {
  current_version: string
  version: string
  body?: string | null
  date?: string | null
  download_url: string
}

export interface SkillView {
  name: string
  description: string
  path: string
  model_invocable: boolean
  user_invocable: boolean
  allowed_tools: string[]
  model?: string | null
  effort?: string | null
}

export interface CommandView {
  name: string
  description: string
  aliases: string[]
  hint?: string | null
  kind: 'builtin' | 'prompt' | 'panel' | 'skill' | 'mcp'
}

export interface AgentDefaultsView {
  max_steps: number
  max_retries: number
  idle_timeout_ms: number
  system_prompt?: string | null
  compaction_enabled: boolean
  compaction_trigger_tokens?: number | null
  compaction_retain_percent: number
  compaction_max_summary_tokens: number
}

export type AgentDefaultsInput = AgentDefaultsView

export interface McpConfigView {
  name: string
  enabled: boolean
  command: string
  url?: string | null
  args: string[]
  env: Record<string, string>
}

export interface DevServerView {
  port: number
  url: string
  label: string
}

export interface FontFamilyView {
  family: string
  display: string
  monospaced: boolean
}

export interface WorktreeView {
  path: string
  branch: string
  base: string
  dirty: boolean
  main: boolean
}

export type TeamTaskStatus = 'pending' | 'in_progress' | 'completed'

export interface TeamTask {
  id: string
  subject: string
  description: string
  status: TeamTaskStatus
  owner?: string | null
  dependencies: string[]
  write_scopes: string[]
  version: number
}

export type TeamMessageKind = 'message' | 'permission_request' | 'permission_decision'

export interface TeamMessage {
  id: number
  from: string
  to: string
  body: string
  read: boolean
  kind: TeamMessageKind
  in_reply_to?: number | null
}

export interface TeamBoardView {
  version: number
  tasks: TeamTask[]
  messages: TeamMessage[]
  unread: Record<string, number>
  write_scope_warnings: Record<string, string[]>
  store_error?: string | null
}

export type JobStatus = 'running' | 'stopping' | 'completed' | 'killed' | 'failed'

export interface JobOutputInfo {
  total: number
  earliest: number
  spill_paths?: string[]
}

export interface JobView {
  id: string
  kind: string
  label: string
  status: JobStatus
  progress?: string | null
  detail?: string | null
  exit_code?: number | null
  started_at: number
  finished_at?: number | null
  output: JobOutputInfo
}

export type ScheduleStatus = 'active' | 'paused' | 'ended'

export type ScheduleTiming =
  | { kind: 'after'; after_seconds: number }
  | { kind: 'at'; at: string }
  | { kind: 'every'; every_seconds: number }
  | { kind: 'daily'; time: string; time_zone: string }
  | { kind: 'weekly'; time: string; time_zone: string; weekdays: number[] }
  | { kind: 'cron'; expression: string; time_zone: string }
  | { kind: 'rrule'; rrule: string }

export type ScheduleTarget =
  | { kind: 'session'; session_id: string }
  | { kind: 'new_once'; session_id: string; cwd?: string | null }
  | { kind: 'new'; cwd?: string | null }

export interface PluginSurfaceView {
  tools: boolean
  resources: boolean
  instructions: boolean
  commands: boolean
  skills: boolean
  agents: boolean
  hooks: boolean
  lsp: boolean
  prompt_sections: boolean
  sandbox: string
}

export interface PluginContributionView {
  commands: number
  skills: number
  agents: number
  hooks: number
  lsp: number
  prompt_sections: number
}

export interface PluginUserConfigView {
  name: string
  description?: string
  secret: boolean
  required: boolean
  configured: boolean
}

export interface MarketPluginView {
  id: string
  name: string
  description?: string | null
  versions: string[]
  installed_version?: string | null
  can_rollback: boolean
}

export interface PluginView {
  id: string
  name: string
  version: string
  enabled: boolean
  digest_ok: boolean
  executable: boolean
  error?: string | null
  declared: PluginSurfaceView
  grant?: PluginSurfaceView | null
  contributions: PluginContributionView
  user_config?: PluginUserConfigView[]
}

export interface ScheduleView {
  id: string
  title: string
  prompt: string
  timing: ScheduleTiming
  target: ScheduleTarget
  status: ScheduleStatus
  scheduled_at_ms: number
  scheduled_at: string
  created_at_ms: number
  updated_at_ms: number
  last_delivery?: Record<string, unknown> | null
  delivery_count: number
  last_error?: string | null
}

export type GuiEvent =
  | { type: 'snapshot'; session_id: SessionId; snapshot: GuiSnapshot }
  | {
      type: 'stream'
      session_id: SessionId
      text: string
      reasoning: string
      tool: string | null
    }
  | { type: 'pty'; id: number; data: string }
  | { type: 'pty_exit'; id: number; code: number | null }
  | { type: 'notice'; level: 'info' | 'warning' | 'error'; text: string }

export interface AgentBackend {
  bootstrap(knownProjects?: string[]): Promise<Bootstrap>
  listProjectSessions(project: string): Promise<SessionSummary[]>
  openSession(
    project: string,
    sessionId: string | null,
    readOnly?: boolean,
  ): Promise<OpenSessionResult>
  closeSession(sessionId: string): Promise<void>
  deleteSession(project: string, sessionId: string): Promise<SessionSummary[]>
  renameSession(
    project: string,
    sessionId: string,
    title: string | null,
  ): Promise<SessionSummary[]>
  archiveSession(
    project: string,
    sessionId: string,
    archived: boolean,
  ): Promise<SessionSummary[]>
  pinSession(project: string, sessionId: string, pinned: boolean): Promise<SessionSummary[]>
  pruneSessions(
    project: string,
    keep: string | null,
    retentionDays: number,
    dryRun: boolean,
  ): Promise<PrunePreview>
  searchSessions(
    project: string,
    query: string,
    limit?: number,
  ): Promise<SessionSearchHit[]>
  forkSession(project: string, sessionId: string): Promise<SessionSummary>
  forkSessionAt(
    project: string,
    sessionId: string,
    messageId: string,
  ): Promise<SessionSummary>
  send(
    sessionId: string,
    text: string,
    mode: 'now' | 'queue',
    attachments?: string[],
  ): Promise<void>
  interrupt(sessionId: string): Promise<void>
  respondApproval(
    sessionId: string,
    requestId: string,
    decision: 'allow_once' | 'allow_always' | 'deny' | 'cancel',
  ): Promise<void>
  respondQuestion(
    sessionId: string,
    callId: string,
    answers: UserAnswer[] | null,
  ): Promise<void>
  selectModel(
    sessionId: string,
    selection: ModelSelection,
    scope?: 'session' | 'default',
  ): Promise<void>
  rewindLastTurn(sessionId: string): Promise<number>
  compactSession(sessionId: string): Promise<void>
  editQueued(sessionId: string, messageId: string, text: string): Promise<void>
  removeQueued(sessionId: string, messageId: string): Promise<void>
  stopTask(sessionId: string, taskId: string): Promise<boolean>
  setWorkingDirectory(sessionId: string, path: string): Promise<string>
  continueInterrupted(sessionId: string): Promise<string | null>
  exportDiagnostics(sessionId: string): Promise<string>
  setAdditionalDirectories(sessionId: string, roots: string[]): Promise<string[]>
  setProviderCredential(
    sessionId: string,
    provider: string,
    secret: string,
  ): Promise<void>
  clearProviderCredential(sessionId: string, provider: string): Promise<void>
  testProvider(sessionId: string, provider: string): Promise<ProviderTestView>
  reloadCatalog(sessionId: string): Promise<ProviderCatalogView | null>
  addProvider(sessionId: string, input: ProviderAddInput): Promise<void>
  removeProvider(sessionId: string, provider: string): Promise<void>
  updateModel(sessionId: string, input: ModelUpdateInput): Promise<void>
  leavePlanMode(sessionId: string): Promise<PermissionMode>
  setPermissionMode(
    sessionId: string,
    mode: PermissionMode,
    acknowledged?: boolean,
  ): Promise<SettingsView>
  permissionRules(sessionId: string): Promise<PermissionRuleView[]>
  addPermissionRule(
    sessionId: string,
    behavior: 'allow' | 'ask' | 'deny',
    text: string,
  ): Promise<void>
  removePermissionRule(sessionId: string, text: string): Promise<boolean>
  getSnapshot(sessionId: string): Promise<GuiSnapshot>
  getSettings(sessionId: string): Promise<SettingsView>
  updateSetting(sessionId: string, key: string, value: SettingValue): Promise<SettingsView>
  saveAgentDefaults(sessionId: string): Promise<void>
  setUiLocale(locale: string): Promise<void>
  subscribe(handler: (event: GuiEvent) => void): Promise<() => void>
  listDir(project: string, path: string): Promise<FsEntry[]>
  searchFiles(project: string, query: string): Promise<FsEntry[]>
  readFile(project: string, path: string): Promise<FilePreview>
  gitSummary(project: string): Promise<GitSummary>
  gitFileDiff(project: string, path: string): Promise<GitFileDiff>
  listWorktrees(project: string): Promise<WorktreeView[]>
  createWorktree(
    project: string,
    name: string,
    base: string | null,
  ): Promise<WorktreeView>
  removeWorktree(project: string, path: string, force: boolean): Promise<void>
  detectDevServers(): Promise<DevServerView[]>
  listSystemFonts(refresh?: boolean): Promise<FontFamilyView[]>
  checkUpdate(endpoint: string, pubkey: string): Promise<UpdateInfoView | null>
  installUpdate(endpoint: string, pubkey: string): Promise<void>
  skillsList(project: string, trusted: boolean): Promise<SkillView[]>
  commandsList(project: string, trusted: boolean): Promise<CommandView[]>
  globalProviders(): Promise<ProviderCatalogView>
  globalProviderScanModels(input: {
    protocol: 'anthropic' | 'openai'
    baseUrl?: string
    apiKey?: string
    providerId?: string
  }): Promise<ScannedModelView[]>
  globalProviderSave(input: ProviderSaveInput): Promise<ProviderCatalogView>
  globalProviderAdd(input: ProviderAddInput): Promise<ProviderCatalogView>
  globalProviderRemove(provider: string): Promise<ProviderCatalogView>
  globalUpdateModel(input: ModelUpdateInput): Promise<ProviderCatalogView>
  globalRemoveModel(provider: string, key: string): Promise<ProviderCatalogView>
  globalSetProviderCredential(provider: string, secret: string): Promise<ProviderCatalogView>
  globalClearProviderCredential(provider: string): Promise<ProviderCatalogView>
  globalSetDefaultModel(
    provider: string,
    model: string,
    reasoningEffort: string | null,
  ): Promise<void>
  globalSetPermissionMode(mode: PermissionMode): Promise<void>
  globalAgentDefaults(): Promise<AgentDefaultsView>
  globalSaveAgentDefaults(patch: AgentDefaultsInput): Promise<AgentDefaultsView>
  globalMcpServers(): Promise<McpConfigView[]>
  globalMcpUpsert(
    name: string,
    enabled: boolean,
    command: string,
    url: string | null,
    args: string[],
  ): Promise<McpConfigView[]>
  globalMcpSetEnabled(name: string, enabled: boolean): Promise<McpConfigView[]>
  globalMcpRemove(name: string): Promise<McpConfigView[]>
  openExternal(url: string): Promise<void>
  teamBoard(project: string, sessionId: string): Promise<TeamBoardView>
  teamTaskAdd(
    project: string,
    sessionId: string,
    id: string,
    subject: string,
    description: string,
    dependencies: string[],
    writeScopes: string[],
  ): Promise<TeamBoardView>
  teamTaskClaim(
    project: string,
    sessionId: string,
    id: string,
    owner: string,
    expectedVersion: number,
  ): Promise<TeamBoardView>
  teamTaskComplete(
    project: string,
    sessionId: string,
    id: string,
    expectedVersion: number,
  ): Promise<TeamBoardView>
  teamTaskReopen(
    project: string,
    sessionId: string,
    id: string,
    expectedVersion: number,
  ): Promise<TeamBoardView>
  teamTaskReassign(
    project: string,
    sessionId: string,
    id: string,
    owner: string | null,
    expectedVersion: number,
  ): Promise<TeamBoardView>
  teamTaskEdit(
    project: string,
    sessionId: string,
    id: string,
    subject: string | null,
    description: string | null,
    writeScopes: string[] | null,
    expectedVersion: number,
  ): Promise<TeamBoardView>
  teamSend(
    project: string,
    sessionId: string,
    from: string,
    to: string,
    body: string,
  ): Promise<TeamBoardView>
  teamMarkRead(
    project: string,
    sessionId: string,
    owner: string,
    messageId: number,
  ): Promise<TeamBoardView>
  jobsList(sessionId: string): Promise<JobView[]>
  jobKill(sessionId: string, jobId: string): Promise<void>
  schedulesList(sessionId: string): Promise<ScheduleView[]>
  scheduleSetActive(
    sessionId: string,
    scheduleId: string,
    active: boolean,
  ): Promise<ScheduleView>
  scheduleRunNow(sessionId: string, scheduleId: string): Promise<ScheduleView>
  scheduleDelete(sessionId: string, scheduleId: string): Promise<void>
  scheduleCreate(
    sessionId: string,
    title: string,
    prompt: string,
    afterSeconds: number | null,
    everySeconds: number | null,
  ): Promise<ScheduleView>
  mcpList(sessionId: string): Promise<McpServerView[]>
  mcpSetEnabled(sessionId: string, name: string, enabled: boolean): Promise<void>
  mcpRestart(sessionId: string, name: string): Promise<void>
  mcpBeginOAuth(sessionId: string, name: string): Promise<McpOAuthView>
  mcpCancelOAuth(sessionId: string, name: string): Promise<void>
  mcpApprove(project: string, pending: PendingMcpView): Promise<void>
  mcpRevoke(project: string, name: string): Promise<void>
  trustProject(project: string, trusted: boolean): Promise<void>
  pluginsList(): Promise<PluginView[]>
  pluginEnable(id: string): Promise<PluginView[]>
  pluginDisable(id: string): Promise<PluginView[]>
  pluginUninstall(id: string): Promise<PluginView[]>
  pluginInstall(manifest: string): Promise<PluginView[]>
  pluginConfigure(
    sessionId: string,
    id: string,
    values: Record<string, string>,
  ): Promise<void>
  pluginMarketSearch(sessionId: string, query: string): Promise<MarketPluginView[]>
  pluginMarketInstall(
    sessionId: string,
    id: string,
    version: string,
  ): Promise<PluginView[]>
  pluginMarketRollback(sessionId: string, id: string): Promise<PluginView>
  goalCommand(
    sessionId: string,
    action: 'show' | 'create' | 'edit' | 'pause' | 'resume' | 'clear',
    objective?: string | null,
    maxGoalRounds?: number | null,
  ): Promise<GoalView | null>
  setGoalRoundDriver(sessionId: string, enabled: boolean): Promise<void>
  ptyOpen(project: string, cols: number, rows: number, shell?: string): Promise<number>
  ptyWrite(id: number, data: string): Promise<void>
  ptyResize(id: number, cols: number, rows: number): Promise<void>
  ptyClose(id: number): Promise<void>
}
