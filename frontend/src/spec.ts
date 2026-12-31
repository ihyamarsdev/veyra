/** A blueprint's content, as `crates/core/src/spec.rs` defines it. */
type Amounts = { cpu?: string | null; memory?: string | null }
export type Probe = { type: 'http' | 'https' | 'tcp'; path?: string | null; port?: number | null; [more: string]: unknown }
export type Variable = { key: string; value?: string; alias?: string; secret_ref?: { connection: string; name: string }; generated?: number }
/** What is under a path of a public address, and where it leads. */
export type Route = { path: string; service: string; port?: number }
/** A text file, put into the container read-only. */
export type File = { path: string; content: string }
export type Volume = { name: string; path: string; size: string; class?: string | null }
type Image = { repository?: string; tag?: string; digest?: string; from?: string }
type Common = { name: string; /** Nodes to run on, by a name the cluster knows. */ placement?: string; resources?: { requests?: Amounts; limits?: Amounts } }
export type Container = Common & {
  type: 'container'; image: Image; port: number; ports?: number[]; routes?: Route[]; replicas?: number; command?: string[]; args?: string[]; run_as_user?: number; required?: boolean; exposure?: 'public' | 'internal'
  health?: { verify?: { path: string; expected_status?: number[] }; startup?: Probe | null; readiness?: Probe | null; liveness?: Probe | null }; variables?: Variable[]; files?: File[]; volumes?: Volume[]; depends_on?: string[]
}
export type Engine = 'postgresql' | 'redis'
export type Database = Common & { type: 'database'; engine: Engine; version: string; storage: { size: string; class?: string | null } }
export type Job = Common & { type: 'job'; image: Image; command?: string[]; args?: string[]; run_as_user?: number; on_failure?: 'stop' | 'continue'; hooks: string[]; schedule?: string; once?: boolean; exclusive?: string | null; timeout?: string; retries?: number; variables?: Variable[]; files?: File[]; depends_on?: string[] }
export type Service = Container | Database | Job
/** Asked when an environment is made. In an environment's own spec, `default` is what was chosen. */
export type Parameter = { name: string; description?: string; default?: string; choices?: string[]; secret?: boolean }
export type Spec = {
  services: Service[]; stages: { name: string; services: string[] }[]
  domain?: { pull_request: string; branch: string; named: string }; lifecycle?: { default_ttl?: string | null }; parameters?: Parameter[]
}

export type Node = { id: string; kind: 'gateway' | 'container' | 'db' | 'job'; name: string; type: string; meta: string; foot: string; note: string; hub?: boolean; column: number; /** Down against someone's will, or switched off. */ state?: 'down' | 'off' }
export type Edge = { from: string; to: string; label: string; dashed?: boolean; /** Nothing passes through it now. */ still?: boolean }

/** What sets the kinds of database apart. The newest version comes first. */
export const engines: Record<Engine, { label: string; port: number; versions: string[]; offers: string[] }> = {
  postgresql: { label: 'PostgreSQL', port: 5432, versions: ['17', '16', '15', '14'], offers: ['connection_url', 'host', 'port', 'database', 'username', 'password'] },
  redis: { label: 'Redis', port: 6379, versions: ['8', '7'], offers: ['connection_url', 'host', 'port', 'password'] },
}

export const hookName = (h: string) => { const s = h.replace('_', ' '); return s[0].toUpperCase() + s.slice(1) }
export const runsAt = (j: Job) => (j.schedule ? `At ${j.schedule} UTC` : j.hooks.map(hookName).join(', ') || 'Never')
export const imageName = (i: Image) => (i.from ? `Same as ${i.from}` : `${i.repository ?? '?'}${i.digest ? `@${i.digest.slice(0, 15)}…` : `:${i.tag?.includes('deployment.commit_sha') || !i.tag ? 'commit' : i.tag}`}`)
export const dependsOn = (s: Service) => (s.type === 'database' ? [] : s.depends_on ?? [])
export const variablesOf = (s: Service) => (s.type === 'database' ? [] : s.variables ?? [])
export const filesOf = (s: Service) => (s.type === 'database' ? [] : s.files ?? [])
export const volumesOf = (s: Service) => (s.type === 'container' ? s.volumes ?? [] : [])
/** How many disks an environment takes, of which it can have four. */
export const disks = (spec: Spec) => spec.services.reduce((n, s) => n + (s.type === 'database' ? 1 : volumesOf(s).length), 0)
const portOf = (s: Service) => (s.type === 'database' ? engines[s.engine].port : s.type === 'container' ? s.port : undefined)

