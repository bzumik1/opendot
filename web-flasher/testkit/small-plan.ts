import type shared from '../shared/plan.json'

export const small = ({ default: plan }: { default: typeof shared }) => ({
  default: {
    ...plan,
    limits: { ...plan.limits, nandChunk: 2 * plan.limits.peb },
    volumes: plan.volumes.map((volume) => ({ ...volume, lebs: 1 })),
  },
})
