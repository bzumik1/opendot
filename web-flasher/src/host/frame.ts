export interface FrameEnvironment {
  self: unknown
  top: unknown
  document: { body: { replaceChildren(...nodes: (Node | string)[]): void } }
}

export const framed = (env: Pick<FrameEnvironment, 'self' | 'top'>): boolean => {
  try {
    return env.top !== env.self
  } catch {
    return true
  }
}

export const refuseFrame = (env: FrameEnvironment): void => {
  if (!framed(env)) return
  env.document.body.replaceChildren('The OpenDot flasher does not run inside another page. Open it in its own browser tab.')
  throw new Error('The flasher refuses to run inside a frame.')
}
