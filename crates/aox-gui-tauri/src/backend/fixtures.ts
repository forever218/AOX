import type {
  ApprovalView,
  Bootstrap,
  ConversationView,
  DiagnosticsView,
  FilePreview,
  FontFamilyView,
  FsEntry,
  GitSummary,
  GuiSnapshot,
  Message,
  MetricsView,
  ModelSelectionRecord,
  ProjectInfo,
  ProviderCatalogView,
  QuestionView,
  QueueView,
  SelectionView,
  SessionSummary,
  SettingView,
  SettingsView,
  ToolCardView,
  TokenUsage,
} from './types'

const now = Date.now()
const minutes = (n: number) => now - n * 60_000

export const DEMO_SESSION = '7f1c1d2e-0000-4000-8000-000000000001'
export const DEMO_EMPTY_SESSION = '7f1c1d2e-0000-4000-8000-000000000002'

const route: ModelSelectionRecord = {
  provider_id: 'deepseek',
  provider_kind: 'anthropic',
  model_key: 'flash',
  upstream_model: 'deepseek-v4-1-flash-1017',
  reasoning_effort: 'max',
}

export const fontFamilies: FontFamilyView[] = [
  { family: 'Microsoft YaHei UI', display: '微软雅黑 UI', monospaced: false },
  { family: 'Microsoft YaHei', display: '微软雅黑', monospaced: false },
  { family: 'SimSun', display: '宋体', monospaced: false },
  { family: 'SimHei', display: '黑体', monospaced: false },
  { family: 'DengXian', display: '等线', monospaced: false },
  { family: 'KaiTi', display: '楷体', monospaced: false },
  { family: 'FangSong', display: '仿宋', monospaced: false },
  { family: 'Segoe UI', display: 'Segoe UI', monospaced: false },
  { family: 'Segoe UI Variable', display: 'Segoe UI Variable', monospaced: false },
  { family: 'Arial', display: 'Arial', monospaced: false },
  { family: 'Calibri', display: 'Calibri', monospaced: false },
  { family: 'Georgia', display: 'Georgia', monospaced: false },
  { family: 'Cascadia Code', display: 'Cascadia Code', monospaced: true },
  { family: 'Cascadia Mono', display: 'Cascadia Mono', monospaced: true },
  { family: 'Consolas', display: 'Consolas', monospaced: true },
  { family: 'Courier New', display: 'Courier New', monospaced: true },
]

export const catalog: ProviderCatalogView = {
  default: { provider: 'deepseek', model: 'flash', reasoning_effort: 'max' },
  providers: [
    {
      id: 'deepseek',
      display_name: 'DeepSeek',
      kind: 'anthropic',
      auth: 'credential',
      status: 'ready',
      credential: {
        configured: true,
        source: 'stored',
        writable: true,
        masked: 'sk-…9f2a',
      },
      models: [
        {
          key: 'flash',
          model: 'deepseek-v4-1-flash-1017',
          display_name: 'DeepSeek V4.1 Flash 1017',
          context_window: 786_432,
          max_output_tokens: 32_000,
          image_input: true,
          reasoning_efforts: ['off', 'low', 'medium', 'high', 'max'],
          default_reasoning: 'max',
          status: 'available',
          source: 'config',
        },
        {
          key: 'flash-free',
          model: 'deepseek-v4-1-flash-1017-free',
          display_name: 'DeepSeek V4.1 Flash 1017 · 免费测试',
          context_window: 262_144,
          max_output_tokens: 16_000,
          image_input: false,
          reasoning_efforts: ['low', 'medium', 'high'],
          status: 'available',
          source: 'config',
        },
      ],
    },
    {
      id: 'anthropic',
      display_name: 'Anthropic',
      kind: 'anthropic',
      auth: 'credential',
      status: 'ready',
      credential: {
        configured: true,
        source: 'stored',
        writable: true,
        masked: 'sk-ant-…8c11',
      },
      models: [
        {
          key: 'sonnet',
          model: 'claude-sonnet-5-5',
          display_name: 'Claude Sonnet 5.5',
          context_window: 200_000,
          max_output_tokens: 16_000,
          image_input: true,
          reasoning_efforts: ['low', 'medium', 'high'],
          default_reasoning: 'medium',
          price: { input: 3, output: 15, cache_write: 3.75, cache_read: 0.3 },
          status: 'available',
          source: 'builtin',
        },
        {
          key: 'opus',
          model: 'claude-opus-5-5',
          display_name: 'Claude Opus 5.5',
          context_window: 200_000,
          max_output_tokens: 32_000,
          image_input: true,
          reasoning_efforts: ['low', 'medium', 'high'],
          default_reasoning: 'high',
          price: { input: 15, output: 75, cache_write: 18.75, cache_read: 1.5 },
          status: 'available',
          source: 'builtin',
        },
        {
          key: 'haiku',
          model: 'claude-haiku-5-5',
          display_name: 'Claude Haiku 5.5',
          context_window: 200_000,
          max_output_tokens: 8_192,
          image_input: true,
          reasoning_efforts: ['low', 'medium'],
          default_reasoning: 'low',
          price: { input: 1, output: 5, cache_write: 1.25, cache_read: 0.1 },
          status: 'available',
          source: 'builtin',
        },
      ],
    },
  ],
  failures: [],
}

