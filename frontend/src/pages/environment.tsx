import { Check, ExternalLink, History, Play, RefreshCw, RotateCcw, Square, Trash2, X } from 'lucide-react'
import { useMemo, useState, type ReactNode } from 'react'
import { Link, useParams } from 'react-router'
import { can, useCatalog, useGet, type Deployment, type Environment, type Event, type JobRun, type Rollout, type Step } from '../api'
import { Canvas } from '../canvas'
import { ClockIcon, DeployIcon, LogsIcon } from '../icons'
import { Act, Ago, Button, Chip, Toggle, Confirm, CopyButton, Duration, Empty, Form, Life, Loaded, LogView, Page, Panel, Row, Rows, Sheet, Skeleton, Status, Tabs, Unavailable, alive, buttonClass, cx, isFailed, person, short, source, statusName, useFields, useShell, when } from '../ui'
import { graph, type Spec } from '../spec'
import { Variables } from './variables'

/** Where the current deployment is between request and running. */
function Progress({ env, latest }: { env: Environment; latest?: Deployment }) {
  const builds = !!latest?.build_started_at || env.status.startsWith('build')
  const steps = ['Prepare', ...(builds ? ['Build'] : []), 'Deploy', 'Ready']
  const at = { pending: 'Prepare', provisioning: 'Prepare', updating: 'Prepare', provision_failed: 'Prepare', building: 'Build', build_failed: 'Build', deploying: 'Deploy', deploy_failed: 'Deploy', health_check_failed: 'Ready', ready: 'Ready' }[env.status]
  if (!at) return null
  const current = steps.indexOf(at), failed = isFailed(env.status)
  return (
    <ol className="flex items-center" aria-label={`Progress: ${statusName(env.status)}`}>
      {steps.map((s, i) => {
        const done = i < current || env.status === 'ready', now = i === current && !done
        return (
          <li key={s} className={cx('flex items-center', i > 0 && 'flex-1')}>
            {i > 0 && <span className="mx-3 h-0.5 min-w-4 flex-1 overflow-hidden rounded bg-raise"><span className={cx('block h-full origin-left rounded bg-ok transition-transform duration-500', i > current && 'scale-x-0')} /></span>}
            <span className={cx('grid size-6 shrink-0 place-items-center rounded-full transition-colors duration-300', done ? 'bg-ok-soft text-ok' : now && failed ? 'bg-bad-soft text-bad' : now ? 'bg-busy-soft text-busy' : 'bg-raise text-quiet')}>
              {done ? <Check size={14} className="pop" /> : now && failed ? <X size={14} className="pop" /> : <span className={cx('size-1.5 rounded-full bg-current', now && 'animate-ping')} />}
            </span>
            <span className={cx('ml-2 font-medium', !done && !now && 'text-quiet', !now && 'max-sm:hidden')}>{s}</span>
          </li>
        )
      })}
    </ol>
  )
}

const Fact = ({ label, children }: { label: string; children: ReactNode }) => <div className="min-w-0"><dt className="text-[13px] text-quiet">{label}</dt><dd className="mt-0.5 flex min-w-0 items-center gap-1 wrap-anywhere">{children}</dd></div>

function BuildLog({ id }: { id: string }) {
  const log = useGet<string>(`/deployments/${id}/logs`)
  return <div className="overflow-y-auto p-6"><Loaded query={log}>{(t) => <LogView title="Image build" text={String(t)} />}</Loaded></div>
}

const kinds = { container: 'Container', database: 'Database', job: 'Job' }
const state = (r?: Rollout) => (typeof r === 'object' ? 'failed' : r)

function Steps({ id, live }: { id: string; live: boolean }) {
  const steps = useGet<Step[]>(`/deployments/${id}/steps`, live ? 2 : undefined)
  return (
    <div className="overflow-y-auto"><Loaded query={steps} empty={<Empty icon={History} title="No steps yet">They appear once the cluster starts working.</Empty>}>{(rows) => <Rows>{rows.map((s, i) => (
      <Row key={i} end={<Status value={s.status} />}>
        <p className="font-medium">{s.service || 'Remove what is no longer needed'}</p><p className="text-quiet">{s.stage}{s.started_at && s.finished_at && `, ${Math.max(0, Math.round((+new Date(s.finished_at) - +new Date(s.started_at)) / 1000))} seconds`}</p>
        {s.message && <pre className={cx('mt-2 max-h-72 overflow-auto rounded-lg p-3 font-mono text-xs whitespace-pre-wrap wrap-anywhere', s.status === 'failed' ? 'bg-bad-soft text-bad' : 'bg-raise text-quiet')}>{s.message}</pre>}
      </Row>))}</Rows>}</Loaded></div>
  )
}

