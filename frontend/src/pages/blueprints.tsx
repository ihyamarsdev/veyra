import { ArrowLeft, ArrowRight, ChevronRight, Copy, GripVertical, Layers, Pencil, Plus, Star, Trash2, TriangleAlert, Upload, X } from 'lucide-react'
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type PointerEvent, type ReactNode } from 'react'
import { Link, useNavigate, useParams, useSearchParams } from 'react-router'
import { toast } from 'sonner'
import { useQuery } from '@tanstack/react-query'
import { call, can, useAct, useBlueprints, useCatalog, useGet, type Application, type Blueprint, type BlueprintVersion, type Finding, type Project } from '../api'
import { Canvas } from '../canvas'
import { put, reorder } from '../edit'
import { CloneForm } from './clone'
import { Parameters } from './parameters'
import { Changes, CompareVersions } from './compare'
import { AddService, ServiceActions, SettingsForm, StageForm, saving } from './service'
import { dependsOn, engines, graph, runsAt, imageName, starter, filesOf, variablesOf, volumesOf, type Service, type Spec } from '../spec'
import { Act, Ago, Button, Chip, Choice, Confirm, Empty, Form, Loaded, Page, Problem, Row, Rows, Sheet, Skeleton, Text, Unavailable, cx, person, slugify, useFields, useShell } from '../ui'

const target = (b: Blueprint) => ({ organization_id: b.organization_id, project_id: b.project_id, application_id: b.application_id })

function NewBlueprint({ apps, projects }: { apps: Application[]; projects: Project[] }) {
  const [v, bind] = useFields({ name: '', slug: null as string | null, app: apps.length === 1 ? apps[0].id : '', start: 'starter' })
  const app = apps.find((a) => a.id === v.app)
  const slug = v.slug ?? slugify(v.name)
  // Service names must start with a letter and stay short, which an application's need not.
  const name = (app?.slug ?? 'app').replace(/^[^a-z]+/, '').slice(0, 30).replace(/-$/, '') || 'app'
  return (
    <Form request={['POST', `/projects/${app?.project_id}/blueprints`, { name: v.name, slug, application_id: v.app, spec: v.start === 'starter' ? starter(name) : undefined }]} submit="Create blueprint" success={`${v.name} created`}>
      <Text label="Name" autoFocus placeholder="Default" {...bind('name')} />
      <Text label="Short name" hint="Used by workflows. Cannot be changed later." value={slug} onChange={bind('slug').onChange} />
      <Choice label="Application" hint="Its branches and pull requests will get these environments." options={apps.map((a) => [a.id, projects.length > 1 ? `${a.name} in ${projects.find((p) => p.id === a.project_id)?.name}` : a.name])} {...bind('app')} />
      <Choice label="Start with" options={[['starter', 'Application, PostgreSQL and a migration'], ['empty', 'Nothing']]} {...bind('start')} />
    </Form>
  )
}

export function Blueprints() {
  const { me, org } = useShell()
  const { projects, apps, loading, error } = useCatalog(org.id)
  const list = useBlueprints(projects)
  const usable = apps.filter((a) => can(me, 'blueprint.create', { ...a, application_id: a.id, id: undefined }))
  const add = usable.length > 0 && <Sheet title="New blueprint" trigger={<Button look="main" icon={Plus}>New blueprint</Button>}><NewBlueprint apps={usable} projects={projects} /></Sheet>
  const failed = error ?? list.error
  return (
    <Page title="Blueprints" text="Templates for environments. They run nothing themselves." actions={add}>
      {failed ? <Problem error={failed} /> : loading || list.loading ? <div className="panel"><Skeleton /></div> : !list.data.length
        ? <div className="panel"><Empty icon={Layers} title="No blueprints yet" action={add || (!apps.length && <Link to="/projects" className="link">Add an application first</Link>)}>A blueprint describes the services, database and jobs that every new environment starts with.</Empty></div>
        : <div className="grid gap-4 sm:grid-cols-2 xl:grid-cols-3">{list.data.map((b) => {
          const project = projects.find((p) => p.id === b.project_id)
          return (
            <Link key={b.id} to={`/blueprints/${b.id}`} className="panel lift flex flex-col gap-3 p-5 hover:border-accent/50">
              <div className="flex items-start justify-between gap-3"><div className="min-w-0"><p className="truncate text-[15px] font-semibold">{b.name}</p><p className="truncate text-quiet">{project?.name}, {apps.find((a) => a.id === b.application_id)?.name}</p></div>
                {project?.default_blueprint_id === b.id && <Chip>Default</Chip>}</div>
              <div className="flex flex-wrap gap-1.5">{b.draft.services.slice(0, 5).map((s) => <Chip mono key={s.name}>{s.name}</Chip>)}{b.draft.services.length > 5 && <Chip>{b.draft.services.length - 5} more</Chip>}{!b.draft.services.length && <span className="text-quiet">Empty</span>}</div>
              <p className="mt-auto text-quiet">{b.latest_version ? `Version ${b.latest_version}` : 'Not published'}, changed <Ago t={b.updated_at} /></p>
            </Link>)
        })}</div>}
    </Page>
  )
}

