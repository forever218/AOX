import { t } from '../i18n'
import type {
  ContentBlock,
  Message,
  MessageSource,
  ToolCardView,
  UserQuestion,
  UserQuestionOption,
} from '../backend/types'

export type ToolGroupCounts = {
  commands: number
  created: number
  edited: number
  read: number
  searched: number
  tools: number
  added: number
  removed: number
  running: boolean
  failed: number
}

export type TranscriptItem =
  | { kind: 'user'; id: string; message: Message; text: string }
  | { kind: 'assistant'; id: string; text: string; error: boolean }
  | { kind: 'thinking'; id: string; text: string }
  | {
      kind: 'notice'
      id: string
      role: string
      text: string
      tone: 'muted' | 'accent' | 'error'
    }
  | { kind: 'tool-group'; id: string; cards: ToolCardView[] }
  | {
      kind: 'question'
      id: string
      card: ToolCardView
      questions: UserQuestion[]
      answer: string | null
    }

const COMMAND_TOOLS = new Set([
  'shell',
  'bash',
  'run_command',
  'powershell',
  'exec_command',
  'terminal',
  'command',
])
const CREATE_TOOLS = new Set(['write_file', 'create_file', 'new_file'])
const EDIT_TOOLS = new Set(['edit_file', 'apply_patch', 'multi_edit', 'replace_in_file'])
const READ_TOOLS = new Set(['read_file', 'view_file', 'list_dir', 'read'])
const SEARCH_TOOLS = new Set(['grep', 'glob', 'search', 'find', 'list_files'])

export function messageText(message: Message): string {
  return message.content
    .map((block) => (block.type === 'text' ? block.data.text : ''))
    .filter(Boolean)
    .join('\n')
}

function sourceRole(source: MessageSource): string | null {
  switch (source.type) {
    case 'working_directory':
      return 'system'
    case 'compact_checkpoint':
      return 'compaction'
    case 'goal':
      return 'goal'
    case 'schedule':
      return 'schedule'
    case 'plugin':
      return source.name === 'jobs' ? 'job' : null
    default:
      return null
  }
}

function skipMessage(message: Message): boolean {
  if (message.role === 'tool') return true
  if (message.source.type === 'plugin') {
    if (message.source.name.startsWith('aox.context.')) return true
    if (message.source.name === 'aox.subagent') return true
  }
  return false
}

export function buildTranscript(
  messages: Message[],
  cards: ToolCardView[],
  view: 'normal' | 'thinking' | 'verbose',
): TranscriptItem[] {
  const byCall = new Map(cards.map((card) => [card.call_id, card]))
  const rendered = new Set<string>()
  const items: TranscriptItem[] = []
  let group: ToolCardView[] = []

  const flush = () => {
    if (group.length === 0) return
    items.push({ kind: 'tool-group', id: `group-${group[0].call_id}`, cards: group })
    group = []
  }

  for (const message of messages) {
    if (skipMessage(message)) continue
    const role = sourceRole(message.source)
    if (role) {
      const text = messageText(message).trim()
      if (text) {
        flush()
        items.push({
          kind: 'notice',
          id: message.id,
          role,
          text,
          tone: message.is_error
            ? 'error'
            : role === 'goal' || role === 'job' || role === 'compaction'
              ? 'accent'
              : 'muted',
        })
      }
      continue
    }
    if (message.role === 'user') {
      flush()
      items.push({ kind: 'user', id: message.id, message, text: messageText(message) })
      continue
    }
    if (message.role === 'system' || message.role === 'developer') {
      const text = messageText(message).trim()
      if (text) {
        flush()
        items.push({
          kind: 'notice',
          id: message.id,
          role: message.role,
          text,
          tone: message.is_error ? 'error' : 'muted',
        })
      }
      continue
    }
    if (message.role !== 'assistant') {
      const text = messageText(message).trim()
      if (text) {
        flush()
        items.push({
          kind: 'notice',
          id: message.id,
          role: message.role,
          text,
          tone: message.is_error ? 'error' : 'muted',
        })
      }
      continue
    }
    for (const block of message.content) {
      if (block.type === 'text') {
        if (!block.data.text.trim()) continue
        flush()
        items.push({
          kind: 'assistant',
          id: `${message.id}-text-${items.length}`,
          text: block.data.text,
          error: message.is_error,
        })
        continue
      }
      if (block.type === 'reasoning') {
        if (view === 'normal' || !block.data.text.trim()) continue
        flush()
        items.push({
          kind: 'thinking',
          id: `${message.id}-reason-${items.length}`,
          text: block.data.text,
        })
        continue
      }
      if (block.type !== 'tool_call') continue
      const card = byCall.get(block.data.id)
      if (!card) continue
      rendered.add(card.call_id)
      if (card.name === 'ask_user') {
        // A pending question is rendered by the composer's answer card. Do not
        // show it as an answered transcript row while it is still running.
        flush()
        const questions = parseQuestions(card.input)
        if (questions.length > 0 && card.status !== 'running') {
          items.push({
            kind: 'question',
            id: card.call_id,
            card,
            questions,
            answer: parseAnswer(card.output),
          })
          continue
        }
        if (card.status === 'running') continue
      }
      group.push(card)
    }
  }
  flush()

  const rest = cards.filter((card) => !rendered.has(card.call_id))
  if (rest.length > 0) {
    items.push({ kind: 'tool-group', id: `group-orphan-${rest[0].call_id}`, cards: rest })
  }
  return items
}

