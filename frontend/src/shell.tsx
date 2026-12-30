import { Activity, Box, Check, ChevronsUpDown, FolderGit2, KeyRound, LayoutDashboard, Layers, LogOut, Moon, Plus, Search, Server, Settings2, Sun, Terminal } from 'lucide-react'
import { Dialog, DropdownMenu as Menu } from 'radix-ui'
import { useEffect, useState, type ReactNode } from 'react'
import { Link, NavLink, Outlet, useLocation, useNavigate } from 'react-router'
import { can, call, useBlueprints, useCatalog, useGet, type Blueprint, type Environment, type Me, type Org } from './api'
import { EnvironmentIcon, RbacIcon, type Icon } from './icons'
import { Password, SignIn } from './pages/signin'
import { Avatar, Button, Empty, Form, Mark, Problem, Sheet, Text, alive, cx, slugify, useFields } from './ui'

const dark = () => (localStorage.getItem('theme') ?? (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light')) === 'dark'
const paint = () => { document.documentElement.dataset.theme = dark() ? 'dark' : 'light' }
paint()

function NewOrganization() {
  const [v, bind] = useFields({ name: '', slug: null as string | null })
  const slug = v.slug ?? slugify(v.name)
  return (
    <Form<Org> request={['POST', '/organizations', { name: v.name, slug }]} submit="Create organization" success={`${v.name} created`}>
      <Text label="Name" autoFocus {...bind('name')} />
      <Text label="Short name" hint="Part of every Kubernetes namespace. Cannot be changed later." value={slug} onChange={bind('slug').onChange} />
    </Form>
  )
}

function ChangePassword() {
  const [v, bind] = useFields({ current: '', new: '' })
  return (
    <Form request={['POST', '/me/password', v]} submit="Change password" success="Password changed. Other sessions were signed out.">
      <Password label="Current password" autoFocus value={v.current} onText={bind('current').onChange} />
      <Password label="New password" fresh value={v.new} onText={bind('new').onChange} />
    </Form>
  )
}

type Page = [to: string, label: string, icon: Icon, visible: boolean]
const pages = (me: Me, org: Org): Page[] => {
  const at = { organization_id: org.id }
  return ([
    ['/', 'Overview', LayoutDashboard, true],
    ['/environments', 'Environments', EnvironmentIcon, true],
    ['/blueprints', 'Blueprints', Layers, true],
    ['/projects', 'Projects', FolderGit2, true],
    ['/clusters', 'Clusters', Server, can(me, 'cluster.read', at)],
    ['/access', 'Access', RbacIcon, can(me, 'rbac.roles.manage', at)],
    ['/audit', 'Activity', Activity, can(me, 'audit_logs.read', at)],
    ['/settings', 'Settings', Settings2, can(me, 'organization.update', at)],
  ] as Page[]).filter((p) => p[3])
}

type Entry = { to: string; label: string; detail?: string; on?: boolean }
const Slash = () => <span aria-hidden className="text-lg text-outline">/</span>

/** One step of the address in the header, which also switches to its siblings. */
function Crumb({ label, name, icon: Icon, entries, accent, className }: { label: string; name: string; icon?: Icon; entries: Entry[]; accent?: boolean; className?: string }) {
  return (
    <Menu.Root>
      <Menu.Trigger aria-label={label} className={cx('crumb', accent && 'border border-accent/20 bg-accent-soft text-accent hover:bg-accent-soft', className)}>{Icon && <Icon size={15} className="shrink-0" />}<span className="truncate">{name}</span><ChevronsUpDown size={13} className="shrink-0 opacity-60" /></Menu.Trigger>
      <Menu.Portal><Menu.Content align="start" sideOffset={6} className="menu max-h-[70vh] overflow-auto">
        {entries.map((e) => <Menu.Item key={e.to} asChild><Link to={e.to} className="menu-item"><span className="min-w-0 flex-1 truncate">{e.label}</span>{e.detail && <span className="text-xs text-quiet">{e.detail}</span>}{e.on && <Check size={15} className="text-accent" />}</Link></Menu.Item>)}
      </Menu.Content></Menu.Portal>
    </Menu.Root>
  )
}

/** Follows the address: the project, then the environment or blueprint that is open. */
function Crumbs({ org }: { org: Org }) {
  const [, kind, id] = useLocation().pathname.split('/')
  const { projects, apps } = useCatalog(org.id)
  const blueprints = useBlueprints(projects)
  const envs = useGet<Environment[]>(`/environments?organization_id=${org.id}`)
  const env = kind === 'environments' ? envs.data?.find((e) => e.id === id) : undefined
  const blueprint = kind === 'blueprints' ? blueprints.data.find((b) => b.id === id) : undefined
  const project = projects.find((p) => p.id === (env?.project_id ?? blueprint?.project_id ?? (kind === 'projects' ? id : kind === 'applications' ? apps.find((a) => a.id === id)?.project_id : undefined)))
  const live = envs.data?.filter((e) => e.project_id === project?.id && !e.status.startsWith('delet')) ?? []
  return (
    <>
      {projects.length > 0 && <><span className={cx('contents', project && (env || blueprint) && 'max-sm:hidden')}><Slash /></span><Crumb label="Switch project" icon={Box} name={project?.name ?? 'All projects'} className={project && (env || blueprint) ? 'max-sm:hidden' : ''}
        entries={[{ to: '/projects', label: 'All projects', on: !project }, ...projects.map((p) => ({ to: `/projects/${p.id}`, label: p.name, on: p.id === project?.id }))]} /></>}
      {env && <><Slash /><Crumb accent label="Switch environment" icon={EnvironmentIcon} name={env.name} entries={live.map((e) => ({ to: `/environments/${e.id}`, label: e.name, detail: e.source_branch, on: e.id === env.id }))} /></>}
      {blueprint && <><Slash /><Crumb accent label="Switch blueprint" icon={Layers} name={blueprint.name} entries={blueprints.data.filter((b) => b.project_id === blueprint.project_id).map((b) => ({ to: `/blueprints/${b.id}`, label: b.name, on: b.id === blueprint.id }))} /></>}
    </>
  )
}

function Finder({ me, org, done }: { me: Me; org: Org; done: () => void }) {
  const go = useNavigate()
  const [text, setText] = useState('')
  const { projects, apps } = useCatalog(org.id)
  const blueprints = useBlueprints(projects)
  const envs = useGet<Environment[]>(`/environments?organization_id=${org.id}`)
  const project = (x: Environment | Blueprint) => projects.find((p) => p.id === x.project_id)?.name
  const all: Entry[] = [
    ...pages(me, org).map(([to, label]) => ({ to, label, detail: 'Page' })),
    ...(envs.data ?? []).map((e) => ({ to: `/environments/${e.id}`, label: e.name, detail: `Environment · ${project(e) ?? e.github_repository}` })),
    ...blueprints.data.map((b) => ({ to: `/blueprints/${b.id}`, label: b.name, detail: `Blueprint · ${project(b)}` })),
    ...projects.map((p) => ({ to: `/projects/${p.id}`, label: p.name, detail: 'Project' })),
    ...apps.map((a) => ({ to: `/applications/${a.id}`, label: a.name, detail: 'Application' })),
  ]
  const found = all.filter((e) => `${e.label} ${e.detail}`.toLowerCase().includes(text.trim().toLowerCase())).slice(0, 12)
  const open = (to: string) => { go(to); done() }
  return (
    <form onSubmit={(e) => { e.preventDefault(); if (found[0]) open(found[0].to) }}>
      <div className="flex items-center gap-3 border-b border-line px-4"><Search size={16} className="text-quiet" /><input autoFocus aria-label="Search" placeholder="Go to an environment, blueprint or page" className="h-12 flex-1 bg-transparent outline-none placeholder:text-quiet" value={text} onChange={(e) => setText(e.target.value)} /></div>
      <ul className="max-h-[50vh] overflow-auto p-1.5">{found.map((e) => <li key={e.to}><button type="button" onClick={() => open(e.to)} className="menu-item text-left hover:bg-raise focus:bg-raise"><span className="flex-1 truncate font-medium">{e.label}</span><span className="text-xs text-quiet">{e.detail}</span></button></li>)}
        {!found.length && <li className="px-3 py-6 text-center text-quiet">Nothing matches.</li>}</ul>
    </form>
  )
}

function Account({ me }: { me: Me }) {
  const [isDark, setDark] = useState(dark)
  const theme = () => { localStorage.setItem('theme', isDark ? 'light' : 'dark'); paint(); setDark(!isDark) }
  return (
    <Menu.Root>
      <Menu.Trigger aria-label="Account" className="shrink-0 rounded-full"><Avatar name={me.name} /></Menu.Trigger>
      <Menu.Portal><Menu.Content align="end" sideOffset={8} className="menu">
        <p className="px-2.5 py-2 font-medium">{me.name}</p><Menu.Separator className="my-1 h-px bg-line" />
        <Menu.Item className="menu-item" onSelect={(e) => { e.preventDefault(); theme() }}>{isDark ? <Sun size={15} /> : <Moon size={15} />}{isDark ? 'Light theme' : 'Dark theme'}</Menu.Item>
        {me.has_password && <Sheet title="Change password" trigger={<Menu.Item className="menu-item" onSelect={(e) => e.preventDefault()}><KeyRound size={15} />Change password</Menu.Item>}><ChangePassword /></Sheet>}
        <Menu.Item className="menu-item" asChild><Link to="/device"><Terminal size={15} />Terminals</Link></Menu.Item>
        <Menu.Item className="menu-item" onSelect={() => call('POST', '/auth/logout').finally(() => location.assign('/'))}><LogOut size={15} />Sign out</Menu.Item>
      </Menu.Content></Menu.Portal>
    </Menu.Root>
  )
}

function Organizations({ org, orgs, choose }: { org: Org; orgs: Org[]; choose: (id: string) => void }) {
  return (
    <Menu.Root>
      <Menu.Trigger aria-label="Switch organization" className="crumb max-md:hidden"><span className="truncate">{org.name}</span><ChevronsUpDown size={13} className="shrink-0 opacity-60" /></Menu.Trigger>
      <Menu.Portal><Menu.Content align="start" sideOffset={6} className="menu">
        {orgs.map((o) => <Menu.Item key={o.id} className="menu-item" onSelect={() => choose(o.id)}><span className="flex-1">{o.name}</span>{o.id === org.id && <Check size={15} className="text-accent" />}</Menu.Item>)}
        <Menu.Separator className="my-1 h-px bg-line" />
        <Sheet title="Create organization" trigger={<Menu.Item className="menu-item" onSelect={(e) => e.preventDefault()}><Plus size={15} />Create organization</Menu.Item>}><NewOrganization /></Sheet>
      </Menu.Content></Menu.Portal>
    </Menu.Root>
  )
}

function Rail({ me, org }: { me: Me; org: Org }): ReactNode {
  return (
    <nav aria-label="Main" className="fixed inset-x-0 bottom-0 z-30 flex gap-1 overflow-x-auto border-t border-line bg-panel p-1.5 md:inset-x-auto md:top-[62px] md:bottom-0 md:left-0 md:w-16 md:flex-col md:items-center md:overflow-visible md:border-t-0 md:border-r md:py-3">
      {pages(me, org).map(([to, label, Icon]) => (
        <NavLink key={to} to={to} end={to === '/'} aria-label={label} className="rail-item group max-md:mx-auto"><Icon size={19} />
          <span aria-hidden className="pointer-events-none absolute left-12 z-40 hidden rounded-md border border-outline bg-panel px-2.5 py-1.5 text-xs whitespace-nowrap text-ink shadow-lg md:group-hover:block md:group-focus-visible:block">{label}</span></NavLink>))}
    </nav>
  )
}

/** Tells people about their own environments that have less than an hour left. */
function Ending({ me, org }: { me: Me; org: Org }) {
  const at = useLocation().pathname
  const mine = (useGet<Environment[]>(`/environments?organization_id=${org.id}`, 60).data ?? [])
    .filter((e) => alive(e) && e.created_by === `user:${me.name}` && +new Date(e.expires_at) - Date.now() < 3_600_000 && at !== `/environments/${e.id}`)
  if (!mine.length) return null
  return <p role="status" className="appear border-b border-line bg-warn-soft px-4 py-2.5 text-center">{mine.length === 1 ? <>Your environment <Link className="link" to={`/environments/${mine[0].id}`}>{mine[0].name}</Link> ends within the hour.</> : <>{mine.length} of your environments end within the hour. <Link className="link" to="/environments?show=soon">See them</Link></>}</p>
}

export function Shell() {
  const me = useGet<Me>('/me')
  const orgs = useGet<Org[]>(me.data ? '/organizations' : null)
  const [chosen, setChosen] = useState(localStorage.getItem('organization'))
  const [finding, setFinding] = useState(false)
  const go = useNavigate()
  useEffect(() => {
    const key = (e: KeyboardEvent) => { if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') { e.preventDefault(); setFinding((o) => !o) } }
    addEventListener('keydown', key)
    return () => removeEventListener('keydown', key)
  }, [])

  if (me.error?.status === 401) return <SignIn />
  if (me.error || orgs.error) return <main className="p-8"><Problem error={me.error ?? orgs.error} /></main>
  if (!me.data || !orgs.data) return null
  const org = orgs.data.find((o) => o.id === chosen) ?? orgs.data[0]
  if (!org) {
    return (
      <main className="grid min-h-screen place-items-center p-6"><div className="panel max-w-lg">
        <Empty art="environments" title="Start with an organization" action={<Sheet title="Create organization" trigger={<Button look="main" icon={Plus}>Create organization</Button>}><NewOrganization /></Sheet>}>
          It holds your projects, clusters and people. If your team already has one, ask an administrator to add {me.data.name}.
        </Empty></div></main>
    )
  }
  const choose = (id: string) => { localStorage.setItem('organization', id); setChosen(id); go('/') }
  return (
    <div className="min-h-screen pt-[62px] pb-14 md:pb-0 md:pl-16">
      <header className="fixed inset-x-0 top-0 z-30 flex h-[62px] items-center gap-1 border-b border-line bg-panel px-3 sm:gap-1.5 md:pr-4">
        <Link to="/" aria-label="Veyra, overview" className="mr-1 flex shrink-0 items-center gap-1.5 text-xl font-bold tracking-tighter"><Mark /><span className="max-sm:hidden">veyra</span></Link>
        <span className="contents max-md:hidden"><Slash /></span>
        <Organizations org={org} orgs={orgs.data} choose={choose} />
        <Crumbs key={org.id} org={org} />
        <button type="button" onClick={() => setFinding(true)} aria-label="Search" className="ml-auto flex h-9 shrink-0 items-center gap-2 rounded-lg border border-line bg-bg px-2.5 text-quiet hover:text-ink lg:w-52"><Search size={15} /><span className="flex-1 text-left max-lg:hidden">Search</span><kbd className="rounded border border-line px-1.5 text-[11px] max-lg:hidden">Ctrl K</kbd></button>
        <Account me={me.data} />
      </header>
      <Rail me={me.data} org={org} />
      <Dialog.Root open={finding} onOpenChange={setFinding}><Dialog.Portal><Dialog.Overlay className="veil fixed inset-0 z-40 bg-black/45" />
        <Dialog.Content aria-describedby={undefined} className="dialog fixed top-[14vh] left-1/2 z-50 w-[min(34rem,94vw)] -translate-x-1/2 overflow-hidden rounded-2xl border border-outline bg-panel shadow-2xl"><Dialog.Title className="sr-only">Search</Dialog.Title><Finder me={me.data} org={org} done={() => setFinding(false)} /></Dialog.Content></Dialog.Portal></Dialog.Root>
      <Ending me={me.data} org={org} />
      <main key={org.id}><Outlet context={{ me: me.data, org }} /></main>
    </div>
  )
}
