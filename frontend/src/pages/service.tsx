import { ChevronDown, Pencil, Plus, Trash2, X } from 'lucide-react'
import { useState, type ReactNode } from 'react'
import { can, useGet, type Blueprint, type SecretConnection } from '../api'
import { awaited, blank, drop, fromFields, put, references, stagesFor, toFields, users, type Fields, type Source, type VariableFields } from '../edit'
import { disks, engines, hookName, type Engine, type File, type Probe, type Route, type Service, type Spec, type Volume } from '../spec'
import { Button, Choice, Confirm, Duration, Form, Segments, Sheet, Text, Toggle, cx, useFields, useShell } from '../ui'

const kinds: [Exclude<Service['type'], 'database'> | Engine, string][] = [['container', 'Container'], ['postgresql', engines.postgresql.label], ['redis', engines.redis.label], ['job', 'Job']]
const hooks = ['before_deploy', 'after_deploy', 'before_start', 'before_delete']
const sources: [Source, string][] = [['value', 'Text'], ['alias', 'Reference'], ['secret_ref', 'Secret'], ['generated', 'Random']]

/** Saves the draft with another content. Refused if someone else saved since `b` was read. */
export const saving = (b: Blueprint, spec: Spec): [string, string, unknown] => ['PUT', `/blueprints/${b.id}/draft`, { draft_revision: b.draft_revision, spec }]

const Group = ({ title, text, children }: { title: string; text?: string; children: ReactNode }) => (
  <fieldset className="space-y-4 border-t border-line pt-5"><legend className="float-left mb-4 w-full font-semibold">{title}{text && <span className="mt-0.5 block text-[13px] font-normal text-quiet">{text}</span>}</legend><div className="clear-both space-y-4">{children}</div></fieldset>
)
const Pair = ({ children }: { children: ReactNode }) => <div className="grid items-start gap-4 sm:grid-cols-2">{children}</div>

function Picks({ label, options, value, onChange }: { label: string; options: [string, string][]; value: string[]; onChange: (v: string[]) => void }) {
  return (
    <div role="group" aria-label={label} className="flex flex-wrap gap-1.5">{options.map(([k, l]) => { const on = value.includes(k); return (
      <button key={k} type="button" aria-pressed={on} onClick={() => onChange(on ? value.filter((x) => x !== k) : [...value, k])} className={cx('rounded-full border px-3 py-1', on ? 'border-accent bg-accent-soft text-accent' : 'border-line text-quiet hover:text-ink')}>{l}</button>) })}</div>
  )
}

function Variables({ spec, connections, value, onChange }: { spec: Spec; connections: string[]; value: VariableFields[]; onChange: (v: VariableFields[]) => void }) {
  const change = (i: number, part: Partial<VariableFields>) => onChange(value.map((v, n) => (n === i ? { ...v, ...part } : v)))
  const known = references(spec)
  // Keeps showing what is set, also when it no longer leads anywhere.
  const among = (all: string[], now: string) => (now && !all.includes(now) ? [now, ...all] : all).map((r): [string, string] => [r, r])
  return (
    <div className="space-y-3">
      {value.map((v, i) => { const name = v.key || `variable ${i + 1}`; return (
        <div key={i} className="grid grid-cols-[minmax(0,1fr)_9rem_2rem] items-start gap-2 rounded-lg border border-line p-2.5">
          <input aria-label={`Name of variable ${i + 1}`} className="input font-mono text-xs" placeholder="LOG_LEVEL" required value={v.key} onChange={(e) => change(i, { key: e.target.value })} />
          <Bare label={`Kind of ${name}`} options={sources} value={v.source} onChange={(s) => change(i, { source: s as Source, text: s === 'generated' ? '32' : s === 'alias' ? known[0] : '', connection: s === 'secret_ref' ? 'application' : '' })} />
          <Button small look="ghost" icon={X} aria-label={`Remove ${name}`} onClick={() => onChange(value.filter((_, n) => n !== i))} />
          <div className="col-span-2 flex gap-2">
            {v.source === 'alias' ? <Bare label={`What ${name} refers to`} options={among(known, v.text)} value={v.text} onChange={(text) => change(i, { text })} />
              : <>{v.source === 'secret_ref' && <Bare label={`Where ${name} comes from`} options={among(['application', ...connections], v.connection).map(([k]) => [k, k === 'application' ? 'Variables in Veyra' : k])} value={v.connection} onChange={(connection) => change(i, { connection })} />}
                <input aria-label={v.source === 'generated' ? `Length of ${name}` : v.source === 'secret_ref' ? `Name of the secret for ${name}` : `Value of ${name}`} className="input font-mono text-xs" required={v.source !== 'value'} type={v.source === 'generated' ? 'number' : 'text'} min={16} max={128}
                  placeholder={v.source === 'secret_ref' ? v.key || 'Name there' : 'Empty'} value={v.text} onChange={(e) => change(i, { text: e.target.value })} />{v.source === 'generated' && <span className="shrink-0 self-center text-quiet">characters</span>}</>}
          </div>
        </div>) })}
      <Button small icon={Plus} onClick={() => onChange([...value, { key: '', source: 'value', text: '', connection: '' }])}>Add variable</Button>
    </div>
  )
}