export function metrics(overrides: Partial<MetricsView> = {}): MetricsView {
  return {
    turns_started: 3,
    turns_completed: 3,
    turns_failed: 0,
    turns_aborted: 0,
    steps: 9,
    tool_calls: 7,
    tool_failures: 0,
    approvals_asked: 1,
    approvals_allowed: 1,
    approvals_denied: 0,
    input_tokens: 48_210,
    output_tokens: 6_430,
    cache_tokens: 31_500,
    cache_creation_tokens: 12_400,
    cache_read_tokens: 19_100,
    cost_usd: 0.18,
    cost_known: true,
    cache_breaks: 0,
    cache_break_reasons: {},
    auto_decisions: 2,
    auto_allowed: 2,
    auto_asked: 0,
    auto_denied: 0,
    token_histogram: { '8k-32k': 3 },
    compactions: 0,
    errors: 0,
    llm_ms: 4_200,
    tool_ms: 1_100,
    turn_ms: 5_900,
    turns_timed: 3,
    context_tokens: 54_640,
    context_window: 786_432,
    context_percent: 6.94,
    context_breakdown: {
      input: 48_210,
      output: 6_430,
      cache_read: 19_100,
      cache_creation: 12_400,
    },
    ttft_ms: 620,
    ttft_samples: 3,
    last_ttft_ms: 210,
    decode_ms: 3_580,
    last_decode_ms: 1_200,
    tool_metrics: {},
    ...overrides,
  }
}

export function selection(): SelectionView {
  return {
    selected: route,
    last_used: route,
    pending: false,
  }
}

const usage: TokenUsage = {
  input_tokens: 168_000,
  output_tokens: 1_200,
  cache_creation_input_tokens: 12_000,
  cache_read_input_tokens: 77_100,
  reasoning_tokens: 3_400,
}

function diagnostics(overrides: Partial<DiagnosticsView> = {}): DiagnosticsView {
  return {
    session_id: DEMO_SESSION,
    provider: 'deepseek',
    model: 'deepseek-v4-1-flash-1017',
    workspace: 'E:\\AOX',
    session_root: 'E:\\AOX\\.aox\\sessions',
    permission_mode: 'auto',
    sandbox_mode: 'workspace-write',
    sandbox_read: 'workspace',
    sandbox_network: 'restricted',
    sandbox_unenforced: '',
    workspace_trusted: true,
    read_only: false,
    mcp: '1 server',
    mcp_servers: [
      {
        name: 'github',
        connected: true,
        state: 'ready',
        enabled: true,
        needs_auth: false,
        tools: 12,
        sandbox: 'read-only',
      },
    ],
    pending_mcp: [],
    plugins: '0 plugins',
    policy_source: 'user',
    policy_rules: 12,
    credential_present: true,
    sandbox_available: true,
    disk_free_bytes: 28 * 1024 ** 3,
    locale: 'en-US',
    ...overrides,
  }
}

function message(
  id: string,
  role: Message['role'],
  text: string,
  extra: Partial<Message> = {},
): Message {
  return {
    id,
    role,
    source: role === 'user' ? { type: 'user' } : { type: 'model', provider: 'deepseek', model: 'deepseek-v4-1-flash-1017' },
    content: text ? [{ type: 'text', data: { text } }] : [],
    created_at: minutes(24),
    is_error: false,
    ...extra,
  }
}

function toolMessage(id: string, calls: [string, string, string][]): Message {
  return {
    id,
    role: 'assistant',
    source: { type: 'model', provider: 'deepseek', model: 'deepseek-v4-1-flash-1017' },
    content: calls.map(([callId, name, args]) => ({
      type: 'tool_call',
      data: { id: callId, name, arguments: args },
    })),
    created_at: minutes(23),
    is_error: false,
  }
}

