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
  [key: string]: unknown
}

export interface TurnEndReason {
  [key: string]: unknown
}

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

export interface GuiSnapshot {
  session_id: SessionId
  as_of_seq: number
  status: AgentStatus
  conversation: ConversationView
  diagnostics: DiagnosticsView
  queue: QueueView
  selection: SelectionView
  catalog?: ProviderCatalogView
  notices: AoxError[]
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
  openSession(project: string, sessionId: string | null): Promise<OpenSessionResult>
  closeSession(sessionId: string): Promise<void>
  forkSession(project: string, sessionId: string): Promise<SessionSummary>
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
  selectModel(sessionId: string, selection: ModelSelection): Promise<void>
  setPermissionMode(sessionId: string, mode: PermissionMode): Promise<void>
  getSnapshot(sessionId: string): Promise<GuiSnapshot>
  getSettings(sessionId: string): Promise<SettingsView>
  updateSetting(sessionId: string, key: string, value: SettingValue): Promise<SettingsView>
  subscribe(handler: (event: GuiEvent) => void): Promise<() => void>
  listDir(project: string, path: string): Promise<FsEntry[]>
  searchFiles(project: string, query: string): Promise<FsEntry[]>
  readFile(project: string, path: string): Promise<FilePreview>
  gitSummary(project: string): Promise<GitSummary>
  gitFileDiff(project: string, path: string): Promise<string>
  ptyOpen(project: string, cols: number, rows: number): Promise<number>
  ptyWrite(id: number, data: string): Promise<void>
  ptyResize(id: number, cols: number, rows: number): Promise<void>
  ptyClose(id: number): Promise<void>
}
