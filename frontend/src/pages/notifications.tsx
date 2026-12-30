import { BellRing, Plus, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { toast } from 'sonner'
import { useAct, useGet, type Channel } from '../api'
import { Ago, Button, Chip, Confirm, CopyButton, Empty, Form, Loaded, Panel, Problem, Row, Rows, Segments, Sheet, Text, useFields, useShell } from '../ui'

const events: [string, string, string][] = [
  ['ready', 'Ready', 'An environment can be opened.'],
  ['failed', 'Failed', 'An environment did not deploy, or stopped working.'],
  ['expiring', 'Ending', 'An environment has less than an hour left.'],
  ['cluster', 'Cluster', 'A cluster stopped answering, or is back.'],
]

function Listen({ value, onChange }: { value: string[]; onChange: (v: string[]) => void }) {
  return (
    <fieldset><legend className="mb-2 font-medium">Tell us when</legend><div className="space-y-3">{events.map(([key, label, text]) => (
      <label key={key} className="flex cursor-pointer items-start gap-2.5"><input type="checkbox" className="mt-0.5 size-4 accent-accent" checked={value.includes(key)} onChange={(e) => onChange(e.target.checked ? [...value, key] : value.filter((x) => x !== key))} />
        <span><span className="font-medium">{label}</span><span className="block text-[13px] text-quiet">{text}</span></span></label>))}</div></fieldset>
  )
}

function Add() {
  const { org } = useShell()
  const [kind, setKind] = useState<'slack' | 'webhook'>('slack')
  const [v, bind] = useFields({ name: '', url: '', events: ['failed', 'expiring', 'cluster'] })
  return (
    <Form<{ signing_secret: string | null }> request={['POST', `/organizations/${org.id}/notifications`, { ...v, kind }]} submit="Add" success={`${v.name} added`}
      result={(r) => <><p><span className="font-medium">{v.name}</span> is set up. Send it a test to see that it arrives.</p>{r.signing_secret && <div className="space-y-2"><p>Each message is signed with this secret, in the header <code className="font-mono text-xs">X-Veyra-Signature-256</code>, the way GitHub signs its webhooks.</p><div className="flex items-center gap-2 rounded-lg bg-raise p-3"><code className="min-w-0 flex-1 text-xs break-all">{r.signing_secret}</code><CopyButton text={r.signing_secret} label="Copy secret" /></div><p className="text-[13px] text-quiet">It is not shown again.</p></div>}</>}>
      <Segments label="Where to" value={kind} onChange={setKind} options={[['slack', 'Slack'], ['webhook', 'Webhook']]} />
      <Text label="Name" autoFocus placeholder={kind === 'slack' ? '#previews' : 'Our bot'} {...bind('name')} />
      <Text label="Webhook address" type="url" placeholder={kind === 'slack' ? 'https://hooks.slack.com/services/…' : 'https://example.com/veyra'} hint={kind === 'slack' ? 'In Slack: create an app, turn on Incoming Webhooks and add one to the channel.' : 'It receives JSON in a POST request.'} {...bind('url')} />
      <Listen {...bind('events')} />
    </Form>
  )
}

function Change({ channel }: { channel: Channel }) {
  const [v, bind] = useFields({ name: channel.name, events: channel.events })
  return <Form request={['PUT', `/notifications/${channel.id}`, v]} submit="Save changes" success={`${v.name} saved`}><Text label="Name" {...bind('name')} /><Listen {...bind('events')} /><p className="text-[13px] text-quiet">For another address, add a new one and remove this.</p></Form>
}

function Channels({ channel: c }: { channel: Channel }) {
  const test = useAct()
  return (
    <Row end={<><Button small busy={test.isPending} onClick={() => test.mutate(['POST', `/notifications/${c.id}/test`], { onSuccess: () => toast.success(`${c.name} got the test`) })}>Send test</Button>
      <Sheet title={`Change ${c.name}`} trigger={<Button small>Change</Button>}><Change channel={c} /></Sheet>
      <Confirm small look="ghost" icon={Trash2} aria-label={`Remove ${c.name}`} request={['DELETE', `/notifications/${c.id}`]} success={`${c.name} removed`} title={`Remove ${c.name}?`} text="It gets no more messages." action="Remove" /></>}>
      <p className="font-medium">{c.name}</p>
      <p className="text-quiet">{c.kind === 'slack' ? 'Slack' : 'Webhook'} at {c.host}{c.delivered_at && <>, last message <Ago t={c.delivered_at} /></>}</p>
      <div className="mt-1.5 flex flex-wrap gap-1.5">{events.filter(([k]) => c.events.includes(k)).map(([k, l]) => <Chip key={k}>{l}</Chip>)}</div>
      {test.error ? <div className="mt-2"><Problem error={test.error} /></div> : c.problem && <p className="mt-1.5 text-bad">The last message did not arrive: {c.problem}.</p>}
    </Row>
  )
}

export function Notifications() {
  const { org } = useShell()
  const list = useGet<Channel[]>(`/organizations/${org.id}/notifications`, 15)
  const [adding, setAdding] = useState(false)
  const add = <Button small icon={Plus} onClick={() => setAdding(true)}>Add</Button>
  return (<>
    {/* Outside the list, whose first entry would otherwise close it over a secret that is shown once. */}
    <Sheet keep open={adding} onOpen={setAdding} title="Add notifications"><Add /></Sheet>
    <Panel flush title="Notifications" action={!!list.data?.length && add}>
      <Loaded query={list} empty={<Empty icon={BellRing} title="Nobody is told yet" action={add}>Send a message to Slack, or to a program of yours, when an environment is ready, fails or is about to end.</Empty>}>{(rows) => <Rows>{rows.map((c) => <Channels key={c.id} channel={c} />)}</Rows>}</Loaded>
    </Panel>
  </>)
}