const diffLines = [
  { kind: 'context' as const, text: '#[test]', old_line: 418, new_line: 418 },
  { kind: 'context' as const, text: 'fn approval_survives_modal_redraw() {', old_line: 419, new_line: 419 },
  { kind: 'add' as const, text: 'fn approval_stays_above_question() {', new_line: 420 },
  { kind: 'add' as const, text: '    let mut app = app();', new_line: 421 },
  { kind: 'add' as const, text: '    app.pending_approval = Some(approval());', new_line: 422 },
  { kind: 'add' as const, text: '    app.pending_question = Some(question());', new_line: 423 },
  { kind: 'add' as const, text: '    app.handle_key(key(KeyCode::Esc));', new_line: 424 },
  { kind: 'add' as const, text: '    assert!(app.pending_question.is_some());', new_line: 425 },
  { kind: 'add' as const, text: '    assert!(app.pending_approval.is_none());', new_line: 426 },
  { kind: 'add' as const, text: '}', new_line: 427 },
  { kind: 'context' as const, text: '', old_line: 428, new_line: 428 },
  { kind: 'remove' as const, text: '// TODO: cover overlay ordering', old_line: 429 },
]

function cards(): ToolCardView[] {
  return [
    {
      call_id: 'call-shell-1',
      name: 'shell',
      turn: 3,
      step: 1,
      status: 'succeeded',
      input: { command: 'cargo test -p aox-tui --test smoke', timeout: 120000 },
      output:
        'running 84 tests\n' +
        'test result: ok. 84 passed; 0 failed; 0 ignored; 0 measured\n' +
        '\n' +
        '     Running tests/snapshots.rs\n' +
        'test result: ok. 15 passed; 0 failed',
      output_truncated: false,
      error: null,
      diff: null,
    },
    {
      call_id: 'call-read-1',
      name: 'read_file',
      turn: 3,
      step: 2,
      status: 'succeeded',
      input: { path: 'crates/aox-tui/src/app.rs', offset: 500, limit: 140 },
      output:
        '508  fn apply_event(&mut self, event: CoreEvent) {\n' +
        '509      self.dirty = true;\n' +
        '510      match event {\n' +
        '511          CoreEvent::Conversation(view) => {\n' +
        '512              self.messages = view.messages;\n' +
        '...',
      output_truncated: true,
      error: null,
      diff: null,
    },
    {
      call_id: 'call-grep-1',
      name: 'grep',
      turn: 3,
      step: 3,
      status: 'succeeded',
      input: { pattern: 'pending_question|pending_approval', path: 'crates/aox-tui/src' },
      output:
        'crates/aox-tui/src/app.rs:2259: self.pending_approval = view.pending_approval;\n' +
        'crates/aox-tui/src/app.rs:2274: self.pending_question = view.pending_question;\n' +
        'crates/aox-tui/src/screens.rs:46: if app.pending_approval.is_some() {',
      output_truncated: false,
      error: null,
      diff: null,
    },
    {
      call_id: 'call-edit-1',
      name: 'edit_file',
      turn: 3,
      step: 4,
      status: 'succeeded',
      input: { path: 'crates/aox-tui/tests/smoke.rs' },
      output: 'Applied 1 edit to crates/aox-tui/tests/smoke.rs (+8 -1).',
      output_truncated: false,
      error: null,
      diff: {
        path: 'crates/aox-tui/tests/smoke.rs',
        lines: diffLines,
        truncated: false,
      },
    },
    {
      call_id: 'call-mcp-1',
      name: 'github__search_issues',
      turn: 3,
      step: 5,
      status: 'succeeded',
      input: { query: 'overlay deadlock' },
      output: 'No open issues match "overlay deadlock".',
      output_truncated: false,
      error: null,
      diff: null,
    },
  ]
}

const questionInput = {
  questions: [
    {
      id: 'overlay-priority',
      header: 'Layer order',
      question: 'Approval 与 Question 同时到达时，哪个层应该先获得焦点？',
      multiSelect: false,
      options: [
        {
          label: 'Approval 在上',
          description: '与 TUI 优先级一致，Esc 先拒绝审批。',
        },
        {
          label: 'Question 在上',
          description: '先回答问题，再处理审批。',
        },
      ],
    },
  ],
}

