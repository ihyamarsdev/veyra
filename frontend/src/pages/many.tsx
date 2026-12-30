import { Check, Loader2, X } from 'lucide-react'
import { useState } from 'react'
import { useQueryClient } from '@tanstack/react-query'
import { toast } from 'sonner'
import { call, type Environment } from '../api'
import { Button, Duration } from '../ui'

export type Doing = { what: 'extend' | 'delete'; envs: Environment[] }
type Result = 'busy' | 'done' | { problem: string }
const count = (n: number) => `${n} ${n === 1 ? 'environment' : 'environments'}`

/** Does one thing to several environments, each with a request of its own, so that one refusal stops nobody else. */
export function Many({ doing: { what, envs }, close }: { doing: Doing; close: () => void }) {
  const client = useQueryClient()
  const [ttl, setTtl] = useState('24h')
  const [results, setResults] = useState<Record<string, Result>>({})
  const left = envs.filter((e) => results[e.id] !== 'done'), busy = Object.values(results).includes('busy')
  const failed = Object.values(results).filter((r) => typeof r === 'object').length

  const go = async () => {
    const queue = [...left], say = (id: string, r: Result) => setResults((all) => ({ ...all, [id]: r }))
    let refused = 0
    const work = async () => {
      for (let e = queue.shift(); e; e = queue.shift()) {
        say(e.id, 'busy')
        try {
          await (what === 'delete' ? call('DELETE', `/environments/${e.id}`) : call('POST', `/environments/${e.id}/extend-ttl`, { ttl }))
          say(e.id, 'done')
        } catch (why) { refused++; say(e.id, { problem: (why as Error).message }) }
      }
    }
    await Promise.all(Array.from({ length: 4 }, work))
    void client.invalidateQueries()
    if (!refused) { toast.success(what === 'delete' ? `Deleting ${count(envs.length)}` : `${count(envs.length)} updated`); close() }
  }

  return (
    <form className="flex min-h-0 flex-1 flex-col" onSubmit={(e) => { e.preventDefault(); void go() }}>
      <div className="flex-1 space-y-5 overflow-y-auto p-6">
        {what === 'delete' ? <p>They are deleted <span className="font-medium">with their data</span>. This cannot be undone.</p>
          : <Duration label="Keep them for, from now" value={ttl} onChange={setTtl} hint="Counted from now, also for those that have more time left." />}
        <ul aria-live="polite" className="divide-y divide-line rounded-lg border border-line">{envs.map((e) => { const r = results[e.id]; return (
          <li key={e.id} className="flex items-start gap-3 px-3.5 py-2.5"><div className="min-w-0 flex-1"><p className="truncate font-medium">{e.name}</p><p className="truncate text-[13px] text-quiet">{e.source_branch}</p>{typeof r === 'object' && <p className="text-[13px] wrap-anywhere text-bad">{r.problem}</p>}</div>
            {r === 'busy' ? <Loader2 size={16} aria-label="Working" className="mt-0.5 animate-spin text-quiet" /> : r === 'done' ? <Check size={16} aria-label="Done" className="mt-0.5 text-ok" /> : r && <X size={16} aria-label="Refused" className="mt-0.5 text-bad" />}</li>) })}</ul>
      </div>
      <div className="space-y-3 border-t border-line px-6 py-4">
        {failed > 0 && !busy && <p role="alert" className="text-bad">{failed} of {envs.length} did not work.</p>}
        <div className="flex gap-2"><Button type="submit" look={what === 'delete' ? 'danger' : 'main'} busy={busy}>{failed && !busy ? 'Try again with the rest' : what === 'delete' ? `Delete ${count(envs.length)}` : 'Set time'}</Button><Button look="ghost" onClick={close}>{failed ? 'Close' : 'Cancel'}</Button></div>
      </div>
    </form>
  )
}
