import { useState } from 'react'
import { Duration, Tags, Text } from './ui'

/** What the API stores; everything is optional and falls back to the level above. */
export type Policy = {
  enabled?: boolean | null
  triggers?: {
    pull_request?: { enabled: boolean } | null; workflow?: { enabled: boolean } | null; manual?: { enabled: boolean } | null
    branch?: { enabled: boolean; include?: string[]; exclude?: string[] } | null
    scheduled?: { enabled: boolean; cron?: string; branch?: string | null } | null
  }
  lifecycle?: { default_ttl?: string | null; max_ttl?: string | null; cleanup_on_expiration?: boolean | null; cleanup_on_pr_close?: boolean | null; cleanup_on_branch_delete?: boolean | null }
  resources?: { defaults?: { requests?: Amounts; limits?: Amounts }; quota?: Record<string, string | number | null> }
}
type Amounts = { cpu?: string | null; memory?: string | null }

type Tri = boolean | null | undefined
function OnOff({ label, hint, value, onChange }: { label: string; hint?: string; value: Tri; onChange: (v: Tri) => void }) {
  const options: [Tri, string][] = [[undefined, 'Inherit'], [true, 'On'], [false, 'Off']]
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
      <div className="min-w-0 flex-1 basis-48"><p className="font-medium">{label}</p>{hint && <p className="text-[13px] text-quiet">{hint}</p>}</div>
      <div role="group" aria-label={label} className="inline-flex gap-0.5 rounded-lg bg-raise p-0.5">
        {options.map(([v, l]) => <button key={l} type="button" aria-pressed={(value ?? undefined) === v} onClick={() => onChange(v)} className={`h-7 rounded-md px-2.5 text-xs font-medium ${(value ?? undefined) === v ? 'bg-panel shadow-sm' : 'text-quiet hover:text-ink'}`}>{l}</button>)}
      </div>
    </div>
  )
}

const Group = ({ title, children }: { title: string; children: React.ReactNode }) => <fieldset className="space-y-4 border-t border-line pt-5 first:border-0 first:pt-0"><legend className="float-left mb-4 w-full text-[15px] font-semibold">{title}</legend><div className="clear-both space-y-4">{children}</div></fieldset>

export function usePolicy(initial: object) {
  const [policy, set] = useState(initial as Policy)
  const t = policy.triggers ?? {}, l = policy.lifecycle ?? {}, r = policy.resources ?? {}
  const trigger = (v: Policy['triggers']) => set({ ...policy, triggers: { ...t, ...v } })
  const life = (v: Policy['lifecycle']) => set({ ...policy, lifecycle: { ...l, ...v } })
  const toggle = (v: Tri) => (v == null ? null : { enabled: v })
  const quota = (k: string) => ({ value: String(r.quota?.[k] ?? ''), onChange: (v: string) => set({ ...policy, resources: { ...r, quota: { ...r.quota, [k]: v === '' ? null : k === 'pods' ? Number(v) || v : v } } }) })
  const amount = (kind: 'requests' | 'limits', k: 'cpu' | 'memory') => ({
    value: r.defaults?.[kind]?.[k] ?? '',
    onChange: (v: string) => set({ ...policy, resources: { ...r, defaults: { ...r.defaults, [kind]: { ...r.defaults?.[kind], [k]: v || null } } } }),
  })
  const branch = t.branch ?? undefined, scheduled = t.scheduled ?? undefined
  const editor = (
    <div className="space-y-6">
      <Group title="Create environments from">
        <OnOff label="Pull requests, by webhook" hint="Off unless the organization turns it on. Not needed if a workflow deploys them." value={t.pull_request?.enabled} onChange={(v) => trigger({ pull_request: toggle(v) })} />
        <OnOff label="Branches" hint="Only branches that match a pattern below." value={branch?.enabled} onChange={(v) => trigger({ branch: v == null ? null : { include: [], exclude: [], ...branch, enabled: v } })} />
        {branch?.enabled && <div className="grid gap-4 sm:grid-cols-2">
          <Tags label="Include" optional placeholder="feature/**" value={branch.include ?? []} onChange={(include) => trigger({ branch: { ...branch, include } })} />
          <Tags label="Exclude" optional placeholder="main" value={branch.exclude ?? []} onChange={(exclude) => trigger({ branch: { ...branch, exclude } })} />
        </div>}
        <OnOff label="GitHub workflows" value={t.workflow?.enabled} onChange={(v) => trigger({ workflow: toggle(v) })} />
        <OnOff label="People, by hand" value={t.manual?.enabled} onChange={(v) => trigger({ manual: toggle(v) })} />
        <OnOff label="A schedule" value={scheduled?.enabled} onChange={(v) => trigger({ scheduled: v == null ? null : { cron: '0 2 * * *', ...scheduled, enabled: v } })} />
        {scheduled?.enabled && <div className="grid gap-4 sm:grid-cols-2">
          <Text label="When (cron, UTC)" hint="0 2 * * * is every night at 02:00." value={scheduled.cron ?? ''} onChange={(cron) => trigger({ scheduled: { ...scheduled, cron } })} />
          <Text label="Branch" optional placeholder="Default branch" value={scheduled.branch ?? ''} onChange={(b) => trigger({ scheduled: { ...scheduled, branch: b || null } })} />
        </div>}
      </Group>
      <Group title="How long they live">
        <div className="grid gap-4 sm:grid-cols-2">
          <Duration label="Normally" optional hint="Inherited when empty." value={l.default_ttl ?? ''} onChange={(v) => life({ default_ttl: v || null })} />
          <Duration label="At most" optional hint="Cannot exceed the level above." value={l.max_ttl ?? ''} onChange={(v) => life({ max_ttl: v || null })} />
        </div>
        <OnOff label="Delete when time is up" value={l.cleanup_on_expiration} onChange={(v) => life({ cleanup_on_expiration: v ?? null })} />
        <OnOff label="Delete when the pull request closes" value={l.cleanup_on_pr_close} onChange={(v) => life({ cleanup_on_pr_close: v ?? null })} />
        <OnOff label="Delete when the branch is deleted" value={l.cleanup_on_branch_delete} onChange={(v) => life({ cleanup_on_branch_delete: v ?? null })} />
      </Group>
      <Group title="Resources">
        <p className="text-quiet">Each container gets</p>
        <div className="grid grid-cols-2 gap-4 sm:grid-cols-4">
          <Text label="CPU request" optional placeholder="100m" {...amount('requests', 'cpu')} /><Text label="CPU limit" optional placeholder="500m" {...amount('limits', 'cpu')} />
          <Text label="Memory request" optional placeholder="128Mi" {...amount('requests', 'memory')} /><Text label="Memory limit" optional placeholder="512Mi" {...amount('limits', 'memory')} />
        </div>
        <p className="text-quiet">A whole environment may use</p>
        <div className="grid grid-cols-2 gap-4 sm:grid-cols-3">
          <Text label="CPU" optional placeholder="8" {...quota('limits.cpu')} /><Text label="Memory" optional placeholder="16Gi" {...quota('limits.memory')} /><Text label="Pods" optional placeholder="20" {...quota('pods')} />
        </div>
      </Group>
    </div>
  )
  return [policy, editor] as const
}
