import type { Port } from '../od1'

export class Wire implements Port {
  gone = false
  private readonly port: Port
  private readonly listeners: (() => void)[] = []

  constructor(port: Port) {
    this.port = port
    port.onLost(() => {
      if (this.gone) return
      this.gone = true
      for (const listener of this.listeners) listener()
    })
  }

  send(data: Uint8Array, ready?: () => void): Promise<void> {
    return this.port.send(data, ready)
  }

  onData(listener: (data: Uint8Array) => void): void {
    this.port.onData(listener)
  }

  onLost(listener: () => void): void {
    this.listeners.push(listener)
    if (this.gone) listener()
  }

  close(): Promise<void> {
    return this.port.close()
  }
}
