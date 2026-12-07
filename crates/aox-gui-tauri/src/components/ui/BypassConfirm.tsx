import { Button } from './Button'
import { Modal } from './Overlay'
import { t } from '../../i18n'

export function BypassConfirm({
  open,
  onOpenChange,
  onConfirm,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  onConfirm: () => void
}) {
  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      labelledBy="bypass-confirm-title"
      className="w-[min(calc(var(--space)*120),calc(100vw-48px))] p-[var(--gap-5)]"
    >
      <h2 id="bypass-confirm-title" className="text-lg-ui font-semibold text-primary">
        {t.bypassTitle}
      </h2>
      <p className="mt-[var(--gap-2)] text-sm-ui leading-[1.5] text-secondary">
        {t.bypassWarning}
      </p>
      <div className="mt-[var(--gap-4)] flex justify-end gap-[var(--gap-2)]">
        <Button variant="ghost" onClick={() => onOpenChange(false)}>
          {t.cancel}
        </Button>
        <Button
          variant="danger"
          onClick={() => {
            onOpenChange(false)
            onConfirm()
          }}
        >
          {t.enableBypass}
        </Button>
      </div>
    </Modal>
  )
}
