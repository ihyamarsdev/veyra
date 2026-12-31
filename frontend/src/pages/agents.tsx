import { Bot, ChevronRight, Eye, History, KeyRound, Plug, Plus, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { Link } from 'react-router'
import { clients, mcpUrl, policies, templates, tokens as size } from '../agent-setup'
import { can, useAct, useCatalog, useGet, type AgentAction, type Assigned, type Base, type Manifest, type Member, type PolicyToken, type PresetRevision, type PresetText, type PublishedSkill, type Role, type SkillEntry, type SkillMode, type SkillPreset } from '../api'
import { Ago, Avatar, Button, Chip, Choice, Confirm, CopyButton, Empty, Form, Loaded, Page, Panel, Problem, Row, Rows, Segments, Sheet, Tabs, Text, Toggle, cx, person, useFields, useShell, when } from '../ui'

const Code = ({ text }: { text: string }) => <div className="flex items-start gap-2 rounded-lg bg-raise p-3"><code className="min-w-0 flex-1 font-mono text-xs break-all whitespace-pre-wrap">{text}</code><CopyButton text={text} /></div>
const Step = ({ note, text }: { note: string; text: string }) => <div className="space-y-1.5"><p className="font-medium">{note}</p><Code text={text} /></div>

/* Connecting ---------------------------------------------------------------- */

function Connect() {
  const { org } = useShell()
  const [way, setWay] = useState<'skills' | 'cli' | 'mcp'>('skills')
  const [client, setClient] = useState('Claude Code')
  const [write, setWrite] = useState(false)
  const at = location.origin
  return (
    <div className="space-y-6 overflow-y-auto p-6">
      <Segments label="Way to connect" value={way} onChange={setWay} options={[['skills', 'Skills'], ['cli', 'Command line'], ['mcp', 'MCP server']]} />
      {way === 'skills' && <>
        <p className="text-quiet">Skills teach a coding agent to deploy, repair and set up previews. They work through the <code>veyra</code> command, so install that as well.</p>
        <Step note="For all your projects" text={`curl -fsSL ${at}/skills/install.sh | sh`} />
        <Step note="For the project in this folder only" text={`curl -fsSL ${at}/skills/install.sh | sh -s -- --project`} />
        <Step note="Restart your agent, then ask for example" text="List my Veyra environments" />
        <p className="text-[13px] text-quiet">For Claude Code, Codex, Cursor, Gemini CLI, OpenCode, VS Code and others that read ~/.agents/skills. Remove them with <code>--uninstall</code>.</p>
      </>}
      {way === 'cli' && <>
        <p className="text-quiet">Install the command as <a className="link" href="https://github.com/ihyamarsdev/veyra/blob/main/docs/getting-started.md#installer" target="_blank" rel="noreferrer">Getting started</a> describes. Then sign in.</p>
        <Step note="Opens a page to approve a code. Lasts 30 days" text={`veyra --api-url ${at} auth login`} />
        <Step note="Try it" text="veyra project list" />
      </>}
      {way === 'mcp' && <>
        <p className="text-quiet">Gives an agent tools to look at environments, logs and blueprints, without the command. You sign in once, in the browser.</p>
        <Segments label="Agent" value={client} onChange={setClient} options={Object.keys(clients).map((c) => [c, c])} />
        <Toggle label="Also make changes" hint={org.agent_access === 'write' ? 'Deploy, restart, stop and delete, as far as your role goes.' : 'An admin has to allow this first, under MCP access.'} value={write} onChange={setWrite} />
        {org.agent_access === 'off' && <p role="status" className="rounded-lg bg-warn-soft px-3.5 py-2.5">{org.name} has turned the MCP server off, so an agent sees nothing here.</p>}
        {clients[client](mcpUrl(at, write)).map(([note, text]) => <Step key={note} note={note} text={text} />)}
      </>}
    </div>
  )
}

/* Skills --------------------------------------------------------------------- */

const modeName: Record<SkillMode, string> = { disable: 'Turned off', overlay: 'With team instructions', replace: 'Replaced', add: 'Added' }
const baseName: Record<Base, string> = { full: 'All Veyra skills', lean: 'One short skill', none: 'No Veyra skills' }

/** The text of a skill, fetched when it is opened. */
function SkillText({ path }: { path: string }) {
  const skill = useGet<{ content: string }>(path)
  return <Loaded query={skill}>{(s) => <pre className="max-h-96 overflow-auto rounded-lg bg-raise p-4 font-mono text-xs leading-relaxed whitespace-pre-wrap">{s.content}</pre>}</Loaded>
}

/** What an agent gets, as the caller or as somebody else. */
function Given({ who = '' }: { who?: string }) {
  const { org } = useShell()
  const [open, setOpen] = useState<string>()
  const list = useGet<Manifest>(`/organizations/${org.id}/skills${who && `?${who}`}`)
  return (
    <Loaded query={list}>{(m) => <>
      <p className="border-b border-line px-5 py-3 text-quiet">{m.preset ? <>Preset <span className="font-medium text-ink">{m.preset.name}</span>, revision {m.preset.revision}. </> : 'No preset. '}{baseName[m.base]}{m.skills.length > 0 && `. About ${size(m.skills.reduce((n, s) => n + s.tokens, 0))} tokens if every skill were loaded; an agent loads only what it needs`}.</p>
      {m.skills.length ? <Rows>{m.skills.map((s) => (
        <li key={s.name}><button type="button" aria-expanded={open === s.name} onClick={() => setOpen(open === s.name ? undefined : s.name)} className="flex w-full items-start gap-3 px-5 py-3 text-left -outline-offset-2 hover:bg-raise">
          <ChevronRight size={16} className={cx('mt-0.5 shrink-0 text-quiet transition-transform', open === s.name && 'rotate-90')} />
          <span className="min-w-0 flex-1"><span className="flex flex-wrap items-center gap-2 font-medium">{s.name}{s.mode && <Chip>{modeName[s.mode]}</Chip>}</span><span className="block text-quiet">{s.description}</span></span>
          <span className="text-xs whitespace-nowrap text-quiet">{size(s.tokens)} tokens</span></button>
          {open === s.name && <div className="px-5 pb-4"><SkillText path={`/organizations/${org.id}/skills/${s.name}${who && `?${who}`}`} /></div>}</li>))}</Rows>
        : <p className="px-5 py-6 text-quiet">Agents get no skills here.</p>}
    </>}</Loaded>
  )
}

/** Any number of things out of a list. */
function Pick({ label, value, onChange, options }: { label: string; value: string[]; onChange: (v: string[]) => void; options: [string, string][] }) {
  return (
    <fieldset><legend className="mb-1.5 font-medium">{label}</legend><div className="flex flex-wrap gap-1.5">{options.map(([id, name]) => {
      const on = value.includes(id)
      return <button key={id} type="button" aria-pressed={on} onClick={() => onChange(on ? value.filter((x) => x !== id) : [...value, id])} className={cx('rounded-full border px-2.5 py-1 text-xs font-medium', on ? 'border-accent bg-accent-soft text-accent' : 'border-line text-quiet hover:text-ink')}>{name}</button>
    })}</div></fieldset>
  )
}

type People = { roles: Role[]; members: Member[] }

function PresetForm({ id, revision, start, assigned, library, roles, members }: { id?: string; revision?: number; start: PresetText; assigned: Assigned; library: PublishedSkill[] } & People) {
  const { org } = useShell()
  const [v, bind] = useFields({ ...start, assigned })
  const set = bind('skills').onChange
  const ours = library.filter((s) => s.name !== 'veyra-lean')
  const own = v.skills.filter((s) => s.mode === 'add')
  const change = (name: string, e?: SkillEntry) => set([...v.skills.filter((s) => s.skill_name !== name), ...(e ? [e] : [])])
  // Without the full set there is nothing of Veyra's to change.
  const skills = v.base === 'full' ? v.skills : own
  const place = (i: number, e?: SkillEntry) => { const next = [...own]; next.splice(i, 1, ...(e ? [e] : [])); set([...v.skills.filter((s) => s.mode !== 'add'), ...next]) }
  const body = { ...v, skills, revision, assigned: v.is_template ? { everyone: false, roles: [], members: [] } : v.assigned }
  const total = v.team_context.length + skills.reduce((n, s) => n + (s.content?.length ?? 0), 0)
  const give = (a: Partial<Assigned>) => bind('assigned').onChange({ ...v.assigned, ...a })
  return (
    <Form request={id ? ['PUT', `/skill-presets/${id}`, body] : ['POST', `/organizations/${org.id}/skill-presets`, body]} submit={id ? 'Save preset' : 'Create preset'} success={`${v.name} saved`}>
      <Text label="Name" autoFocus {...bind('name')} />
      <Text label="Description" optional {...bind('description')} />
      <Choice label="Start from" options={[['full', `${baseName.full}, as Veyra publishes them`], ['lean', `${baseName.lean}, for people who know Kubernetes`], ['none', `${baseName.none}, only what you add`]]} value={v.base} onChange={(b) => bind('base').onChange(b as Base)} />
      <Text area optional label="About this team" hint="Comes with every skill: which cluster is production, how things are named, what an agent must never do. Members' agents read all of this, so leave out secrets." {...bind('team_context')} />
      {v.base === 'full' && <fieldset><legend className="mb-1.5 font-medium">Veyra's skills</legend><div className="divide-y divide-line rounded-xl border border-line">{ours.map((s) => {
        const e = v.skills.find((x) => x.skill_name === s.name)
        const mode = (m: string) => change(s.name, m === '' ? undefined : m === 'disable' ? { skill_name: s.name, mode: 'disable' } : m === 'overlay' ? { skill_name: s.name, mode: 'overlay', content: e?.content ?? '' } : { skill_name: s.name, mode: 'replace', description: e?.description ?? s.description, content: e?.content || s.content })
        return (
          <div key={s.name} className="space-y-3 p-4"><div className="flex flex-wrap items-center justify-between gap-2"><span className="font-medium" title={s.description}>{s.name}</span>
            <select aria-label={`What to do with ${s.name}`} className="input !w-52" value={e?.mode ?? ''} onChange={(x) => mode(x.target.value)}><option value="">As published</option><option value="overlay">Add team instructions</option><option value="replace">Replace the text</option><option value="disable">Turn off</option></select></div>
            {e?.mode === 'replace' && <Text label="When to use it" value={e.description ?? ''} onChange={(description) => change(s.name, { ...e, description })} />}
            {(e?.mode === 'overlay' || e?.mode === 'replace') && <Text area label={e.mode === 'overlay' ? 'Team instructions' : 'Text'} value={e.content ?? ''} onChange={(content) => change(s.name, { ...e, content })} />}</div>)
      })}</div></fieldset>}
      <fieldset className="space-y-3"><legend className="mb-1.5 font-medium">Your own skills</legend>
        {own.map((e, i) => <div key={i} className="space-y-3 rounded-xl border border-line p-4">
          <div className="flex items-end gap-2"><div className="flex-1"><Text label="Name" placeholder="release-checklist" value={e.skill_name} onChange={(skill_name) => place(i, { ...e, skill_name })} /></div><Button look="ghost" icon={Trash2} aria-label={`Remove ${e.skill_name || 'this skill'}`} onClick={() => place(i)} /></div>
          <Text label="When to use it" placeholder="Release checklist. Use when cutting a release." hint="By this an agent decides whether to load it." value={e.description ?? ''} onChange={(description) => place(i, { ...e, description })} />
          <Text area label="Text" value={e.content ?? ''} onChange={(content) => place(i, { ...e, content })} /></div>)}
        <Button small icon={Plus} onClick={() => place(own.length, { skill_name: '', mode: 'add', description: '', content: '' })}>Add a skill</Button></fieldset>
      <Toggle label="Only a template" hint="A starting point to copy. It applies to nobody." {...bind('is_template')} />
      {!v.is_template && <>
        <Toggle label="For everyone" hint="Who has a preset of their own, or through a role, gets that one instead." value={v.assigned.everyone} onChange={(everyone) => give({ everyone })} />
        <Pick label="For roles" options={roles.map((r) => [r.id, r.name])} value={v.assigned.roles} onChange={(x) => give({ roles: x })} />
        <Pick label="For people" options={members.map((m) => [m.user_id, m.email])} value={v.assigned.members} onChange={(x) => give({ members: x })} />
      </>}
      <p className="text-[13px] text-quiet">Your own texts are about {size(Math.ceil(total / 4))} tokens. Veyra checks them for instructions that would harm the agents that read them.</p>
    </Form>
  )
}

