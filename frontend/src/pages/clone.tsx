import { Plus, X } from 'lucide-react'
import type { ReactNode } from 'react'
import { Navigate } from 'react-router'
import { useGet, type Blueprint, type BlueprintVersion, type Environment } from '../api'
import type { Container, Job, Service } from '../spec'
import { Button, Choice, Duration, Form, Loaded, Text, Toggle, slugify, useFields } from '../ui'

type Override = { service: string; key: string; value: string; secret: boolean }
type Size = { replicas?: string; cpu_request?: string; cpu_limit?: string; memory_request?: string; memory_limit?: string }

/** Only what was filled in, as the API takes it. */
function sized(all: Record<string, Size>) {
  const out: Record<string, { replicas?: number; resources?: { requests?: Record<string, string>; limits?: Record<string, string> } }> = {}
  for (const [name, z] of Object.entries(all)) {
    const amounts = (kind: 'request' | 'limit') => Object.fromEntries((['cpu', 'memory'] as const).flatMap((r) => { const v = z[`${r}_${kind}`]?.trim(); return v ? [[r, v]] : [] }))
    const requests = amounts('request'), limits = amounts('limit')
    const resources = { ...(Object.keys(requests).length ? { requests } : {}), ...(Object.keys(limits).length ? { limits } : {}) }
    const size = { ...(z.replicas?.trim() ? { replicas: Number(z.replicas) } : {}), ...(Object.keys(resources).length ? { resources } : {}) }
    if (Object.keys(size).length) out[name] = size
  }
  return out
}

/** Creates an environment from a published version, with what should differ from it. */
export function CloneForm({ blueprint, before }: { blueprint: Blueprint; before?: ReactNode }) {
  const versions = useGet<BlueprintVersion[]>(`/blueprints/${blueprint.id}/versions`)
  return <Loaded query={versions}>{(rows) => <Fields key={blueprint.id} {...{ blueprint, before }} versions={rows} />}</Loaded>
}

function Fields({ blueprint, before, versions }: { blueprint: Blueprint; before?: ReactNode; versions: BlueprintVersion[] }) {
  const [v, bind] = useFields({ version: String(blueprint.latest_version), name: '', branch: '', commit: '', ttl: '', domain: '', deploy: true, tags: {} as Record<string, string>, parameters: {} as Record<string, string>, sizes: {} as Record<string, Size>, variables: [] as Override[] })
  const spec = versions.find((x) => String(x.version) === v.version)?.spec
  const own = (spec?.services ?? []).filter((s): s is Container | Job => s.type !== 'database' && !s.image.from)
  const configurable = (spec?.services ?? []).filter((s) => s.type !== 'database').map((s): [string, string] => [s.name, s.name])
  const open = (spec?.services ?? []).filter((s) => s.type === 'container' && s.exposure === 'public').length
  const change = (i: number, part: Partial<Override>) => bind('variables').onChange(v.variables.map((o, n) => (n === i ? { ...o, ...part } : o)))
  const asked = spec?.parameters ?? []
  // Only what was filled in: the rest keeps its default.
  const parameters = Object.fromEntries(asked.flatMap((p) => { const given = v.parameters[p.name] ?? ''; return given ? [[p.name, given]] : [] }))
  const answer = (name: string, value: string) => bind('parameters').onChange({ ...v.parameters, [name]: value })
  const images = Object.fromEntries(own.flatMap((s) => { const t = v.tags[s.name]?.trim(); return t ? [[s.name, t.startsWith('sha256:') ? { digest: t } : { tag: t }]] : [] }))
  const body = {
    version: Number(v.version), name: slugify(v.name), branch: v.branch || undefined, commit_sha: v.commit || undefined, ttl: v.ttl || undefined,
    domain: (open === 1 && v.domain) || undefined, images, parameters, sizes: sized(v.sizes), variables: v.variables, deploy: v.deploy,
  }
  return (
    <Form<Environment> request={['POST', `/blueprints/${blueprint.id}/clone`, body]} submit={v.deploy ? 'Create and deploy' : 'Create environment'} success={`${body.name} is on its way`} result={(e) => <Navigate to={`/environments/${e.id}`} />}>
      {before}
      <Text label="Name" autoFocus placeholder="qa-checkout" hint={v.name && slugify(v.name) !== v.name ? `Will be called ${slugify(v.name)}` : 'Appears in the preview address.'} {...bind('name')} />
      {versions.length > 1 && <Choice label="Version" options={versions.map((x) => [String(x.version), `Version ${x.version}${x.note ? `, ${x.note}` : ''}`])} {...bind('version')} />}
      {asked.map((p) => {
        const has = p.default !== undefined, hint = p.description
        const key = `${v.version} ${p.name}`, shared = { label: p.name, hint, optional: has, value: v.parameters[p.name] ?? '', onChange: (t: string) => answer(p.name, t) }
        if (p.choices?.length) return <Choice key={key} {...shared} options={p.choices.map((c): [string, string] => [c, c])} none={`${p.default} (default)`} />
        return <Text key={key} {...shared} type={p.secret ? 'password' : 'text'} placeholder={has ? p.default || 'Empty by default' : undefined} />
      })}
      {own.map((s) => <Text key={s.name} label={`Image tag of ${s.name}`} optional placeholder={s.image.digest ? s.image.digest.slice(0, 19) : !s.image.tag || s.image.tag.includes('${{') ? 'The commit below' : s.image.tag} value={v.tags[s.name] ?? ''} onChange={(t) => bind('tags').onChange({ ...v.tags, [s.name]: t })} />)}
      <Text label="Branch" optional placeholder="The application's default branch" {...bind('branch')} />
      <Text label="Commit" optional placeholder="Newest on the branch" hint="The full hash. Only used if the blueprint refers to the commit." {...bind('commit')} />
      {open === 1 && <Text label="Address" optional placeholder="Made from the name" hint="One name in front of the cluster's preview domain." {...bind('domain')} />}
      <Duration label="Keep it for" optional hint="Uses the blueprint's or application's normal time when empty." {...bind('ttl')} />
      <fieldset className="space-y-3">
        <legend className="mb-2 font-medium">Variables that differ</legend>
        {v.variables.map((o, i) => (
          <div key={i} className="space-y-3 rounded-lg border border-line p-3">
            <div className="flex justify-between"><span className="text-quiet">Variable {i + 1}</span><Button small look="ghost" icon={X} aria-label={`Remove variable ${i + 1}`} onClick={() => bind('variables').onChange(v.variables.filter((_, n) => n !== i))} /></div>
            <Choice label="Service" options={configurable} value={o.service} onChange={(service) => change(i, { service })} />
            <Text label="Name" placeholder="LOG_LEVEL" value={o.key} onChange={(key) => change(i, { key })} />
            <Text label="Value" optional type={o.secret ? 'password' : 'text'} value={o.value} onChange={(value) => change(i, { value })} />
            <Toggle label="Secret" hint="Encrypted, and never shown again." value={o.secret} onChange={(secret) => change(i, { secret })} />
          </div>))}
        <Button small icon={Plus} disabled={!configurable.length} onClick={() => bind('variables').onChange([...v.variables, { service: configurable.length === 1 ? configurable[0][0] : '', key: '', value: '', secret: false }])}>Add variable</Button>
      </fieldset>
      <Sizes services={(spec?.services ?? []).filter((s) => s.type !== 'job')} value={v.sizes} onChange={bind('sizes').onChange} />
      <Toggle label="Deploy now" hint="Otherwise it waits without taking a place in the cluster." {...bind('deploy')} />
    </Form>
  )
}