function Files({ value, onChange }: { value: File[]; onChange: (v: File[]) => void }) {
  const change = (i: number, part: Partial<File>) => onChange(value.map((f, n) => (n === i ? { ...f, ...part } : f)))
  return (
    <div className="space-y-3">
      {value.map((f, i) => { const name = f.path || `file ${i + 1}`; return (
        <div key={i} className="grid grid-cols-[minmax(0,1fr)_2rem] items-start gap-2 rounded-lg border border-line p-2.5">
          <input aria-label={`Path of file ${i + 1}`} className="input font-mono text-xs" placeholder="/etc/app/config.yaml" required value={f.path} onChange={(e) => change(i, { path: e.target.value })} />
          <Button small look="ghost" icon={X} aria-label={`Remove ${name}`} onClick={() => onChange(value.filter((_, n) => n !== i))} />
          <textarea aria-label={`Content of ${name}`} rows={6} spellCheck={false} className="input col-span-2 !h-auto py-2 font-mono text-xs" value={f.content} onChange={(e) => change(i, { content: e.target.value })} />
        </div>) })}
      {value.length < 10 && <Button small icon={Plus} onClick={() => onChange([...value, { path: '', content: '' }])}>Add file</Button>}
    </div>
  )
}

function Volumes({ value, onChange, room }: { value: Volume[]; onChange: (v: Volume[]) => void; /** How many this service can have. */ room: number }) {
  const change = (i: number, part: Partial<Volume>) => onChange(value.map((v, n) => (n === i ? { ...v, ...part } : v)))
  const free = () => { for (let i = 1; ; i++) { const n = i === 1 ? 'data' : `data-${i}`; if (!value.some((v) => v.name === n)) return n } }
  return (
    <div className="space-y-3">
      {value.map((v, i) => { const name = v.name || `volume ${i + 1}`; return (
        <div key={i} className="grid grid-cols-[minmax(0,1fr)_minmax(0,2fr)_6rem_2rem] items-start gap-2 rounded-lg border border-line p-2.5">
          <input aria-label={`Name of volume ${i + 1}`} className="input font-mono text-xs" placeholder="data" required value={v.name} onChange={(e) => change(i, { name: e.target.value })} />
          <input aria-label={`Path of ${name}`} className="input font-mono text-xs" placeholder="/app/uploads" required value={v.path} onChange={(e) => change(i, { path: e.target.value })} />
          <input aria-label={`Size of ${name}`} className="input font-mono text-xs" placeholder="1Gi" required value={v.size} onChange={(e) => change(i, { size: e.target.value })} />
          <Button small look="ghost" icon={X} aria-label={`Remove ${name}`} onClick={() => onChange(value.filter((_, n) => n !== i))} />
        </div>) })}
      {value.length < room && <Button small icon={Plus} onClick={() => onChange([...value, { name: free(), path: '', size: '1Gi' }])}>Add volume</Button>}
    </div>
  )
}

