import { useEffect, useRef, useState } from 'react'
import { useDialogStore } from '../../stores/dialogStore'
import { Button } from './Button'
import { Input } from './Controls'
import { Modal } from './Overlay'
import { tr } from '../../i18n'

export function GlobalDialogs() {
  const confirmRequest = useDialogStore((state) => state.confirmRequest)
  const promptRequest = useDialogStore((state) => state.promptRequest)
  const resolveConfirm = useDialogStore((state) => state.resolveConfirm)
  const resolvePrompt = useDialogStore((state) => state.resolvePrompt)
  const [value, setValue] = useState('')
  const input = useRef<HTMLInputElement>(null)

  useEffect(() => {
    setValue(promptRequest?.options.initialValue ?? '')
    if (promptRequest) {
      window.setTimeout(() => input.current?.focus(), 0)
    }
  }, [promptRequest])

  const submitPrompt = () => {
    resolvePrompt(value)
  }

  return (
    <>
      <Modal
        open={Boolean(confirmRequest)}
        onOpenChange={(open) => {
          if (!open) resolveConfirm(false)
        }}
        labelledBy="aox-confirm-title"
        className="w-[min(440px,calc(100vw-48px))]"
      >
        {confirmRequest ? (
          <div className="p-[var(--gap-5)]">
            <h2 id="aox-confirm-title" className="text-lg-ui font-semibold text-primary">
              {confirmRequest.options.title}
            </h2>
            {confirmRequest.options.description ? (
              <p className="mt-[var(--gap-2)] whitespace-pre-wrap text-sm-ui leading-[1.5] text-secondary">
                {confirmRequest.options.description}
              </p>
            ) : null}
            <div className="mt-[var(--gap-4)] flex justify-end gap-[var(--gap-2)]">
              <Button
                size="sm"
                variant="ghost"
                onClick={() => resolveConfirm(false)}
              >
                {confirmRequest.options.cancelLabel ?? tr("Cancel")}
              </Button>
              <Button
                size="sm"
                variant={confirmRequest.options.danger ? 'danger' : 'primary'}
                onClick={() => resolveConfirm(true)}
              >
                {confirmRequest.options.confirmLabel ?? tr("Confirm")}
              </Button>
            </div>
          </div>
        ) : null}
      </Modal>

      <Modal
        open={Boolean(promptRequest)}
        onOpenChange={(open) => {
          if (!open) resolvePrompt(null)
        }}
        labelledBy="aox-prompt-title"
        className="w-[min(480px,calc(100vw-48px))]"
      >
        {promptRequest ? (
          <form
            className="p-[var(--gap-5)]"
            onSubmit={(event) => {
              event.preventDefault()
              submitPrompt()
            }}
          >
            <h2 id="aox-prompt-title" className="text-lg-ui font-semibold text-primary">
              {promptRequest.options.title}
            </h2>
            {promptRequest.options.description ? (
              <p className="mt-[var(--gap-1)] text-sm-ui text-secondary">
                {promptRequest.options.description}
              </p>
            ) : null}
            <Input
              ref={input}
              value={value}
              onChange={(event) => setValue(event.target.value)}
              placeholder={promptRequest.options.placeholder}
              className="mt-[var(--gap-3)]"
              aria-label={promptRequest.options.title}
            />
            <div className="mt-[var(--gap-4)] flex justify-end gap-[var(--gap-2)]">
              <Button size="sm" variant="ghost" type="button" onClick={() => resolvePrompt(null)}>
                {promptRequest.options.cancelLabel ?? tr("Cancel")}
              </Button>
              <Button size="sm" variant="primary" type="submit">
                {promptRequest.options.confirmLabel ?? tr("Save")}
              </Button>
            </div>
          </form>
        ) : null}
      </Modal>
    </>
  )
}
