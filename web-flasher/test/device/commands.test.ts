import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { expect, test } from 'vitest'
import { Device } from '../../testkit/device'

const program = fileURLToPath(new URL('../../testkit/device.py', import.meta.url))

const typed = (device: Device, line: string): Promise<string> =>
  new Promise((resolve, reject) => {
    const shell = spawn('python3', [program, 'serial', device.base], { stdio: ['pipe', 'pipe', 'inherit'] })
    let said = ''
    const late = setTimeout(() => {
      shell.kill()
      reject(new Error(`no answer: ${said}`))
    }, 30000)
    shell.stdout.on('data', (data: Buffer) => {
      said += data.toString('latin1')
      const answer = /=begin=([^]*?)=end=/.exec(said)?.[1]
      if (answer === undefined) return
      clearTimeout(late)
      shell.kill()
      resolve(answer.replaceAll('\r', '').trim())
    })
    shell.stdin.write(`echo =begin''=; ${line}; echo =end''=\n`)
  })

test('the simulated Echo offers only the commands of the installer system', async () => {
  const device = new Device()
  try {
    expect(await typed(device, 'for name in dmesg python3 timeout tar cut; do command -v $name || echo no; done')).toBe('no\nno\nno\nno\nno')
    expect(await typed(device, 'for name in sh mkdir rm nanddump opendot-flash; do command -v $name > /dev/null && echo yes; done')).toBe('yes\nyes\nyes\nyes\nyes')
    expect(await typed(device, 'busybox timeout 1 busybox sleep 0; echo $?')).toBe('timeout: applet not found\n127')
    expect(await typed(device, "busybox setsid busybox sh -c 'command -v dmesg || echo no' | busybox cat")).toBe('no')
    expect(await typed(device, 'echo abc | busybox cut -c1-2')).toBe('ab')
  } finally {
    device.dispose()
  }
})