/** First what to start from, then the preset itself. */
function NewPreset({ presets, ...rest }: { presets: SkillPreset[]; library: PublishedSkill[] } & People) {
  const [start, choose] = useState<PresetText>()
  if (start) return <PresetForm start={start} assigned={{ everyone: false, roles: [], members: [] }} {...rest} />
  const Option = ({ p, note }: { p: PresetText; note?: string }) => <button type="button" onClick={() => choose({ name: note || p.name !== 'Empty' ? p.name : '', description: p.description, base: p.base, is_template: false, team_context: p.team_context, skills: p.skills })} className="w-full rounded-xl border border-line p-4 text-left hover:bg-raise"><span className="font-medium">{p.name}</span>{note && <span className="ml-2 text-xs text-quiet">{note}</span>}<span className="block text-quiet">{p.description || (p.name === 'Empty' ? 'All of Veyra\'s skills, to change as you like.' : baseName[p.base])}</span></button>
  return <div className="space-y-2 overflow-y-auto p-6">{presets.filter((p) => p.is_template).map((p) => <Option key={p.id} p={p} note="Your template" />)}{templates.map((p) => <Option key={p.name} p={p} />)}</div>
}

const texts = (p: PresetText): PresetText => ({ name: p.name, description: p.description, base: p.base, is_template: p.is_template, team_context: p.team_context, skills: p.skills })

