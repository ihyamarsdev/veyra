import { ExternalLink, Plus, Search, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { Link } from 'react-router'
import { can, useBlueprints, useCatalog, useGet, type Application, type Environment } from '../api'
import { BranchIcon, ClockIcon } from '../icons'
import { CloneForm } from './clone'
import { Many, type Doing } from './many'
import { Button, Choice, Duration, Empty, Form, Life, Loaded, Page, Segments, Sheet, Status, Text, alive, endsSoon, isBusy, isFailed, short, slugify, source, useFields, useShell, buttonClass } from '../ui'

type Picking = { chosen: Set<string>; may: (e: Environment) => boolean; toggle: (id: string) => void }

/** Rows of environments. `apps` supplies names; without it the repository is shown. With `picking`, rows can be chosen. */
export function EnvironmentList({ rows, apps, picking }: { rows: Environment[]; apps?: Application[]; picking?: Picking }) {
  return (
    <ul className="divide-y divide-line">
      {rows.map((e) => (
        <li key={e.id} className="appear group relative grid grid-cols-[1fr_auto] items-center gap-x-6 gap-y-3 px-5 py-4 transition-colors hover:bg-raise/50 md:grid-cols-[minmax(0,1.5fr)_7.5rem_minmax(0,1fr)_2.25rem]">
          <div className="flex min-w-0 items-center gap-4">
            {picking && <input type="checkbox" aria-label={`Select ${e.name}`} disabled={!picking.may(e)} checked={picking.may(e) && picking.chosen.has(e.id)} onChange={() => picking.toggle(e.id)} className="relative z-10 size-4 shrink-0 cursor-pointer accent-accent disabled:cursor-default disabled:opacity-30" />}
            <div className="min-w-0">{/* The link covers the row; the preview button sits above it. */}
            <Link to={`/environments/${e.id}`} className="font-semibold after:absolute after:inset-0">{e.name}</Link>
            <p className="mt-0.5 flex min-w-0 items-center gap-1.5 truncate text-quiet">
              <span className="shrink-0">{apps?.find((a) => a.id === e.application_id)?.name ?? e.github_repository}</span>
              <BranchIcon size={13} className="ml-1 shrink-0" /><span className="truncate">{e.source_branch}</span>
              {e.source_commit_sha && <span className="shrink-0 font-mono text-xs">{short(e.source_commit_sha)}</span>}
            </p></div>
          </div>
          <div className="justify-self-end md:justify-self-start"><Status value={e.status} /></div>
          <div className="col-span-1 min-w-0"><Life env={e} /></div>
          <div className="justify-self-end">{e.status === 'ready' && e.preview_url && <a href={e.preview_url} target="_blank" rel="noreferrer" aria-label={`Open the preview of ${e.name}`} title="Open preview" className={`relative ${buttonClass('plain', true)} aspect-square !px-0`}><ExternalLink size={15} /></a>}</div>
        </li>
      ))}
    </ul>
  )
}

export function NewEnvironment({ apps, trigger }: { apps: Application[]; trigger?: React.ReactNode }) {
  return <Sheet title="New environment" text="Runs a branch on its own address until its time is up." trigger={trigger ?? <Button look="main" icon={Plus}>New environment</Button>}><NewEnvironmentForm apps={apps} /></Sheet>
}

function NewEnvironmentForm({ apps }: { apps: Application[] }) {
  const { me, org } = useShell()
  const { projects } = useCatalog(org.id)
  const [from, setFrom] = useState('')
  const published = useBlueprints(projects).data.filter((b) => b.latest_version > 0 && apps.some((a) => a.id === b.application_id) && can(me, 'blueprint.clone', { ...b, id: undefined }))
  const blueprint = published.find((b) => b.id === from)
  const source = published.length > 0 && <Choice label="Contents" optional none="The application alone" options={published.map((b) => [b.id, `Blueprint ${b.name}`])} value={from} onChange={setFrom} />
  return blueprint ? <CloneForm blueprint={blueprint} before={source} /> : <Single apps={apps} before={source} />
}

function Single({ apps, before }: { apps: Application[]; before: React.ReactNode }) {
  const [v, bind] = useFields({ app: apps.length === 1 ? apps[0].id : '', name: '', branch: '', commit_sha: '', ttl: '' })
  const app = apps.find((a) => a.id === v.app)
  const body = { name: slugify(v.name), branch: v.branch || undefined, commit_sha: v.commit_sha || undefined, ttl: v.ttl || undefined }
  return (
    <Form request={['POST', `/applications/${v.app}/environments`, body]} submit="Create environment" success={`${body.name} is on its way`}>
      {before}
      {apps.length > 1 && <Choice label="Application" options={apps.map((a) => [a.id, a.name])} {...bind('app')} />}
      <Text label="Name" autoFocus placeholder="qa-checkout" hint={v.name && slugify(v.name) !== v.name ? `Will be called ${slugify(v.name)}` : 'Appears in the preview address.'} {...bind('name')} />
      <Text label="Branch" optional placeholder={app?.default_branch ?? 'main'} {...bind('branch')} />
      <Text label="Commit" optional placeholder="Newest on the branch" hint="The full hash, if you need an exact version." {...bind('commit_sha')} />
      <Duration label="Keep it for" optional hint="Uses the application's normal time when empty." {...bind('ttl')} />
    </Form>
  )
}

type Filter = 'all' | 'ready' | 'busy' | 'failed' | 'soon'
export const filters: Record<Filter, (e: Environment) => boolean> = {
  all: () => true, ready: (e) => e.status === 'ready', busy: (e) => isBusy(e.status), failed: (e) => isFailed(e.status), soon: (e) => endsSoon(e),
}

export function Environments() {
  const { me, org } = useShell()
  const { apps } = useCatalog(org.id)
  const [filter, setFilter] = useState<Filter>((new URLSearchParams(location.search).get('show') as Filter) || 'all')
  const [text, setText] = useState('')
  const [chosen, choose] = useState(new Set<string>())
  const [doing, setDoing] = useState<Doing | null>(null)
  const list = useGet<Environment[]>(`/environments?organization_id=${org.id}`, 4)
  const all = list.data ?? []
  const label = (name: string, f: Filter) => <>{name} <span className="ml-0.5 text-quiet tabular-nums">{all.filter(filters[f]).length}</span></>
  const creatable = apps.filter((a) => can(me, 'environment.create', { ...a, application_id: a.id, id: undefined }))
  const found = (e: Environment) => [e.name, e.source_branch, e.github_repository, source(e), apps.find((a) => a.id === e.application_id)?.name].join(' ').toLowerCase().includes(text.trim().toLowerCase())
  const rows = all.filter(filters[filter] ?? filters.all).filter(found).sort((a, b) => Number(alive(b)) - Number(alive(a)) || a.expires_at.localeCompare(b.expires_at))
  const mayDelete = (e: Environment) => alive(e) && can(me, 'environment.delete', e), mayExtend = (e: Environment) => alive(e) && can(me, 'environment.ttl.extend', e)
  const may = (e: Environment) => mayDelete(e) || mayExtend(e)
  // Only what is on screen: nobody should delete what a filter hides.
  const open = rows.filter(may), picked = open.filter((e) => chosen.has(e.id))
  const toggle = (id: string) => choose((old) => { const next = new Set(old); if (!next.delete(id)) next.add(id); return next })
  return (
    <Page title="Environments" text="Soonest to end first." actions={creatable.length > 0 && <NewEnvironment apps={creatable} />}>
      <div className="mb-4 flex flex-wrap items-center gap-3">
        <Segments label="Show" value={filter} onChange={setFilter} options={[['all', label('All', 'all')], ['ready', label('Ready', 'ready')], ['busy', label('In progress', 'busy')], ['failed', label('Failed', 'failed')], ['soon', label('Ending soon', 'soon')]]} />
        <label className="relative min-w-48 flex-1 sm:max-w-xs"><Search size={15} className="absolute top-2.5 left-3 text-quiet" /><span className="sr-only">Search environments</span><input type="search" className="input pl-9" placeholder="Name, branch or application" value={text} onChange={(e) => setText(e.target.value)} /></label>
      </div>
      {/* Outside the list, so that it stays open while the environments it is about disappear. */}
      <Sheet keep open={!!doing} onOpen={(o) => { if (!o) setDoing(null) }} title={doing?.what === 'delete' ? 'Delete environments' : 'Change time'}>{doing && <Many doing={doing} close={() => { setDoing(null); choose(new Set()) }} />}</Sheet>
      <div className="panel overflow-hidden">
        {open.length > 1 && <div className="flex min-h-[53px] flex-wrap items-center gap-x-4 gap-y-2 border-b border-line px-5 py-2.5">
          <label className="flex cursor-pointer items-center gap-4"><input type="checkbox" className="size-4 accent-accent" checked={picked.length === open.length} ref={(box) => { if (box) box.indeterminate = picked.length > 0 && picked.length < open.length }} onChange={() => choose(new Set(picked.length === open.length ? [] : open.map((e) => e.id)))} /><span aria-live="polite" className={picked.length ? 'font-medium' : 'text-quiet'}>{picked.length ? `${picked.length} selected` : 'Select all'}</span></label>
          {picked.length > 0 && <div className="ml-auto flex gap-2">{picked.every(mayExtend) && <Button small icon={ClockIcon} onClick={() => setDoing({ what: 'extend', envs: picked })}>Extend</Button>}{picked.every(mayDelete) && <Button small look="danger" icon={Trash2} onClick={() => setDoing({ what: 'delete', envs: picked })}>Delete</Button>}</div>}
        </div>}
        <Loaded query={list}>{() => rows.length ? <EnvironmentList rows={rows} apps={apps} picking={open.length > 1 ? { chosen, may, toggle } : undefined} /> : all.length ? <Empty icon={Search} title="Nothing matches">Try another filter or search.</Empty>
          : <Empty art="environments" title="Nothing is running" action={creatable.length > 0 && <NewEnvironment apps={creatable} />}>Open a pull request, push to a branch your application includes, or create one by hand.</Empty>}</Loaded>
      </div>
    </Page>
  )
}