export function demoConversation(): ConversationView {
  const msgs: Message[] = [
    message(
      'm-user-1',
      'user',
      '覆盖层这一层已经完成并提交为 377a0d8。请检查还剩哪些死锁风险，并补一组回归测试。',
    ),
    {
      ...toolMessage('m-tool-1', [
        ['call-shell-1', 'shell', '{"command":"cargo test -p aox-tui --test smoke"}'],
        ['call-read-1', 'read_file', '{"path":"crates/aox-tui/src/app.rs"}'],
        ['call-grep-1', 'grep', '{"pattern":"pending_question|pending_approval"}'],
        ['call-edit-1', 'edit_file', '{"path":"crates/aox-tui/tests/smoke.rs"}'],
        ['call-mcp-1', 'github__search_issues', '{"query":"overlay deadlock"}'],
      ]),
    },
    message(
      'm-assistant-1',
      'assistant',
      '## 结论\n\n覆盖层栈现在只有一个入口，渲染与按键都读取同一个栈顶。剩下的风险集中在两类组合：\n\n- `approval` 与 `question` 同时存在时，`Esc` 必须只作用于最高优先级的审批卡。\n- `model picker` 与 `info panel` 同时打开时，滚轮与键盘不能各自命中不同表面。\n\n我补了 `approval_stays_above_question()`，并重新跑了 TUI 测试：84 个 smoke 测试与 15 个快照断言全部通过。',
    ),
    {
      ...message(
        'm-user-2',
        'user',
        '把 approval 与 question 的层序也加进测试，顺便看一下 model picker 和 info panel 同时打开的情况。',
      ),
      created_at: minutes(6),
    },
    {
      id: 'm-tool-2',
      role: 'assistant',
      source: { type: 'model', provider: 'deepseek', model: 'deepseek-v4-1-flash-1017' },
      content: [
        {
          type: 'tool_call',
          data: {
            id: 'call-ask-1',
            name: 'ask_user',
            arguments: JSON.stringify(questionInput),
          },
        },
      ],
      created_at: minutes(5),
      is_error: false,
    },
    {
      id: 'm-assistant-2',
      role: 'assistant',
      source: { type: 'model', provider: 'deepseek', model: 'deepseek-v4-1-flash-1017' },
      content: [
        {
          type: 'text',
          data: {
            text: '好，按你选的层序继续。我会把这两个组合写成参数化测试，确保 `Esc` 永远只关闭栈顶，并且关闭后焦点回到触发元素。',
          },
        },
      ],
      created_at: minutes(4),
      is_error: false,
    },
  ]
  const toolCards = cards()
  toolCards.push({
    call_id: 'call-ask-1',
    name: 'ask_user',
    turn: 4,
    step: 1,
    status: 'succeeded',
    input: questionInput,
    output:
      'User answered the questions: {"answers":[{"id":"overlay-priority","selected":["Approval 在上"]}]}',
    output_truncated: false,
    error: null,
    diff: null,
  })
  return {
    session_id: DEMO_SESSION,
    messages: msgs,
    status: 'running',
    queued_inputs: 1,
    usage,
    tool_cards: toolCards,
  }
}

export function emptyConversation(sessionId: string): ConversationView {
  return {
    session_id: sessionId,
    messages: [],
    status: 'idle',
    queued_inputs: 0,
    usage: {
      input_tokens: 0,
      output_tokens: 0,
      cache_creation_input_tokens: 0,
      cache_read_input_tokens: 0,
      reasoning_tokens: 0,
    },
    tool_cards: [],
  }
}

export function queue(): QueueView {
  return {
    next_turn: [
      {
        id: 'q-1',
        text: '顺便更新 CHANGELOG 的覆盖层条目。',
        target: 'next_turn',
      },
    ],
    next_step: [],
  }
}

export function pendingApproval(): ApprovalView {
  return {
    id: 'approval-1',
    call_id: 'call-edit-2',
    tool_name: 'shell',
    reason: 'The command writes outside the workspace.',
    input: { command: 'git push origin main' },
    rule_preview: 'allow: shell(git status:*) — this command is not covered',
  }
}

export function pendingQuestion(): QuestionView {
  return {
    call_id: 'call-ask-2',
    intent: 'plain',
    questions: questionInput.questions,
  }
}