/** Services named by the variables and files of one, whether as an alias or inside a text. */
const referred = (s: Service) => [...[...variablesOf(s).map((v) => `${v.alias ?? ''} ${v.value ?? ''}`), ...filesOf(s).map((f) => f.content)].join(' ').matchAll(/services\.([a-z0-9-]+)\./g)].map((m) => m[1])

/** What talks to what. A gateway stands in front of whatever is public. */
export function graph(spec: Spec): { nodes: Node[]; edges: Edge[] } {
  const nodes: Node[] = [], edges: Edge[] = []
  const known = new Map(spec.services.map((s) => [s.name, s]))
  const stage = (name: string) => { const i = spec.stages.findIndex((s) => s.services.includes(name)); return i < 0 ? 'No stage' : `Stage ${i + 1}` }
  for (const s of spec.services) {
    if (s.type === 'container') {
      const open = s.exposure === 'public'
      nodes.push({ id: s.name, kind: 'container', name: s.name, type: open ? 'Public container' : 'Container', meta: imageName(s.image), foot: stage(s.name), note: `${(s.health?.readiness?.type ?? 'tcp').toUpperCase()} · ${s.port}`, hub: open, column: open ? 1 : 2 })
      if (open) {
        nodes.push({ id: `gateway:${s.name}`, kind: 'gateway', name: 'Preview gateway', type: 'HTTPS endpoint', meta: spec.domain?.pull_request ?? 'Preview domain', foot: 'Shared gateway', note: 'HTTPS · 443', column: 0 })
        edges.push({ from: `gateway:${s.name}`, to: s.name, label: 'HTTPS' })
        for (const r of s.routes ?? []) if (r.service !== s.name && known.has(r.service)) edges.push({ from: `gateway:${s.name}`, to: r.service, label: r.path })
      }
    } else if (s.type === 'database') {
      nodes.push({ id: s.name, kind: 'db', name: s.name, type: `${engines[s.engine].label} ${s.version}`, meta: `${s.storage.size} · Persistent`, foot: stage(s.name), note: `TCP · ${engines[s.engine].port}`, column: 2 })
    } else {
      nodes.push({ id: s.name, kind: 'job', name: s.name, type: s.schedule ? 'Scheduled job' : 'Lifecycle job', meta: s.command?.join(' ') || imageName(s.image), foot: s.hooks.includes('before_deploy') ? stage(s.name) : 'On its own', note: s.schedule ?? (s.hooks[0] ? hookName(s.hooks[0]) : 'Never'), column: 0 })
    }
    const talks = new Set([...referred(s), ...dependsOn(s)])
    for (const name of talks) {
      const other = known.get(name)
      if (!other || name === s.name) continue
      if (other.type === 'job') edges.push({ from: name, to: s.name, label: hookName(other.hooks[0] ?? 'job'), dashed: true })
      else if (s.type === 'container') edges.push({ from: s.name, to: name, label: String(portOf(other)) })
    }
    // A job shows its database only when nothing else would tie it to the picture.
    if (s.type === 'job' && !spec.services.some((o) => dependsOn(o).includes(s.name)))
      for (const name of talks) if (known.get(name)?.type === 'database') edges.push({ from: s.name, to: name, label: s.schedule ? 'Schedule' : hookName(s.hooks[0] ?? 'job'), dashed: true })
  }
  // Entrances first, so the eye starts where a request does.
  nodes.sort((a, b) => Number(b.kind === 'gateway') - Number(a.kind === 'gateway'))
  return { nodes, edges }
}

/** A working outline: the application, its own database and a migration in front of it. */
export const starter = (app: string): Spec => ({
  services: [
    { type: 'database', name: 'postgres', engine: 'postgresql', version: '16', storage: { size: '10Gi' } },
    { type: 'job', name: 'migrate', image: { from: app }, command: ['/app/migrate', 'up'], hooks: ['before_deploy', 'before_start'], exclusive: 'postgres', depends_on: ['postgres'], variables: [{ key: 'DATABASE_URL', alias: 'services.postgres.connection_url' }] },
    { type: 'container', name: app, image: { repository: app, tag: '${{ deployment.commit_sha }}' }, port: 8080, exposure: 'public', health: { readiness: { type: 'http', path: '/health' } }, depends_on: ['postgres', 'migrate'], variables: [{ key: 'DATABASE_URL', alias: 'services.postgres.connection_url' }, { key: 'APP_URL', alias: 'environment.public_url' }] },
  ],
  stages: [{ name: 'Infrastructure', services: ['postgres'] }, { name: 'Initialization', services: ['migrate'] }, { name: 'Application', services: [app] }],
})
