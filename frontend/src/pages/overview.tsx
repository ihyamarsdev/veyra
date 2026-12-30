import { Server } from 'lucide-react'
import { Link } from 'react-router'
import { can, useCatalog, useGet, type AuditLog, type Cluster, type Environment } from '../api'
import { ClockIcon, DeployIcon, FailedIcon, ReadyIcon, type Icon } from '../icons'
import { Ago, Empty, Loaded, Page, Panel, Row, Rows, Status, cx, isFailed, useShell } from '../ui'
import { EnvironmentList, NewEnvironment, filters } from './environments'
import { Sentence } from './organization'

function Setup({ steps }: { steps: [string, string, string, boolean][] }) {
  return (
    <Panel title="Get your first preview running" flush><ol className="divide-y divide-line">{steps.map(([title, text, to, done], i) => (
      <li key={to} className="flex items-center gap-4 px-5 py-4">
        {done ? <ReadyIcon size={22} className="shrink-0 text-ok" /> : <span className="grid size-[22px] shrink-0 place-items-center rounded-full border border-quiet/50 text-xs font-medium">{i + 1}</span>}
        <div className="flex-1"><p className={cx('font-medium', done && 'text-quiet')}>{title}</p>{!done && <p className="text-quiet">{text}</p>}</div>{!done && <Link to={to} className="link">Set up</Link>}
      </li>))}</ol></Panel>
  )
}

const count = (n: number, noun: string) => `${n} ${noun}${n === 1 ? '' : 's'}`

export function Overview() {
  const { me, org } = useShell()
  const at = { organization_id: org.id }
  const catalog = useCatalog(org.id)
  const envs = useGet<Environment[]>(`/environments?organization_id=${org.id}`, 5)
  const clusters = useGet<Cluster[]>(can(me, 'cluster.read', at) ? `/clusters?organization_id=${org.id}` : null, 15)
  const activity = useGet<AuditLog[]>(can(me, 'audit_logs.read', at) ? `/audit-logs?organization_id=${org.id}` : null, 15)
  const all = envs.data ?? []
  const tiles: [string, keyof typeof filters, Icon, string][] = [
    ['Ready', 'ready', ReadyIcon, 'text-ok'], ['In progress', 'busy', DeployIcon, 'text-busy'], ['Failed', 'failed', FailedIcon, 'text-bad'], ['Ending within 3 hours', 'soon', ClockIcon, 'text-warn'],
  ]
  // What needs a person comes first: failures, then the ones about to end.
  const rank = (e: Environment) => (isFailed(e.status) ? 0 : filters.busy(e) ? 1 : filters.soon(e) ? 2 : 3)
  const rows = [...all].sort((a, b) => rank(a) - rank(b) || a.expires_at.localeCompare(b.expires_at)).slice(0, 6)
  const creatable = catalog.apps.filter((a) => can(me, 'environment.create', { ...a, application_id: a.id, id: undefined }))
  const settingUp = !catalog.loading && clusters.data && envs.data && can(me, 'project.create', at) && (!clusters.data.length || !catalog.apps.length)
  return (
    <Page title="Overview" text={`${count(catalog.projects.length, 'project')} and ${count(catalog.apps.length, 'application')} in ${org.name}`} actions={creatable.length > 0 && <NewEnvironment apps={creatable} />}>
      {settingUp ? <Setup steps={[
        ['Register a cluster', 'Where previews will run.', '/clusters', !!clusters.data!.length],
        ['Create a project', 'Groups applications and who may use them.', '/projects', !!catalog.projects.length],
        ['Add an application', 'A GitHub repository and how to run it.', catalog.projects[0] ? `/projects/${catalog.projects[0].id}` : '/projects', !!catalog.apps.length],
      ]} /> : <>
        <div className="panel mb-6 grid grid-cols-2 overflow-hidden lg:grid-cols-4">
          {tiles.map(([label, key, Icon, tone], i) => {
            const n = all.filter(filters[key]).length
            return <Link key={key} to={`/environments?show=${key}`} className={cx('flex items-center gap-3 border-line px-5 py-4 transition-colors hover:bg-raise/60', i % 2 === 1 && 'border-l', i > 1 && 'border-t lg:border-t-0', i === 2 && 'lg:border-l')}><Icon size={20} className={n ? tone : 'text-quiet/50'} /><span key={n} className="pop text-xl font-semibold tabular-nums">{n}</span><span className="leading-tight text-quiet">{label}</span></Link>
          })}
        </div>
        <div className={cx('grid items-start gap-6', (activity.data || clusters.data) && 'xl:grid-cols-[1.9fr_1fr]')}>
          <Panel flush title="Environments" action={<Link to="/environments" className="link">See all {all.length}</Link>}>
            <Loaded query={envs} empty={<Empty art="environments" title="Nothing is running" action={creatable.length > 0 && <NewEnvironment apps={creatable} />}>Open a pull request, or create an environment by hand.</Empty>}>{() => <EnvironmentList rows={rows} apps={catalog.apps} />}</Loaded>
          </Panel>
          <div className="space-y-6">
            {clusters.data && <Panel flush title="Clusters"><Rows>{clusters.data.map((c) => <Row key={c.id} end={<Status value={c.status} />}><p className="flex items-center gap-2 font-medium"><Server size={15} className="text-quiet" />{c.name}</p></Row>)}</Rows></Panel>}
            {activity.data && <Panel flush title="Recent activity" action={<Link to="/audit" className="link">See all</Link>}><Rows>{activity.data.slice(0, 6).map((l) => <Row key={l.id}><p><Sentence log={l} /></p><p className="text-[13px] text-quiet"><Ago t={l.created_at} /></p></Row>)}</Rows></Panel>}
          </div>
        </div>
      </>}
    </Page>
  )
}
