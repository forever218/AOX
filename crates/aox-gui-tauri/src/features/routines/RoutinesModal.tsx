import { useEffect, useState } from 'react'
import { Play, Pause, RefreshCw, Trash2, X } from 'lucide-react'
import { backend } from '../../backend'
import type { JobView, ScheduleView } from '../../backend/types'
import { Modal } from '../../components/ui/Overlay'
import { Button, IconButton } from '../../components/ui/Button'
import { Input } from '../../components/ui/Controls'
import { t, tr } from '../../i18n'
import { useUiStore } from '../../stores/uiStore'
import { useSessionStore } from '../../stores/sessionStore'
import { confirmDialog } from '../../stores/dialogStore'
import { TeamTab } from './TeamTab'

type Tab = 'jobs' | 'schedules' | 'queue' | 'team'

function statusTone(status: string): string {
  if (status === 'running' || status === 'active') return 'text-[var(--accent-mode)]'
  if (status === 'completed') return 'text-[var(--diff-add)]'
  if (status === 'paused' || status === 'stopped') return 'text-tertiary'
  return 'text-[var(--diff-del)]'
}

function JobsTab({ sessionId }: { sessionId: string }) {
  const [jobs, setJobs] = useState<JobView[]>([])
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)

  const refresh = async () => {
    setLoading(true)
    setError(null)
    try {
      setJobs(await backend.jobsList(sessionId))
    } catch (cause) {
      setError(String(cause))
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    void refresh()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessionId])

  return (
    <div>
      <div className="mb-[var(--gap-2)] flex items-center justify-between">
        <span className="text-xs-ui text-tertiary">
          {tr("{count} background jobs", { count: jobs.length })}
        </span>
        <Button size="sm" variant="ghost" onClick={() => void refresh()}>
          <RefreshCw size={13} className={loading ? 'animate-spin' : undefined} /> {tr("Refresh")}
        </Button>
      </div>
      {error ? <div className="mb-[var(--gap-2)] text-xs-ui text-[var(--diff-del)]">{error}</div> : null}
      {jobs.length === 0 && !loading ? (
        <div className="rounded-[var(--r-md)] border border-dashed border-subtle px-[var(--gap-3)] py-[var(--gap-3)] text-sm-ui text-tertiary">
          {tr("No background jobs in this session.")}
        </div>
      ) : null}
      <div className="flex flex-col gap-[var(--gap-1)]">
        {jobs.map((job) => (
          <div
            key={job.id}
            className="flex items-center gap-[var(--gap-2)] rounded-[var(--r-md)] border border-subtle px-[var(--gap-2)] py-[var(--gap-2)]"
          >
            <span className="min-w-0 flex-1">
              <span className="block truncate text-sm-ui text-primary">{job.label}</span>
              <span className="block truncate text-xs-ui text-tertiary">
                {tr(job.kind)} · <span className={statusTone(job.status)}>{tr(job.status)}</span>
                {job.exit_code !== null && job.exit_code !== undefined
                  ? tr(" · exit {code}", { code: job.exit_code })
                  : ''}
                {job.progress ? ` · ${job.progress}` : ''}
              </span>
            </span>
            {job.status === 'running' || job.status === 'stopping' ? (
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  void backend.jobKill(sessionId, job.id).then(refresh)
                }}
              >
                {tr("Stop")}
              </Button>
            ) : null}
          </div>
        ))}
      </div>
    </div>
  )
}

