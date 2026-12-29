import type { Chosen } from '../core/gate'
import { Stop } from '../core/stop'

const files = new WeakMap<object, Blob>()

const made = (list: FileList | null | undefined): Chosen => {
  const file = list?.length === 1 ? list[0] : undefined
  if (!file) throw new Stop('E_FILE', 'Choose one file: the saved backup.')
  const chosen = Object.freeze({}) as Chosen
  files.set(chosen, file)
  return chosen
}

export const chosenFile = (event: Event): Chosen => {
  const input = event instanceof Event && event.type === 'change' ? (event.target as HTMLInputElement | null) : null
  return made(input?.type === 'file' ? input.files : null)
}

export const droppedFile = (event: Event): Chosen =>
  made(event instanceof Event && event.type === 'drop' ? (event as DragEvent).dataTransfer?.files : null)

export const fileOf = (chosen: Chosen): Blob | null => files.get(chosen) ?? null
