export interface Arrival {
  id: number
  vendorId: number
  productId: number
  serialNumber: string | null
}

export interface BusListener {
  arrive(device: Arrival): void
  leave(id: number): void
  data(id: number, bytes: Uint8Array): void
}

export interface Bus {
  listen(listener: BusListener): void | Promise<void>
  open(id: number): Promise<void>
  write(id: number, bytes: Uint8Array): Promise<void>
  close(id: number): Promise<void>
}

export interface UsbEcho extends Bus {
  plug(): void
  unplug(): void
  volume(name: string): Uint8Array
  seen(): string[]
  dispose(): Promise<void>
}
