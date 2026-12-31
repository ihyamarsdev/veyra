import { Check, ChevronDown, Copy, Loader2, X } from 'lucide-react'
import { AlertDialog, Dialog, Tabs as RTabs } from 'radix-ui'
import { createContext, useContext, useEffect, useId, useRef, useState, type ButtonHTMLAttributes, type ReactNode } from 'react'
import { Link, useOutletContext, useSearchParams } from 'react-router'
import type { UseQueryResult } from '@tanstack/react-query'
import { toast } from 'sonner'
import mark from './assets/veyra/brand/mark.svg'
import logoDark from './assets/veyra/brand/logo-dark.svg'
import logoLight from './assets/veyra/brand/logo-light.svg'
import restricted from './assets/veyra/illustrations/access-restricted.svg'
import noDeployments from './assets/veyra/illustrations/empty-deployments.svg'
import noEnvironments from './assets/veyra/illustrations/empty-environments.svg'
import type { Icon } from './icons'
import { useAct, type ApiError, type Environment, type Me, type Org } from './api'

export const useShell = () => useOutletContext<{ me: Me; org: Org }>()
export const cx = (...c: (string | false | null | undefined)[]) => c.filter(Boolean).join(' ')

/** `onDark` is for surfaces that stay dark in either theme. */
export const Logo = ({ onDark, className }: { onDark?: boolean; className?: string }) => (
  <span className={cx('-ml-1 block', className)}>
    {!onDark && <img src={logoLight} alt="veyra" width={125} height={40} className="dark:hidden" />}
    <img src={logoDark} alt="veyra" width={125} height={40} className={cx(!onDark && 'hidden dark:block')} />
  </span>
)

export const Mark = () => <img src={mark} alt="" width={30} height={30} />

/* Buttons ------------------------------------------------------------------ */

const looks = {
  main: 'bg-solid text-white hover:brightness-110 border-transparent',
  plain: 'bg-panel border-line hover:bg-raise',
  ghost: 'border-transparent text-quiet hover:bg-raise hover:text-ink',
  danger: 'bg-panel border-line text-bad hover:bg-bad-soft hover:border-bad/30',
}
type Look = keyof typeof looks
export const buttonClass = (look: Look = 'plain', small = false) =>
  cx('inline-flex shrink-0 items-center justify-center gap-1.5 whitespace-nowrap rounded-lg border font-medium transition duration-150 active:not-disabled:scale-[.97] disabled:opacity-50', small ? 'h-8 px-2.5' : 'h-9 px-3.5', looks[look])

type ButtonProps = { look?: Look; small?: boolean; icon?: Icon; busy?: boolean } & ButtonHTMLAttributes<HTMLButtonElement>
export function Button({ look, small, icon: Icon, busy, children, className, ...p }: ButtonProps) {
  return (
    <button type="button" {...p} disabled={p.disabled || busy} className={cx(buttonClass(look, small), !children && 'aspect-square !px-0', className)}>
      {busy ? <Loader2 size={16} className="animate-spin" /> : Icon && <Icon size={16} />}{children}
    </button>
  )
}

type Request = [method: string, path: string, body?: unknown]

/** Performs one request on click and says how it went. */
export function Act({ request, success, ...p }: { request: Request; success: string } & ButtonProps) {
  const act = useAct()
  return <Button {...p} busy={act.isPending} onClick={() => act.mutate(request, { onSuccess: () => toast.success(success), onError: (e) => toast.error(e.message) })} />
}

export function Confirm({ request, success, title, text, action, onDone, ...p }: {
  request: Request; success: string; title: string; text: ReactNode; action: string; onDone?: () => void
} & ButtonProps) {
  const act = useAct()
  const [open, setOpen] = useState(false)
  return (
    <AlertDialog.Root open={open} onOpenChange={(o) => { setOpen(o); act.reset() }}>
      <AlertDialog.Trigger asChild><Button {...p} /></AlertDialog.Trigger>
      <AlertDialog.Portal>
        <AlertDialog.Overlay className="veil fixed inset-0 z-40 bg-black/45" />
        <AlertDialog.Content className="dialog fixed top-1/2 left-1/2 z-50 w-[min(26rem,92vw)] -translate-1/2 rounded-2xl border border-line bg-panel p-6 shadow-2xl">
          <AlertDialog.Title className="text-base font-semibold">{title}</AlertDialog.Title>
          <AlertDialog.Description className="mt-2 text-quiet">{text}</AlertDialog.Description>
          {act.error && <div className="mt-4"><Problem error={act.error} /></div>}
          <div className="mt-6 flex justify-end gap-2">
            <AlertDialog.Cancel asChild><Button>Cancel</Button></AlertDialog.Cancel>
            <button type="button" disabled={act.isPending} className={cx(buttonClass(), '!border-transparent !bg-bad !text-panel hover:brightness-110')}
              onClick={() => act.mutate(request, { onSuccess: () => { toast.success(success); setOpen(false); onDone?.() } })}>
              {act.isPending && <Loader2 size={16} className="animate-spin" />}{action}
            </button>
          </div>
        </AlertDialog.Content>
      </AlertDialog.Portal>
    </AlertDialog.Root>
  )
}