function Routes({ containers, value, onChange }: { containers: string[]; value: Route[]; onChange: (v: Route[]) => void }) {
  const change = (i: number, part: Partial<Route>) => onChange(value.map((r, n) => (n === i ? { ...r, ...part } : r)))
  return (
    <div className="space-y-3">
      <div><p className="font-medium">Paths</p><p className="text-[13px] text-quiet">Lead what is under a path, such as /api, to another container or port. Everything else comes here.</p></div>
      {value.map((r, i) => { const name = r.path || `path ${i + 1}`; return (
        <div key={i} className="grid grid-cols-[minmax(0,2fr)_minmax(0,2fr)_6rem_2rem] items-start gap-2 rounded-lg border border-line p-2.5">
          <input aria-label={`Path ${i + 1}`} className="input font-mono text-xs" placeholder="/api" required value={r.path} onChange={(e) => change(i, { path: e.target.value })} />
          <Bare label={`Where ${name} leads`} options={(containers.includes(r.service) ? containers : [r.service, ...containers]).map((c) => [c, c])} value={r.service} onChange={(service) => change(i, { service })} />
          <input aria-label={`Port for ${name}`} className="input font-mono text-xs" placeholder="Its port" type="number" min={1} max={65535} value={r.port ?? ''} onChange={(e) => change(i, { port: e.target.value ? Number(e.target.value) : undefined })} />
          <Button small look="ghost" icon={X} aria-label={`Remove ${name}`} onClick={() => onChange(value.filter((_, n) => n !== i))} />
        </div>) })}
      {value.length < 15 && <Button small icon={Plus} onClick={() => onChange([...value, { path: '', service: containers[0] }])}>Add path</Button>}
    </div>
  )
}

const Bare = ({ label, value, onChange, options }: { label: string; value: string; onChange: (v: string) => void; options: [string, string][] }) => (
  <span className="relative block w-full min-w-0"><select aria-label={label} className="input appearance-none truncate pr-8" value={value} onChange={(e) => onChange(e.target.value)}>{options.map(([v, l]) => <option key={v} value={v}>{l}</option>)}</select>
    <ChevronDown size={16} className="pointer-events-none absolute top-2.5 right-2.5 text-quiet" /></span>
)