const Fact = ({ label, children }: { label: string; children: ReactNode }) => <div className="flex justify-between gap-4 py-2.5"><dt className="shrink-0 text-quiet">{label}</dt><dd className="min-w-0 text-right break-words">{children}</dd></div>

function Inspector({ blueprint, editable, id, close }: { blueprint: Blueprint; editable: boolean; id: string; close: () => void }) {
  const spec = blueprint.draft
  const gateway = id.startsWith('gateway:')
  const name = gateway ? id.slice(8) : id
  const s = spec.services.find((x) => x.name === name)
  if (!s) return null
  const stage = spec.stages.find((x) => x.services.includes(name))?.name
  const limits = s.resources?.limits
  const facts: [string, ReactNode][] = gateway
    ? [['Leads to', name], ['Pull requests', <code className="text-xs">{spec.domain?.pull_request}</code>], ['Branches', <code className="text-xs">{spec.domain?.branch}</code>], ['By name', <code className="text-xs">{spec.domain?.named}</code>]]
    : [['Type', { container: 'Container', database: 'Database', job: 'Lifecycle job' }[s.type]], ['Stage', stage ?? 'None'],
      ...(s.type === 'database' ? [['Version', `${engines[s.engine].label} ${s.version}`], ['Storage', s.storage.size], ['Address inside', <code className="text-xs">{s.name}:{engines[s.engine].port}</code>]] as [string, ReactNode][] : [['Image', <code className="text-xs">{imageName(s.image)}</code>]] as [string, ReactNode][]),
      ...(s.type === 'container' ? [['Address inside', <code className="text-xs">http://{s.name}:{s.port}</code>], ...(s.ports?.length ? [['Other ports', s.ports.join(', ')]] : []), ['Reachable', s.exposure === 'public' ? 'Through the gateway' : 'Only inside the environment'],
        ...(s.routes?.length ? [['Paths', <>{s.routes.map((r) => <code key={r.path} className="block text-xs">{r.path} → {r.service}{r.port && `:${r.port}`}</code>)}</>]] : []), ['Ready when', s.health?.readiness ? `${s.health.readiness.type.toUpperCase()} ${s.health.readiness.path ?? ''} answers` : 'the port accepts connections']] as [string, ReactNode][] : []),
      ...(s.type === 'job' ? [['Runs', runsAt(s)], ['Command', <code className="text-xs">{s.command?.join(' ') || 'From the image'}</code>], ['Time limit', s.timeout ?? '10m'], ['Retries', s.retries ?? 0]] as [string, ReactNode][] : []),
      ...(s.placement ? [['Placement', s.placement]] as [string, ReactNode][] : []),
      ['Limits', limits?.cpu || limits?.memory ? [limits.cpu, limits.memory].filter(Boolean).join(', ') : 'From the policy'], ['Waits for', dependsOn(s).join(', ') || 'Nothing']]
  const variables = gateway ? [] : variablesOf(s as Service)
  const mounts = gateway ? [] : [...filesOf(s).map((f) => [f.path, 'File']), ...volumesOf(s).map((v) => [v.path, `Volume ${v.name}, ${v.size}`])]
  return (
    <aside aria-label={`Details of ${name}`} onKeyDown={(e) => { if (e.key === 'Escape') close() }} className="sheet absolute inset-y-0 right-0 z-20 w-full overflow-auto border-l border-line bg-panel shadow-2xl sm:w-96">
      <div className="flex items-center justify-between border-b border-line px-5 py-3.5"><h2 className="truncate">{gateway ? 'Preview gateway' : name}</h2><Button autoFocus look="ghost" small icon={X} aria-label="Close" onClick={close} /></div>
      {editable && !gateway && <ServiceActions key={name} blueprint={blueprint} name={name} onGone={close} />}
      <dl className="divide-y divide-line px-5 py-2">{facts.map(([k, v]) => <Fact key={k} label={k}>{v}</Fact>)}</dl>
      {variables.length > 0 && <div className="border-t border-line px-5 py-4"><h3 className="mb-2 font-medium">Variables</h3><ul className="space-y-2.5">{variables.map((v) => (
        <li key={v.key}><code className="block text-xs break-all">{v.key}</code><span className="text-xs break-all text-quiet">{v.alias ? <>Reference to <code>{v.alias}</code></> : v.secret_ref ? `Secret ${v.secret_ref.name} in ${v.secret_ref.connection}` : v.generated ? `Random secret of ${v.generated} characters` : <code>{v.value || '(empty)'}</code>}</span></li>))}</ul></div>}
      {mounts.length > 0 && <div className="border-t border-line px-5 py-4"><h3 className="mb-2 font-medium">Files and volumes</h3><ul className="space-y-2.5">{mounts.map(([path, what]) => <li key={path}><code className="block text-xs break-all">{path}</code><span className="text-xs text-quiet">{what}</span></li>)}</ul></div>}
    </aside>
  )
}

type Held = { stage: number } | { service: string }

/** Lets a stage or service be carried to another place, and shows where it would go. `drop` gets what was carried and the stage it is over, if any. */
function useCarry(drop: (held: Held, over: number | null) => void) {
  const start = useRef<{ held: Held; box: Element; pointer: number; x: number; y: number } | null>(null)
  const carried = useRef(false)
  const [now, setNow] = useState<{ held: Held; dx: number; dy: number; over: number | null } | null>(null)
  const down = (held: Held) => (e: PointerEvent) => {
    const t = e.target as Element
    carried.current = false
    // A finger scrolls, unless it is on the handle. What happens in a panel opened from here arrives too.
    if (e.button !== 0 || !e.currentTarget.contains(t) || (e.pointerType === 'touch' && !t.closest('[data-grip]')) || ('stage' in held && t.closest('button'))) return
    e.stopPropagation()
    start.current = { held, box: e.currentTarget, pointer: e.pointerId, x: e.clientX, y: e.clientY }
  }
  const move = (e: PointerEvent) => {
    const s = start.current
    if (!s || s.pointer !== e.pointerId) return
    const dx = e.clientX - s.x, dy = e.clientY - s.y
    if (!carried.current && Math.hypot(dx, dy) < 5) return
    if (!carried.current) { carried.current = true; s.box.setPointerCapture(e.pointerId) }
    const over = document.elementFromPoint(e.clientX, e.clientY)?.closest<HTMLElement>('[data-stage]')?.dataset.stage
    setNow({ held: s.held, dx, dy, over: over === undefined ? null : Number(over) })
  }
  const up = (e: PointerEvent) => {
    if (start.current?.pointer !== e.pointerId) return
    start.current = null
    if (now) drop(now.held, e.type === 'pointerup' ? now.over : null)
    setNow(null)
  }
  return { now, carried, down, area: { onPointerMove: move, onPointerUp: up, onPointerCancel: up } }
}

/** Moves what changed its place from where it was. Only after `look`, just before the change. */
function useGlide() {
  const area = useRef<HTMLDivElement>(null), before = useRef(new Map<string, DOMRect>())
  const all = () => [...area.current?.querySelectorAll<HTMLElement>('[data-glide]') ?? []]
  const look = () => { before.current = new Map(all().map((e) => [e.dataset.glide!, e.getBoundingClientRect()])) }
  useLayoutEffect(() => {
    if (!before.current.size) return
    const still = matchMedia('(prefers-reduced-motion: reduce)').matches
    for (const e of all()) {
      const was = before.current.get(e.dataset.glide!), is = e.getBoundingClientRect()
      if (!was || still || (was.x === is.x && was.y === is.y)) continue
      e.animate([{ transform: `translate(${was.x - is.x}px, ${was.y - is.y}px)` }, { transform: 'none' }], { duration: 240, easing: 'cubic-bezier(.2, .8, .2, 1)' })
    }
    before.current.clear()
  })
  return { area, look }
}

function Stages({ blueprint, editable, onOpen }: { blueprint: Blueprint; editable: boolean; onOpen: (service: string) => void }) {
  const act = useAct()
  // Shown at once, until the server's answer replaces the draft it was made from.
  const [ahead, setAhead] = useState<{ revision: number; spec: Spec } | null>(null)
  const saved = ahead?.revision !== blueprint.draft_revision
  const spec = saved ? blueprint.draft : ahead!.spec, movable = editable && saved
  const { area, look } = useGlide()
  const save = (next: Spec) => {
    setAhead({ revision: blueprint.draft_revision, spec: next })
    act.mutate(saving(blueprint, next), { onSuccess: () => toast.success('Draft saved'), onError: (e) => { look(); setAhead(null); toast.error(e.message) } })
  }
  const carry = useCarry((held, over) => {
    look()
    if (over === null) return
    if ('stage' in held) { if (held.stage !== over) save(reorder(spec, held.stage, over)); }
    else {
      const service = spec.services.find((s) => s.name === held.service)
      if (service && !spec.stages[over].services.includes(held.service)) save(put(spec, held.service, service, spec.stages[over].name))
    }
  })
  const { now } = carry, held = now?.held
  const shift = now ? { transform: `translate(${now.dx}px, ${now.dy}px)` } : undefined
  const lifted = 'pointer-events-none z-20 shadow-xl shadow-black/20'
  const others = spec.services.filter((s) => s.type === 'job' && !s.hooks.includes('before_deploy'))
  const grip = <span data-grip aria-hidden className="relative z-10 -my-1 -ml-1.5 shrink-0 cursor-grab touch-none p-1 text-quiet/60"><GripVertical size={15} /></span>
  // Not a component: made anew with each render, it would lose what is being carried.
  const card = (name: string, loose: boolean) => {
    const s = spec.services.find((x) => x.name === name), mine = held && 'service' in held && held.service === name
    return <li key={name} data-glide={`service ${name}`} onPointerDown={loose ? carry.down({ service: name }) : undefined} style={mine ? shift : undefined} className={cx('relative flex items-start rounded-lg border border-line bg-card px-3.5 py-3 hover:border-accent/50', loose && 'select-none', mine && lifted)}>{loose && grip}<div className="min-w-0"><button type="button" className="block max-w-full truncate font-medium after:absolute after:inset-0" onClick={() => { if (!carry.carried.current) onOpen(name) }}>{name}</button><p className="text-[13px] text-quiet">{s ? { container: 'Container', database: 'Database', job: 'Job' }[s.type] : 'Unknown service'}{s && dependsOn(s).length > 0 && `, waits for ${dependsOn(s).join(', ')}`}</p></div></li>
  }
  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-3"><p className="text-quiet">Stages run one after the other. Services within a stage start together, unless one waits for another.{editable && ' Drag a stage to change the order, or a service to another stage.'}</p>{editable && <Sheet title="New stage" trigger={<Button small icon={Plus}>Add stage</Button>}><StageForm blueprint={blueprint} index={null} /></Sheet>}</div>
      <div ref={area} {...carry.area} className={cx(now && 'cursor-grabbing')}><ol className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
        {spec.stages.map((s, i) => {
          const name = `${s.name} ${spec.stages.slice(0, i).filter((x) => x.name === s.name).length}`
          const mine = held && 'stage' in held && held.stage === i, target = now?.over === i && !mine && !(held && 'service' in held && s.services.includes(held.service))
          return <li key={name} data-stage={i} data-glide={`stage ${name}`} onPointerDown={movable ? carry.down({ stage: i }) : undefined} style={mine ? shift : undefined}
            className={cx('panel relative p-4 transition-[box-shadow,border-color]', movable && 'cursor-grab select-none', mine && lifted, held && 'service' in held && s.services.includes(held.service) && 'z-20', target && 'border-accent ring-3 ring-accent/20')}><p className="mb-3 flex items-center font-semibold">{movable && grip}<span className="mr-2 font-mono text-xs text-quiet">{i + 1}</span><span className="min-w-0 truncate">{s.name}</span></p>{editable && <div className="-mt-1 mb-3 flex gap-1">
          <Button small look="ghost" icon={ArrowLeft} aria-label={`Move ${s.name} earlier`} title="Earlier" disabled={i === 0 || !saved} onClick={() => { look(); save(reorder(spec, i, i - 1)) }} />
          <Button small look="ghost" icon={ArrowRight} aria-label={`Move ${s.name} later`} title="Later" disabled={i === spec.stages.length - 1 || !saved} onClick={() => { look(); save(reorder(spec, i, i + 1)) }} />
          <Sheet title={`Rename ${s.name}`} trigger={<Button small look="ghost" icon={Pencil} aria-label={`Rename ${s.name}`} title="Rename" />}><StageForm blueprint={blueprint} index={i} /></Sheet>
          {!s.services.length && <Act small look="ghost" icon={Trash2} aria-label={`Remove ${s.name}`} title="Remove" request={saving(blueprint, { ...spec, stages: spec.stages.filter((_, n) => n !== i) })} success="Draft saved" />}</div>}<ul className="space-y-2">{s.services.map((n) => card(n, movable))}{!s.services.length && <li className="text-quiet">Empty</li>}</ul></li> })}
        <li className="panel border-dashed p-4"><p className="mb-3 font-semibold"><span className="mr-2 font-mono text-xs text-quiet">{spec.stages.length + 1}</span>Verification</p><p className="text-quiet">Checks HTTP, routing and TLS. Always last.</p></li>
      </ol></div>
      {others.length > 0 && <div><h2 className="mb-3">Outside a deployment</h2><ul className="grid gap-2 sm:grid-cols-2 lg:grid-cols-4">{others.map((s) => card(s.name, false))}</ul></div>}
    </div>
  )
}