export function CopyButton({ text, label = 'Copy' }: { text: string; label?: string }) {
  const [done, setDone] = useState(false)
  const copy = () => navigator.clipboard.writeText(text).then(() => { setDone(true); setTimeout(() => setDone(false), 1500) }, () => toast.error('The browser did not allow copying'))
  return <button type="button" aria-label={label} title={label} onClick={copy} className="rounded p-1 text-quiet hover:bg-raise hover:text-ink">{done ? <Check size={14} className="pop text-ok" /> : <Copy size={14} />}</button>
}

/* Sheets and forms ----------------------------------------------------------- */

/** Closes the surrounding sheet; null outside one. */
const Close = createContext<(() => void) | null>(null)

/** A panel from the right. Its content is mounted fresh each time it opens. With `keep`, a click beside it loses nothing. Without a trigger, `open` decides. */
export function Sheet({ trigger, open: shown, onOpen, title, text, wide, keep, children }: { trigger?: ReactNode; open?: boolean; onOpen?: (open: boolean) => void; title: string; text?: ReactNode; wide?: boolean; keep?: boolean; children: ReactNode }) {
  const [own, setOwn] = useState(false)
  const open = shown ?? own, setOpen = onOpen ?? setOwn
  return (
    <Dialog.Root open={open} onOpenChange={setOpen}>
      {trigger && <Dialog.Trigger asChild>{trigger}</Dialog.Trigger>}
      <Dialog.Portal>
        <Dialog.Overlay className="veil fixed inset-0 z-40 bg-black/45" />
        <Dialog.Content aria-describedby={undefined} onInteractOutside={(e) => { if (keep) e.preventDefault() }} className={cx('sheet fixed inset-y-0 right-0 z-50 flex w-full flex-col border-l border-line bg-panel shadow-2xl', wide ? 'max-w-2xl' : 'max-w-md')}>
          <div className="flex items-start justify-between gap-4 border-b border-line px-6 py-4">
            <div><Dialog.Title className="text-base font-semibold">{title}</Dialog.Title>{text && <p className="mt-1 text-quiet">{text}</p>}</div>
            <Dialog.Close asChild><Button look="ghost" small icon={X} aria-label="Close" /></Dialog.Close>
          </div>
          <Close.Provider value={() => setOpen(false)}>{children}</Close.Provider>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  )
}

/** Sends `request` when submitted. Inside a sheet it closes it, unless `result` has something to show. */
export function Form<R>({ request, submit, success, result, children }: {
  request: Request; submit: string; success: string; result?: (r: R) => ReactNode; children: ReactNode
}) {
  const close = useContext(Close)
  const act = useAct<R>()
  if (act.data !== undefined && result) return <div className="space-y-5 overflow-y-auto p-6">{result(act.data)}<Button onClick={() => close?.()}>Done</Button></div>
  return (
    <form className="flex min-h-0 flex-1 flex-col" onSubmit={(e) => { e.preventDefault(); act.mutate(request, { onSuccess: () => { toast.success(success); if (!result) close?.() } }) }}>
      <div className={cx('flex-1 space-y-5', close && 'overflow-y-auto p-6')}>{children}</div>
      <div className={cx('space-y-3', close ? 'border-t border-line px-6 py-4' : 'mt-6')}>
        <Problem error={act.error} />
        <div className="flex gap-2"><Button type="submit" look="main" busy={act.isPending}>{submit}</Button>{close && <Button look="ghost" onClick={close}>Cancel</Button>}</div>
      </div>
    </form>
  )
}

