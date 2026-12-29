import { createHash, type Hash } from 'node:crypto'

const wrap = (hash: Hash) => {
  const made = {
    update: (data: Uint8Array) => {
      hash.update(data)
      return made
    },
    digest: () => new Uint8Array(hash.digest()),
    clone: () => wrap(hash.copy()),
  }
  return made
}

const create = () => wrap(createHash('sha256'))

export const sha256 = Object.assign((data: Uint8Array) => create().update(data).digest(), { create })