function Revisions({ preset }: { preset: SkillPreset }) {
  const { org } = useShell()
  const list = useGet<PresetRevision[]>(`/organizations/${org.id}/skill-preset-revisions?preset_id=${preset.id}`)
  return (
    <div className="overflow-y-auto"><Loaded query={list}>{(rows) => <Rows>{rows.map((r) => (
      <Row key={r.id} end={r.revision !== preset.revision && <Confirm small request={['PUT', `/skill-presets/${preset.id}`, { ...r.state.preset, assigned: preset.assigned, revision: preset.revision }]} success={`Revision ${r.revision} is back`} title={`Go back to revision ${r.revision}?`} text="It becomes the newest revision. Who gets the preset stays as it is now." action="Go back">Use this one</Confirm>}>
        <p className="font-medium">Revision {r.revision}{r.revision === preset.revision && <span className="ml-2 font-normal text-quiet">now</span>}</p><p className="text-quiet">{person(r.actor)}, <Ago t={r.created_at} /></p>
        <details className="mt-1 text-[13px] text-quiet"><summary className="cursor-pointer hover:text-ink">Contents</summary><pre className="mt-2 max-h-80 overflow-auto rounded-lg bg-raise p-3 font-mono text-xs whitespace-pre-wrap text-ink">{[r.state.preset.team_context && `About this team\n${r.state.preset.team_context}`, ...r.state.preset.skills.map((s) => `${s.skill_name}: ${modeName[s.mode]}${s.content ? `\n${s.content}` : ''}`)].filter(Boolean).join('\n\n') || 'As Veyra publishes the skills.'}</pre></details></Row>))}</Rows>}</Loaded></div>
  )
}