export function demoSnapshot(options: {
  running?: boolean
  approval?: boolean
  question?: boolean
  error?: boolean
  long?: boolean
} = {}): GuiSnapshot {
  const conversation = demoConversation()
  if (!options.running) conversation.status = 'idle'
  if (options.approval) conversation.pending_approval = pendingApproval()
  if (options.question) conversation.pending_question = pendingQuestion()
  if (options.long) {
    const extra: Message[] = []
    for (let index = 0; index < 160; index += 1) {
      extra.push(
        message(
          `long-user-${index}`,
          'user',
          `Round ${index + 1}: adjust the overlay ordering, then run cargo test --workspace.`,
        ),
      )
      extra.push(
        message(
          `long-assistant-${index}`,
          'assistant',
          `Round ${index + 1} complete. **cargo test** passes; the overlay stack now keeps approvals above questions.`,
        ),
      )
    }
    conversation.messages = [...conversation.messages, ...extra]
    conversation.status = 'idle'
  }
  if (options.error) {
    conversation.status = 'idle'
    conversation.last_error = {
      code: 'model.request_failed',
      message_key: 'error-model-request-failed',
      detail:
        'The provider returned 529 overloaded after 3 retries. The turn was stopped; no tool call ran.',
    }
  }
  return {
    session_id: DEMO_SESSION,
    as_of_seq: 184,
    status: conversation.status,
    conversation,
    diagnostics: diagnostics(),
    metrics: metrics(),
    working_directory: diagnostics().workspace,
    resume_state: 'balanced',
    additional_directories: [],
    queue: options.running ? queue() : { next_turn: [], next_step: [] },
    selection: selection(),
    catalog,
    notices: [],
    subagents: [
      {
        id: 'subagent-review',
        name: 'probe-review',
        prompt:
          'Review the AOX desktop shell for layout regressions and report the highest-impact issues.',
        status: 'completed',
        output:
          '**Probe result**\n\nThe file read returned successfully. No errors. Nothing modified.',
        tool_uses: 4,
        duration_ms: 8200,
        tokens: 7589,
        last_activity: null,
        recent_tools: ['read_file', 'grep', 'glob'],
        interrupted: false,
      },
      {
        id: 'subagent-explore',
        name: 'probe-explore',
        prompt: 'Map the docs tree and list every markdown file.',
        status: 'running',
        output: 'Top-level contents of `E:\\AICD\\v1\\docs` are being collected…',
        tool_uses: 2,
        duration_ms: 3400,
        tokens: 1240,
        last_activity: 'Reading docs/index.md',
        recent_tools: ['list_dir', 'read_file'],
        interrupted: false,
      },
    ],
  }
}

function summary(
  id: string,
  title: string,
  cwd: string,
  updated: number,
  extra: Partial<SessionSummary> = {},
): SessionSummary {
  return {
    id,
    created_at: updated - 3_600_000,
    updated_at: updated,
    cwd,
    title,
    message_count: 18,
    bytes: 42_310,
    origin: 'user',
    format_version: 5,
    delegation_depth: 0,
    interpretable: true,
    model: route,
    ...extra,
  }
}

export const projects: ProjectInfo[] = [
  {
    path: 'E:\\AOX',
    name: 'AOX',
    sessions: [
      summary(DEMO_SESSION, '覆盖层栈迁移与焦点回归', 'E:\\AOX', minutes(3)),
      summary(DEMO_EMPTY_SESSION, '模型目录与选择器', 'E:\\AOX', minutes(180)),
      summary('7f1c1d2e-0000-4000-8000-000000000003', 'Provider 目录热重载', 'E:\\AOX', minutes(1_400)),
      summary('7f1c1d2e-0000-4000-8000-000000000004', '上下文用量口径', 'E:\\AOX', minutes(2_800)),
    ],
  },
  {
    path: 'E:\\rustapp',
    name: 'rustapp',
    sessions: [
      summary('7f1c1d2e-0000-4000-8000-000000000005', '修复 TUI 焦点死锁', 'E:\\rustapp', minutes(60)),
      summary('7f1c1d2e-0000-4000-8000-000000000006', '工作区 diff 面板', 'E:\\rustapp', minutes(300)),
    ],
  },
  {
    path: 'E:\\session-analyst',
    name: 'session-analyst',
    sessions: [
      summary('7f1c1d2e-0000-4000-8000-000000000007', '对话扫描器设计', 'E:\\session-analyst', minutes(90)),
    ],
  },
]

export function bootstrap(): Bootstrap {
  return {
    cwd: 'E:\\AOX',
    projects,
    locale: 'en-US',
    theme: 'dark',
    version: '0.1.1',
    session_root: 'E:\\AOX\\.aox\\sessions',
    default_model: { provider: 'deepseek', model: 'flash', reasoning_effort: 'max' },
    default_mode: 'auto',
    catalog,
  }
}

