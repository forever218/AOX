import { create } from 'zustand'

export interface ConfirmOptions {
  title: string
  description?: string
  confirmLabel?: string
  cancelLabel?: string
  danger?: boolean
}

export interface PromptOptions {
  title: string
  description?: string
  initialValue?: string
  placeholder?: string
  confirmLabel?: string
  cancelLabel?: string
}

interface PendingConfirm {
  options: ConfirmOptions
  resolve: (value: boolean) => void
}

interface PendingPrompt {
  options: PromptOptions
  resolve: (value: string | null) => void
}

interface DialogState {
  confirmRequest: PendingConfirm | null
  promptRequest: PendingPrompt | null
  confirmDialog: (options: ConfirmOptions) => Promise<boolean>
  promptDialog: (options: PromptOptions) => Promise<string | null>
  resolveConfirm: (value: boolean) => void
  resolvePrompt: (value: string | null) => void
}

export const useDialogStore = create<DialogState>((set, get) => ({
  confirmRequest: null,
  promptRequest: null,
  confirmDialog: (options) =>
    new Promise<boolean>((resolve) => {
      get().confirmRequest?.resolve(false)
      set({ confirmRequest: { options, resolve } })
    }),
  promptDialog: (options) =>
    new Promise<string | null>((resolve) => {
      get().promptRequest?.resolve(null)
      set({ promptRequest: { options, resolve } })
    }),
  resolveConfirm: (value) => {
    const request = get().confirmRequest
    if (!request) return
    set({ confirmRequest: null })
    request.resolve(value)
  },
  resolvePrompt: (value) => {
    const request = get().promptRequest
    if (!request) return
    set({ promptRequest: null })
    request.resolve(value)
  },
}))

export function confirmDialog(options: ConfirmOptions): Promise<boolean> {
  return useDialogStore.getState().confirmDialog(options)
}

export function promptDialog(options: PromptOptions): Promise<string | null> {
  return useDialogStore.getState().promptDialog(options)
}
