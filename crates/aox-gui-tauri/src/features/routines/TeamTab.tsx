import { useEffect, useState } from 'react'
import { Check, MessageSquare, Plus, RefreshCw, Send, UserPlus } from 'lucide-react'
import { backend } from '../../backend'
import type { TeamBoardView, TeamTask } from '../../backend/types'
import { Button, IconButton } from '../../components/ui/Button'
import { Input } from '../../components/ui/Controls'
import { cn } from '../../lib/cn'
import { tr } from '../../i18n'

const EMPTY: TeamBoardView = {
  version: 0,
  tasks: [],
  messages: [],
  unread: {},
  write_scope_warnings: {},
}

function splitList(value: string): string[] {
  return value
    .split(',')
    .map((entry) => entry.trim())
    .filter(Boolean)
}

function statusTone(status: TeamTask['status']): string {
  if (status === 'completed') return 'text-[var(--diff-add)]'
  if (status === 'in_progress') return 'text-[var(--accent-mode)]'
  return 'text-tertiary'
}

function TaskRow({
  task,
  busy,
  onClaim,
  onComplete,
  onRelease,
  onReopen,
}: {
  task: TeamTask
  busy: boolean
  onClaim: (owner: string) => void
  onComplete: () => void
  onRelease: () => void
  onReopen: () => void
}) {
  const [owner, setOwner] = useState('parent')
  return (
    <div className="border-b border-subtle py-[var(--gap-2)] last:border-b-0">
      <div className="flex items-start gap-[var(--gap-2)]">
        <span
          className={cn(
            'mt-[calc(var(--space)*0.5)] w-[calc(var(--space)*38)] shrink-0 text-xs-ui uppercase tracking-[0.03em]',
            statusTone(task.status),
          )}
        >
          {tr(task.status.replace('_', ' '))}
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-[var(--gap-1)]">
            <span className="text-sm-ui font-medium text-primary">{task.subject}</span>
            <span className="text-xs-ui text-tertiary">#{task.id}</span>
            {task.dependencies.length > 0 ? (
              <span className="text-xs-ui text-tertiary">
                {tr("after {dependencies}", { dependencies: task.dependencies.join(', ') })}
              </span>
            ) : null}
          </div>
          {task.description ? (
            <div className="mt-[calc(var(--space)*0.5)] whitespace-pre-wrap text-xs-ui text-secondary">
              {task.description}
            </div>
          ) : null}
          <div className="mt-[calc(var(--space)*0.5)] flex flex-wrap gap-[var(--gap-2)] text-xs-ui text-tertiary">
            <span>
              {tr("owner: {owner}", { owner: task.owner ?? tr("unassigned") })}
            </span>
            {task.write_scopes.length > 0 ? (
              <span>
                {tr("scopes: {scopes}", { scopes: task.write_scopes.join(', ') })}
              </span>
            ) : null}
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-[var(--gap-1)]">
          {task.status === 'pending' ? (
            <>
              <Input
                value={owner}
                onChange={(event) => setOwner(event.target.value)}
                aria-label={tr("Owner")}
                className="w-[calc(var(--space)*22)]"
              />
              <Button
                size="sm"
                disabled={busy || owner.trim().length === 0}
                onClick={() => onClaim(owner.trim())}
              >
                <UserPlus size={13} /> {tr("Assign")}
              </Button>
            </>
          ) : task.status === 'in_progress' ? (
            <>
              <Button size="sm" disabled={busy} onClick={onComplete}>
                <Check size={13} /> {tr("Complete")}
              </Button>
              <Button size="sm" variant="ghost" disabled={busy} onClick={onRelease}>
                {tr("Release")}
              </Button>
            </>
          ) : (
            <Button size="sm" variant="ghost" disabled={busy} onClick={onReopen}>
              {tr("Reopen")}
            </Button>
          )}
        </div>
      </div>
    </div>
  )
}

