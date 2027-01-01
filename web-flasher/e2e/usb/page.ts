import { send } from '../../src/core/bl2usb'
import { Od1, type Port } from '../../src/core/od1'
import { Ol1 } from '../../src/core/ol1'
import { plan } from '../../src/core/plan'
import { offer } from '../../src/core/release'
import { bytesSource } from '../../src/core/store'
import { bundledRelease } from '../../src/host/release'
import { openPort } from '../../src/host/serial'
import { LOADER } from '../../src/host/web-serial'

const asFilter = ({ vendorId, productId }: { vendorId: number; productId: number }) => ({ usbVendorId: vendorId, usbProductId: productId })
const stages = { bl2: LOADER, loader: asFilter(plan.usb.loader), installer: asFilter(plan.usb.installer) }
const button = document.querySelector('#allow') as HTMLButtonElement

const say = (line: string): void => {
  document.querySelector('#log')!.textContent += `${line}\n`
}

const allowed = (stage: keyof typeof stages): Promise<SerialPort> =>
  new Promise((resolve, reject) => {
    const wanted = stages[stage]
    const connected = (event: Event): void => {
      const port = event.target as SerialPort
      if (port.getInfo().usbProductId !== wanted.usbProductId) return
      navigator.serial.removeEventListener('connect', connected)
      resolve(port)
    }
    navigator.serial.addEventListener('connect', connected)
    button.onclick = () => void navigator.serial.requestPort({ filters: [wanted] }).then(resolve, reject)
    say(`waiting for ${stage}`)
  })

const open = async (stage: keyof typeof stages): Promise<Port> => openPort(navigator.serial, await allowed(stage))

const work = async (): Promise<void> => {
  const found = offer(plan, bundledRelease())
  if (found.kind !== 'ready') throw new Error('no release')
  const flasher = new Uint8Array(await (await fetch('../echo/release/file-flasher')).arrayBuffer())
  const first = await open('bl2')
  say(`bl2 ${await send(first, found.image, () => {})}`)
  await first.close()
  const ol = new Ol1(await open('loader'))
  say(`loader ${(await ol.hello()).state}`)
  say(`boot ${await ol.boot(await ol.load(bytesSource(flasher), plan.flasherFits))}`)
  await ol.close()
  const od = new Od1(await open('installer'))
  const { job, attached } = await od.start()
  say(`installer ${job} ${attached}`)
}

work().catch((error: Error) => say(`failed ${error.message}`))