/** Replicas and resources that differ from the blueprint, folded away until wanted. */
function Sizes({ services, value, onChange }: { services: Service[]; value: Record<string, Size>; onChange: (v: Record<string, Size>) => void }) {
  if (!services.length) return null
  const set = (name: string, part: Size) => onChange({ ...value, [name]: { ...value[name], ...part } })
  const changed = Object.keys(sized(value)).length
  return (
    <details className="group rounded-lg border border-line" open={changed > 0}>
      <summary className="cursor-pointer px-3 py-2.5 font-medium">Size{changed > 0 && <span className="ml-2 text-quiet">{changed} {changed === 1 ? 'service differs' : 'services differ'}</span>}<span className="block text-[13px] font-normal text-quiet">Replicas, CPU and memory for this environment only. Empty means what the blueprint says.</span></summary>
      <div className="space-y-4 border-t border-line p-3">
        {services.map((s) => {
          const z = value[s.name] ?? {}, r = s.resources ?? {}
          const field = (key: keyof Size, label: string, now: string | null | undefined, numeric = false) => (
            <Text key={key} label={label} optional inputMode={numeric ? 'numeric' : undefined} placeholder={now ?? (numeric ? '1' : 'Cluster default')} value={z[key] ?? ''} onChange={(t) => set(s.name, { [key]: t })} />
          )
          return (
            <fieldset key={s.name} className="space-y-3">
              <legend className="mb-2 font-mono text-sm">{s.name}</legend>
              <div className="grid gap-3 sm:grid-cols-2">
                {s.type === 'container' && field('replicas', 'Replicas', String(s.replicas ?? 1), true)}
                {field('cpu_request', 'CPU request', r.requests?.cpu)}
                {field('cpu_limit', 'CPU limit', r.limits?.cpu)}
                {field('memory_request', 'Memory request', r.requests?.memory)}
                {field('memory_limit', 'Memory limit', r.limits?.memory)}
              </div>
            </fieldset>
          )
        })}
      </div>
    </details>
  )
}
