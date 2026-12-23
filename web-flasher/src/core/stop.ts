export class Stop extends Error {
  readonly code: string
  constructor(code: string, message: string) {
    super(message)
    this.name = 'Stop'
    this.code = code
  }
}

export class LinkLost extends Stop {
  constructor(message = 'The connection to the Echo was lost.') {
    super('E_LINK', message)
    this.name = 'LinkLost'
  }
}