/** What stands between the draft and publishing. Checked again after every save. */
function Mistakes({ b, onOpen }: { b: Blueprint; onOpen: (service: string) => void }) {
  const found = useQuery({ queryKey: [`/blueprints/${b.id}/validate`, b.draft_revision], queryFn: () => call<Finding[]>('POST', `/blueprints/${b.id}/validate`, {}) })
  const rows = found.data ?? [], errors = rows.filter((f) => f.severity === 'error').length
  if (!rows.length || !b.draft.services.length) return null
  return (
    <details className="group border-b border-line bg-panel px-4 sm:px-6">
      <summary className={cx('flex cursor-pointer items-center gap-2 py-2.5 font-medium', errors ? 'text-bad' : 'text-warn')}><TriangleAlert size={15} />{errors ? `${errors} ${errors === 1 ? 'thing' : 'things'} to fix before publishing` : `${rows.length} ${rows.length === 1 ? 'thing' : 'things'} to look at`}<ChevronRight size={15} className="transition-transform group-open:rotate-90" /></summary>
      <div className="max-h-60 overflow-auto pb-4"><Findings rows={rows} onOpen={(path) => { const s = b.draft.services.find((s) => path === `services.${s.name}` || path.startsWith(`services.${s.name}.`)); return s && (() => onOpen(s.name)) }} /></div>
    </details>
  )
}