function ServiceForm({ blueprint, old, start }: { blueprint: Blueprint; old: string | null; start: Service }) {
  const { me } = useShell()
  const spec = blueprint.draft
  const [f, bind] = useFields<Fields>(toFields(spec, start))
  const connections = useGet<SecretConnection[]>(start.type !== 'database' && can(me, 'project.read', { organization_id: blueprint.organization_id, project_id: blueprint.project_id }) ? `/projects/${blueprint.project_id}/secret-connections` : null)
  const runs = start.type !== 'database', staged = start.type !== 'job' || (!f.schedule.trim() && f.hooks.includes('before_deploy'))
  const others = spec.services.filter((s) => s.name !== old)
  const images = others.filter((s) => s.type === 'container' && !s.image.from).map((s): [string, string] => [s.name, `The image of ${s.name}`])
  const waits = awaited(spec, old ?? '').map((n): [string, string] => [n, n])
  const databases = others.filter((s) => s.type === 'database').map((s): [string, string] => [s.name, s.name])
  return (
    <Form request={saving(blueprint, put(spec, old, fromFields(start, f), f.stage))} submit={old === null ? 'Add to draft' : 'Save to draft'} success="Draft saved">
      <Pair>
        <Text label="Name" autoFocus={old === null} hint={old === null ? 'Others reach it under this name.' : f.name !== old ? `References to it are changed too.${start.type === 'database' ? ' Environments that exist cannot follow.' : ''}` : undefined} {...bind('name')} />
        {staged && <Choice label="Stage" hint="Stages run one after the other." options={stagesFor(spec, start.type).map((s) => [s, s])} {...bind('stage')} />}
      </Pair>
      {start.type === 'database' && <Pair>
        <Choice label={`${engines[start.engine].label} version`} options={engines[start.engine].versions.map((v) => [v, v])} {...bind('version')} />
        <Text label="Storage" placeholder="10Gi" hint="Environments that exist cannot change version or storage." {...bind('size')} />
      </Pair>}
      {runs && <>
        {images.length > 0 && <Choice label="Image" optional none="A repository of its own" options={images} {...bind('from')} />}
        {!f.from && <Pair>
          <Text label="Repository" placeholder="shared/shop" hint="As named in the cluster's registry, without its address." {...bind('repository')} />
          <Text label="Tag" optional placeholder="The commit being deployed" hint="Or a digest, sha256:…" {...bind('tag')} />
        </Pair>}
      </>}
      {start.type === 'job' && <Group title="When it runs">
        {!f.schedule.trim() && <Picks label="When it runs" options={hooks.map((h) => [h, hookName(h)])} {...bind('hooks')} />}
        <Text label="Schedule" optional placeholder="0 3 * * *" hint="Runs again and again instead: minute, hour, day, month and weekday, in UTC. 0 3 * * * is every night at three." {...bind('schedule')} />
        {!f.schedule.trim() && (f.once || (f.hooks.length === 1 && ['before_deploy', 'after_deploy'].includes(f.hooks[0]))) && <Toggle label="Only once" hint="For test data: after it has succeeded, later deployments of that environment skip it." {...bind('once')} />}
        <Text area label="Command" optional placeholder="/app/migrate up" hint="Quotes keep words together. Empty uses the image's own." {...bind('command')} />
        <Pair>
          <Text label="Time limit" placeholder="10m" hint="Up to 30m." {...bind('timeout')} />
          {!f.schedule.trim() && (databases.length > 0 || f.exclusive) && <Choice label="Changes the database" optional none="No" hint="Such jobs never run at the same time, and are not cut off halfway." options={databases} {...bind('exclusive')} />}
        </Pair>
      </Group>}
      {start.type === 'container' && <Group title="Network">
        <Toggle label="Reachable from outside" hint="Through the preview gateway, at the environment's address." {...bind('open')} />
        <Pair>
          <Text label="Port" type="number" placeholder="8080" hint="Where the application listens." {...bind('port')} />
          <Choice label="Ready when" optional none="The port accepts connections" options={[['http', 'HTTP answers'], ['https', 'HTTPS answers'], ...(f.check === 'tcp' ? [['tcp', 'TCP check']] as [string, string][] : [])]} value={f.check} onChange={(c) => bind('check').onChange(c as '' | Probe['type'])} />
          {f.check !== '' && f.check !== 'tcp' && <Text label="Path to check" placeholder="/health" {...bind('path')} />}
          <Text label="Other ports" optional placeholder="9090, 9100" hint="Open to the other services of the environment." {...bind('ports')} />
        </Pair>
        {f.open && <Routes containers={[...others.filter((s) => s.type === 'container').map((s) => s.name), ...(f.name.trim() ? [f.name.trim()] : [])]} {...bind('routes')} />}
      </Group>}
      {runs && <Group title="Variables" text="Never write a password as text. Use a secret, or a random one made for each environment.">
        <Variables spec={spec} connections={(connections.data ?? []).map((c) => c.name)} {...bind('variables')} />
      </Group>}
      {runs && <Group title="Files" text="Text files, such as a configuration, that the container can read but not change. ${{ services.name.host }} works as in a variable.">
        <Files {...bind('files')} />
      </Group>}
      {start.type === 'container' && <Group title="Volumes" text="Folders that survive redeploying and stopping, and go when the environment does. Allows one copy only.">
        <Volumes room={4 - disks({ ...spec, services: others })} {...bind('volumes')} />
      </Group>}
      {runs && waits.length > 0 && <Group title="Waits for" text="It starts once these are ready."><Picks label="Waits for" options={waits} {...bind('waits')} /></Group>}
      <Group title="Limits and nodes" text="Empty limits use the policy's.">
        <Pair><Text label="CPU" optional placeholder="500m" {...bind('cpu')} /><Text label="Memory" optional placeholder="512Mi" {...bind('memory')} /></Pair>
        <Text label="Placement" optional placeholder="spot" hint="Runs on nodes that whoever installed the agent gave this name. Empty means the usual ones." {...bind('placement')} />
      </Group>
      {runs && <details className="border-t border-line pt-5"><summary className="cursor-pointer font-semibold">More settings</summary><div className="mt-4 space-y-4">
        {start.type === 'container' && <Text area label="Command" optional placeholder="/app/server --verbose" hint="Quotes keep words together. Empty uses the image's own." {...bind('command')} />}
        <Pair>
          <Text label="User" type="number" optional placeholder="From the image" hint="A number, never 0. Needed if the image names its user." {...bind('user')} />
          {start.type === 'container' ? <Text label="Copies" type="number" {...bind('replicas')} /> : <Text label="Retries" type="number" hint="Only if running it twice does no harm." {...bind('retries')} />}
        </Pair>
        {start.type === 'container' ? <Toggle label="Required" hint="Otherwise its failure is only a warning." {...bind('required')} /> : <Toggle label="Go on if it fails" {...bind('goOn')} />}
      </div></details>}
      <p className="text-[13px] text-quiet">Anything not shown here, such as the timing of checks, is in the Definition tab and stays as it is.</p>
    </Form>
  )
}

