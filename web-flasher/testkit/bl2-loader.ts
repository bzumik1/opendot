export interface Bl2Events {
  greeted(): void
  image(bytes: number[]): void
  started(): void
}

export const bl2Loader = (reply: (bytes: number[]) => void, on: Bl2Events) => {
  let got: number[] = []
  let stage = 0
  let size = 0
  const take = (count: number): number[] | null => {
    if (got.length < count) return null
    const out = got.slice(0, count)
    got = got.slice(count)
    return out
  }
  const word = (bytes: number[]): number => bytes.reduce((sum, byte) => sum * 256 + byte, 0)
  return (bytes: Uint8Array): void => {
    for (const byte of bytes) got.push(byte)
    for (;;) {
      if (stage === 0) {
        const next = take(1)
        if (!next) return
        if (next[0] !== 0xa0) continue
        on.greeted()
        reply([0x5f])
        stage = 1
      } else if (stage <= 4) {
        const next = take(1)
        if (!next) return
        if (next[0] === 0xa0 && stage === 1) continue
        reply([stage === 4 ? 0xd7 : ~(next[0] as number) & 0xff])
        stage += 1
      } else if (stage <= 7) {
        const next = take(4)
        if (!next) return
        if (stage === 6) size = word(next)
        reply(stage === 7 ? [...next, 0, 0] : next)
        stage += 1
      } else if (stage === 8) {
        const next = take(size)
        if (!next) return
        on.image(next)
        let sum = 0
        for (let at = 0; at < next.length; at += 2) sum ^= (next[at] as number) | ((next[at + 1] ?? 0) << 8)
        reply([sum >> 8, sum & 0xff, 0, 0])
        stage = 9
      } else if (stage === 9) {
        if (!take(1)) return
        reply([0xd5])
        stage = 10
      } else {
        const next = take(4)
        if (!next) return
        reply([0xff, 0xff, 0xff, 0xff, 0, 0])
        on.started()
      }
    }
  }
}