export function TeamTab({ projectId, sessionId }: { projectId: string; sessionId: string }) {
  const [board, setBoard] = useState<TeamBoardView>(EMPTY)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  const [taskId, setTaskId] = useState('')
  const [subject, setSubject] = useState('')
  const [description, setDescription] = useState('')
  const [dependencies, setDependencies] = useState('')
  const [writeScopes, setWriteScopes] = useState('')

  const [from, setFrom] = useState('parent')
  const [to, setTo] = useState('parent')
  const [body, setBody] = useState('')

  const run = async (action: () => Promise<TeamBoardView>) => {
    setBusy(true)
    setError(null)
    try {
      setBoard(await action())
    } catch (cause) {
      setError(String(cause))
    } finally {
      setBusy(false)
    }
  }

  const refresh = () =>
    run(async () => {
      try {
        return await backend.teamBoard(projectId, sessionId)
      } catch (cause) {
        setBoard(EMPTY)
        throw cause
      }
    })

  useEffect(() => {
    void refresh()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projectId, sessionId])

  const addTask = () => {
    const id = taskId.trim() || subject.trim().toLowerCase().replace(/[^a-z0-9]+/g, '-')
    if (!id || !subject.trim()) {
      setError(tr("A task id and subject are required."))
      return
    }
    void run(() =>
      backend.teamTaskAdd(
        projectId,
        sessionId,
        id,
        subject.trim(),
        description.trim(),
        splitList(dependencies),
        splitList(writeScopes),
      ),
    ).then(() => {
      setTaskId('')
      setSubject('')
      setDescription('')
      setDependencies('')
      setWriteScopes('')
    })
  }

  const sendMessage = () => {
    if (!body.trim()) return
    void run(() =>
      backend.teamSend(projectId, sessionId, from.trim() || 'parent', to.trim() || 'parent', body.trim()),
    ).then(() => setBody(''))
  }

  const pending = board.tasks.filter((task) => task.status === 'pending')
  const active = board.tasks.filter((task) => task.status === 'in_progress')
  const done = board.tasks.filter((task) => task.status === 'completed')
  const unreadTotal = Object.values(board.unread).reduce((sum, value) => sum + value, 0)

  return (
    <div>
      <div className="mb-[var(--gap-2)] flex items-center justify-between">
        <div className="text-xs-ui text-tertiary">
          {tr("{tasks} tasks · {ready} ready · {active} active · {unread} unread messages", {
            tasks: board.tasks.length,
            ready: pending.length,
            active: active.length,
            unread: unreadTotal,
          })}
        </div>
        <IconButton label={tr("Refresh")} tooltip={tr("Refresh")} disabled={busy} onClick={() => void refresh()}>
          <RefreshCw size={14} />
        </IconButton>
      </div>
      {error ? (
        <div className="mb-[var(--gap-2)] rounded-[var(--r-sm)] border border-[var(--diff-del)] px-[var(--gap-2)] py-[var(--gap-1)] text-xs-ui text-[var(--diff-del)]">
          {error}
        </div>
      ) : null}
      {board.store_error ? (
        <div className="mb-[var(--gap-2)] text-xs-ui text-[var(--diff-del)]">
          {tr("Board storage: {error}", { error: board.store_error })}
        </div>
      ) : null}

      <div className="mb-[var(--gap-3)] rounded-[var(--r-md)] border border-subtle p-[var(--gap-2)]">
        <div className="mb-[var(--gap-1)] flex items-center gap-[var(--gap-1)] text-sm-ui font-medium text-primary">
          <Plus size={14} /> {tr("New task")}
        </div>
        <div className="grid grid-cols-2 gap-[var(--gap-1)]">
          <Input
            value={taskId}
            onChange={(event) => setTaskId(event.target.value)}
            placeholder={tr("id (optional)")}
            aria-label={tr("Task id")}
          />
          <Input
            value={subject}
            onChange={(event) => setSubject(event.target.value)}
            placeholder={tr("Subject")}
            aria-label={tr("Task subject")}
          />
        </div>
        <Input
          value={description}
          onChange={(event) => setDescription(event.target.value)}
          placeholder={tr("Description")}
          aria-label={tr("Task description")}
          className="mt-[var(--gap-1)]"
        />
        <div className="mt-[var(--gap-1)] grid grid-cols-2 gap-[var(--gap-1)]">
          <Input
            value={dependencies}
            onChange={(event) => setDependencies(event.target.value)}
            placeholder={tr("Dependencies, comma separated")}
            aria-label={tr("Task dependencies")}
          />
          <Input
            value={writeScopes}
            onChange={(event) => setWriteScopes(event.target.value)}
            placeholder={tr("Write scopes, comma separated")}
            aria-label={tr("Task write scopes")}
          />
        </div>
        <div className="mt-[var(--gap-1)] flex justify-end">
          <Button size="sm" disabled={busy} onClick={addTask}>
            <Plus size={13} /> {tr("Add task")}
          </Button>
        </div>
      </div>

      {board.tasks.length === 0 ? (
        <div className="mb-[var(--gap-3)] text-sm-ui text-tertiary">
          {tr(
            "No tasks yet. A root agent can register one with the team tools; you can also add one above.",
          )}
        </div>
      ) : (
        <div className="mb-[var(--gap-3)]">
          {[...pending, ...active, ...done].map((task) => (
            <TaskRow
              key={task.id}
              task={task}
              busy={busy}
              onClaim={(owner) =>
                void run(() =>
                  backend.teamTaskClaim(projectId, sessionId, task.id, owner, task.version),
                )
              }
              onComplete={() =>
                void run(() =>
                  backend.teamTaskComplete(projectId, sessionId, task.id, task.version),
                )
              }
              onRelease={() =>
                void run(() =>
                  backend.teamTaskReassign(projectId, sessionId, task.id, null, task.version),
                )
              }
              onReopen={() =>
                void run(() =>
                  backend.teamTaskReopen(projectId, sessionId, task.id, task.version),
                )
              }
            />
          ))}
        </div>
      )}

      <div className="rounded-[var(--r-md)] border border-subtle p-[var(--gap-2)]">
        <div className="mb-[var(--gap-1)] flex items-center gap-[var(--gap-1)] text-sm-ui font-medium text-primary">
          <MessageSquare size={14} /> {tr("Messages")}
        </div>
        <div className="mb-[var(--gap-2)] grid grid-cols-[calc(var(--space)*24)_calc(var(--space)*24)_1fr] gap-[var(--gap-1)]">
          <Input
            value={from}
            onChange={(event) => setFrom(event.target.value)}
            placeholder={tr("From")}
            aria-label={tr("Message sender")}
          />
          <Input
            value={to}
            onChange={(event) => setTo(event.target.value)}
            placeholder={tr("To")}
            aria-label={tr("Message recipient")}
          />
          <Input
            value={body}
            onChange={(event) => setBody(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter') {
                event.preventDefault()
                sendMessage()
              }
            }}
            placeholder={tr("Message body")}
            aria-label={tr("Message body")}
          />
        </div>
        <div className="flex justify-end">
          <Button size="sm" disabled={busy || !body.trim()} onClick={sendMessage}>
            <Send size={13} /> {tr("Send")}
          </Button>
        </div>
        <div className="mt-[var(--gap-2)] max-h-[calc(var(--space)*70)] overflow-y-auto">
          {board.messages.length === 0 ? (
            <div className="text-xs-ui text-tertiary">{tr("No messages.")}</div>
          ) : (
            [...board.messages].reverse().map((message) => (
              <div
                key={message.id}
                className="border-b border-subtle py-[var(--gap-1)] text-xs-ui last:border-b-0"
              >
                <div className="flex items-center gap-[var(--gap-1)]">
                  <span className="text-tertiary">#{message.id}</span>
                  <span className="text-primary">
                    {message.from} → {message.to}
                  </span>
                  <span className="text-tertiary">
                    {tr(message.kind.replace('_', ' '))}
                  </span>
                  {message.read ? null : (
                    <span className="text-[var(--accent-mode)]">{tr("unread")}</span>
                  )}
                  {message.read ? null : (
                    <button
                      type="button"
                      className="ml-auto text-[var(--accent-focus)] hover:underline"
                      onClick={() =>
                        void run(() =>
                          backend.teamMarkRead(
                            projectId,
                            sessionId,
                            message.to,
                            message.id,
                          ),
                        )
                      }
                    >
                      {tr("Mark read")}
                    </button>
                  )}
                </div>
                <div className="mt-[calc(var(--space)*0.25)] whitespace-pre-wrap text-secondary">
                  {message.body}
                </div>
              </div>
            ))
          )}
        </div>
      </div>
    </div>
  )
}
