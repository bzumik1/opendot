import type shared from '../shared/plan.json'

export const small = ({ default: plan }: { default: typeof shared }, lebs: Record<string, number> = {}) => ({
  default: {
    ...plan,
    limits: { ...plan.limits, nandChunk: 2 * plan.limits.peb },
    volumes: plan.volumes.map((volume) => ({ ...volume, lebs: lebs[volume.name] ?? 1 })),
  },
})
