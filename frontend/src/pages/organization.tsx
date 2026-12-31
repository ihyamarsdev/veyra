import { Activity, FolderGit2 } from 'lucide-react'
import { useState } from 'react'
import { can, useGet, type AuditLog, type Integration, type Org } from '../api'
import { usePolicy } from '../policy'
import { Notifications } from './notifications'
import { Variables } from './variables'
import { Ago, Avatar, Button, Confirm, Empty, Form, Loaded, Page, Panel, Row, Rows, Tabs, Text, buttonClass, person, useFields, useShell } from '../ui'

const done: Record<string, string> = { create: 'created', update: 'changed', delete: 'deleted', archive: 'archived', deploy: 'deployed', restart: 'restarted', extend: 'extended', add: 'added', remove: 'removed', assign: 'gave out', unassign: 'took back', run: 'ran', revoke: 'revoked', set: 'set', publish: 'published', register: 'registered', pair: 'made a token for', enroll: 'installed the agent on', verify: 'tested', drain: 'started to disconnect', disconnect: 'disconnected', clean_slot: 'cleaned a namespace of', quota: 'changed the limits of', approve: 'signed in', enable: 'turned on', disable: 'turned off' }
/** What people do with their own account reads better whole. */
const whole: Record<string, string> = { 'session.start': 'signed in', 'session.end': 'signed out another browser', 'password.change': 'changed the password', 'access.refuse': 'was refused' }
const refusals: Record<string, string> = { password: 'a wrong password', code: 'a wrong code', locked: 'too many attempts, locked for 15 minutes' }
const nouns: Record<string, string> = { ci_policy: 'a trusted workflow', api_credential: 'a token', organization_token: 'a token', member: 'a person', variable: 'variable', integration: 'the GitHub connection', role: 'role', organization: 'the organization', environment: 'environment', project: 'project', application: 'application', cluster: 'cluster', registry: 'the ECR role', team: 'team', terminal: 'terminal', notification: 'notifications to', second_factor: 'two-step sign-in', policy_token: 'the policy token', skill_preset: 'the skill preset', connection: 'the agent' }

/** An audit entry as a sentence. */
export function Sentence({ log }: { log: AuditLog }) {
  const parts = log.action.split('.'), m = log.metadata as Record<string, string | undefined>
  if (log.action === 'session.refuse') return <>Sign-in as <span className="font-medium wrap-anywhere">{person(log.actor)}</span> was refused: {refusals[m.reason!] ?? m.reason}</>
  if (whole[log.action]) return <><span className="font-medium wrap-anywhere">{person(log.actor)}</span> {whole[log.action]}{log.action === 'access.refuse' && `: ${m.reason}`}</>
  const what = m.name ?? m.slug ?? m.key ?? m.email ?? m.repository ?? m.account ?? m.source?.replace(/^\w+:/, '') ?? m.role ?? (log.resource_type === 'environment' ? log.resource_id.slice(0, 8) : '')
  const shown = /^[0-9a-f-]{36}$/.test(what) ? '' : what
  return <><span className="font-medium wrap-anywhere">{person(log.actor)}</span> {done[parts.at(-1)!] ?? parts.at(-1)} {parts[1] === 'ttl' ? 'the time of environment' : parts[1] === 'job' ? 'job' : parts[1] === 'namespace' ? 'namespace' : parts[1] === 'member' ? 'a member of team' : nouns[parts[0]] ?? parts[0]} <span className="font-medium wrap-anywhere">{shown}</span></>
}

export function Audit() {
  const { org } = useShell()
  const [pages, setPages] = useState<(number | null)[]>([null])
  const before = pages.at(-1)
  const list = useGet<AuditLog[]>(`/audit-logs?organization_id=${org.id}${before ? `&before=${before}` : ''}`)
  return (
    <Page title="Activity" text="Every change and sign-in, and who made it.">
      <div className="panel"><Loaded query={list} empty={<Empty icon={Activity} title="Nothing older" />}>{(rows) => <Rows>{rows.map((l) => (
        <Row key={l.id} end={<span className="text-quiet"><Ago t={l.created_at} /></span>}><div className="flex items-start gap-3"><Avatar name={person(l.actor)} /><div className="min-w-0"><p className="pt-1.5"><Sentence log={l} /></p>
          <details className="mt-1 text-[13px] text-quiet"><summary className="cursor-pointer hover:text-ink">Details</summary><pre className="mt-2 rounded-lg bg-raise p-3 font-mono text-xs break-all whitespace-pre-wrap text-ink">{JSON.stringify({ action: l.action, [l.resource_type]: l.resource_id, ...l.metadata }, (_, x) => (x === null ? undefined : x), 2)}</pre></details></div></div></Row>))}</Rows>}</Loaded></div>
      <div className="mt-4 flex gap-2">{pages.length > 1 && <Button onClick={() => setPages(pages.slice(0, -1))}>Newer</Button>}{list.data?.[99] && <Button onClick={() => setPages([...pages, list.data![99].id])}>Older</Button>}</div>
    </Page>
  )
}

function General({ org }: { org: Org }) {
  const [v, bind] = useFields({ name: org.name })
  const [policy, editor] = usePolicy(org.policy)
  return <Panel title="Rules for the whole organization"><Form request={['PATCH', `/organizations/${org.id}`, { ...v, policy }]} submit="Save changes" success="Organization saved"><Text label="Organization name" {...bind('name')} />{editor}</Form></Panel>
}

export function Settings() {
  const { me, org } = useShell()
  const integrations = useGet<Integration[]>(`/organizations/${org.id}/integrations`)
  const connect = <a className={buttonClass()} href={`/api/v1/organizations/${org.id}/integrations/github/install`}>Connect GitHub</a>
  return (
    <Page title="Settings" text="Projects can be stricter than this, never looser.">
      <Tabs tabs={[
        ['Rules', <General key={org.id} org={org} />],
        ['Variables', <Variables path={`/organizations/${org.id}/variables`} note="Given to every application of every project from its next deployment on, unless the project or application has one of the same name. Blueprints take the ones they name." />],
        ['Notifications', <Notifications />],
        ['GitHub', <Panel flush title="Connected accounts" action={integrations.data?.length ? connect : undefined}><Loaded query={integrations} empty={<Empty icon={FolderGit2} title="GitHub is not connected" action={connect}>Connect it to create environments on push, build private repositories and comment on pull requests.</Empty>}>{(rows) => <Rows>{rows.map((i) => <Row key={i.id} end={<Confirm small request={['DELETE', `/integrations/${i.id}`]} success="Disconnected" title={`Disconnect ${i.account}?`} text="Pushes and pull requests there stop creating environments." action="Disconnect">Disconnect</Confirm>}><p className="font-medium">{i.account}</p><p className="text-quiet">Connected <Ago t={i.created_at} /></p></Row>)}</Rows>}</Loaded></Panel>],
        can(me, 'organization.delete', { organization_id: org.id }) && ['Delete', <Panel title="Delete organization"><div className="flex flex-wrap items-center justify-between gap-4"><p className="text-quiet">Removes every project, role and setting. Delete its environments first.</p><Confirm look="danger" request={['DELETE', `/organizations/${org.id}`]} success={`${org.name} deleted`} title={`Delete ${org.name}?`} text="This cannot be undone." action="Delete organization" onDone={() => location.assign('/')}>Delete organization</Confirm></div></Panel>],
      ]} />
    </Page>
  )
}