/** Looks through somebody else's eyes. */
function LookAs({ roles, members }: People) {
  const [who, setWho] = useState('')
  return <div className="overflow-y-auto"><div className="border-b border-line p-6"><Choice label="Show what this role or person gets" options={[...roles.map((r): [string, string] => [`role=${r.id}`, `${r.name} (role)`]), ...members.map((m): [string, string] => [`member=${m.user_id}`, m.email])]} value={who} onChange={setWho} /></div>{who && <Given key={who} who={who} />}</div>
}

function Presets() {
  const { org } = useShell()
  const list = useGet<SkillPreset[]>(`/organizations/${org.id}/skill-presets`)
  const library = useGet<PublishedSkill[]>('/skills').data ?? []
  const roles = useGet<Role[]>(`/roles?organization_id=${org.id}`).data ?? []
  const members = useGet<Member[]>(`/organizations/${org.id}/members`).data ?? []
  const all = { library, roles, members }
  const whom = (a: Assigned) => [a.everyone && 'everyone', ...a.roles.map((r) => roles.find((x) => x.id === r)?.name), ...a.members.map((m) => members.find((x) => x.user_id === m)?.email)].filter(Boolean).join(', ')
  const create = <Sheet wide keep title="Create preset" trigger={<Button small icon={Plus}>Create preset</Button>}><NewPreset presets={list.data ?? []} {...all} /></Sheet>
  return (
    <Panel flush title="Presets" action={<div className="flex gap-2"><Sheet wide title="What others get" trigger={<Button small icon={Eye}>View as</Button>}><LookAs {...all} /></Sheet>{create}</div>}>
      <Loaded query={list} empty={<Empty icon={Bot} title="No presets yet">A preset gives your members' agents the team's own instructions: turn skills off, add to them, or write new ones, for everyone, a role or a person.</Empty>}>{(rows) => <Rows>{rows.map((p) => (
        <Row key={p.id} end={<>
          <Sheet wide keep title={`Edit ${p.name}`} trigger={<Button small>Edit</Button>}><PresetForm id={p.id} revision={p.revision} start={texts(p)} assigned={p.assigned} {...all} /></Sheet>
          <Sheet wide title={`History of ${p.name}`} trigger={<Button small look="ghost" icon={History} aria-label={`History of ${p.name}`} />}><Revisions preset={p} /></Sheet>
          <Confirm small look="ghost" icon={Trash2} aria-label={`Delete ${p.name}`} request={['DELETE', `/skill-presets/${p.id}`]} success={`${p.name} deleted`} title={`Delete ${p.name}?`} text="Whoever had it gets the next one that applies, or Veyra's skills as they are." action="Delete preset" /></>}>
          <p className="flex flex-wrap items-center gap-2 font-medium">{p.name}{p.is_template && <Chip>Template</Chip>}</p>
          <p className="mt-0.5 text-quiet">{p.is_template ? 'For nobody' : `For ${whom(p.assigned) || 'nobody yet'}`}. {baseName[p.base]}{p.skills.length > 0 && `, ${p.skills.length} changed or added`}.</p><p className="text-[13px] text-quiet">Revision {p.revision}, <Ago t={p.updated_at} /></p>
        </Row>))}</Rows>}</Loaded>
    </Panel>
  )
}

