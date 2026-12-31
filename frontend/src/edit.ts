import { engines, filesOf, volumesOf, type Container, type Database, type Engine, type File, type Job, type Probe, type Route, type Service, type Spec, type Variable, type Volume } from './spec.ts'

/* Changes to a blueprint as the forms make them. Whatever a form does not show is kept as it was. */

type Kind = Service['type']
export type Source = 'value' | 'alias' | 'secret_ref' | 'generated'
export type VariableFields = { key: string; source: Source; text: string; connection: string }
export type Fields = {
  name: string; stage: string; from: string; repository: string; tag: string; command: string; user: string; cpu: string; memory: string; placement: string
  variables: VariableFields[]; files: File[]; volumes: Volume[]; waits: string[]
  port: string; ports: string; routes: Route[]; open: boolean; replicas: string; check: '' | Probe['type']; path: string; required: boolean
  version: string; size: string
  hooks: string[]; schedule: string; exclusive: string; timeout: string; retries: string; goOn: boolean; once: boolean
}

const COMMIT = '${{ deployment.commit_sha }}'
const usual = { database: 'Infrastructure', job: 'Initialization', container: 'Application' }

/** Splits a command at spaces, except within quotes, as a shell would. */
export function words(line: string): string[] {
  const out: string[] = []
  let word: string | null = null, quote = ''
  for (let i = 0; i < line.length; i++) {
    const c = line[i]
    if (c === '\\' && quote !== "'" && i + 1 < line.length && (!quote || '"\\'.includes(line[i + 1]))) word = (word ?? '') + line[++i]
    else if (quote) { if (c === quote) quote = ''; else word += c }
    else if (c === '"' || c === "'") { quote = c; word ??= '' }
    else if (/\s/.test(c)) { if (word !== null) out.push(word); word = null }
    else word = (word ?? '') + c
  }
  if (word !== null) out.push(word)
  return out
}
export const line = (all: string[] = []) => all.map((w) => (/^[\w@%+=:,./${}-]+$/.test(w) ? w : `'${w.replaceAll("'", `'\\''`)}'`)).join(' ')

const isStaged = (s: Service) => s.type !== 'job' || s.hooks.includes('before_deploy')
export const stageOf = (spec: Spec, name: string) => spec.stages.find((s) => s.services.includes(name))?.name ?? ''
/** Stages to choose from, with the usual one for this kind even if it has yet to be made. */
export const stagesFor = (spec: Spec, kind: Kind) => [...new Set([...spec.stages.map((s) => s.name), usual[kind]])]
/** What a service can wait for. */
export const awaited = (spec: Spec, self: string) => spec.services.filter((s) => s.name !== self && isStaged(s)).map((s) => s.name)

/** Everything a variable can point to. */
export function references(spec: Spec): string[] {
  return [
    ...spec.services.flatMap((s) => (s.type === 'job' ? [] : s.type === 'database' ? engines[s.engine].offers
      : ['internal_url', 'host', 'port', ...(s.exposure === 'public' ? ['public_url'] : [])]).map((a) => `services.${s.name}.${a}`)),
    ...['public_url', 'name', 'id', 'expires_at'].map((a) => `environment.${a}`), ...['commit_sha', 'branch', 'number'].map((a) => `deployment.${a}`),
    ...(spec.parameters ?? []).map((p) => `parameters.${p.name}`),
  ]
}

/** A new service that fits what is already there. */
export function blank(spec: Spec, kind: Exclude<Kind, 'database'> | Engine): Service {
  const first = (engine: Engine) => spec.services.find((s) => s.type === 'database' && s.engine === engine)?.name
  const db = first('postgresql'), cache = first('redis')
  const variables = [...(db ? [{ key: 'DATABASE_URL', alias: `services.${db}.connection_url` }] : []), ...(cache ? [{ key: 'REDIS_URL', alias: `services.${cache}.connection_url` }] : [])]
  const waits = [db, cache].filter((n) => n !== undefined)
  const free = (name: string) => { let n = name; for (let i = 2; spec.services.some((s) => s.name === n); i++) n = `${name}-${i}`; return n }
  if (kind === 'postgresql') return { type: 'database', name: free('postgres'), engine: kind, version: '16', storage: { size: '10Gi' } }
  if (kind === 'redis') return { type: 'database', name: free('redis'), engine: kind, version: '8', storage: { size: '1Gi' } }
  if (kind === 'job') {
    const app = spec.services.find((s) => s.type === 'container' && !s.image.from)?.name
    return { type: 'job', name: free('migrate'), image: app ? { from: app } : {}, hooks: ['before_deploy'], variables, depends_on: waits, ...(db && { exclusive: db }) }
  }
  const entrance = !spec.services.some((s) => s.type === 'container' && s.exposure === 'public')
  return { type: 'container', name: entrance ? free('web') : '', image: {}, port: 8080, exposure: entrance ? 'public' : 'internal', health: { readiness: { type: 'http', path: '/' } }, variables, depends_on: waits }
}

const open = (v: Variable): VariableFields => v.alias !== undefined ? { key: v.key, source: 'alias', text: v.alias, connection: '' }
  : v.secret_ref ? { key: v.key, source: 'secret_ref', text: v.secret_ref.name, connection: v.secret_ref.connection }
  : v.generated !== undefined ? { key: v.key, source: 'generated', text: String(v.generated), connection: '' } : { key: v.key, source: 'value', text: v.value ?? '', connection: '' }
const close = (v: VariableFields): Variable => ({ key: v.key.trim(),
  ...(v.source === 'alias' ? { alias: v.text } : v.source === 'secret_ref' ? { secret_ref: { connection: v.connection, name: v.text.trim() } } : v.source === 'generated' ? { generated: Number(v.text) } : { value: v.text }) })

export function toFields(spec: Spec, s: Service): Fields {
  const c = s.type === 'container' ? s : undefined, j = s.type === 'job' ? s : undefined, d = s.type === 'database' ? s : undefined, runs = c ?? j
  const ready = c?.health?.readiness
  return {
    name: s.name, stage: stageOf(spec, s.name) || usual[s.type], cpu: s.resources?.limits?.cpu ?? '', memory: s.resources?.limits?.memory ?? '', placement: s.placement ?? '',
    from: runs?.image.from ?? '', repository: runs?.image.repository ?? '', tag: runs?.image.digest ?? (runs?.image.tag === COMMIT ? '' : runs?.image.tag ?? ''),
    command: line(runs?.command), user: String(runs?.run_as_user ?? ''), variables: (runs?.variables ?? []).map(open), files: filesOf(s), volumes: volumesOf(s), waits: runs?.depends_on ?? [],
    port: String(c?.port ?? ''), ports: (c?.ports ?? []).join(', '), routes: c?.routes ?? [], open: c?.exposure === 'public', replicas: String(c?.replicas ?? 1), check: ready?.type ?? '', path: ready?.path ?? '', required: c?.required ?? true,
    version: d?.version ?? '', size: d?.storage.size ?? '',
    hooks: j?.hooks ?? [], schedule: j?.schedule ?? '', exclusive: j?.exclusive ?? '', timeout: j?.timeout ?? '10m', retries: String(j?.retries ?? 0), goOn: j?.on_failure === 'continue', once: j?.once ?? false,
  }
}

export function fromFields(old: Service, f: Fields): Service {
  const limits = { cpu: f.cpu.trim() || undefined, memory: f.memory.trim() || undefined }
  const common = { name: f.name.trim(), placement: f.placement.trim() || undefined, resources: limits.cpu || limits.memory || old.resources?.requests ? { ...old.resources, limits } : undefined }
  if (old.type === 'database') return { ...old, ...common, version: f.version, storage: { ...old.storage, size: f.size.trim() } } satisfies Database
  const tag = f.tag.trim()
  const runs = {
    ...common, command: words(f.command), run_as_user: f.user ? Number(f.user) : undefined, variables: f.variables.map(close), depends_on: f.waits,
    files: f.files.length ? f.files.map((x) => ({ ...x, path: x.path.trim() })) : undefined,
    image: f.from ? { from: f.from } : { repository: f.repository.trim(), ...(tag.startsWith('sha256:') ? { digest: tag } : { tag: tag || (old.image.tag === COMMIT ? COMMIT : undefined) }) },
  }
  // A schedule stands alone.
  const schedule = f.schedule.trim().replace(/\s+/g, ' ') || undefined
  if (old.type === 'job') return { ...old, ...runs, schedule, hooks: schedule ? [] : f.hooks, once: (!schedule && f.once) || undefined, exclusive: (!schedule && f.exclusive) || undefined, timeout: f.timeout.trim(), retries: Number(f.retries), on_failure: f.goOn ? 'continue' : 'stop' } satisfies Job
  const readiness = f.check ? { ...old.health?.readiness, type: f.check, path: f.check === 'tcp' ? undefined : f.path.trim() } : undefined
  const ports = f.ports.split(/[\s,]+/).filter(Boolean).map(Number)
  return { ...old, ...runs, port: Number(f.port), ports: ports.length ? ports : undefined, exposure: f.open ? 'public' : 'internal', replicas: Number(f.replicas), required: f.required,
    routes: f.open && f.routes.length ? f.routes.map((r) => ({ path: r.path.trim(), service: r.service, port: r.port || undefined })) : undefined, volumes: f.volumes.length ? f.volumes.map((v) => ({ ...v, name: v.name.trim(), path: v.path.trim(), size: v.size.trim() })) : undefined, health: { ...old.health, readiness } } satisfies Container
}

/** Follows a service to its new name wherever others mention it. */
function renamed(s: Service, from: string, to: string): Service {
  const swap = (n?: string | null) => (n === from ? to : n ?? undefined)
  if (s.type === 'database') return s
  const at = from.replaceAll('-', '\\-')
  const within = (text: string) => text.replace(new RegExp(`(?<!\\$)(\\$\\{\\{\\s*services\\.)${at}(?=\\.)`, 'g'), `$1${to}`)
  const variables = s.variables?.map((v) => ({ ...v,
    ...(v.alias !== undefined && { alias: v.alias.replace(new RegExp(`^(\\s*services\\.)${at}(?=\\.)`), `$1${to}`) }),
    ...(v.value !== undefined && { value: within(v.value) }) }))
  const both = { variables, ...(s.files && { files: s.files.map((f) => ({ ...f, content: within(f.content) })) }), depends_on: s.depends_on?.map((d) => swap(d)!), image: s.image.from ? { ...s.image, from: swap(s.image.from) } : s.image }
  return s.type === 'job' ? { ...s, ...both, exclusive: swap(s.exclusive) } : { ...s, ...both, ...(s.routes && { routes: s.routes.map((r) => ({ ...r, service: swap(r.service)! })) }) }
}

/** The blueprint with a service added, or put in place of the one called `old`. */
export function put(spec: Spec, old: string | null, service: Service, stage: string): Spec {
  const moved = old !== null && old !== service.name
  const services = old === null ? [...spec.services, service] : spec.services.map((s) => (s.name === old ? service : s)).map((s) => (moved ? renamed(s, old, service.name) : s))
  const wanted = isStaged(service) ? stage : null
  let stages = spec.stages.map((s) => {
    const rest = s.services.map((n) => (n === old ? service.name : n))
    if (s.name !== wanted) return { ...s, services: rest.filter((n) => n !== service.name) }
    return { ...s, services: rest.includes(service.name) ? rest : [...rest, service.name] }
  })
  if (wanted !== null && !stages.some((s) => s.name === wanted)) {
    // Data first, then what prepares it, then what uses it.
    const holds = stages.findLastIndex((s) => s.services.some((n) => services.some((x) => x.name === n && x.type === 'database')))
    const at = service.type === 'database' ? 0 : service.type === 'job' ? holds + 1 : stages.length
    stages = stages.toSpliced(at, 0, { name: wanted, services: [service.name] })
  }
  return { ...spec, services, stages }
}

/** Takes a stage to another position; those in between make room. */
export const reorder = (spec: Spec, from: number, to: number): Spec => ({ ...spec, stages: spec.stages.toSpliced(from, 1).toSpliced(to, 0, spec.stages[from]) })

/** Nothing waits for it afterwards. Variables that point to it stay, and are reported as mistakes. */
export function drop(spec: Spec, name: string): Spec {
  return {
    ...spec, stages: spec.stages.map((s) => ({ ...s, services: s.services.filter((n) => n !== name) })),
    services: spec.services.filter((s) => s.name !== name).map((s) => (s.type === 'database' ? s : { ...s, depends_on: s.depends_on?.filter((d) => d !== name), ...(s.type === 'job' && s.exclusive === name && { exclusive: undefined }) })),
  }
}

/** Who would miss a service: by variable, by file, by path or by taking its image. */
export const users = (spec: Spec, name: string) => spec.services.filter((s) => s.type !== 'database' && s.name !== name
  && (s.image.from === name || (s.type === 'container' && s.routes?.some((r) => r.service === name)) || s.variables?.some((v) => `${v.alias ?? ''} ${v.value ?? ''}`.includes(`services.${name}.`)) || s.files?.some((f) => f.content.includes(`services.${name}.`)))).map((s) => s.name)

/** A browser and its system in a few words, from what it calls itself. */
export function browser(agent: string) {
  const first = (names: [RegExp, string][]) => names.find(([is]) => is.test(agent))?.[1]
  const name = first([[/Edg/, 'Edge'], [/OPR/, 'Opera'], [/Firefox|FxiOS/, 'Firefox'], [/Chrome|CriOS/, 'Chrome'], [/Safari/, 'Safari']])
  const system = first([[/Android/, 'Android'], [/iPhone|iPad/, 'iOS'], [/Windows/, 'Windows'], [/Mac OS/, 'macOS'], [/Linux/, 'Linux']])
  return name ? name + (system ? ` on ${system}` : '') : 'Unknown browser'
}
