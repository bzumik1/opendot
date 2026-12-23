import type { Source } from '../core/store'

export const fileSource = (file: File): Source => ({
  size: file.size,
  read: async (offset, length) => new Uint8Array(await file.slice(offset, offset + length).arrayBuffer()),
})

export const size = (bytes: number): string => {
  if (bytes >= 1073741824) return `${(bytes / 1073741824).toFixed(2)} GiB`
  if (bytes >= 1048576) return `${(bytes / 1048576).toFixed(1)} MiB`
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KiB`
  return `${bytes} bytes`
}

export const percent = (done: number, total: number): number => (total > 0 ? Math.min(100, Math.floor((done / total) * 100)) : 0)

export const relative = (file: File): string => {
  const path = (file as File & { webkitRelativePath?: string }).webkitRelativePath
  if (!path) return file.name
  const at = path.indexOf('/')
  return at < 0 ? path : path.slice(at + 1)
}

export const releaseRole = (path: string, allowed: readonly string[]): string | null => {
  const parts = path.split('/')
  if (parts.length === 1 && parts[0] === 'SHA256SUMS') return 'package/SHA256SUMS'
  if (parts.length === 2 && /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(parts[0] as string) && allowed.includes(parts[1] as string)) {
    return `package/${path}`
  }
  return null
}

export const errorOf = (error: unknown): { code: string; text: string } => {
  const found = error as { code?: unknown; message?: unknown; text?: unknown } | null
  const code = typeof found?.code === 'string' ? found.code : 'E_UNEXPECTED'
  const text = typeof found?.message === 'string' ? found.message : typeof found?.text === 'string' ? found.text : String(error)
  return { code, text: text.slice(0, 600) }
}

export const copyText = async (value: string): Promise<boolean> => {
  try {
    await navigator.clipboard.writeText(value)
    return true
  } catch {
    const area = document.createElement('textarea')
    area.value = value
    area.setAttribute('readonly', '')
    area.className = 'offscreen'
    document.body.append(area)
    area.select()
    const ok = document.execCommand('copy')
    area.remove()
    return ok
  }
}