/* Activity ------------------------------------------------------------------- */

const sources = { mcp: 'MCP server', skill: 'Skill', policy: 'Policy token' }

function Done({ a }: { a: AgentAction }) {
  const on = a.target && <> on {a.environment_id ? <Link className="link" to={`/environments/${a.environment_id}`}>{a.target}</Link> : a.target}</>
  if (a.action === 'load') return <>loaded the skill <span className="font-medium">{a.skill}</span></>
  return <>{a.denied ? 'was refused' : a.status >= 400 ? 'tried' : 'used'} <code className="font-mono text-xs">{a.action}</code>{on}{a.skill && <> for {a.skill}</>}</>
}

function Actions() {
  const { me, org } = useShell()
  const all = can(me, 'audit_logs.read', { organization_id: org.id })
  const [whose, setWhose] = useState<'all' | 'mine'>(all ? 'all' : 'mine')
  const [source, setSource] = useState<'' | AgentAction['source']>('')
  const [refused, setRefused] = useState(false)
  const [pages, setPages] = useState<(number | null)[]>([null])
  const before = pages.at(-1)
  const query = new URLSearchParams({ ...(whose === 'mine' && { mine: 'true' }), ...(source && { source }), ...(refused && { denied: 'true' }), ...(before && { before: `${before}` }) })
  const list = useGet<AgentAction[]>(`/organizations/${org.id}/agent-activity?${query}`, 15)
  const first = <T,>(set: (v: T) => void) => (v: T) => { set(v); setPages([null]) }
  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center gap-3">
        {all && <Segments label="Whose" value={whose} onChange={first(setWhose)} options={[['all', 'Everyone'], ['mine', 'Mine']]} />}
        <Segments label="Through" value={source} onChange={first(setSource)} options={[['', 'All'], ...Object.entries(sources)] as ['' | AgentAction['source'], string][]} />
        <label className="flex items-center gap-2"><input type="checkbox" className="accent-(--veyra-primary)" checked={refused} onChange={(e) => first(setRefused)(e.target.checked)} />Only refused</label>
      </div>
      <div className="panel"><Loaded query={list} empty={<Empty icon={Bot} title="Nothing yet">What agents look at and change appears here for 90 days. Repeated looks within a minute count once.</Empty>}>{(rows) => <Rows>{rows.map((a) => (
        <Row key={a.id} end={<><Chip>{sources[a.source]}</Chip><span className="text-quiet"><Ago t={a.created_at} /></span></>}>
          <div className="flex items-start gap-3"><Avatar name={person(a.actor)} /><div className="min-w-0"><p className="wrap-anywhere"><span className="font-medium">{person(a.actor)}</span> <Done a={a} /></p>{a.message && <p className={cx('text-[13px]', a.denied ? 'text-bad' : 'text-quiet')}>{a.message}</p>}</div></div></Row>))}</Rows>}</Loaded></div>
      <div className="flex gap-2">{pages.length > 1 && <Button onClick={() => setPages(pages.slice(0, -1))}>Newer</Button>}{list.data?.[99] && <Button onClick={() => setPages([...pages, list.data![99].id])}>Older</Button>}</div>
      <p className="text-[13px] text-quiet">Which skill an agent follows is what the agent says. Nobody checks that.</p>
    </div>
  )
}

