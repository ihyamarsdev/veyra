import { KeyRound, Plus, ShieldOff, Trash2, UserPlus, Users, X } from 'lucide-react'
import { useCatalog, useGet, type Assignment, type Credential, type Environment, type Member, type Role, type Team } from '../api'
import { Ago, Avatar, Button, Chip, Choice, Confirm, CopyButton, Empty, Form, Loaded, Page, Panel, Row, Rows, Sheet, Tabs, Text, cx, useFields, useShell, when } from '../ui'

type Options = [string, string][]

function GiveAccess({ who, roles, where }: { who: Options; roles: Role[]; where: Options }) {
  const { org } = useShell()
  const [v, bind] = useFields({ who: '', role: '', where: where[0][0] })
  const [kind, id] = v.who.split(':'), [scope_type, scope_id] = v.where.split(':')
  const role = roles.find((r) => r.id === v.role)
  return (
    <Form request={['POST', '/role-assignments', { organization_id: org.id, role_id: v.role, [`${kind}_id`]: id, scope_type, scope_id }]} submit="Give access" success="Access given">
      <Choice label="Person or team" options={who} {...bind('who')} />
      <Choice label="Role" options={roles.map((r) => [r.id, r.name])} hint={role && (role.name === 'Owner' ? 'Can do everything.' : `${role.permissions.length} permissions. ${role.description}`)} {...bind('role')} />
      <Choice label="Where" options={where} hint="Includes everything inside it." {...bind('where')} />
    </Form>
  )
}

function AddMember() {
  const { org } = useShell()
  const [v, bind] = useFields({ email: '' })
  return (
    <Form<{ invitation: string | null }> request={['POST', `/organizations/${org.id}/members`, v]} submit="Add person" success={`${v.email} added`}
      result={(r) => r.invitation ? <><p>Send this link to <span className="font-medium">{v.email}</span>. They choose their own password with it.</p><OneTimeLink url={r.invitation} /></> : <p>{v.email} can sign in the way they already do. Give them a role to let them see something.</p>}>
      <Text label="Email" type="email" autoFocus hint="They see nothing until you give them access." {...bind('email')} />
    </Form>
  )
}

const OneTimeLink = ({ url }: { url: string }) => <div className="space-y-2"><div className="flex items-center gap-2 rounded-lg bg-raise p-3"><code className="min-w-0 flex-1 text-xs break-all">{url}</code><CopyButton text={url} label="Copy link" /></div><p className="text-[13px] text-quiet">Works once, for three days. Anyone who has it can sign in as them, so send it privately.</p></div>

function NewLink({ member }: { member: Member }) {
  const { org } = useShell()
  return (
    <Form<{ url: string }> request={['POST', `/organizations/${org.id}/members/${member.user_id}/link`]} submit="Create link" success="Link created" result={(r) => <><p>Send this link to <span className="font-medium">{member.email}</span>.</p><OneTimeLink url={r.url} /></>}>
      <p>{member.active ? `${member.email} keeps the current password until they use the link. Then every device they are signed in on is signed out.` : `The earlier invitation stops working.`}</p>
    </Form>
  )
}

function NewTeam() {
  const { org } = useShell()
  const [v, bind] = useFields({ name: '' })
  return <Form request={['POST', `/organizations/${org.id}/teams`, v]} submit="Create team" success={`${v.name} created`}><Text label="Name" autoFocus {...bind('name')} /></Form>
}

function AddToTeam({ team, options }: { team: Team; options: Options }) {
  const [v, bind] = useFields({ user_id: '' })
  return <Form request={['POST', `/teams/${team.id}/members`, v]} submit="Add to team" success="Added"><Choice label="Person" options={options} hint="They get every role the team has." {...bind('user_id')} /></Form>
}

function TeamPanel({ team, members }: { team: Team; members: Member[] }) {
  const inside = useGet<Member[]>(`/teams/${team.id}/members`)
  const others = members.filter((m) => !inside.data?.some((x) => x.user_id === m.user_id)).map((m): [string, string] => [m.user_id, m.email])
  return (
    <Panel flush title={team.name} action={<div className="flex gap-2">
      {others.length > 0 && <Sheet title={`Add to ${team.name}`} trigger={<Button small icon={UserPlus}>Add</Button>}><AddToTeam team={team} options={others} /></Sheet>}
      <Confirm small look="ghost" icon={Trash2} aria-label={`Delete ${team.name}`} request={['DELETE', `/teams/${team.id}`]} success="Team deleted" title={`Delete ${team.name}?`} text="Its members lose the roles it gave them." action="Delete team" />
    </div>}>
      <Loaded query={inside} empty={<p className="px-5 py-6 text-quiet">Nobody is in this team yet.</p>}>{(rows) => <Rows>{rows.map((m) => (
        <Row key={m.user_id} end={<Confirm small look="ghost" icon={X} aria-label={`Remove ${m.email}`} request={['DELETE', `/teams/${team.id}/members/${m.user_id}`]} success="Removed from team" title={`Remove ${m.email} from ${team.name}?`} text="They lose the roles this team gives." action="Remove" />}><span className="flex items-center gap-3"><Avatar name={m.email} /><span className="truncate">{m.email}</span></span></Row>))}</Rows>}</Loaded>
    </Panel>
  )
}