/** Form state plus `bind('field')` for the inputs below. */
export function useFields<T extends object>(initial: T) {
  const [values, set] = useState(initial)
  const bind = <K extends keyof T>(k: K) => ({ value: values[k], onChange: (v: T[K]) => set((o) => ({ ...o, [k]: v })) })
  return [values, bind] as const
}

type Ids = { id: string; 'aria-describedby'?: string }
/** The hint describes the input instead of becoming part of its name. */
function Labeled({ label, hint, optional, children }: { label: string; hint?: ReactNode; optional?: boolean; children: (ids: Ids) => ReactNode }) {
  const id = useId()
  return (
    <div className="space-y-1.5">
      <div className="flex justify-between"><label htmlFor={id} className="font-medium">{label}</label>{optional && <span className="text-quiet">Optional</span>}</div>
      {children({ id, 'aria-describedby': hint ? `${id}-hint` : undefined })}
      {hint && <p id={`${id}-hint`} className="text-[13px] text-quiet">{hint}</p>}
    </div>
  )
}
type FieldProps<T> = { label: string; hint?: ReactNode; optional?: boolean; value: T; onChange: (v: T) => void }

export const Text = ({ label, hint, optional, value, onChange, area, type = 'text', ...p }: FieldProps<string> & { area?: boolean; type?: string; placeholder?: string; autoFocus?: boolean; inputMode?: 'numeric' }) => (
  <Labeled {...{ label, hint, optional }}>
    {(ids) => area ? <textarea {...ids} rows={6} spellCheck={false} className="input !h-auto py-2 font-mono text-xs" required={!optional} value={value} onChange={(e) => onChange(e.target.value)} {...p} />
      : <input {...ids} type={type} autoComplete="off" className="input" required={!optional} value={value} onChange={(e) => onChange(e.target.value)} {...p} />}
  </Labeled>
)

export const Choice = ({ label, hint, optional, value, onChange, options, none = 'None' }: FieldProps<string> & { options: [string, string][]; none?: string }) => (
  <Labeled {...{ label, hint, optional }}>
    {(ids) => <span className="relative block">
      <select {...ids} className="input appearance-none pr-9" required={!optional} value={value} onChange={(e) => onChange(e.target.value)}>
        {optional ? <option value="">{none}</option> : value === '' && <option value="" disabled>Choose</option>}
        {options.map(([v, l]) => <option key={v} value={v}>{l}</option>)}
      </select>
      <ChevronDown size={16} className="pointer-events-none absolute top-2.5 right-3 text-quiet" />
    </span>}
  </Labeled>
)

/** Several short values as removable chips. Enter, comma or leaving the field adds one. */
export function Tags({ label, hint, optional, value, onChange, placeholder }: FieldProps<string[]> & { placeholder?: string }) {
  const [draft, setDraft] = useState('')
  const add = () => { const more = draft.split(',').map((s) => s.trim()).filter((s) => s && !value.includes(s)); if (more.length) onChange([...value, ...more]); setDraft('') }
  return (
    <Labeled {...{ label, hint, optional }}>
      {(ids) => <span className="input flex !h-auto min-h-9 flex-wrap items-center gap-1.5 !px-1.5 py-1.5 focus-within:border-accent focus-within:ring-3 focus-within:ring-accent/20">
        {value.map((t) => (
          <span key={t} className="flex items-center gap-1 rounded-md bg-raise py-0.5 pr-1 pl-2 font-mono text-xs">{t}
            <button type="button" aria-label={`Remove ${t}`} className="rounded p-0.5 text-quiet hover:text-ink" onClick={(e) => { e.preventDefault(); onChange(value.filter((x) => x !== t)) }}><X size={12} /></button></span>
        ))}
        <input {...ids} className="min-w-28 flex-1 bg-transparent px-1.5 outline-none placeholder:text-quiet/70" placeholder={value.length ? '' : placeholder} value={draft} required={!optional && !value.length}
          onChange={(e) => setDraft(e.target.value)} onBlur={add}
          onKeyDown={(e) => { if (e.key === 'Enter' || e.key === ',') { e.preventDefault(); add() } else if (e.key === 'Backspace' && !draft) onChange(value.slice(0, -1)) }} />
      </span>}
    </Labeled>
  )
}

export function Segments<T extends string>({ value, onChange, options, label }: { value: T; onChange: (v: T) => void; options: [T, ReactNode][]; label: string }) {
  return (
    <div role="group" aria-label={label} className="inline-flex max-w-full flex-wrap gap-0.5 rounded-lg bg-raise p-0.5">
      {options.map(([v, l]) => <button key={v} type="button" aria-pressed={v === value} onClick={() => onChange(v)} className={cx('h-8 rounded-md px-3 font-medium transition-colors', v === value ? 'bg-panel text-ink shadow-sm' : 'text-quiet hover:text-ink')}>{l}</button>)}
    </div>
  )
}

