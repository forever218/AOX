import { Channel, invoke } from '@tauri-apps/api/core'
import type {
  AgentBackend,
  Bootstrap,
  FilePreview,
  FsEntry,
  GitSummary,
  GuiEvent,
  GuiSnapshot,
  ModelSelection,
  OpenSessionResult,
  PermissionMode,
  SessionSummary,
  SettingsView,
  SettingValue,
  UserAnswer,
} from './types'

export class TauriBackend implements AgentBackend {
  async bootstrap(knownProjects?: string[]): Promise<Bootstrap> {
    return invoke<Bootstrap>('bootstrap', { known_projects: knownProjects ?? [] })
  }

  async listProjectSessions(project: string): Promise<SessionSummary[]> {
    return invoke<SessionSummary[]>('list_project_sessions', { project })
  }

  async openSession(project: string, sessionId: string | null): Promise<OpenSessionResult> {
    return invoke<OpenSessionResult>('open_session', {
      project,
      session_id: sessionId,
    })
  }

  async closeSession(sessionId: string): Promise<void> {
    await invoke('close_session', { session_id: sessionId })
  }

  async forkSession(project: string, sessionId: string): Promise<SessionSummary> {
    return invoke<SessionSummary>('fork_session', {
      project,
      session_id: sessionId,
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

  async selectModel(sessionId: string, selection: ModelSelection): Promise<void> {
    await invoke('select_model', {
      session_id: sessionId,
      provider: selection.provider,
      model: selection.model,
      reasoning_effort: selection.reasoning_effort ?? null,
    })
  }

  async setPermissionMode(sessionId: string, mode: PermissionMode): Promise<void> {
    await invoke('set_permission_mode', { session_id: sessionId, mode })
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

  async gitFileDiff(project: string, path: string): Promise<string> {
    return invoke<string>('git_file_diff', { project, path })
  }

  async ptyOpen(project: string, cols: number, rows: number): Promise<number> {
    return invoke<number>('pty_open', { project, cols, rows })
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