// Mirrors crates/aox-config/src/options.rs so the mock and the real core
// exercise the same settings UI.
export const settings: SettingsView = {
  settings: [
    {
      key: 'agent.max_steps',
      group: 'agent',
      label_key: 'settings-max-steps',
      description_key: 'settings-max-steps-desc',
      kind: 'integer',
      hot: 'live',
      value: { kind: 'integer', value: 8 },
      choices: [],
      min: 1,
      max: 10_000,
      advanced: false,
    },
    {
      key: 'agent.max_retries',
      group: 'agent',
      label_key: 'settings-max-retries',
      description_key: 'settings-max-retries-desc',
      kind: 'integer',
      hot: 'live',
      value: { kind: 'integer', value: 4 },
      choices: [],
      min: 0,
      max: 100,
      advanced: false,
    },
    {
      key: 'agent.idle_timeout_ms',
      group: 'agent',
      label_key: 'settings-idle-timeout',
      description_key: 'settings-idle-timeout-desc',
      kind: 'integer',
      hot: 'live',
      value: { kind: 'integer', value: 90_000 },
      choices: [],
      min: 0,
      advanced: true,
    },
    {
      key: 'agent.system_prompt',
      group: 'prompt',
      label_key: 'settings-system-prompt',
      description_key: 'settings-system-prompt-desc',
      kind: 'text',
      hot: 'live',
      value: { kind: 'text', value: '' },
      choices: [],
      advanced: true,
    },
    {
      key: 'compaction.enabled',
      group: 'compaction',
      label_key: 'settings-compaction-enabled',
      description_key: 'settings-compaction-enabled-desc',
      kind: 'bool',
      hot: 'live',
      value: { kind: 'bool', value: true },
      choices: [],
      advanced: false,
    },
    {
      key: 'compaction.trigger_tokens',
      group: 'compaction',
      label_key: 'settings-compaction-trigger',
      description_key: 'settings-compaction-trigger-desc',
      kind: 'integer',
      hot: 'live',
      value: { kind: 'integer', value: 120_000 },
      choices: [],
      min: 1,
      advanced: true,
    },
    {
      key: 'compaction.retain_percent',
      group: 'compaction',
      label_key: 'settings-compaction-retain',
      description_key: 'settings-compaction-retain-desc',
      kind: 'integer',
      hot: 'live',
      value: { kind: 'integer', value: 30 },
      choices: [],
      min: 1,
      max: 99,
      advanced: true,
    },
    {
      key: 'compaction.max_summary_tokens',
      group: 'compaction',
      label_key: 'settings-compaction-summary',
      description_key: 'settings-compaction-summary-desc',
      kind: 'integer',
      hot: 'live',
      value: { kind: 'integer', value: 8_000 },
      choices: [],
      min: 1,
      advanced: true,
    },
    {
      key: 'permissions.mode',
      group: 'permissions',
      label_key: 'settings-permission',
      description_key: 'settings-permission-desc',
      kind: 'enum',
      hot: 'live',
      value: { kind: 'enum', value: 'auto' },
      choices: ['auto', 'default', 'accept_edits', 'plan', 'bypass_permissions', 'dont_ask'],
      advanced: false,
    },
  ],
}

export function settingsView(): SettingsView {
  return structuredClone(settings)
}

export function settingView(key: string, value: SettingView['value']): SettingView | undefined {
  return settings.settings.find((setting) => setting.key === key)?.value
    ? { ...settings.settings.find((setting) => setting.key === key)!, value }
    : undefined
}

export const fsEntries: Record<string, FsEntry[]> = {
  'E:\\AOX': [
    { name: '.cargo', path: 'E:\\AOX\\.cargo', is_dir: true, size: 0 },
    { name: '.github', path: 'E:\\AOX\\.github', is_dir: true, size: 0 },
    { name: 'benchmarks', path: 'E:\\AOX\\benchmarks', is_dir: true, size: 0 },
    { name: 'claude-code', path: 'E:\\AOX\\claude-code', is_dir: true, size: 0 },
    { name: 'crates', path: 'E:\\AOX\\crates', is_dir: true, size: 0 },
    { name: 'docs', path: 'E:\\AOX\\docs', is_dir: true, size: 0 },
    { name: 'locales', path: 'E:\\AOX\\locales', is_dir: true, size: 0 },
    { name: 'scripts', path: 'E:\\AOX\\scripts', is_dir: true, size: 0 },
    { name: 'src', path: 'E:\\AOX\\src', is_dir: true, size: 0 },
    { name: 'Cargo.toml', path: 'E:\\AOX\\Cargo.toml', is_dir: false, size: 3_812 },
    { name: 'README.md', path: 'E:\\AOX\\README.md', is_dir: false, size: 12_448 },
    { name: 'CHANGELOG.md', path: 'E:\\AOX\\CHANGELOG.md', is_dir: false, size: 28_771 },
    { name: 'SECURITY.md', path: 'E:\\AOX\\SECURITY.md', is_dir: false, size: 4_201 },
    { name: 'logo.svg', path: 'E:\\AOX\\logo.svg', is_dir: false, size: 692 },
  ],
  'E:\\AOX\\crates': [
    { name: 'aox-api', path: 'E:\\AOX\\crates\\aox-api', is_dir: true, size: 0 },
    { name: 'aox-gui-tauri', path: 'E:\\AOX\\crates\\aox-gui-tauri', is_dir: true, size: 0 },
    { name: 'aox-session', path: 'E:\\AOX\\crates\\aox-session', is_dir: true, size: 0 },
    { name: 'aox-tui', path: 'E:\\AOX\\crates\\aox-tui', is_dir: true, size: 0 },
    { name: 'aox-types', path: 'E:\\AOX\\crates\\aox-types', is_dir: true, size: 0 },
    { name: 'aox-ui', path: 'E:\\AOX\\crates\\aox-ui', is_dir: true, size: 0 },
  ],
  'E:\\AOX\\crates\\aox-tui': [
    { name: 'src', path: 'E:\\AOX\\crates\\aox-tui\\src', is_dir: true, size: 0 },
    { name: 'tests', path: 'E:\\AOX\\crates\\aox-tui\\tests', is_dir: true, size: 0 },
    { name: 'Cargo.toml', path: 'E:\\AOX\\crates\\aox-tui\\Cargo.toml', is_dir: false, size: 1_891 },
  ],
  'E:\\AOX\\crates\\aox-tui\\src': [
    { name: 'app.rs', path: 'E:\\AOX\\crates\\aox-tui\\src\\app.rs', is_dir: false, size: 168_931 },
    { name: 'screens.rs', path: 'E:\\AOX\\crates\\aox-tui\\src\\screens.rs', is_dir: false, size: 99_204 },
    { name: 'keymap.rs', path: 'E:\\AOX\\crates\\aox-tui\\src\\keymap.rs', is_dir: false, size: 8_130 },
    { name: 'lib.rs', path: 'E:\\AOX\\crates\\aox-tui\\src\\lib.rs', is_dir: false, size: 14_004 },
  ],
}

