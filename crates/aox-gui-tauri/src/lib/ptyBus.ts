type DataListener = (data: string) => void
type ExitListener = (code: number | null) => void

const dataListeners = new Map<number, Set<DataListener>>()
const exitListeners = new Map<number, Set<ExitListener>>()

export const ptyBus = {
  onData(id: number, listener: DataListener) {
    const set = dataListeners.get(id) ?? new Set<DataListener>()
    set.add(listener)
    dataListeners.set(id, set)
    return () => set.delete(listener)
  },
  onExit(id: number, listener: ExitListener) {
    const set = exitListeners.get(id) ?? new Set<ExitListener>()
    set.add(listener)
    exitListeners.set(id, set)
    return () => set.delete(listener)
  },
  emitData(id: number, data: string) {
    dataListeners.get(id)?.forEach((listener) => listener(data))
  },
  emitExit(id: number, code: number | null) {
    exitListeners.get(id)?.forEach((listener) => listener(code))
    dataListeners.delete(id)
    exitListeners.delete(id)
  },
}