export function parseQuestions(input: unknown): UserQuestion[] {
  const value = input as { questions?: unknown } | null
  if (!value || !Array.isArray(value.questions)) return []
  const questions: UserQuestion[] = []
  for (const raw of value.questions) {
    if (!raw || typeof raw !== 'object') continue
    const question = raw as Record<string, unknown>
    if (typeof question.id !== 'string' || typeof question.question !== 'string') continue
    const options: UserQuestionOption[] = Array.isArray(question.options)
      ? question.options
          .map((option) => {
            const entry = option as Record<string, unknown>
            if (!entry || typeof entry.label !== 'string') return null
            return {
              label: entry.label,
              description: typeof entry.description === 'string' ? entry.description : '',
            }
          })
          .filter((option): option is UserQuestionOption => option !== null)
      : []
    questions.push({
      id: question.id,
      header: typeof question.header === 'string' ? question.header : '',
      question: question.question,
      options,
      multiSelect: question.multiSelect === true || question.multi_select === true,
    })
  }
  return questions
}

export function parseAnswer(output: string): string | null {
  const marker = 'User answered the questions:'
  const index = output.indexOf(marker)
  if (index < 0) return null
  try {
    const parsed = JSON.parse(output.slice(index + marker.length).trim()) as {
      answers?: { id: string; selected?: string[]; custom?: string | null }[]
    }
    if (!parsed.answers?.length) return null
    return parsed.answers
      .map((answer) => {
        const parts = [...(answer.selected ?? [])]
        if (answer.custom && answer.custom.trim()) parts.push(answer.custom.trim())
        return parts.join(', ')
      })
      .filter(Boolean)
      .join(' · ')
  } catch {
    return null
  }
}

export type ToolKind = 'commands' | 'created' | 'edited' | 'read' | 'searched' | 'tools' | 'other'

export function toolKind(name: string): ToolKind {
  const bare = name.includes('__') ? name.split('__').pop() ?? name : name
  if (bare === 'ask_user') return 'other'
  if (COMMAND_TOOLS.has(bare)) return 'commands'
  if (CREATE_TOOLS.has(bare)) return 'created'
  if (EDIT_TOOLS.has(bare)) return 'edited'
  if (READ_TOOLS.has(bare)) return 'read'
  if (SEARCH_TOOLS.has(bare)) return 'searched'
  return 'tools'
}

export function summarizeGroup(cards: ToolCardView[]): ToolGroupCounts {
  const counts: ToolGroupCounts = {
    commands: 0,
    created: 0,
    edited: 0,
    read: 0,
    searched: 0,
    tools: 0,
    added: 0,
    removed: 0,
    running: false,
    failed: 0,
  }
  for (const card of cards) {
    const kind = toolKind(card.name)
    if (kind !== 'other') counts[kind] += 1
    if (card.status === 'running') counts.running = true
    if (card.status === 'failed' || card.status === 'denied') counts.failed += 1
    if (card.diff) {
      for (const line of card.diff.lines) {
        if (line.kind === 'add') counts.added += 1
        if (line.kind === 'remove') counts.removed += 1
      }
    }
  }
  return counts
}

export function groupSummaryText(counts: ToolGroupCounts): string {
  const parts: string[] = []
  if (counts.commands) parts.push(t.ranCommands(counts.commands))
  if (counts.created) parts.push(t.createdFiles(counts.created))
  if (counts.edited) parts.push(t.editedFiles(counts.edited))
  if (counts.read) parts.push(t.readFiles(counts.read))
  if (counts.searched) parts.push(t.searched(counts.searched))
  if (counts.tools) parts.push(t.mcpCalls(counts.tools))
  return parts.join(', ') || t.toolDone
}

export function toolTitle(card: ToolCardView): string {
  const input = card.input as Record<string, unknown> | null
  if (input && typeof input === 'object') {
    for (const key of ['command', 'path', 'file_path', 'pattern', 'query', 'url', 'prompt']) {
      const value = input[key]
      if (typeof value === 'string' && value.trim()) return value.trim().split('\n')[0]
    }
  }
  return card.name
}

export function contentAttachments(message: Message): { path: string; image: boolean }[] {
  const files: { path: string; image: boolean }[] = []
  for (const block of message.content as ContentBlock[]) {
    if (block.type === 'file') {
      files.push({ path: block.data.path, image: false })
    }
    if (block.type === 'image') {
      files.push({ path: block.data.source, image: true })
    }
  }
  return files
}