const Findings = ({ rows, onOpen }: { rows: Finding[]; onOpen?: (path: string) => (() => void) | undefined }) => (
  <ul className="space-y-1.5">{rows.map((f, i) => <li key={i} className={cx('flex gap-2.5 rounded-lg px-3 py-2', f.severity === 'error' ? 'bg-bad-soft text-bad' : 'bg-raise text-warn')}><TriangleAlert size={15} className="mt-0.5 shrink-0" /><span className="min-w-0"><span className="sr-only">{f.severity}: </span><code className="text-xs break-all">{f.path}</code><span className="block text-ink">{f.message}</span></span>{onOpen?.(f.path) && <button type="button" className="link ml-auto shrink-0 self-start" onClick={onOpen(f.path)}>Show</button>}</li>)}</ul>
)

function Editor({ blueprint, editable }: { blueprint: Blueprint; editable: boolean }) {
  // Kept from when editing began: saving must fail if someone else saved since.
  const [base, setBase] = useState(blueprint)
  const [text, setText] = useState(() => JSON.stringify(blueprint.draft, null, 2))
  const check = useAct<Finding[]>(), save = useAct<Blueprint>()
  const changed = text !== JSON.stringify(base.draft, null, 2)
  const stale = blueprint.draft_revision !== base.draft_revision
  const parsed = useMemo((): { spec?: unknown; error?: string } => { try { return { spec: JSON.parse(text) } } catch (e) { return { error: (e as Error).message } } }, [text])
  const load = (b: Blueprint) => { setBase(b); setText(JSON.stringify(b.draft, null, 2)); check.reset(); save.reset() }
  // Someone else's version replaces ours only while there is nothing to lose.
  useEffect(() => { if (stale && !changed && !save.isPending) load(blueprint) }, [stale, changed])
  useEffect(() => {
    if (!changed) return
    const warn = (e: BeforeUnloadEvent) => e.preventDefault()
    addEventListener('beforeunload', warn)
    return () => removeEventListener('beforeunload', warn)
  }, [changed])
  return (
    <div className="grid items-start gap-6 lg:grid-cols-[1.6fr_1fr]">
      <div>
        <label htmlFor="spec" className="mb-1.5 block font-medium">Definition</label>
        <textarea id="spec" spellCheck={false} readOnly={!editable} value={text} onChange={(e) => setText(e.target.value)} aria-invalid={!!parsed.error} className="input !h-[60vh] py-3 font-mono text-xs leading-relaxed" />
        {editable && <div className="mt-3 flex flex-wrap items-center gap-2">
          <Button look="main" disabled={!changed || !!parsed.error} busy={save.isPending} onClick={() => save.mutate(['PUT', `/blueprints/${blueprint.id}/draft`, { draft_revision: base.draft_revision, spec: parsed.spec }], { onSuccess: (b) => { load(b); toast.success('Draft saved') } })}>Save draft</Button>
          <Button disabled={!!parsed.error} busy={check.isPending} onClick={() => check.mutate(['POST', `/blueprints/${blueprint.id}/validate`, { spec: parsed.spec }])}>Validate</Button>
          {changed && <Button look="ghost" onClick={() => load(blueprint)}>Discard changes</Button>}
          {changed && <span className="text-quiet">Not saved yet</span>}
        </div>}
      </div>
      <div className="space-y-4" aria-live="polite">
        {parsed.error && <p role="alert" className="rounded-lg bg-bad-soft px-3.5 py-2.5 text-bad">Not valid JSON. {parsed.error}</p>}
        <Problem error={save.error ?? check.error} />
        {stale && changed && <p role="alert" className="rounded-lg bg-raise px-3.5 py-2.5 text-warn">Someone else saved this blueprint. Copy your changes, then discard them to continue from the new draft.</p>}
        {check.data && (check.data.length ? <Findings rows={check.data} /> : <p className="rounded-lg bg-ok-soft px-3.5 py-2.5 text-ok">Everything checks out.</p>)}
        <div className="panel p-4 text-quiet"><p className="mb-2 font-medium text-ink">References</p><p>A variable can point to another service, and follows it into every environment:</p>
          <ul className="mt-2 space-y-1">{['services.<name>.host', 'services.<name>.internal_url', 'services.<database>.connection_url', 'environment.public_url', 'deployment.commit_sha', 'parameters.<name>'].map((r) => <li key={r}><code className="text-xs">{r}</code></li>)}</ul>
          <p className="mt-3">Never write a password here. Use <code className="text-xs">generated</code>, or <code className="text-xs">secret_ref</code> with a connection of the project. The connection <code className="text-xs">application</code> stands for the variables kept in Veyra: the application's, its project's and the organization's.</p></div>
      </div>
    </div>
  )
}

