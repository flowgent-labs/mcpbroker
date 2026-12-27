import { CircleAlert, Inbox, LoaderCircle } from 'lucide-react'

export default function DataState({ state, children }: {
  state: 'loading' | 'empty' | 'error'; children: string
}) {
  const Icon = state === 'loading' ? LoaderCircle : state === 'error' ? CircleAlert : Inbox
  return <div className="data-state" data-state={state} role={state === 'error' ? 'alert' : 'status'}>
    <Icon size={19} aria-hidden="true" /><span>{children}</span>
  </div>
}