function SchedulesTab({ sessionId }: { sessionId: string }) {
  const [schedules, setSchedules] = useState<ScheduleView[]>([])
  const [error, setError] = useState<string | null>(null)
  const [title, setTitle] = useState('')
  const [prompt, setPrompt] = useState('')
  const [after, setAfter] = useState('60')

  const refresh = async () => {
    setError(null)
    try {
      setSchedules(await backend.schedulesList(sessionId))
    } catch (cause) {
      setError(String(cause))
    }
  }

  useEffect(() => {
    void refresh()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessionId])

  const create = async () => {
    if (!title.trim() || !prompt.trim()) return
    const seconds = Math.max(1, Number(after) || 60)
    try {
      await backend.scheduleCreate(sessionId, title.trim(), prompt.trim(), seconds, null)
      setTitle('')
      setPrompt('')
      await refresh()
    } catch (cause) {
      setError(String(cause))
    }
  }

  return (
    <div>
      <div className="mb-[var(--gap-3)] rounded-[var(--r-md)] border border-subtle p-[var(--gap-2)]">
        <div className="mb-[var(--gap-1)] text-xs-ui font-medium uppercase tracking-[0.04em] text-tertiary">
          {tr("New schedule")}
        </div>
        <div className="flex flex-col gap-[var(--gap-1)]">
          <Input
            placeholder={tr("Title")}
            value={title}
            onChange={(event) => setTitle(event.target.value)}
          />
          <Input
            placeholder={tr("Prompt to deliver")}
            value={prompt}
            onChange={(event) => setPrompt(event.target.value)}
          />
          <div className="flex items-center gap-[var(--gap-2)]">
            <span className="text-xs-ui text-tertiary">{tr("After")}</span>
            <Input
              type="number"
              min={1}
              value={after}
              onChange={(event) => setAfter(event.target.value)}
              className="w-[calc(var(--space)*24)]"
            />
            <span className="text-xs-ui text-tertiary">{tr("seconds")}</span>
            <Button
              size="sm"
              variant="primary"
              disabled={!title.trim() || !prompt.trim()}
              onClick={() => void create()}
            >
              {tr("Create")}
            </Button>
          </div>
        </div>
      </div>
      {error ? <div className="mb-[var(--gap-2)] text-xs-ui text-[var(--diff-del)]">{error}</div> : null}
      {schedules.length === 0 ? (
        <div className="rounded-[var(--r-md)] border border-dashed border-subtle px-[var(--gap-3)] py-[var(--gap-3)] text-sm-ui text-tertiary">
          {tr("No schedules in this session.")}
        </div>
      ) : null}
      <div className="flex flex-col gap-[var(--gap-1)]">
        {schedules.map((schedule) => (
          <div
            key={schedule.id}
            className="flex items-center gap-[var(--gap-2)] rounded-[var(--r-md)] border border-subtle px-[var(--gap-2)] py-[var(--gap-2)]"
          >
            <span className="min-w-0 flex-1">
              <span className="block truncate text-sm-ui text-primary">{schedule.title}</span>
              <span className="block truncate text-xs-ui text-tertiary">
                {tr(schedule.timing.kind)} ·{' '}
                <span className={statusTone(schedule.status)}>{tr(schedule.status)}</span> ·{' '}
                {tr("next {time}", { time: schedule.scheduled_at })}
                {schedule.last_error ? ` · ${schedule.last_error}` : ''}
              </span>
            </span>
            <IconButton
              label={schedule.status === 'active' ? tr("Pause") : tr("Resume")}
              tooltip={schedule.status === 'active' ? tr("Pause") : tr("Resume")}
              onClick={() => {
                void backend
                  .scheduleSetActive(sessionId, schedule.id, schedule.status !== 'active')
                  .then(refresh)
              }}
            >
              {schedule.status === 'active' ? <Pause size={14} /> : <Play size={14} />}
            </IconButton>
            <IconButton
              label={tr("Run now")}
              tooltip={tr("Run now")}
              onClick={() => {
                void backend.scheduleRunNow(sessionId, schedule.id).then(refresh)
              }}
            >
              <Play size={14} />
            </IconButton>
            <IconButton
              label={tr("Delete")}
              tooltip={tr("Delete")}
              onClick={() => {
                void confirmDialog({
                  title: tr("Delete schedule"),
                  description: tr("Delete schedule \"{title}\"?", { title: schedule.title }),
                  confirmLabel: tr("Delete"),
                  danger: true,
                }).then((confirmed) => {
                  if (confirmed) void backend.scheduleDelete(sessionId, schedule.id).then(refresh)
                })
              }}
            >
              <Trash2 size={14} />
            </IconButton>
          </div>
        ))}
      </div>
    </div>
  )
}

