import template from '../../shared/report.sh?raw'
import { sha, text, unhex, utf8 } from './bytes'
import type { Expect, Slot } from './plan'
import { Stop } from './stop'

export interface Report {
  slot: Slot
  reason: string
  trial: number
  seq: number
  fit: string | null
  uboot: string | null
  boot: string
  up: number
  mac: string
}

const refuse = (message: string): never => {
  throw new Stop('E_REPORT', message)
}

export const COPY_B = 'The Echo started copy B of the new U-Boot, not copy A. Either copy A does not start, or this Echo is set to begin with copy B. The installation cannot go on from here. Use the way back.'

export const reportCommand = (nonce: string): string => template.trim().replace('NONCE', nonce)

const word = (value: string, name: string): string => {
  if (value === 'none') refuse(`The Echo gave no ${name}. This report did not come from OpenDot started by its own U-Boot.`)
  return text(unhex(value.replace(/00$/, '')))
}

const number = (value: string, name: string): number => {
  if (!/^[0-9a-f]{8}$/.test(value)) refuse(`The Echo gave no usable ${name}.`)
  return parseInt(value, 16)
}

export const parseReport = (input: string, nonce: string): Report => {
  const joined = input.replace(/[\r\n]+/g, '')
  const match =
    /OPENDOT-REPORT 1 (([0-9a-f]{16}) slot=([0-9a-f]+|none) reason=([0-9a-f]+|none) trial=([0-9a-f]+|none) seq=([0-9a-f]+|none) fit=([0-9a-f]{64}|none) uboot=([0-9a-f]+|none) boot=([0-9a-f-]{36}) up=([0-9]{1,9}) mac=([0-9a-f]{64})) sum=([0-9a-f]{8})/.exec(
      joined,
    )
  if (!match) return refuse('This is not a complete report. Copy the whole line that starts with OPENDOT-REPORT.')
  const [, body, own, slot, reason, trial, seq, fit, uboot, boot, up, mac, sum] = match as unknown as string[]
  if (sha(utf8(body as string)).slice(0, 8) !== sum) refuse('The report was changed while it was copied. Copy it again.')
  if (own !== nonce) refuse('This report belongs to another session. Run the command shown here.')
  const name = word(slot as string, 'slot')
  if (name !== 'a' && name !== 'b') return refuse('The Echo named an unknown slot.')
  return {
    slot: name,
    reason: word(reason as string, 'start reason'),
    trial: number(trial as string, 'trial state'),
    seq: number(seq as string, 'record number'),
    fit: fit === 'none' ? null : (fit as string),
    uboot: uboot === 'none' ? null : word(uboot as string, 'U-Boot build'),
    boot: boot as string,
    up: Number(up),
    mac: mac as string,
  }
}

export const judgeReport = (
  report: Report,
  expect: Expect,
  known: { seq: number | null; fits: Record<Expect['fit'], string | null>; boots: string[]; mac: string | null; pair: { a: string; b: string } | null },
): void => {
  if (known.mac !== null && report.mac !== known.mac) refuse('This report came from another Echo.')
  if (known.boots.includes(report.boot)) refuse('This is a start that was already reported. Restart the Echo as described and run the command again.')
  if (expect.fitRequired && known.pair && report.uboot === known.pair.b) throw new Stop('E_COPY_B', COPY_B)
  if (report.slot !== expect.slot) refuse(`The Echo started slot ${report.slot.toUpperCase()}, expected was slot ${expect.slot.toUpperCase()}.`)
  if (report.trial !== expect.trial) refuse(expect.trial === 1 ? 'This was no trial start.' : 'The Echo is still in a trial start. Wait until it has restarted.')
  if (!expect.reasons.includes(report.reason)) refuse(`The start reason is "${report.reason}", expected was "${expect.reasons.join('" or "')}".`)
  if (known.seq !== null && report.seq !== known.seq + expect.seq) refuse(`The Echo used start record ${report.seq}, expected was ${known.seq + expect.seq}.`)
  const fit = known.fits[expect.fit]
  if (report.fit === null) {
    if (expect.fitRequired) refuse('The report has no fit-sha256, so the new U-Boot did not start the Echo. Do not write the second copy.')
  } else if (fit === null) {
    if (expect.fitRequired) refuse('This session does not know which boot image was written, so the report proves nothing. Use the way back.')
  } else if (report.fit !== fit) {
    refuse('The Echo started another boot image than the one that was written.')
  }
  if (!expect.fitRequired || report.uboot === (known.pair?.a ?? null)) return
  refuse(known.pair
    ? 'The report does not name the new U-Boot of copy A, so another U-Boot started the Echo. Use the way back.'
    : 'The report names a stamped U-Boot, but this session wrote one without a stamp. Use the way back.')
}
