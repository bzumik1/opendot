export interface Console {
  say(text: string): void
  run(line: string): string | null
}

const PROMPT = '# '

export const getty = ({ say, run }: Console, lineLimit: number): ((bytes: Uint8Array) => void) => {
  let line = ''
  let state: 'login' | 'password' | 'shell' = 'login'
  let ended = false
  const prompt = { login: '\r\nopendot login: ', password: 'Password: ', shell: PROMPT }

  const enter = (): void => {
    const text = line
    line = ''
    say('\r\n')
    if (state === 'shell') {
      const answer = run(text.trim())
      if (answer === null) return
      say(answer.replaceAll('\n', '\r\n'))
    } else if (state === 'password') {
      say('Login incorrect\r\n')
      state = 'login'
    } else if (text !== '') {
      state = text === 'root' ? 'shell' : 'password'
    }
    say(prompt[state])
  }

  const type = (byte: number): void => {
    const after = ended
    ended = byte === 13
    if (byte === 13 || (byte === 10 && !after)) return enter()
    if (byte === 3) {
      line = ''
      say(`^C\r\n${prompt[state]}`)
    }
    if ((byte === 8 || byte === 127) && line !== '') {
      line = line.slice(0, -1)
      if (state !== 'password') say('\b \b')
    }
    if (byte < 32 || byte > 126 || line.length >= lineLimit - 1) return
    line += String.fromCharCode(byte)
    if (state !== 'password') say(String.fromCharCode(byte))
  }

  say(prompt.login)
  return (bytes) => {
    for (const byte of bytes) type(byte)
  }
}