const presets: [string, string][] = [['4h', '4 hours'], ['24h', '1 day'], ['72h', '3 days'], ['168h', '7 days']]
export const Duration = ({ value, onChange, label, optional, hint }: FieldProps<string>) => (
  <div className="space-y-2">
    <Text {...{ value, onChange, label, optional }} hint={hint ?? 'Minutes, hours or days, such as 90m, 24h or 7d.'} placeholder="24h" />
    <div className="flex flex-wrap gap-1.5">{presets.map(([v, l]) => <button key={v} type="button" onClick={() => onChange(v)} className={cx('rounded-full border px-2.5 py-1 text-xs', v === value ? 'border-accent bg-accent-soft text-accent' : 'border-line text-quiet hover:text-ink')}>{l}</button>)}</div>
  </div>
)

export const Toggle = ({ label, hint, value, onChange }: FieldProps<boolean>) => (
  <label className="flex cursor-pointer items-start justify-between gap-4">
    <span><span className="font-medium">{label}</span>{hint && <span className="block text-[13px] text-quiet">{hint}</span>}</span>
    <span className="relative mt-0.5 inline-flex shrink-0">
      <input type="checkbox" role="switch" className="peer sr-only" checked={value} onChange={(e) => onChange(e.target.checked)} />
      <span className="h-5 w-9 rounded-full bg-quiet/40 transition-colors peer-checked:bg-accent peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-accent" />
      <span className="absolute top-0.5 left-0.5 size-4 rounded-full bg-white shadow transition-transform peer-checked:translate-x-4" />
    </span>
  </label>
)

export const slugify = (s: string) => s.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 40).replace(/-$/, '')

/* Page furniture --------------------------------------------------------------- */

export const Page = ({ title, back, text, actions, children }: { title: ReactNode; back?: [string, string]; text?: ReactNode; actions?: ReactNode; children: ReactNode }) => (
  <div className="page px-4 py-6 sm:px-8 sm:py-8">
    {back && <Link to={back[0]} className="mb-2 inline-block text-quiet hover:text-ink">{back[1]}</Link>}
    <div className="mb-6 flex flex-wrap items-start justify-between gap-x-6 gap-y-3">
      <div className="min-w-0"><h1 className="flex flex-wrap items-center gap-3">{title}</h1>{text && <div className="mt-1 text-quiet">{text}</div>}</div>
      {actions && <div className="flex flex-wrap gap-2">{actions}</div>}
    </div>
    {children}
  </div>
)