const verbs: Record<string, string> = { read: 'View', create: 'Create', update: 'Change', delete: 'Delete', manage: 'Manage', deploy: 'Deploy', restart: 'Restart', 'logs.read': 'View logs', 'events.read': 'View history', 'ttl.extend': 'Extend time', 'members.manage': 'Manage people', 'roles.manage': 'Manage roles', 'permissions.manage': 'Edit permissions' }
const things: Record<string, string> = { organization: 'Organization', team: 'Teams', project: 'Projects', application: 'Applications', environment: 'Environments', cluster: 'Clusters', rbac: 'Access', audit_logs: 'Activity' }

function RoleForm({ role, roles, all }: { role?: Role; roles: Role[]; all: string[] }) {
  const { org } = useShell()
  const [v, bind] = useFields({ name: role?.name ?? '', description: role?.description ?? '', permissions: role?.permissions ?? [], parent: role?.parent_role_id ?? '' })
  // Everything reached through the parent chain is shown as already included.
  const inherited = new Set<string>()
  for (let p = roles.find((r) => r.id === v.parent), n = 0; p && n < 20; p = roles.find((r) => r.id === p!.parent_role_id), n++) p.permissions.forEach((x) => inherited.add(x))
  const { onChange } = bind('permissions')
  const body = { description: v.description, permissions: v.permissions, parent_role_id: v.parent || null, ...(role?.builtin ? {} : { name: v.name }) }
  return (
    <Form request={role ? ['PATCH', `/roles/${role.id}`, body] : ['POST', '/roles', { ...body, organization_id: org.id }]} submit={role ? 'Save role' : 'Create role'} success={role ? 'Role saved' : `${v.name} created`}>
      {!role?.builtin && <Text label="Name" autoFocus {...bind('name')} />}
      <Text label="Description" optional {...bind('description')} />
      <Choice label="Start from everything in" optional none="No other role" options={roles.filter((r) => r.id !== role?.id).map((r) => [r.id, r.name])} {...bind('parent')} />
      <div className="divide-y divide-line rounded-xl border border-line">{Object.entries(things).map(([key, label]) => (
        <fieldset key={key} className="grid gap-x-4 gap-y-2 p-4 sm:grid-cols-[8rem_1fr]"><legend className="contents"><span className="font-medium">{label}</span></legend>
          <div className="flex flex-wrap gap-1.5">{all.filter((p) => p.startsWith(`${key}.`)).map((p) => {
            const from = inherited.has(p), on = from || v.permissions.includes(p)
            return <button key={p} type="button" title={from ? `${p}, from the other role` : p} disabled={from} aria-pressed={on} onClick={() => onChange(on ? v.permissions.filter((x) => x !== p) : [...v.permissions, p])} className={cx('rounded-full border px-2.5 py-1 text-xs font-medium disabled:opacity-60', on ? 'border-accent bg-accent-soft text-accent' : 'border-line text-quiet hover:text-ink')}>{verbs[p.slice(key.length + 1)] ?? p}</button>
          })}</div></fieldset>))}</div>
    </Form>
  )
}

const read = ['organization.read', 'project.read', 'application.read', 'blueprint.read', 'cluster.read']
const write = [...read, ...['project', 'application', 'blueprint'].flatMap((x) => [`${x}.create`, `${x}.update`])]
const reach: Record<string, [string, string[]]> = { read: ['View', read], write: ['View, create and change', write], all: ['View, create, change and delete', [...write, 'project.delete', 'application.delete', 'blueprint.delete']] }

