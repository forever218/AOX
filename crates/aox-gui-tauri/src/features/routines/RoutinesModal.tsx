import { X } from 'lucide-react'
import { Modal } from '../../components/ui/Overlay'
import { IconButton } from '../../components/ui/Button'
import { t } from '../../i18n/en'
import { useUiStore } from '../../stores/uiStore'

export function RoutinesModal() {
  const open = useUiStore((state) => state.routinesOpen)
  const setOpen = useUiStore((state) => state.setRoutinesOpen)
  return (
    <Modal
      open={open}
      onOpenChange={setOpen}
      labelledBy="routines-title"
      className="w-[min(520px,calc(100vw-64px))]"
    >
      <div className="flex items-center justify-between border-b border-subtle px-[var(--gap-4)] py-[var(--gap-3)]">
        <h2 id="routines-title" className="text-lg-ui font-semibold text-primary">
          {t.routines}
        </h2>
        <IconButton label={t.close} onClick={() => setOpen(false)}>
          <X size={16} />
        </IconButton>
      </div>
      <div className="px-[var(--gap-4)] py-[var(--gap-4)] text-sm-ui leading-[1.5] text-secondary">
        <p>
          Background jobs, schedules, and queued input are owned by the AOX core. The desktop
          shell does not expose them yet; the ratatui TUI's Activity surface remains the editor for
          routines in this build.
        </p>
        <p className="mt-[var(--gap-2)] text-xs-ui text-tertiary">
          The module registry and the core job/schedule services are ready for a Routines module.
        </p>
      </div>
    </Modal>
  )
}
