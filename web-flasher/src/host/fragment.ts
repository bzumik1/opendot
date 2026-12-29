const CODE = /^[A-Za-z0-9_-]{43}$/

export const givenLanguage = (location: { hash: string; search: string }): string | null => {
  const found = /[?#&]lang=([A-Za-z-]{2,12})(?=$|[&#])/.exec(`${location.search}${location.hash}`)
  return found?.[1] ?? null
}

export const takeCode = (win: {
  location: { hash: string; pathname: string; search: string }
  history: { replaceState(state: unknown, title: string, url: string): void }
}): string | null => {
  const hash = win.location.hash
  if (hash === '') return null
  win.history.replaceState(null, '', win.location.pathname + win.location.search)
  const found = /(?:^#|&)code=([^&]*)/.exec(hash)
  const code = found?.[1] ?? ''
  return CODE.test(code) ? code : null
}
