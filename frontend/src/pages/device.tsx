import { Terminal } from 'lucide-react'
import { useState, type ReactNode } from 'react'
import { useSearchParams } from 'react-router'
import { useAct, useGet, type Device } from '../api'
import { Ago, Button, Confirm, Empty, Loaded, Page, Panel, Problem, Row, Rows, Text, useFields, when } from '../ui'

/** The code a terminal shows, typed or from its link. Nothing happens until it is approved here. */
function Approve({ given }: { given: string }) {
  const [v, bind] = useFields({ code: given })
  const [asked, ask] = useState(given)
  const waiting = useGet<{ name: string }>(asked ? `/auth/device/${encodeURIComponent(asked)}` : null)
  const approve = useAct()
  if (approve.isSuccess) return <p role="status" className="rounded-lg bg-ok-soft px-3.5 py-2.5 text-ok">Signed in. You can go back to the terminal.</p>
  if (!waiting.data) return (
    <form className="max-w-sm space-y-4" onSubmit={(e) => { e.preventDefault(); ask(v.code.trim().toUpperCase()) }}>
      <Text label="Code" autoFocus placeholder="BCDF-GHJK" hint="As shown by: veyra auth login" {...bind('code')} />
      {asked && waiting.error && <p role="alert" className="rounded-lg bg-bad-soft px-3.5 py-2.5 text-bad">{waiting.error.status === 404 ? 'That code is wrong, used or older than 10 minutes.' : waiting.error.message}</p>}
      <Button type="submit" look="main" busy={!!asked && waiting.isFetching}>Continue</Button>
    </form>)
  return (
    <div className="max-w-lg space-y-4">
      <p><span className="font-medium">{waiting.data.name}</span> wants to act as you for 30 days. It could do whatever you can.</p>
      <p className="font-mono text-2xl tracking-widest">{asked}</p>
      <p className="text-quiet">Approve only if you just ran this command yourself and the terminal shows the same code.</p>
      <Problem error={approve.error} />
      <Button look="main" busy={approve.isPending} onClick={() => approve.mutate(['POST', `/auth/device/${encodeURIComponent(asked)}`])}>Approve</Button>
    </div>
  )
}

/** Where the veyra command is signed in. */
export function Terminals({ action }: { action?: ReactNode }) {
  const list = useGet<Device[]>('/me/devices', 5)
  return (
    <Panel flush title="Terminals" action={action}>
      <Loaded query={list} empty={<Empty icon={Terminal} title="None">Run <code>veyra auth login</code> in a terminal to add one.</Empty>}>{(rows) => <Rows>{rows.map((d) => (
        <Row key={d.id} end={<Confirm small request={['DELETE', `/me/devices/${d.id}`]} success={`${d.name} signed out`} title={`Sign out ${d.name}?`} text="Its next command will be refused." action="Sign out">Sign out</Confirm>}>
          <p className="font-medium">{d.name}</p><p className="text-quiet">{d.last_used_at ? <>Used <Ago t={d.last_used_at} /></> : 'Not used yet'}. Ends {when(d.expires_at)}.</p>
        </Row>))}</Rows>}</Loaded>
    </Panel>
  )
}

export function Devices() {
  const [params] = useSearchParams()
  return (
    <Page title="Sign in a terminal" back={['/security', 'Security']} text="For the veyra command.">
      <div className="space-y-6"><Panel><Approve given={params.get('code') ?? ''} /></Panel><Terminals /></div>
    </Page>
  )
}
