import { Bot } from 'lucide-react'
import { useState } from 'react'
import { Link, useSearchParams } from 'react-router'
import { useAct, useGet, type Connection } from '../api'
import { Ago, Button, Confirm, Empty, Loaded, Page, Panel, Problem, Row, Rows, cx, when } from '../ui'

const levels: [boolean, string, string][] = [
  [false, 'Only look', 'Environments, blueprints, logs and what happened.'],
  [true, 'Also make changes', 'Deploy, restart, stop and delete environments, where your role and your organization let agents do so.'],
]

/** An agent asks to be let in, as OAuth prescribes. Nothing happens until its person answers. */
export function LetAgentIn() {
  const [params] = useSearchParams()
  const q = (k: string) => params.get(k) ?? ''
  const [write, setWrite] = useState(q('scope').split(' ').includes('write'))
  const broken = q('response_type') !== 'code' || !q('client_id') || !q('redirect_uri')
  const asking = useGet<{ name: string; returns_to: string }>(broken ? null : `/oauth-requests?client_id=${encodeURIComponent(q('client_id'))}&redirect_uri=${encodeURIComponent(q('redirect_uri'))}`)
  const answer = useAct<{ redirect_to: string }>()
  const say = (allow: boolean) => answer.mutate(['POST', '/oauth-requests', {
    client_id: q('client_id'), redirect_uri: q('redirect_uri'), code_challenge: q('code_challenge'), code_challenge_method: q('code_challenge_method'),
    state: params.get('state'), resource: params.get('resource'), allow, write,
  }], { onSuccess: (r) => location.assign(r.redirect_to) })

  return (
    <Page title="Connect an agent" back={['/agents', 'Agents']}>
      <Panel>{broken || asking.error
        ? <p role="alert" className="rounded-lg bg-bad-soft px-3.5 py-2.5 text-bad">{asking.error && asking.error.status !== 404 ? asking.error.message : 'This link is broken or too old. Start again from your agent.'}</p>
        : <Loaded query={asking}>{(a) => answer.isSuccess ? (
          <p role="status" className="rounded-lg bg-ok-soft px-3.5 py-2.5 text-ok">Answered. You can close this page and go back to your agent.</p>
        ) : (
          <div className="max-w-lg space-y-5">
            <p>An agent that calls itself <span className="font-medium wrap-anywhere">{a.name}</span> wants to use Veyra as you. The answer goes to <span className="font-medium wrap-anywhere">{a.returns_to}</span>.</p>
            <fieldset className="space-y-2"><legend className="mb-2 font-medium">What it may do</legend>{levels.map(([level, title, text]) => (
              <label key={title} className={cx('flex cursor-pointer gap-3 rounded-lg border p-3.5', write === level ? 'border-accent bg-accent-soft' : 'border-line hover:bg-raise')}>
                <input type="radio" name="level" className="mt-1 accent-(--veyra-primary)" checked={write === level} onChange={() => setWrite(level)} /><span><span className="font-medium">{title}</span><span className="block text-quiet">{text}</span></span></label>))}</fieldset>
            <p className="text-quiet">Allow it only if you just started this from your agent. It never manages people, roles or clusters. You can end it at any time under <Link className="link" to="/security">Security</Link>.</p>
            <Problem error={answer.error} />
            <div className="flex gap-2"><Button look="main" busy={answer.isPending} onClick={() => say(true)}>Allow</Button><Button disabled={answer.isPending} onClick={() => say(false)}>Refuse</Button></div>
          </div>)}</Loaded>}</Panel>
    </Page>
  )
}

/** The agents that the person let in. */
export function ConnectedAgents() {
  const list = useGet<Connection[]>('/me/agents', 15)
  return (
    <Panel flush title="Agents" action={<Link to="/agents" className="link">Connect an agent</Link>}>
      <Loaded query={list} empty={<Empty icon={Bot} title="None">Agents that signed in to the MCP server appear here.</Empty>}>{(rows) => <Rows>{rows.map((c) => (
        <Row key={c.id} end={<Confirm small request={['DELETE', `/me/agents/${c.id}`]} success={`${c.name} disconnected`} title={`Disconnect ${c.name}?`} text="Its next request will be refused." action="Disconnect">Disconnect</Confirm>}>
          <p className="font-medium">{c.name}</p><p className="text-quiet">{c.write ? 'May make changes' : 'May only look'}. {c.last_used_at ? <>Used <Ago t={c.last_used_at} /></> : 'Not used yet'}. Ends {when(c.expires_at)} unless used.</p>
        </Row>))}</Rows>}</Loaded>
    </Panel>
  )
}