function PublishForm({ blueprint, last }: { blueprint: Blueprint; last?: BlueprintVersion }) {
  const [v, bind] = useFields({ note: '' })
  // The draft that was on screen when this opened, not one saved since.
  const [{ draft_revision: revision, draft }] = useState(blueprint)
  const [before] = useState(last)
  return (
    <Form<{ version: number }> request={['POST', `/blueprints/${blueprint.id}/publish`, { draft_revision: revision, note: v.note }]} submit={`Publish version ${blueprint.latest_version + 1}`} success="Published">
      <p className="text-quiet">New environments can use this version. Environments that already run keep the one they started with.</p>
      <Text label="What changed" optional placeholder="Raised the memory limit" {...bind('note')} />
      {before && <div className="space-y-3"><h3 className="font-medium">Since version {before.version}</h3><Changes from={before.spec} to={draft} /></div>}
    </Form>
  )
}

function Duplicate({ blueprint }: { blueprint: Blueprint }) {
  const { me, org } = useShell()
  const { projects, apps } = useCatalog(org.id)
  const [v, bind] = useFields({ name: `${blueprint.name} copy`, slug: null as string | null, app: blueprint.application_id })
  const slug = v.slug ?? slugify(v.name), usable = apps.filter((a) => can(me, 'blueprint.create', { ...a, application_id: a.id, id: undefined }))
  const away = usable.find((a) => a.id === v.app)?.project_id !== blueprint.project_id && v.app !== blueprint.application_id
  return (
    <Form request={['POST', `/blueprints/${blueprint.id}/duplicate`, { name: v.name, slug, application_id: v.app }]} submit="Duplicate" success={`${v.name} created`}>
      <Text label="Name" autoFocus {...bind('name')} /><Text label="Short name" value={slug} onChange={bind('slug').onChange} />
      {usable.length > 1 && <Choice label="For application" hint={away ? 'The draft goes to another project. Secrets do not: add the secret connections and variables it names there.' : undefined} options={usable.map((a) => [a.id, projects.length > 1 ? `${a.name} in ${projects.find((p) => p.id === a.project_id)?.name}` : a.name])} {...bind('app')} />}
    </Form>
  )
}

