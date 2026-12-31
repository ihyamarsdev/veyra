import { Laptop, ShieldCheck } from 'lucide-react'
import { useState } from 'react'
import { encode } from 'uqr'
import { useAct, useGet, type Session } from '../api'
import { browser } from '../edit'
import { Ago, Button, Confirm, CopyButton, Form, Loaded, Page, Panel, Problem, Row, Rows, Sheet, Text, useFields, useShell } from '../ui'
import { Link } from 'react-router'
import { ConnectedAgents } from './agent-request'
import { Terminals } from './device'
import { Password } from './signin'

function ChangePassword() {
  const [v, bind] = useFields({ current: '', new: '' })
  return (
    <Form request={['POST', '/me/password', v]} submit="Change password" success="Password changed. Other sessions were signed out.">
      <Password label="Current password" autoFocus value={v.current} onText={bind('current').onChange} />
      <Password label="New password" fresh value={v.new} onText={bind('new').onChange} />
    </Form>
  )
}

/** Black on white in either theme, or a camera cannot read it. */
function Qr({ text }: { text: string }) {
  const { data, size } = encode(text, { border: 3 })
  const path = data.flatMap((row, y) => row.map((on, x) => (on ? `M${x} ${y}h1v1h-1z` : ''))).join('')
  return <svg role="img" aria-label="QR code for your authenticator app" viewBox={`0 0 ${size} ${size}`} shapeRendering="crispEdges" className="w-52 rounded-lg border border-line bg-white"><path d={path} fill="#000" /></svg>
}

/** The recovery codes are shown once, so they are kept on screen until the person says they have them. */
function Confirmed({ codes }: { codes: string[] }) {
  return (
    <div className="space-y-4">
      <p className="rounded-lg bg-ok-soft px-3.5 py-2.5 text-ok">Two-step sign-in is on. Your other browsers were signed out.</p>
      <p>Keep these recovery codes somewhere safe, away from your phone. Each one signs you in once if you lose the app. <span className="font-medium">They are not shown again.</span></p>
      <div className="flex items-start gap-2 rounded-lg bg-raise p-3"><pre className="flex-1 font-mono text-xs leading-6">{codes.join('\n')}</pre><CopyButton text={codes.join('\n')} label="Copy recovery codes" /></div>
    </div>
  )
}

function TurnOn() {
  const [v, bind] = useFields({ password: '', code: '' })
  const begin = useAct<{ secret: string; url: string }>()
  if (!begin.data) return (
    <form className="space-y-5 overflow-y-auto p-6" onSubmit={(e) => { e.preventDefault(); begin.mutate(['POST', '/me/second-factor', { password: v.password }]) }}>
      <p>After your password, Veyra will ask for a code from an app on your phone, such as Google Authenticator, 1Password or Aegis.</p>
      <Password label="Your password" autoFocus value={v.password} onText={bind('password').onChange} />
      <Problem error={begin.error} />
      <Button type="submit" look="main" busy={begin.isPending}>Continue</Button>
    </form>)
  return (
    <Form<{ codes: string[] }> request={['POST', '/me/second-factor/confirm', { code: v.code }]} submit="Turn on" success="Two-step sign-in is on" result={(r) => <Confirmed codes={r.codes} />}>
      <p>Scan this with the app.</p>
      <Qr text={begin.data.url} />
      <div><p className="text-[13px] text-quiet">Cannot scan? Type this key into the app.</p><p className="mt-1 flex items-center gap-2"><code className="font-mono text-xs break-all">{begin.data.secret.match(/.{4}/g)!.join(' ')}</code><CopyButton text={begin.data.secret} label="Copy key" /></p></div>
      <Text label="Code the app shows" inputMode="numeric" placeholder="123456" {...bind('code')} />
    </Form>
  )
}

function TurnOff() {
  const [v, bind] = useFields({ password: '', code: '' })
  return (
    <Form request={['POST', '/me/second-factor/off', v]} submit="Turn off" success="Two-step sign-in is off">
      <p>Your password alone will sign you in again.</p>
      <Password label="Your password" autoFocus value={v.password} onText={bind('password').onChange} />
      <Text label="Code from the app, or a recovery code" {...bind('code')} />
    </Form>
  )
}

function Browsers() {
  const list = useGet<Session[]>('/me/sessions', 15)
  const others = (list.data?.length ?? 0) > 1
  return (
    <Panel flush title="Browsers" action={others && <Confirm small request={['DELETE', '/me/sessions']} success="Other browsers signed out" title="Sign out every other browser?" text="This one stays signed in. Terminals are not affected." action="Sign out">Sign out all others</Confirm>}>
      <Loaded query={list} empty={null}>{(rows) => <Rows>{rows.map((s) => (
        <Row key={s.id} end={s.current ? <span className="rounded-md bg-ok-soft px-2 py-1 text-xs font-medium text-ok">This browser</span> : <Confirm small request={['DELETE', `/me/sessions/${s.id}`]} success="Signed out" title={`Sign out ${browser(s.user_agent)}?`} text="It has to sign in again. If you do not know it, change your password too." action="Sign out">Sign out</Confirm>}>
          <p className="flex items-center gap-2 font-medium"><Laptop size={15} className="text-quiet" />{browser(s.user_agent)}</p>
          <p className="text-quiet">{s.address && `${s.address}, `}signed in <Ago t={s.created_at} />{!s.current && <>, last used <Ago t={s.last_used_at} /></>}</p>
        </Row>))}</Rows>}</Loaded>
    </Panel>
  )
}

export function Security() {
  const { me } = useShell()
  const [on, turn] = useState(false)
  return (
    <Page title="Security" text={`How ${me.name} signs in.`}>
      <div className="grid items-start gap-6 *:min-w-0 xl:grid-cols-2">
        <div className="space-y-6">
          {me.has_password && <Panel flush title="Signing in"><Rows>
            <Row end={<Sheet title="Change password" trigger={<Button small>Change</Button>}><ChangePassword /></Sheet>}><p className="font-medium">Password</p><p className="text-quiet">Changing it signs out every other browser and terminal.</p></Row>
            <Row end={me.second_factor && !on ? <Sheet title="Turn off two-step sign-in" trigger={<Button small>Turn off</Button>}><TurnOff /></Sheet> : <Sheet keep open={on} onOpen={turn} title="Turn on two-step sign-in" trigger={<Button small look="main">Turn on</Button>}><TurnOn /></Sheet>}>
              <p className="flex items-center gap-2 font-medium">Two-step sign-in{me.second_factor && <ShieldCheck size={16} className="text-ok" />}</p><p className="text-quiet">{me.second_factor ? 'On. Your password alone does not sign anyone in.' : 'Off. Whoever knows your password can sign in as you.'}</p></Row>
          </Rows></Panel>}
          <Terminals action={<Link to="/device" className="link">Sign in a terminal</Link>} />
          <ConnectedAgents />
        </div>
        <Browsers />
      </div>
    </Page>
  )
}