export const Panel = ({ title, action, children, flush }: { title?: ReactNode; action?: ReactNode; children: ReactNode; flush?: boolean }) => (
  <section className="panel">
    {title && <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line px-5 py-3"><h2>{title}</h2>{action}</div>}
    <div className={flush ? '' : 'p-5'}>{children}</div>
  </section>
)

/** Tabs kept in the address, so a link or reload lands on the same one. */
export function Tabs({ tabs }: { tabs: ([string, ReactNode] | false | null | undefined)[] }) {
  const [params, setParams] = useSearchParams()
  const shown = tabs.filter(Boolean) as [string, ReactNode][]
  const asked = params.get('tab')
  const current = shown.some((t) => t[0] === asked) ? asked! : shown[0]?.[0]
  return (
    <RTabs.Root value={current} onValueChange={(t) => setParams({ tab: t }, { replace: true })}>
      <RTabs.List className="mb-5 flex gap-1 overflow-x-auto border-b border-line">
        {shown.map(([name]) => <RTabs.Trigger key={name} value={name} className="-mb-px shrink-0 border-b-2 border-transparent px-3 pb-2.5 font-medium text-quiet transition-colors -outline-offset-2 hover:text-ink data-[state=active]:border-accent data-[state=active]:text-ink">{name}</RTabs.Trigger>)}
      </RTabs.List>
      {shown.map(([name, content]) => <RTabs.Content key={name} value={name} className="appear outline-none">{content}</RTabs.Content>)}
    </RTabs.Root>
  )
}

/** Instead of a page that failed to load. The server does not say whether something is missing or hidden. */
export const Unavailable = ({ error, what }: { error: ApiError; what: string }) => [403, 404].includes(error.status)
  ? <div className="panel"><Empty art="restricted" title={`You cannot open this ${what}`} action={<Link to="/" className="link">Go to the overview</Link>}>It does not exist, or nobody has given you access to it. An administrator of your organization can.</Empty></div>
  : <Problem error={error} />

export const Problem = ({ error }: { error: ApiError | null }) => error && (
  <div role="alert" className="appear max-h-60 overflow-auto rounded-lg bg-bad-soft px-3.5 py-2.5 text-bad">
    {error.findings.length > 1 ? <><p>These texts could harm the agents that read them:</p><ul className="mt-1 list-disc space-y-0.5 pl-5">{error.findings.map((f, i) => <li key={i}>{f.location}, line {f.line}: {f.reason}</li>)}</ul></> : error.message}
  </div>
)

const art = { environments: noEnvironments, deployments: noDeployments, restricted }
export const Empty = ({ icon: Icon, art: picture, title, children, action }: { icon?: Icon; art?: keyof typeof art; title: string; children?: ReactNode; action?: ReactNode }) => (
  <div className="flex flex-col items-center gap-1 px-6 py-14 text-center">
    {picture ? <img src={art[picture]} alt="" width={208} height={130} className="mb-3" /> : Icon && <Icon size={26} className="mb-2 text-quiet" />}<p className="font-medium">{title}</p>
    {children && <p className="max-w-md text-quiet">{children}</p>}{action && <div className="mt-4">{action}</div>}
  </div>
)

export const Skeleton = ({ rows = 3 }: { rows?: number }) => <div aria-label="Loading" className="late space-y-3 p-5">{Array.from({ length: rows }, (_, i) => <div key={i} className="h-11 animate-pulse rounded-lg bg-raise" />)}</div>

export function Loaded<T>({ query, empty, children }: { query: UseQueryResult<T, ApiError>; empty?: ReactNode; children: (data: T) => ReactNode }) {
  if (query.data === undefined) return query.error ? <div className="p-5"><Problem error={query.error} /></div> : <Skeleton />
  if (empty && Array.isArray(query.data) && !query.data.length) return empty
  return children(query.data)
}

export const Rows = ({ children }: { children: ReactNode }) => <ul className="divide-y divide-line">{children}</ul>
export const Row = ({ children, end }: { children: ReactNode; end?: ReactNode }) => (
  <li className="flex flex-wrap items-center gap-x-4 gap-y-2 px-5 py-3"><div className="min-w-0 flex-1 basis-52">{children}</div>{end && <div className="flex flex-wrap items-center gap-2">{end}</div>}</li>
)

export const Avatar = ({ name }: { name: string }) => <span aria-hidden className="grid size-8 shrink-0 place-items-center rounded-full bg-accent-soft text-xs font-semibold text-accent uppercase">{name.slice(0, 2)}</span>
export const Chip = ({ children, mono }: { children: ReactNode; mono?: boolean }) => <span className={cx('inline-block rounded-md bg-raise px-2 py-0.5 text-xs break-all', mono && 'font-mono')}>{children}</span>

/* Status, time and life ---------------------------------------------------------- */

const names: Record<string, string> = {
  created: 'Not deployed', scheduled: 'Scheduled', adding: 'Adding', stopping: 'Stopping', stopped: 'Stopped', progressing: 'Starting', missing: 'Not running', skipped: 'Skipped', cancelled: 'Cancelled',
  pending: 'Queued', provisioning: 'Preparing', building: 'Building', deploying: 'Deploying', updating: 'Updating', ready: 'Ready',
  provision_failed: 'Setup failed', build_failed: 'Build failed', deploy_failed: 'Deploy failed', health_check_failed: 'Not healthy',
  expired: 'Expired', deleting: 'Deleting', deleted: 'Deleted', running: 'Running', succeeded: 'Succeeded', failed: 'Failed', superseded: 'Replaced',
  waiting_capacity: 'Waiting for capacity', connected: 'Connected', deployed: 'Connected', registered: 'Not installed', disconnected: 'Offline', unreachable: 'Unreachable', unknown: 'Checking',
}
export const statusName = (s: string) => names[s] ?? s
export const isBusy = (s: string) => ['adding', 'pending', 'provisioning', 'building', 'deploying', 'updating', 'deleting', 'running', 'unknown', 'progressing', 'stopping'].includes(s)
export const isFailed = (s: string) => s.includes('failed') || ['unreachable', 'disconnected', 'missing'].includes(s)

export function Status({ value }: { value: string }) {
  const tone = isFailed(value) ? 'veyra-failed' : ['ready', 'succeeded', 'connected', 'deployed'].includes(value) ? 'veyra-ready' : isBusy(value) ? 'veyra-deploying' : 'veyra-expired'
  // Another state is another badge, so that a change shows.
  return <span key={value} className={cx('pop veyra-badge shrink-0 !py-0.5 font-medium tracking-normal', tone)}>{isBusy(value) && <span className="size-1.5 animate-pulse rounded-full bg-current" />}{statusName(value)}</span>
}

export const when = (t: string) => new Date(t).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
export function ago(t: string) {
  const s = (Date.now() - +new Date(t)) / 1000
  return s < 60 ? 'just now' : s < 3600 ? `${Math.floor(s / 60)} min ago` : s < 86400 ? `${Math.floor(s / 3600)} h ago` : `${Math.floor(s / 86400)} d ago`
}
export const Ago = ({ t }: { t: string }) => <time dateTime={t} title={when(t)} className="whitespace-nowrap">{ago(t)}</time>
export const short = (sha: string | null) => sha?.slice(0, 7) ?? 'newest commit'
export const person = (actor: string) => actor.replace(/^(user|webhook|workflow|credential|agent):/, '')
export const source = (e: Environment) => (e.pull_request_number ? `PR #${e.pull_request_number}` : { manual: 'Manual', branch: 'Branch', scheduled: 'Scheduled', workflow: 'Workflow' }[e.source_type] ?? e.source_type)
export const alive = (e: Environment) => !['expired', 'deleting', 'deleted'].includes(e.status)

function useNow() {
  const [now, setNow] = useState(Date.now)
  useEffect(() => { const t = setInterval(() => setNow(Date.now()), 30_000); return () => clearInterval(t) }, [])
  return now
}
export const endsSoon = (e: Environment, now = Date.now()) => alive(e) && +new Date(e.expires_at) - now < 3 * 3_600_000

function left(ms: number) {
  if (ms <= 0) return 'Time is up'
  const m = Math.floor(ms / 60_000), h = Math.floor(m / 60)
  return h >= 48 ? `${Math.floor(h / 24)} days left` : h ? `${h} h ${m % 60} min left` : `${m} min left`
}

/** The signature of the product: an environment's life as a fuse that burns down. */
export function Life({ env, ticks = 24 }: { env: Environment; ticks?: number }) {
  const now = useNow()
  if (!alive(env)) return null
  const end = +new Date(env.expires_at), remaining = end - now
  const lit = Math.ceil(Math.min(1, Math.max(0, remaining / (end - +new Date(env.created_at)))) * ticks)
  const soon = endsSoon(env, now)
  return (
    <div title={`Ends ${when(env.expires_at)}`}>
      <div aria-hidden className="fuse flex gap-[3px]">{Array.from({ length: ticks }, (_, i) => <span key={i} className={cx('h-3 flex-1 rounded-[2px] transition-colors duration-500', soon && i === lit - 1 && 'ember', i >= lit ? 'bg-raise' : soon ? 'bg-warn' : 'bg-accent')} />)}</div>
      <p className={cx('mt-1 text-xs', soon ? 'font-medium text-warn' : 'text-quiet')}>{left(remaining)}</p>
    </div>
  )
}

/** Terminal output that stays at the bottom while the reader is there. */
export function LogView({ text, title }: { text: string; title: string }) {
  const box = useRef<HTMLPreElement>(null)
  const follow = useRef(true)
  useEffect(() => { if (follow.current && box.current) box.current.scrollTop = box.current.scrollHeight }, [text])
  return (
    <div className="overflow-hidden rounded-xl border border-line bg-[#10151d] text-[#d6deea]">
      <div className="flex items-center justify-between border-b border-white/10 px-4 py-2 text-xs text-[#9fb0c6]"><span className="truncate">{title}</span><CopyButton text={text} label="Copy log" /></div>
      <pre ref={box} tabIndex={0} aria-label={title} onScroll={(e) => { const b = e.currentTarget; follow.current = b.scrollHeight - b.scrollTop - b.clientHeight < 40 }} className="max-h-[30rem] overflow-auto p-4 font-mono text-xs leading-relaxed whitespace-pre-wrap">{text || 'No output yet.'}</pre>
    </div>
  )
}