export function BlueprintPage() {
  const { id } = useParams()
  const blueprint = useGet<Blueprint>(`/blueprints/${id}`, 10)
  if (blueprint.error && !blueprint.data) return <Page title="Blueprint"><Unavailable error={blueprint.error} what="blueprint" /></Page>
  if (!blueprint.data) return <Page title="Blueprint"><Skeleton rows={4} /></Page>
  return <Opened key={id} b={blueprint.data} />
}

function Opened({ b }: { b: Blueprint }) {
  const { me } = useShell()
  const go = useNavigate()
  const [params, setParams] = useSearchParams()
  const [open, setOpen] = useState<string | null>(null)
  const project = useGet<Project>(can(me, 'project.read', target(b)) ? `/projects/${b.project_id}` : null)
  const versions = useGet<BlueprintVersion[]>(`/blueprints/${b.id}/versions`)
  const picture = useMemo(() => graph(b.draft), [b.draft])
  const may = (p: string) => can(me, `blueprint.${p}`, target(b))
  const isDefault = project.data?.default_blueprint_id === b.id
  // Both sides come from the same server type, so equal content means equal text.
  const unpublished = versions.data && JSON.stringify(versions.data[0]?.spec) !== JSON.stringify(b.draft)
  const tabs = ['Architecture', 'Stages', 'Parameters', 'Settings', 'Definition', 'Versions']
  const tab = tabs.find((t) => t === params.get('tab')) ?? 'Architecture'
  const show = (service: string) => { setParams({ tab: 'Architecture' }, { replace: true }); setOpen(service) }
  return (
    <div className="flex h-[calc(100dvh-62px-3.5rem)] flex-col md:h-[calc(100dvh-62px)]">
      <h1 className="sr-only">{b.name}</h1>
      <div className="flex flex-wrap items-center justify-between gap-x-4 border-b border-line bg-panel px-4 sm:px-6">
        <div role="tablist" aria-label="Blueprint" className="flex max-w-full gap-5 overflow-x-auto">{tabs.map((t) => <button key={t} type="button" role="tab" aria-selected={t === tab} onClick={() => { setOpen(null); setParams({ tab: t }, { replace: true }) }} className={cx('h-[54px] shrink-0 border-b-2 font-medium -outline-offset-2', t === tab ? 'border-accent text-accent' : 'border-transparent text-quiet hover:text-ink')}>{t}</button>)}</div>
        <div className="flex flex-wrap items-center gap-2 py-2.5">
          <span className="text-quiet max-xl:hidden">{b.latest_version ? `Version ${b.latest_version}` : 'Not published'}{unpublished && b.latest_version > 0 && ', draft has changes'}</span>{isDefault && <Chip>Default</Chip>}
          {!isDefault && project.data && can(me, 'project.update', target(b)) && <Act small look="ghost" icon={Star} aria-label="Make default" title="Make default" request={['PUT', `/projects/${b.project_id}/default-blueprint`, { blueprint_id: b.id }]} success={`${b.name} is now the default`} />}
          {may('create') && <Sheet title="Duplicate blueprint" trigger={<Button small look="ghost" icon={Copy} aria-label="Duplicate" title="Duplicate" />}><Duplicate blueprint={b} /></Sheet>}
          {may('delete') && <Confirm small look="ghost" icon={Trash2} aria-label="Delete" request={['DELETE', `/blueprints/${b.id}`]} success={`${b.name} deleted`} title={`Delete ${b.name}?`} text="No new environments can start from it. Those that already run are not affected." action="Delete blueprint" onDone={() => go('/blueprints')} />}
          {may('update') && <AddService blueprint={b} />}
          {b.latest_version > 0 && may('clone') && can(me, 'environment.create', target(b)) && <Sheet title="New environment" text={`Everything in ${b.name}, with data and passwords of its own.`} trigger={<Button small look={unpublished ? 'plain' : 'main'} icon={Plus}>Create environment</Button>}><CloneForm blueprint={b} /></Sheet>}
          {may('update') && unpublished && <Sheet wide title={`Publish ${b.name}`} trigger={<Button small look="main" icon={Upload}>Publish</Button>}><PublishForm blueprint={b} last={versions.data?.[0]} /></Sheet>}
        </div>
      </div>
      {may('update') && <Mistakes b={b} onOpen={show} />}
      <div role="tabpanel" aria-label={tab} className="relative min-h-0 flex-1">
        {tab === 'Architecture' ? (picture.nodes.length ? <><Canvas id={b.id} {...picture} selected={open} onOpen={setOpen} />{open && <Inspector blueprint={b} editable={may('update')} id={open} close={() => setOpen(null)} />}</>
          : <Empty icon={Layers} title="This blueprint is empty" action={may('update') && <AddService blueprint={b} />}>Add services, and they appear here with their connections.</Empty>)
          : <div className="h-full overflow-auto"><div className="px-4 py-6 sm:px-8">
            {tab === 'Stages' && <Stages blueprint={b} editable={may('update')} onOpen={show} />}
            {tab === 'Parameters' && <Parameters blueprint={b} editable={may('update')} />}
            {tab === 'Settings' && <SettingsForm key={JSON.stringify([b.draft.domain, b.draft.lifecycle])} blueprint={b} editable={may('update')} />}
            {tab === 'Definition' && <Editor blueprint={b} editable={may('update')} />}
            {tab === 'Versions' && <div className="panel"><Loaded query={versions} empty={<Empty icon={Upload} title="Not published yet">Publishing the draft creates version 1.</Empty>}>{(rows) => <Rows>{rows.map((v) => <Row key={v.version} end={<><span className="text-quiet"><Ago t={v.created_at} /> by {person(v.created_by)}</span>{(rows.length > 1 || unpublished) && <Sheet wide title={`Version ${v.version}`} trigger={<Button small>Compare</Button>}><CompareVersions blueprint={b} versions={rows} version={v.version} /></Sheet>}{may('update') && JSON.stringify(v.spec) !== JSON.stringify(b.draft) && <Confirm small request={saving(b, v.spec)} success={`The draft is version ${v.version} again`} title={`Go back to version ${v.version}?`} text="The draft is replaced. Changes in it that were never published are lost. Nothing changes for new environments until you publish." action="Replace draft">Use as draft</Confirm>}</>}><p className="font-medium">Version {v.version}</p><p className="text-quiet">{v.note || `${v.spec.services.length} services`}</p></Row>)}</Rows>}</Loaded></div>}
          </div></div>}
      </div>
    </div>
  )
}
