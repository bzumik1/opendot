import type { Download } from '../core/web/release'

export const pageFiles: Download = async (name) => {
  const answer = await fetch(`release/${name}`, { credentials: 'omit', redirect: 'error', referrerPolicy: 'no-referrer' })
  if (!answer.ok || !answer.body) throw new Error('no file')
  return answer.body
}