function TokenForm() {
  const { org } = useShell()
  const [v, bind] = useFields({ name: '', may: 'all', expires_in: '90d' })
  const setup = (token: string) => `export VEYRA_API_URL=${location.origin}\nexport VEYRA_ORGANIZATION_ID=${org.id}\nexport VEYRA_TOKEN=${token}`
  return (
    <Form<{ token: string }> request={['POST', `/organizations/${org.id}/tokens`, { name: v.name, permissions: reach[v.may][1], expires_in: v.expires_in }]} submit="Create token" success="Token created"
      result={(r) => <><p>Copy this now. The token will not be shown again.</p><div className="flex items-start gap-2 rounded-lg bg-raise p-3"><code className="min-w-0 flex-1 text-xs break-all whitespace-pre-wrap">{setup(r.token)}</code><CopyButton text={setup(r.token)} label="Copy" /></div><p className="text-[13px] text-quiet">Run it in a terminal before Terraform.</p></>}>
      <Text label="Name" placeholder="Terraform" autoFocus {...bind('name')} />
      <Choice label="May do" options={Object.entries(reach).map(([k, [label]]) => [k, label])} hint="For every project, application and blueprint. Never for people, roles or environments." {...bind('may')} />
      <Text label="Valid for" hint="At most 365d." {...bind('expires_in')} />
    </Form>
  )
}

function Tokens() {
  const { org } = useShell()
  const tokens = useGet<Credential[]>(`/organizations/${org.id}/tokens`)
  const may = (list: string[]) => Object.values(reach).find(([, p]) => p.length === list.length && p.every((x) => list.includes(x)))?.[0] ?? list.join(', ')
  return (
    <Panel flush title="Tokens" action={<Sheet title="Create token" trigger={<Button small icon={Plus}>Create token</Button>}><TokenForm /></Sheet>}>
      <Loaded query={tokens} empty={<Empty icon={KeyRound} title="No tokens">For tools that manage projects and blueprints, such as Terraform. They keep working when the person who made them leaves.</Empty>}>{(rows) => <Rows>{rows.map((c) => (
        <Row key={c.id} end={c.revoked_at ? <Chip>Revoked</Chip> : <Confirm small request={['DELETE', `/organization-tokens/${c.id}`]} success="Token revoked" title={`Revoke ${c.name}?`} text="Anything using it stops working at once." action="Revoke token">Revoke</Confirm>}>
          <p className="font-medium">{c.name}</p><p className="mt-0.5 text-quiet">{may(c.permissions)}</p><p className="text-[13px] text-quiet">Ends {when(c.expires_at)}. {c.last_used_at ? <>Used <Ago t={c.last_used_at} /></> : 'Never used'}.</p>
        </Row>))}</Rows>}</Loaded>
    </Panel>
  )
}

