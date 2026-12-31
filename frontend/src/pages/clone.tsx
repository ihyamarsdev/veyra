import { Plus, X } from 'lucide-react'
import type { ReactNode } from 'react'
import { Navigate } from 'react-router'
import { useGet, type Blueprint, type BlueprintVersion, type Environment } from '../api'
import type { Container, Job } from '../spec'
import { Button, Choice, Duration, Form, Loaded, Text, Toggle, slugify, useFields } from '../ui'

type Override = { service: string; key: string; value: string; secret: boolean }

/** Creates an environment from a published version, with what should differ from it. */
export function CloneForm({ blueprint, before }: { blueprint: Blueprint; before?: ReactNode }) {
  const versions = useGet<BlueprintVersion[]>(`/blueprints/${blueprint.id}/versions`)
  return <Loaded query={versions}>{(rows) => <Fields key={blueprint.id} {...{ blueprint, before }} versions={rows} />}</Loaded>
}

function Fields({ blueprint, before, versions }: { blueprint: Blueprint; before?: ReactNode; versions: BlueprintVersion[] }) {
  const [v, bind] = useFields({ version: String(blueprint.latest_version), name: '', branch: '', commit: '', ttl: '', domain: '', deploy: true, tags: {} as Record<string, string>, parameters: {} as Record<string, string>, variables: [] as Override[] })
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
    domain: (open === 1 && v.domain) || undefined, images, parameters, variables: v.variables, deploy: v.deploy,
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
      <Toggle label="Deploy now" hint="Otherwise it waits without taking a place in the cluster." {...bind('deploy')} />
    </Form>
  )
}
