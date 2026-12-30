import { useState } from 'react'
import type { Blueprint, BlueprintVersion } from '../api'
import { compare, type Section } from '../compare'
import type { Spec } from '../spec'
import { Choice, cx } from '../ui'

const tones = { added: 'bg-ok-soft text-ok', removed: 'bg-bad-soft text-bad', changed: 'bg-raise text-quiet' }
const titles = { added: 'Added', removed: 'Removed', changed: 'Changed' }

function Part({ s }: { s: Section }) {
  return (
    <section className="rounded-lg border border-line">
      <h3 className="flex items-center justify-between gap-3 border-b border-line px-3.5 py-2.5 font-medium">{s.name}<span className={cx('rounded-md px-2 py-0.5 text-xs', tones[s.kind])}>{titles[s.kind]}</span></h3>
      <dl className="divide-y divide-line">{s.changes.map((c) => (
        <div key={c.what} className="px-3.5 py-2.5"><dt className="text-[13px] text-quiet first-letter:uppercase">{c.what}</dt>
          <dd className="mt-0.5 space-y-0.5 font-mono text-xs wrap-anywhere whitespace-pre-wrap">
            {c.from !== undefined && <p className="text-bad"><span className="sr-only">Before: </span><span aria-hidden>− </span><del className={s.kind === 'removed' ? 'no-underline' : ''}>{c.from}</del></p>}
            {c.to !== undefined && <p className="text-ok"><span className="sr-only">After: </span><span aria-hidden>+ </span>{c.to}</p>}
          </dd></div>))}</dl>
    </section>
  )
}

export function Changes({ from, to }: { from: Spec; to: Spec }) {
  const found = compare(from, to)
  if (!found.length) return <p className="rounded-lg bg-raise px-3.5 py-2.5 text-quiet">{JSON.stringify(from) === JSON.stringify(to) ? 'They are the same.' : 'Only the order in which things are written differs, which changes nothing.'}</p>
  return <div className="space-y-4">{found.map((s) => <Part key={`${s.kind} ${s.name}`} s={s} />)}</div>
}

/** One version against another or the draft, always from the older to the newer. */
export function CompareVersions({ blueprint, versions, version }: { blueprint: Blueprint; versions: BlueprintVersion[]; version: number }) {
  // As it was when this opened; it would shift under the reader otherwise.
  const [all] = useState(() => [{ id: 'draft', name: 'The draft', spec: blueprint.draft }, ...versions.map((v) => ({ id: String(v.version), name: `Version ${v.version}${v.note ? `, ${v.note}` : ''}`, spec: v.spec }))])
  const mine = all.findIndex((x) => x.id === String(version))
  // The one before it, which tells what this version brought; the first has only later ones.
  const [other, choose] = useState((all[mine + 1] ?? all[mine - 1]).id)
  const at = all.findIndex((x) => x.id === other)
  const [older, newer] = at > mine ? [all[at], all[mine]] : [all[mine], all[at]]
  return (
    <div className="space-y-5 overflow-y-auto p-6">
      <Choice label={`Compare version ${version} with`} options={all.filter((_, i) => i !== mine).map((x) => [x.id, x.name])} value={other} onChange={choose} />
      <p className="text-quiet">From <span className="font-medium text-ink">{older.id === 'draft' ? 'the draft' : `version ${older.id}`}</span> to <span className="font-medium text-ink">{newer.id === 'draft' ? 'the draft' : `version ${newer.id}`}</span>:</p>
      <Changes from={older.spec} to={newer.spec} />
    </div>
  )
}
