import type { ComponentChildren, JSX } from 'preact'
import { useEffect, useId, useRef } from 'preact/hooks'
import { useLang } from '../lang'

export const Dialog = (props: { title: string; onClose: () => void; describedBy?: string; class?: string; children: ComponentChildren }): JSX.Element => {
  const id = useId()
  const node = useRef<HTMLDialogElement | null>(null)
  useEffect(() => {
    const before = document.activeElement as HTMLElement | null
    const dialog = node.current
    if (dialog && !dialog.open) dialog.showModal()
    return () => {
      dialog?.close()
      before?.focus()
    }
  }, [])
  return (
    <dialog
      ref={node}
      class={props.class ?? 'sheet'}
      aria-labelledby={id}
      aria-describedby={props.describedBy}
      onCancel={(event) => {
        event.preventDefault()
        props.onClose()
      }}
    >
      <h2 id={id}>{props.title}</h2>
      {props.children}
    </dialog>
  )
}

export const Confirm = (props: {
  title: string
  text: string
  confirm: string
  cancel: string
  disabled?: boolean
  onConfirm: () => void
  onCancel: () => void
}): JSX.Element => {
  const id = useId()
  return (
    <Dialog title={props.title} describedBy={id} onClose={props.onCancel}>
      <p id={id}>{props.text}</p>
      <div class="row end">
        <button type="button" class="button" onClick={props.onCancel}>
          {props.cancel}
        </button>
        <button type="button" class="button primary" disabled={props.disabled} onClick={props.onConfirm}>
          {props.confirm}
        </button>
      </div>
    </Dialog>
  )
}

export const ExpertConfirm = (props: { demo?: boolean; disabled?: boolean; onConfirm: () => void; onCancel: () => void }): JSX.Element => {
  const { t } = useLang()
  return (
    <Confirm
      title={t('expert.title')}
      text={t(props.demo ? 'expert.demo' : 'expert.text')}
      confirm={t('expert.confirm')}
      cancel={t('expert.cancel')}
      disabled={props.disabled}
      onConfirm={props.onConfirm}
      onCancel={props.onCancel}
    />
  )
}