/* Policy tokens --------------------------------------------------------------- */

function Try({ role, policy }: { role: string; policy: string }) {
  const { org } = useShell()
  const [v, bind] = useFields({ method: 'GET', path: '/environments/', body: '' })
  const [wrong, setWrong] = useState(false)
  const ask = useAct<{ allowed: boolean; veyra_metadata: Record<string, string | null> }>()
  const send = () => {
    let body: unknown = null
    try { body = v.body.trim() ? JSON.parse(v.body) : null; setWrong(false) } catch { setWrong(true); return }
    ask.mutate(['POST', `/organizations/${org.id}/policy-tokens/check`, { role_id: role, policy, method: v.method, path: v.path.trim(), body }])
  }
  const known = Object.entries(ask.data?.veyra_metadata ?? {}).filter(([, x]) => x)
  return (
    <details className="rounded-xl border border-line p-4"><summary className="cursor-pointer font-medium">Try the policy on a request</summary>
      <div className="mt-4 space-y-4">
        <Segments label="Method" value={v.method} onChange={bind('method').onChange} options={['GET', 'POST', 'PUT', 'PATCH', 'DELETE'].map((m) => [m, m])} />
        <Text optional label="Path" hint="Below /api/v1, with the id of something that exists." placeholder="/environments/ID/deploy" {...bind('path')} />
        {v.method !== 'GET' && <Text area optional label="JSON that is sent" {...bind('body')} />}
        {wrong && <p role="alert" className="text-bad">That is not JSON.</p>}
        <Problem error={ask.error} />
        {ask.data && <div role="status" className={cx('rounded-lg px-3.5 py-2.5', ask.data.allowed ? 'bg-ok-soft text-ok' : 'bg-warn-soft')}><p className="font-medium">{ask.data.allowed ? 'The policy allows it. The role must allow it too.' : 'The policy refuses it.'}</p>
          <p className="mt-1 font-mono text-xs break-all">{known.length ? known.map(([k, x]) => `${k} = ${x}`).join('\n') : 'It was told nothing about the target.'}</p></div>}
        <Button small disabled={!role} busy={ask.isPending} onClick={send}>Try</Button>
      </div>
    </details>
  )
}

function PolicyForm({ roles }: { roles: Role[] }) {
  const { org } = useShell()
  const { projects } = useCatalog(org.id)
  const [v, bind] = useFields({ name: '', description: '', role_id: '', policy: 'default allow := false\n\n', expires_in: '90d' })
  const [project, setProject] = useState('')
  const ready = policies(project || projects[0]?.id || '00000000-0000-0000-0000-000000000000')
  return (
    <Form<{ token: string }> request={['POST', `/organizations/${org.id}/policy-tokens`, v]} submit="Create token" success="Token created"
      result={(r) => <><p>Copy this now. The token will not be shown again.</p><Step note="For the command line" text={`export VEYRA_API_URL=${location.origin}\nexport VEYRA_TOKEN=${r.token}`} /><Step note="For the MCP server, as a header" text={`Authorization: Bearer ${r.token}`} /></>}>
      <Text label="Name" placeholder="nightly-triage" autoFocus {...bind('name')} />
      <Text label="What it is for" optional {...bind('description')} />
      <Choice label="Role" options={roles.filter((r) => r.name !== 'Owner').map((r) => [r.id, r.name])} hint="The most it can ever do. Managing people, roles and clusters is always left out." {...bind('role_id')} />
      {projects.length > 0 && <Choice label="Project for the examples" options={projects.map((p) => [p.id, p.name])} value={project || projects[0].id} onChange={setProject} />}
      <div className="space-y-1.5"><p className="font-medium">Start the policy from</p><div className="flex flex-wrap gap-1.5">{Object.entries(ready).map(([name, text]) => <button key={name} type="button" onClick={() => bind('policy').onChange(text)} className={cx('rounded-full border px-2.5 py-1 text-xs', v.policy === text ? 'border-accent bg-accent-soft text-accent' : 'border-line text-quiet hover:text-ink')}>{name}</button>)}</div></div>
      <Text area label="Policy" hint="Rego, without a package line. A request passes only if allow is true. It cannot be changed later." {...bind('policy')} />
      <Try role={v.role_id} policy={v.policy} />
      <Text label="Valid for" hint="At most 365d." {...bind('expires_in')} />
    </Form>
  )
}