function textPreview(path: string, text: string): FilePreview {
  return {
    name: path.split(/[\\/]/).pop() ?? path,
    path,
    size: text.length,
    mime: 'text/plain',
    kind: 'text',
    text,
    base64: null,
    truncated: false,
  }
}

const LOGO_SVG =
  'PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSI2NDAiIGhlaWdodD0iNDAwIiB2aWV3Qm94PSIwIDAgNjQwIDQwMCI+CiAgPHJlY3Qgd2lkdGg9IjY0MCIgaGVpZ2h0PSI0MDAiIHJ4PSIyOCIgZmlsbD0iIzFlMWUxZSIvPgogIDxjaXJjbGUgY3g9IjE3MCIgY3k9IjIwMCIgcj0iNjIiIGZpbGw9IiNkOTc3NTciLz4KICA8dGV4dCB4PSIxNzAiIHk9IjIyMiIgZm9udC1mYW1pbHk9IlNlZ29lIFVJLCBBcmlhbCwgc2Fucy1zZXJpZiIgZm9udC1zaXplPSI3MiIgZm9udC13ZWlnaHQ9IjcwMCIgZmlsbD0iI2ZmZmZmZiIgdGV4dC1hbmNob3I9Im1pZGRsZSI+QTwvdGV4dD4KICA8dGV4dCB4PSIzMDAiIHk9IjE4NCIgZm9udC1mYW1pbHk9IlNlZ29lIFVJLCBBcmlhbCwgc2Fucy1zZXJpZiIgZm9udC1zaXplPSI0NiIgZm9udC13ZWlnaHQ9IjYwMCIgZmlsbD0iI2VjZWNlYyI+QU9YPC90ZXh0PgogIDx0ZXh0IHg9IjMwMCIgeT0iMjIyIiBmb250LWZhbWlseT0iU2Vnb2UgVUksIEFyaWFsLCBzYW5zLXNlcmlmIiBmb250LXNpemU9IjIyIiBmaWxsPSIjYTZhNmE2Ij5kZXNrdG9wIHdvcmtzcGFjZSBwcmV2aWV3PC90ZXh0PgogIDxjaXJjbGUgY3g9IjUxMiIgY3k9IjExOCIgcj0iMTAiIGZpbGw9IiMzYjgyZjYiLz4KPC9zdmc+'