export function Access() {
  const { org } = useShell()
  const inOrg = `?organization_id=${org.id}`
  const catalog = useCatalog(org.id)
  const members = useGet<Member[]>(`/organizations/${org.id}/members`)
  const teams = useGet<Team[]>(`/organizations/${org.id}/teams`)
  const roles = useGet<Role[]>(`/roles${inOrg}`)
  const assignments = useGet<Assignment[]>(`/role-assignments${inOrg}`)
  const permissions = useGet<string[]>('/permissions')
  const environments = useGet<Environment[]>(`/environments${inOrg}`)

  const who: Options = [...(members.data ?? []).map((m): [string, string] => [`user:${m.user_id}`, m.email]), ...(teams.data ?? []).map((t): [string, string] => [`team:${t.id}`, `${t.name} (team)`])]
  const where: Options = [
    [`organization:${org.id}`, 'the whole organization'],
    ...catalog.projects.map((p): [string, string] => [`project:${p.id}`, `${p.name} (project)`]),
    ...catalog.apps.map((a): [string, string] => [`application:${a.id}`, `${a.name} (application)`]),
    ...(environments.data ?? []).map((e): [string, string] => [`environment:${e.id}`, `${e.name} (environment)`]),
  ]
  const label = (list: Options, key: string) => list.find((x) => x[0] === key)?.[1] ?? 'something deleted'
  const roleName = (id: string | null) => roles.data?.find((r) => r.id === id)?.name ?? ''
  const holders = (id: string) => assignments.data?.filter((a) => a.role_id === id).length ?? 0
  const give = <Sheet title="Give access" trigger={<Button look="main" icon={Plus}>Give access</Button>}><GiveAccess who={who} roles={roles.data ?? []} where={where} /></Sheet>

  return (
    <Page title="Access" text="Nobody can do anything until a role says so." actions={<><Sheet title="Add person" trigger={<Button icon={UserPlus}>Add person</Button>}><AddMember /></Sheet>{give}</>}>
      <Tabs tabs={[
        ['People', <div className="panel"><Loaded query={members}>{(rows) => <Rows>{rows.map((m) => {
          const held = assignments.data?.filter((a) => a.user_id === m.user_id) ?? []
          return (
            <Row key={m.user_id} end={<>{m.second_factor && <Confirm small icon={ShieldOff} request={['DELETE', `/organizations/${org.id}/members/${m.user_id}/second-factor`]} success="Two-step sign-in turned off" title={`Turn off two-step sign-in for ${m.email}?`} text="For someone who lost both their phone and their recovery codes. Make sure it is really them who asks: their password alone will sign them in." action="Turn off">Turn off two-step</Confirm>}<Sheet title={m.active ? 'New password link' : 'New invitation link'} trigger={<Button small icon={KeyRound}>{m.active ? 'New password link' : 'Invitation link'}</Button>}><NewLink member={m} /></Sheet><Confirm small look="ghost" icon={Trash2} aria-label={`Remove ${m.email}`} request={['DELETE', `/organizations/${org.id}/members/${m.user_id}`]} success={`${m.email} removed`} title={`Remove ${m.email}?`} text={`They lose all access to ${org.name}, including through teams.`} action="Remove person" /></>}>
              <div className="flex items-start gap-3"><Avatar name={m.email} /><div className="min-w-0"><p className="truncate font-medium">{m.email}{!m.active && <span className="ml-2 font-normal text-quiet">has not signed in yet</span>}</p>
                <div className="mt-1.5 flex flex-wrap gap-1.5">{held.map((a) => <Held key={a.id} a={a} text={`${roleName(a.role_id)} in ${label(where, `${a.scope_type}:${a.scope_id}`)}`} />)}{!held.length && <span className="text-[13px] text-quiet">No roles of their own</span>}</div></div></div>
            </Row>)
        })}</Rows>}</Loaded></div>],
        ['Teams', <Loaded query={teams} empty={<div className="panel"><Empty icon={Users} title="No teams yet" action={<Sheet title="Create team" trigger={<Button icon={Plus}>Create team</Button>}><NewTeam /></Sheet>}>Give a team access once, instead of each person separately.</Empty></div>}>{(rows) => (
          <div className="space-y-4"><Sheet title="Create team" trigger={<Button icon={Plus}>Create team</Button>}><NewTeam /></Sheet>{rows.map((t) => { const held = assignments.data?.filter((a) => a.team_id === t.id) ?? []; return <div key={t.id}><TeamPanel team={t} members={members.data ?? []} />{held.length > 0 && <div className="mt-2 flex flex-wrap gap-1.5 px-1">{held.map((a) => <Held key={a.id} a={a} text={`${roleName(a.role_id)} in ${label(where, `${a.scope_type}:${a.scope_id}`)}`} />)}</div>}</div> })}</div>)}</Loaded>],
        ['Roles', <Panel flush title="Roles" action={<Sheet wide title="Create role" trigger={<Button small icon={Plus}>Create role</Button>}><RoleForm roles={roles.data ?? []} all={permissions.data ?? []} /></Sheet>}><Loaded query={roles}>{(rows) => <Rows>{rows.map((r) => {
          const owner = r.builtin && r.name === 'Owner'
          return (
            <Row key={r.id} end={<>{!owner && <Sheet wide title={`Edit ${r.name}`} text="Changes apply at once to everyone who has it." trigger={<Button small>Edit</Button>}><RoleForm role={r} roles={rows} all={permissions.data ?? []} /></Sheet>}{!r.builtin && <Confirm small look="ghost" icon={Trash2} aria-label={`Delete ${r.name}`} request={['DELETE', `/roles/${r.id}`]} success="Role deleted" title={`Delete ${r.name}?`} text="Everyone who has it loses it." action="Delete role" />}</>}>
              <p className="flex items-center gap-2 font-medium">{r.name}{!r.builtin && <Chip>Custom</Chip>}</p>
              <p className="mt-0.5 text-quiet">{owner ? 'Can do everything' : `${r.permissions.length} permissions${r.parent_role_id ? `, plus everything in ${roleName(r.parent_role_id)}` : ''}`}. Given {holders(r.id)} {holders(r.id) === 1 ? 'time' : 'times'}.</p>
            </Row>)
        })}</Rows>}</Loaded></Panel>],
        ['Tokens', <Tokens />],
      ]} />
    </Page>
  )
}

/** One role someone holds, with a way to take it back. */
const Held = ({ a, text }: { a: Assignment; text: string }) => (
  <span className="inline-flex items-center gap-1 rounded-full bg-raise py-0.5 pr-1 pl-2.5 text-xs">{text}
    <Confirm look="ghost" className="!size-5 !rounded-full" icon={X} aria-label={`Take back ${text}`} request={['DELETE', `/role-assignments/${a.id}`]} success="Access taken back" title="Take this access back?" text={text} action="Take back" /></span>
)