function PolicyTokens() {
  const { org } = useShell()
  const list = useGet<PolicyToken[]>(`/organizations/${org.id}/policy-tokens`)
  const roles = useGet<Role[]>(`/roles?organization_id=${org.id}`).data ?? []
  return (
    <Panel flush title="Policy tokens" action={<Sheet wide keep title="Create policy token" trigger={<Button small icon={Plus}>Create token</Button>}><PolicyForm roles={roles} /></Sheet>}>
      <Loaded query={list} empty={<Empty icon={KeyRound} title="No policy tokens">For an agent or script that works without a person. A role bounds what it can do, and a policy judges every request.</Empty>}>{(rows) => <Rows>{rows.map((t) => (
        <Row key={t.id} end={<Confirm small request={['DELETE', `/policy-tokens/${t.id}`]} success="Token revoked" title={`Revoke ${t.name}?`} text="Anything using it stops working at once." action="Revoke token">Revoke</Confirm>}>
          <p className="font-medium">{t.name}</p><p className="mt-0.5 text-quiet">{t.description && `${t.description} `}{roles.find((r) => r.id === t.role_id)?.name}, made by {person(t.created_by)}.</p>
          <p className="text-[13px] text-quiet">Ends {when(t.expires_at)}. {t.last_used_at ? <>Used <Ago t={t.last_used_at} /></> : 'Never used'}.</p>
          <details className="mt-1 text-[13px] text-quiet"><summary className="cursor-pointer hover:text-ink">Policy</summary><pre className="mt-2 overflow-auto rounded-lg bg-raise p-3 font-mono text-xs whitespace-pre-wrap text-ink">{t.policy}</pre></details>
        </Row>))}</Rows>}</Loaded>
    </Panel>
  )
}

/* MCP access ------------------------------------------------------------------ */

const reach: ['off' | 'read' | 'write', string, string][] = [
  ['off', 'Off', 'Agents see nothing of this organization through the MCP server.'],
  ['read', 'Only look', 'Agents see what their person can see. This is the default.'],
  ['write', 'Look and make changes', 'Agents can also deploy, restart, stop and delete environments, if their person chose that when connecting and has the role for it.'],
]

function McpAccess() {
  const { org } = useShell()
  const [v, set] = useState(org.agent_access)
  return (
    <Panel title="What agents may do through the MCP server"><div className="max-w-2xl"><Form request={['PATCH', `/organizations/${org.id}`, { agent_access: v }]} submit="Save" success="Saved">
      <fieldset className="space-y-2"><legend className="sr-only">Access</legend>{reach.map(([key, title, text]) => (
        <label key={key} className={cx('flex cursor-pointer gap-3 rounded-lg border p-3.5', v === key ? 'border-accent bg-accent-soft' : 'border-line hover:bg-raise')}>
          <input type="radio" name="access" className="mt-1 accent-(--veyra-primary)" checked={v === key} onChange={() => set(key)} /><span><span className="font-medium">{title}</span><span className="block text-quiet">{text}</span></span></label>))}</fieldset>
      <p className="text-quiet">Managing people, roles and clusters is never possible this way. The command line and policy tokens outside the MCP server are not affected.</p>
    </Form></div></Panel>
  )
}

export function Agents() {
  const { me, org } = useShell()
  const at = { organization_id: org.id }
  const admin = can(me, 'organization.update', at)
  return (
    <Page title="Agents" text="Let coding agents use Veyra, on your terms." actions={<Sheet wide title="Connect an agent" trigger={<Button look="main" icon={Plug}>Connect an agent</Button>}><Connect /></Sheet>}>
      <Tabs tabs={[
        ['Skills', <div className="space-y-6">{admin && <Presets />}<Panel flush title="What your agent gets"><Given /></Panel></div>],
        ['Activity', <Actions />],
        can(me, 'rbac.roles.manage', at) && ['Policy tokens', <PolicyTokens />],
        admin && ['MCP access', <McpAccess key={org.id} />],
      ]} />
    </Page>
  )
}