function New({ blueprint }: { blueprint: Blueprint }) {
  // What was on screen when this opened, so that a later save by someone else is noticed.
  const [b] = useState(blueprint)
  const offered = kinds.filter(([k]) => !(k in engines) || disks(b.draft) < 4)
  const [kind, setKind] = useState<(typeof kinds)[number][0]>('container')
  return <div className="flex min-h-0 flex-1 flex-col"><div className="border-b border-line px-6 py-3"><Segments label="Kind of service" value={kind} onChange={setKind} options={offered} /></div><ServiceForm key={kind} blueprint={b} old={null} start={blank(b.draft, kind)} /></div>
}
function Existing({ blueprint, name }: { blueprint: Blueprint; name: string }) {
  const [b] = useState(blueprint)
  return <ServiceForm blueprint={b} old={name} start={b.draft.services.find((s) => s.name === name)!} />
}

export const AddService = ({ blueprint }: { blueprint: Blueprint }) => <Sheet wide keep title="Add a service" trigger={<Button small icon={Plus}>Add service</Button>}><New blueprint={blueprint} /></Sheet>

export function ServiceActions({ blueprint, name, onGone }: { blueprint: Blueprint; name: string; onGone: () => void }) {
  const missed = users(blueprint.draft, name)
  return (
    <div className="flex gap-2 border-t border-line px-5 py-4">
      <Sheet wide keep title={`Edit ${name}`} trigger={<Button icon={Pencil}>Edit</Button>}><Existing blueprint={blueprint} name={name} /></Sheet>
      <Confirm look="danger" icon={Trash2} request={saving(blueprint, drop(blueprint.draft, name))} success={`${name} removed from the draft`} title={`Remove ${name}?`} action="Remove" onDone={onGone}
        text={<>It leaves the draft. Environments that already run are not affected.{missed.length > 0 && ` ${missed.join(' and ')} still ${missed.length > 1 ? 'refer' : 'refers'} to it and will need a change.`}</>}>Remove</Confirm>
    </div>
  )
}

/** One name for a new or an existing stage. */
export function StageForm({ blueprint, index }: { blueprint: Blueprint; index: number | null }) {
  const [b] = useState(blueprint)
  const stages = b.draft.stages
  const [v, bind] = useFields({ name: index === null ? '' : stages[index].name })
  const next = index === null ? [...stages, { name: v.name.trim(), services: [] }] : stages.map((s, i) => (i === index ? { ...s, name: v.name.trim() } : s))
  return <Form request={saving(b, { ...b.draft, stages: next })} submit={index === null ? 'Add stage' : 'Rename'} success="Draft saved"><Text label="Name" autoFocus placeholder="Checks" {...bind('name')} /></Form>
}

export function SettingsForm({ blueprint, editable }: { blueprint: Blueprint; editable: boolean }) {
  // Built on the newest draft: only these fields are replaced, and the form starts over when they change.
  const b = blueprint
  const [v, bind] = useFields({ pull_request: b.draft.domain?.pull_request ?? '', branch: b.draft.domain?.branch ?? '', named: b.draft.domain?.named ?? '', ttl: b.draft.lifecycle?.default_ttl ?? '' })
  const { ttl, ...domain } = v
  return (
    <fieldset disabled={!editable} className="panel p-5">
      <Form request={saving(b, { ...b.draft, domain, lifecycle: { ...b.draft.lifecycle, default_ttl: ttl.trim() || undefined } })} submit="Save to draft" success="Draft saved">
        <p className="text-quiet">The first part of an environment's address. The cluster's preview domain follows it.</p>
        <Text label="For a pull request" {...bind('pull_request')} />
        <Text label="For a branch" {...bind('branch')} />
        <Text label="For an environment with a name" hint="Can hold {{pr_number}}, {{branch_slug}}, {{environment_name}}, {{project_name}}, {{service_name}} and {{blueprint_name}}. With several public services, include {{service_name}}." {...bind('named')} />
        <Duration label="Keep environments for" optional hint="Uses the application's normal time when empty." {...bind('ttl')} />
      </Form>
    </fieldset>
  )
}