export const filePreviews: Record<string, FilePreview> = {
  'E:\\AOX\\README.md': textPreview(
    'E:\\AOX\\README.md',
    `# AOX

AOX is a terminal-first coding agent with a Rust core, a ratatui TUI, and an
experimental Tauri desktop shell.

## Desktop shell

- Chat, terminal, diff, browser, and files in one dockable workspace.
- Session JSONL stays the only message store; the GUI is a view.
- Every color, font, spacing, and radius is a theme token.

\`\`\`sh
cargo test --workspace
\`\`\`
`,
  ),
  'E:\\AOX\\Cargo.toml': textPreview(
    'E:\\AOX\\Cargo.toml',
    `[workspace]
resolver = "2"
members = [
  "crates/aox-agent",
  "crates/aox-api",
  "crates/aox-config",
  "crates/aox-session",
  "crates/aox-tui",
  "crates/aox-ui",
]
exclude = ["crates/aox-gui-tauri"]

[workspace.package]
version = "0.1.1"
edition = "2021"
`,
  ),
  'E:\\AOX\\CHANGELOG.md': textPreview(
    'E:\\AOX\\CHANGELOG.md',
    `# Changelog

## 0.1.1

- Approval and question cards share one overlay stack.
- The desktop shell docks panes with persisted geometry.
- Settings render from the core option registry.
`,
  ),
  'E:\\AOX\\SECURITY.md': textPreview(
    'E:\\AOX\\SECURITY.md',
    `# Security

Report suspected vulnerabilities privately. Do not open a public issue.

The sandbox runner lives in \`crates/aox-sandbox-win\`; it is the only crate
allowed to use \`unsafe\`.
`,
  ),
  'E:\\AOX\\crates\\aox-tui\\src\\app.rs': textPreview(
    'E:\\AOX\\crates\\aox-tui\\src\\app.rs',
    `use crossterm::event::{KeyCode, KeyEvent};

pub struct App {
    pub pending_approval: Option<Approval>,
    pub pending_question: Option<Question>,
}

impl App {
    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc {
            if self.pending_approval.take().is_some() {
                return;
            }
            self.pending_question = None;
        }
    }
}
`,
  ),
  'E:\\AOX\\logo.svg': {
    name: 'logo.svg',
    path: 'E:\\AOX\\logo.svg',
    size: 692,
    mime: 'image/svg+xml',
    kind: 'image',
    text: null,
    base64: LOGO_SVG,
    truncated: false,
  },
}

export const gitSummary: GitSummary = {
  branch: 'main',
  base: 'main',
  files: [
    { path: 'Cargo.lock', additions: 368, deletions: 0, status: 'modified' },
    { path: 'Cargo.toml', additions: 101, deletions: 87, status: 'modified' },
    { path: 'CHANGELOG.md', additions: 146, deletions: 0, status: 'modified' },
    { path: 'README.md', additions: 15, deletions: 7, status: 'modified' },
    { path: 'SECURITY.md', additions: 139, deletions: 55, status: 'modified' },
    { path: '.github/dependabot.yml', additions: 41, deletions: 0, status: 'modified' },
    { path: '.github/workflows/ci.yml', additions: 368, deletions: 226, status: 'modified' },
    { path: '.github/workflows/cross-platform.yml', additions: 58, deletions: 0, status: 'modified' },
    { path: 'crates/aox-gui-tauri/package.json', additions: 64, deletions: 0, status: 'added' },
    { path: 'crates/aox-gui-tauri/src/App.tsx', additions: 128, deletions: 0, status: 'added' },
  ],
}

export const gitDiff = `diff --git a/crates/aox-tui/tests/smoke.rs b/crates/aox-tui/tests/smoke.rs
index 4f2a1c3..9b7d2e1 100644
--- a/crates/aox-tui/tests/smoke.rs
+++ b/crates/aox-tui/tests/smoke.rs
@@ -418,7 +418,16 @@ fn approval_survives_modal_redraw() {
 #[test]
+fn approval_stays_above_question() {
+    let mut app = app();
+    app.pending_approval = Some(approval());
+    app.pending_question = Some(question());
+    app.handle_key(key(KeyCode::Esc));
+    assert!(app.pending_question.is_some());
+    assert!(app.pending_approval.is_none());
+}
+
 #[test]
 fn question_survives_modal_redraw() {
`

export function emptySnapshot(sessionId: string): GuiSnapshot {
  return {
    session_id: sessionId,
    as_of_seq: 1,
    status: 'idle',
    conversation: emptyConversation(sessionId),
    diagnostics: diagnostics({ session_id: sessionId }),
    metrics: metrics({ turns_started: 0, turns_completed: 0, steps: 0, tool_calls: 0, input_tokens: 0, output_tokens: 0, cache_tokens: 0, cache_creation_tokens: 0, cache_read_tokens: 0, cost_usd: 0, cost_known: false, context_tokens: 0, context_percent: 0, context_breakdown: {}, ttft_ms: 0, ttft_samples: 0, decode_ms: 0, turns_timed: 0 }),
    working_directory: diagnostics({ session_id: sessionId }).workspace,
    resume_state: 'balanced',
    additional_directories: [],
    queue: { next_turn: [], next_step: [] },
    selection: selection(),
    catalog,
    notices: [],
  }
}
