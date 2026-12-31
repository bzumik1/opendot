import { execFileSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'

export const device = fileURLToPath(new URL('device.py', import.meta.url))
export const template = fileURLToPath(new URL('../node_modules/.testkit/template', import.meta.url))
export const factory = fileURLToPath(new URL('../node_modules/.testkit/factory', import.meta.url))

export default (): void => {
  const kit = process.env.OPENDOT_KIT_DIR
  execFileSync('python3', [device, 'init', template, ...(kit ? [`${kit}/opendot-flash.sh`] : [])], { stdio: 'inherit' })
  execFileSync('python3', [device, 'factory', factory, ...(kit ? ['-', `${kit}/opendot-flash.sh`] : [])], { stdio: 'inherit' })
}