function QueueTab() {
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const removeQueued = useSessionStore((state) => state.removeQueued)
  const queue = snapshot?.queue
  const entries = [...(queue?.next_turn ?? []), ...(queue?.next_step ?? [])]
  if (entries.length === 0) {
    return (
      <div className="rounded-[var(--r-md)] border border-dashed border-subtle px-[var(--gap-3)] py-[var(--gap-3)] text-sm-ui text-tertiary">
        {tr("No queued input.")}
      </div>
    )
  }
  return (
    <div className="flex flex-col gap-[var(--gap-1)]">
      {entries.map((entry) => (
        <div
          key={entry.id}
          className="flex items-center gap-[var(--gap-2)] rounded-[var(--r-md)] border border-subtle px-[var(--gap-2)] py-[var(--gap-2)]"
        >
          <span className="min-w-0 flex-1 truncate text-sm-ui text-secondary">{entry.text}</span>
          <IconButton
            label={tr("Remove")}
            tooltip={tr("Remove")}
            onClick={() => void removeQueued(entry.id)}
          >
            <X size={14} />
          </IconButton>
        </div>
      ))}
    </div>
  )
}

const TAB_LABELS: Record<'jobs' | 'schedules' | 'queue' | 'team', string> = {
  jobs: 'Jobs',
  schedules: 'Schedules',
  queue: 'Queue',
  team: 'Team',
}

export function RoutinesModal() {
  const open = useUiStore((state) => state.routinesOpen)
  const setOpen = useUiStore((state) => state.setRoutinesOpen)
  const sessionId = useSessionStore((state) => state.activeSessionId)
  const projectId = useSessionStore((state) => state.activeProject)
  const [tab, setTab] = useState<Tab>('jobs')

  return (
    <Modal
      open={open}
      onOpenChange={setOpen}
      labelledBy="routines-title"
      className="w-[min(760px,calc(100vw-64px))]"
    >
      <div className="flex items-center justify-between border-b border-subtle px-[var(--gap-4)] py-[var(--gap-3)]">
        <h2 id="routines-title" className="text-lg-ui font-semibold text-primary">
          {t.routines}
        </h2>
        <IconButton label={t.close} onClick={() => setOpen(false)}>
          <X size={16} />
        </IconButton>
      </div>
      <div className="flex gap-[var(--gap-1)] border-b border-subtle px-[var(--gap-4)] py-[var(--gap-2)]">
        {(['jobs', 'schedules', 'queue', 'team'] as const).map((entry) => (
          <button
            key={entry}
            type="button"
            onClick={() => setTab(entry)}
            className={`rounded-[var(--r-sm)] px-[var(--gap-2)] py-[calc(var(--space)*0.5)] text-sm-ui capitalize ${
              tab === entry
                ? 'bg-selected text-primary'
                : 'text-secondary hover:bg-hover hover:text-primary'
            }`}
          >
            {tr(TAB_LABELS[entry])}
          </button>
        ))}
      </div>
      <div className="max-h-[min(70vh,640px)] overflow-y-auto px-[var(--gap-4)] py-[var(--gap-4)]">
        {!sessionId ? (
          <div className="text-sm-ui text-tertiary">
            {tr("Open a session to manage background jobs and schedules.")}
          </div>
        ) : tab === 'jobs' ? (
          <JobsTab sessionId={sessionId} />
        ) : tab === 'schedules' ? (
          <SchedulesTab sessionId={sessionId} />
        ) : tab === 'team' ? (
          <TeamTab projectId={projectId} sessionId={sessionId} />
        ) : (
          <QueueTab />
        )}
      </div>
    </Modal>
  )
}
