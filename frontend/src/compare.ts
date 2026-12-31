import { line } from './edit.ts'
import { filesOf, variablesOf, volumesOf, type Service, type Spec, type Variable } from './spec.ts'

export type Change = { what: string; from?: string; to?: string }
/** A service, or what belongs to the whole blueprint. */
export type Section = { name: string; kind: 'added' | 'removed' | 'changed'; changes: Change[] }

const source = (v: Variable) =>
  v.alias !== undefined ? `\${{ ${v.alias} }}` : v.generated !== undefined ? `generated, ${v.generated} characters` : v.secret_ref ? `secret ${v.secret_ref.name} from ${v.secret_ref.connection}` : v.value || '(empty)'

/** Every setting under a name people can read. Whatever this does not know still shows up, under its path. */
function settings(value: unknown, path: string[], out: Map<string, string>) {
  if (value === null || value === undefined) return out
  if (Array.isArray(value)) {
    if (value.length) out.set(path.join(' '), ['command', 'args'].includes(path.at(-1)!) ? line(value) : [...value].map((x) => (typeof x === 'object' ? JSON.stringify(x) : String(x))).sort().join(', '))
  } else if (typeof value === 'object') {
    for (const [k, v] of Object.entries(value)) settings(v, [...path, k.replaceAll('_', ' ')], out)
  } else out.set(path.join(' '), String(value))
  return out
}

const ofService = (s: Service) => {
  const { name: _, ...rest } = s as Service & { variables?: unknown; files?: unknown; volumes?: unknown; routes?: unknown }
  delete rest.variables; delete rest.files; delete rest.volumes; delete rest.routes
  const out = settings(rest, [], new Map())
  for (const v of variablesOf(s)) out.set(`variable ${v.key}`, source(v))
  for (const f of filesOf(s)) out.set(`file ${f.path}`, f.content || '(empty)')
  if (s.type === 'container') for (const r of s.routes ?? []) out.set(`path ${r.path}`, `${r.service}${r.port ? `:${r.port}` : ''}`)
  for (const v of volumesOf(s)) out.set(`volume ${v.name}`, [v.path, v.size, v.class].filter(Boolean).join(', '))
  return out
}

function between(a: Map<string, string>, b: Map<string, string>): Change[] {
  return [...new Set([...a.keys(), ...b.keys()])].filter((k) => a.get(k) !== b.get(k)).map((what) => ({ what, from: a.get(what), to: b.get(what) }))
}

/** What differs from one definition to another. The order in which services and variables are written means nothing. */
export function compare(from: Spec, to: Spec): Section[] {
  const none = new Map<string, string>()
  const old = new Map(from.services.map((s) => [s.name, s])), now = new Map(to.services.map((s) => [s.name, s]))
  const sections: Section[] = [...new Set([...now.keys(), ...old.keys()])].map((name) => {
    const a = old.get(name), b = now.get(name)
    return { name, kind: !a ? 'added' : !b ? 'removed' : 'changed', changes: between(a ? ofService(a) : none, b ? ofService(b) : none) }
  })
  const stages = (s: Spec) => {
    const out = new Map(s.stages.map((x) => [x.name, [...x.services].sort().join(', ') || '(empty)']))
    if (s.stages.length) out.set('order', s.stages.map((x) => x.name).join(' → '))
    return out
  }
  sections.push({ name: 'Stages', kind: 'changed', changes: between(stages(from), stages(to)) })
  const parameters = (s: Spec) => new Map((s.parameters ?? []).flatMap((p): [string, string][] => [
    [p.name, p.secret ? 'secret' : p.default !== undefined ? `default ${p.default || '(empty)'}` : 'required'],
    ...(p.choices?.length ? [[`${p.name} choices`, p.choices.join(', ')] as [string, string]] : []),
    ...(p.description ? [[`${p.name} description`, p.description] as [string, string]] : []),
  ]))
  sections.push({ name: 'Parameters', kind: 'changed', changes: between(parameters(from), parameters(to)) })
  const rest = ({ services: _, stages: __, parameters: ___, ...more }: Spec) => settings(more, [], new Map())
  sections.push({ name: 'Address and time', kind: 'changed', changes: between(rest(from), rest(to)) })
  return sections.filter((s) => s.changes.length)
}