/** Each service with its live state, and jobs with how they ended last. */
function Services({ env, latest, running, runnable, readable }: { env: Environment & { spec: Spec }; latest?: Deployment; running: boolean; runnable: boolean; readable: boolean }) {
  const live = useGet<Record<string, Rollout>>(running && env.namespace ? `/environments/${env.id}/services` : null, 5)
  const steps = useGet<Step[]>(latest ? `/deployments/${latest.id}/steps` : null, running ? 3 : undefined)
  const runs = useGet<JobRun[]>(`/environments/${env.id}/jobs`, running ? 3 : undefined)
  // Whichever came last tells how a job is doing: the deployment, or running it alone.
  const alone = (job: string) => runs.data?.find((r) => r.job === job && (!latest || r.started_at > latest.created_at))
  const busy = runs.data?.some((r) => r.status === 'running')
  const [picture, setPicture] = useState(false)
  // The name outlasts the panel, which still shows it while it leaves.
  const [logs, setLogs] = useState({ service: '', open: false })
  const read = readable ? (service: string) => setLogs({ service, open: true }) : undefined
  // Between deployments everything should be there; what the cluster no longer lists is gone. Without an answer nothing is known.
  const settled = ['ready', 'health_check_failed'].includes(env.status)
  const seen = (name: string) => (live.isError ? undefined : live.data && settled ? live.data[name] ?? 'missing' : live.data?.[name])
  // Kubernetes runs these on its own; only the cluster knows how it went.
  const scheduled = (name: string) => env.spec.services.some((s) => s.name === name && s.type === 'job' && s.schedule)
  const status = (name: string, job: boolean) => (job && !scheduled(name) ? alone(name)?.status ?? steps.data?.find((s) => s.service === name)?.status : env.status === 'stopped' ? 'stopped' : state(seen(name))) ?? null
  const drawn = useMemo(() => graph(env.spec), [env.spec])
  const nodes = drawn.nodes.map((n) => { const s = status(n.id, n.kind === 'job'); return n.kind === 'gateway' ? { ...n, meta: env.preview_url.replace(/^https?:\/\//, '') } : { ...n, state: !s ? undefined : isFailed(s) ? 'down' as const : s === 'stopped' ? 'off' as const : undefined, foot: s ? statusName(s) : n.kind === 'job' ? 'Not run' : 'Unknown' } })
  // A connection moves while both ends are up, and that of a job while the job runs.
  const job = (name: string) => env.spec.services.some((s) => s.name === name && s.type === 'job')
  const edges = drawn.edges.map((e) => ({ ...e, still: !running || (e.dashed ? ![e.from, e.to].some((n) => job(n) && status(n, true) === 'running') : ![e.from, e.to].every((n) => n.startsWith('gateway:') || status(n, false) === 'ready')) }))
  return (
    <Panel flush title="Services" action={<Button small onClick={() => setPicture(!picture)}>{picture ? 'Show list' : 'Show connections'}</Button>}>
      {picture ? <div className="h-[60vh] min-h-96"><Canvas id={env.id} nodes={nodes} edges={edges} onOpen={() => setPicture(false)} onLogs={read} /></div>
        : <Rows>{env.spec.services.map((s) => { const at = status(s.name, s.type === 'job'), why = live.data?.[s.name], own = s.type === 'job' ? alone(s.name) : undefined; return (
          <Row key={s.name} end={<>{at ? <Status value={at} /> : <span className="text-quiet">{s.type === 'job' ? 'Has not run' : 'Unknown'}</span>}{s.type === 'job' && runnable && <Act small icon={Play} aria-label={`Run ${s.name}`} disabled={busy} request={['POST', `/environments/${env.id}/jobs/${s.name}/run`]} success={`${s.name} is on its way`}>Run</Act>}{read && <Button small icon={LogsIcon} aria-label={`Logs of ${s.name}`} title="Logs" onClick={() => read(s.name)} />}</>}>
            <p className="font-medium">{s.name}</p><p className="text-quiet">{kinds[s.type]}{env.images?.[s.name] && <span className="ml-2 font-mono text-xs wrap-anywhere">{env.images[s.name].split('/').at(-1)!.slice(0, 40)}</span>}</p>
            {own?.message && <pre className="mt-2 max-h-72 overflow-auto rounded-lg bg-bad-soft p-3 font-mono text-xs whitespace-pre-wrap text-bad wrap-anywhere">{own.message}</pre>}
            {typeof why === 'object' && <p className="mt-1 text-bad">{why.failed}</p>}
          </Row>) })}</Rows>}
      <Sheet wide title={`Logs of ${logs.service}`} open={logs.open} onOpen={(open) => setLogs((l) => ({ ...l, open }))}><div className="overflow-y-auto p-6"><Logs id={env.id} service={logs.service} /></div></Sheet>
    </Panel>
  )
}

function Deployments({ id, logs, steps }: { id: string; logs: boolean; steps: boolean }) {
  const list = useGet<Deployment[]>(`/environments/${id}/deployments`, 4)
  return (
    <div className="panel"><Loaded query={list}>{(rows) => <Rows>{rows.map((d) => (
      <Row key={d.id} end={<>{logs && d.build_started_at && d.finished_at && <Sheet wide title={`Build log of deployment ${d.number}`} trigger={<Button small icon={LogsIcon}>Build log</Button>}><BuildLog id={d.id} /></Sheet>}{steps && <Sheet wide title={`Steps of deployment ${d.number}`} trigger={<Button small icon={LogsIcon}>Steps</Button>}><Steps id={d.id} live={!d.finished_at} /></Sheet>}<Status value={d.status} /></>}>
        <p><span className="font-medium">Deployment {d.number}</span> <span className="ml-1 font-mono text-xs text-quiet">{short(d.commit_sha)}</span></p>
        <p className="mt-0.5 text-quiet"><Ago t={d.created_at} /> by {person(d.created_by)}</p>
        {d.error && <p className="mt-1 break-words text-bad">{d.error}</p>}
      </Row>
    ))}</Rows>}</Loaded></div>
  )
}

function Events({ id }: { id: string }) {
  const list = useGet<Event[]>(`/environments/${id}/events`, 4)
  return (
    <div className="panel"><Loaded query={list} empty={<Empty icon={History} title="Nothing has happened yet" />}>{(rows) => (
      <ol className="p-5">{rows.map((v, i) => (
        <li key={v.id} className="appear relative flex gap-4 pb-5 last:pb-0">
          {i < rows.length - 1 && <span className="absolute top-4 bottom-0 left-[4.5px] w-px bg-line" />}
          <span className={cx('mt-1.5 size-2.5 shrink-0 rounded-full', v.to_status && isFailed(v.to_status) ? 'bg-bad' : v.to_status === 'ready' ? 'bg-ok' : 'bg-quiet/50')} />
          <div className="min-w-0 flex-1"><p className="font-medium">{v.to_status ? statusName(v.to_status) : { created: 'Created', restart: 'Restarted', ttl: 'Time changed', ignored: 'Older commit ignored', expiring: 'Ends soon', cloned: 'Created', cancel_failed: 'Could not cancel', job_done: 'Job finished', job_failed: 'Job failed', source_gone: 'Source removed', before_delete_failed: 'A last job failed' }[v.kind] ?? v.kind}</p>{v.message && <p className="break-words text-quiet">{v.message}</p>}</div>
          <span className="text-quiet"><Ago t={v.created_at} /></span>
        </li>
      ))}</ol>
    )}</Loaded></div>
  )
}

function Logs({ id, service }: { id: string; service?: string }) {
  const logs = useGet<{ pod: string; log: string }[]>(`/environments/${id}/logs${service ? `?service=${service}` : ''}`, 4)
  return <Loaded query={logs} empty={<div className="panel"><Empty art="deployments" title="Nothing is running here">Logs appear once a pod has started.</Empty></div>}>{(pods) => <div className="space-y-4">{pods.map((p) => <LogView key={p.pod} title={p.pod} text={p.log} />)}</div>}</Loaded>
}

/** Kubernetes quantities as plain numbers: cores or bytes. */
function amount(q = '0') {
  const [, n, unit] = q.match(/^([\d.]+)(\D*)$/) ?? ['', '0', '']
  return Number(n) * ({ m: 1e-3, k: 1e3, Ki: 2 ** 10, Mi: 2 ** 20, Gi: 2 ** 30, Ti: 2 ** 40 }[unit] ?? 1)
}
function Resources({ id }: { id: string }) {
  const usage = useGet<{ used?: Record<string, string>; hard?: Record<string, string> }>(`/environments/${id}/usage`, 15)
  const rows: [string, string][] = [['requests.cpu', 'CPU requested'], ['limits.cpu', 'CPU limit'], ['requests.memory', 'Memory requested'], ['limits.memory', 'Memory limit'], ['pods', 'Pods']]
  return (
    <Panel><Loaded query={usage}>{(u) => <div className="grid gap-x-10 gap-y-6 sm:grid-cols-2">{rows.map(([k, label]) => {
      const part = Math.min(100, (amount(u.used?.[k]) / (amount(u.hard?.[k]) || 1)) * 100)
      return <div key={k}><div className="mb-1.5 flex justify-between"><span className="font-medium">{label}</span><span className="text-quiet tabular-nums">{u.used?.[k] ?? 0} of {u.hard?.[k] ?? 'none'}</span></div><div className="h-2 overflow-hidden rounded-full bg-raise"><div className={cx('h-full rounded-full transition-[width] duration-500', part > 85 ? 'bg-warn' : 'bg-accent')} style={{ width: `${part}%` }} /></div></div>
    })}</div>}</Loaded></Panel>
  )
}

function Cancel({ id, migrates }: { id: string; migrates: boolean }) {
  const [v, bind] = useFields({ force: false })
  return (
    <Form request={['POST', `/deployments/${id}/cancel`, v]} submit="End deployment" success="Deployment ended">
      <p className="text-quiet">Nothing further is started. What ran before keeps running, and the data stays.</p>
      {migrates && <Toggle label="Stop a running migration too" hint="Otherwise it is left to finish. Half a migration can leave the database unusable." {...bind('force')} />}
    </Form>
  )
}

function Extend({ env }: { env: Environment }) {
  const [v, bind] = useFields({ ttl: '24h' })
  return <Form request={['POST', `/environments/${env.id}/extend-ttl`, v]} submit="Set time" success="Time updated"><Duration label="Keep it for, from now" {...bind('ttl')} /></Form>
}

export function EnvironmentPage() {
  const { id } = useParams()
  const { me, org } = useShell()
  const { apps } = useCatalog(org.id)
  const [deletedNow, setDeleted] = useState(false)
  const env = useGet<Environment>(`/environments/${id}`, 2.5)
  const deployments = useGet<Deployment[]>(`/environments/${id}/deployments`, 4)
  if (env.error && !env.data) return <Page title="Environment"><Unavailable error={env.error} what="environment" /></Page>
  if (!env.data) return <Page title="Environment"><Skeleton rows={4} /></Page>
  const e = env.data
  const running = alive(e) && !deletedNow
  const current = deployments.data?.[0]
  const deploying = running && !!current && ['pending', 'running'].includes(current.status)
  // Deployments replace pods only once new ones are ready, so an earlier version survives a bad one.
  const worked = current?.trigger !== 'start' && deployments.data?.find((d) => d.status === 'succeeded')
  const kept = running && (isFailed(e.status) || e.status === 'cancelled') && worked
  const ending = running && +new Date(e.expires_at) - Date.now() < 3_600_000
  const may = (p: string) => can(me, `environment.${p}`, e)
  const app = apps.find((a) => a.id === e.application_id)
  return (
    <Page back={['/environments', 'Environments']} title={<>{e.name}<Status value={e.status} /></>}
      text={<>{source(e)} in {app ? <Link className="link" to={`/applications/${app.id}`}>{app.name}</Link> : e.github_repository}</>}
      actions={<>
        {e.status === 'stopped' && may('start') && <Act look="main" icon={Play} request={['POST', `/environments/${id}/start`]} success="Starting">Start</Act>}
        {['ready', 'health_check_failed', 'deploy_failed', 'cancelled'].includes(e.status) && e.spec && may('stop') && <Act icon={Square} request={['POST', `/environments/${id}/stop`]} success="Stopping">Stop</Act>}
        {['ready', 'health_check_failed'].includes(e.status) && !deletedNow && may('restart') && <Act icon={RefreshCw} request={['POST', `/environments/${id}/restart`]} success="Restarting">Restart</Act>}
        {deploying && may('deploy') && <Sheet title="End this deployment?" trigger={<Button icon={X}>End deployment</Button>}><Cancel id={current.id} migrates={!!e.spec?.services.some((s) => s.type === 'job' && s.exclusive)} /></Sheet>}
        {running && !deploying && may('deploy') && current && ['failed', 'cancelled'].includes(current.status) && <Act icon={RotateCcw} title={e.spec ? 'Goes on without the jobs that succeeded' : undefined} request={['POST', `/environments/${id}/retry`]} success="Trying again">Retry</Act>}
        {running && !deploying && may('deploy') && <Act icon={DeployIcon} request={['POST', `/environments/${id}/deploy`, {}]} success={e.status === 'created' ? 'Deploying' : 'Deploying again'}>{e.status === 'created' ? 'Deploy' : 'Redeploy'}</Act>}
        {!['deleting', 'deleted'].includes(e.status) && !deletedNow && may('delete') && <Confirm look="danger" icon={Trash2} aria-label="Delete" request={['DELETE', `/environments/${id}`]} success={`Deleting ${e.name}`} title={`Delete ${e.name}?`} text="Its address stops working and everything running in it is removed. This cannot be undone." action="Delete environment" onDone={() => setDeleted(true)} />}
        {(e.status === 'ready' || kept) && e.preview_url && <a href={e.preview_url} target="_blank" rel="noreferrer" className={cx('pop', buttonClass('main'))}><ExternalLink size={16} />Open preview</a>}
      </>}>
      <section className="panel mb-6 divide-y divide-line">
        {running && <div className="grid items-center gap-x-12 gap-y-5 p-5 md:grid-cols-[1.4fr_1fr]">
          {e.status === 'created' ? <p className="text-quiet">Not deployed yet. It takes a place in the cluster once you deploy it.</p> : e.status.startsWith('stop') ? <p className="text-quiet">{e.status === 'stopped' ? 'Stopped. Its data and address are kept, and its time still runs.' : 'Stopping. Its data is kept.'}</p> : e.status === 'cancelled' ? <p className="text-quiet">The last deployment was {e.status_message ?? 'cancelled'}. {worked ? `What ran before keeps running, from deployment ${worked.number}.` : 'Nothing has been deployed completely yet.'}</p> : <Progress env={e} latest={deployments.data?.[0]} />}
          <div className="flex items-start gap-4"><div className="flex-1"><Life env={e} ticks={32} /></div>{may('ttl.extend') && <Sheet title="Change time" text={`Ends ${when(e.expires_at)}`} trigger={<Button small icon={ClockIcon}>Extend</Button>}><Extend env={e} /></Sheet>}</div>
        </div>}
        {ending && <div className="appear flex flex-wrap items-center justify-between gap-3 bg-warn-soft px-5 py-3" role="status"><p><span className="font-medium">Ends at {when(e.expires_at)}.</span> It is then deleted with its data.</p>{may('ttl.extend') && <Sheet title="Change time" text={`Ends ${when(e.expires_at)}`} trigger={<Button small icon={ClockIcon}>Keep it longer</Button>}><Extend env={e} /></Sheet>}</div>}
        {e.status_message && isFailed(e.status) && <div className="p-5"><p role="alert" className="rounded-lg bg-bad-soft px-3.5 py-2.5 break-words text-bad">{e.status_message}</p>{kept && <p className="mt-3 text-quiet">Deployment {kept.number} was the last to work, and may still answer at this address.</p>}</div>}
        <dl className="grid gap-x-8 gap-y-4 p-5 sm:grid-cols-2 lg:grid-cols-4">
          <Fact label="Address">{e.preview_url ? <><span className="min-w-0">{e.preview_url.replace(/^https?:\/\//, '')}</span><CopyButton text={e.preview_url} label="Copy address" /></> : 'None, nothing in it is public'}</Fact>
          <Fact label="Code">{e.source_branch}<Chip mono>{short(e.source_commit_sha)}</Chip></Fact>
          <Fact label="Namespace">{e.namespace ? <><span className="min-w-0">{e.namespace}</span><CopyButton text={e.namespace} label="Copy namespace" /></> : 'None yet'}</Fact>
          <Fact label="Created"><span><Ago t={e.created_at} /> by {person(e.created_by)}</span></Fact>
        </dl>
      </section>
      <Tabs tabs={[
        e.spec && ['Services', <Services env={{ ...e, spec: e.spec }} latest={deployments.data?.[0]} running={running} runnable={may('deploy') && !deploying && ['ready', 'health_check_failed'].includes(e.status)} readable={may('logs.read') && running} />],
        ['Deployments', <Deployments id={e.id} logs={may('logs.read')} steps={!!e.spec} />],
        !e.spec && may('logs.read') && running && ['Logs', <Logs id={e.id} />],
        may('events.read') && ['History', <Events id={e.id} />],
        may('update') && ['Variables', <Variables path={`/environments/${e.id}/variables`} note={e.spec ? "Used where the blueprint takes a secret from Veyra, in place of a shared one of the same name. Redeploy to apply." : "Used only here, in place of the application's variable of the same name. Redeploy to apply."} />],
        running && ['Resources', <Resources id={e.id} />],
      ]} />
    </Page>
  )
}
