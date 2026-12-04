import {
  bootstrap,
  catalog,
  DEMO_EMPTY_SESSION,
  DEMO_SESSION,
  demoSnapshot,
  emptySnapshot,
  filePreviews,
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
  FilePreview,
  FsEntry,
  GitSummary,
  GuiEvent,
  GuiSnapshot,
  Message,
  ModelSelection,
  ModelSelectionRecord,
  OpenSessionResult,
  PermissionMode,
  ProjectInfo,
  SessionSummary,
  SettingsView,
  SettingValue,
  UserAnswer,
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

  async openSession(project: string, sessionId: string | null): Promise<OpenSessionResult> {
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

  async selectModel(sessionId: string, value: ModelSelection): Promise<void> {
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

  async setPermissionMode(sessionId: string, mode: PermissionMode): Promise<void> {
    const snapshot = this.store(sessionId)
    snapshot.diagnostics.permission_mode = mode
    this.publish(snapshot)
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

  async gitFileDiff(_project: string, _path: string): Promise<string> {
    return gitDiff
  }

  async ptyOpen(_project: string, _cols: number, _rows: number): Promise<number> {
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
