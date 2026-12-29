import { AppWindow, FolderGit2, KeyRound, Plus, Trash2, Workflow } from 'lucide-react'
import { Link, useNavigate, useParams } from 'react-router'
import { can, useCatalog, useGet, type Application, type Cluster, type Credential, type Environment, type Project, type SecretConnection, type TrustPolicy } from '../api'
import { Variables } from './variables'
import { usePolicy } from '../policy'
import { Ago, Button, Chip, Choice, Confirm, CopyButton, Duration, Empty, Form, Loaded, Page, Panel, Problem, Row, Rows, Sheet, Skeleton, Tabs, Tags, Text, Unavailable, alive, slugify, useFields, useShell, when } from '../ui'
import { ApplicationFields, applicationBody, emptyApplication } from './application'

function NewProject() {
  const { org } = useShell()
  // Clusters behind an agent are given to a project on their own page, once verified.
  const clusters = useGet<Cluster[]>(`/clusters?organization_id=${org.id}`).data?.filter((c) => c.mode === 'direct') ?? []
  const [v, bind] = useFields({ name: '', slug: null as string | null, cluster_id: '' })
  const slug = v.slug ?? slugify(v.name)
  return (
    <Form request={['POST', '/projects', { name: v.name, slug, cluster_id: v.cluster_id || undefined, organization_id: org.id }]} submit="Create project" success={`${v.name} created`}>
      <Text label="Name" autoFocus {...bind('name')} />
      <Text label="Short name" hint="Used by workflows and in namespaces. Cannot be changed later." value={slug} onChange={bind('slug').onChange} />
      {clusters.length > 1 && <Choice label="Cluster" options={clusters.map((c) => [c.id, c.name])} {...bind('cluster_id')} />}
    </Form>
  )
}

export function Projects() {
  const { me, org } = useShell()
  const { projects, apps, loading, error } = useCatalog(org.id)
  const envs = useGet<Environment[]>(`/environments?organization_id=${org.id}`)
  const create = can(me, 'project.create', { organization_id: org.id }) && <Sheet title="Create project" trigger={<Button look="main" icon={Plus}>Create project</Button>}><NewProject /></Sheet>
  return (
    <Page title="Projects" text="Applications that share rules and people." actions={create}>
      {error ? <Problem error={error} /> : loading ? <Skeleton /> : !projects.length ? <div className="panel"><Empty icon={FolderGit2} title="No projects yet" action={create}>{!create && 'Ask an administrator to give you access to one.'}</Empty></div> : (
        <div className="grid gap-4 sm:grid-cols-2 xl:grid-cols-3">{projects.map((p) => {
          const own = apps.filter((a) => a.project_id === p.id), live = envs.data?.filter((e) => e.project_id === p.id && alive(e)).length ?? 0
          return (
            <Link key={p.id} to={`/projects/${p.id}`} className="panel flex flex-col p-5 transition-colors hover:border-accent/60">
              <p className="text-[15px] font-semibold">{p.name}</p><p className="font-mono text-xs text-quiet">{p.slug}</p>
              <div className="mt-4 mb-5 flex flex-wrap gap-1.5">{own.slice(0, 4).map((a) => <Chip key={a.id}>{a.name}</Chip>)}{own.length > 4 && <Chip>{own.length - 4} more</Chip>}{!own.length && <span className="text-quiet">No applications yet</span>}</div>
              <p className="mt-auto text-quiet"><span className="font-semibold text-ink tabular-nums">{live}</span> {live === 1 ? 'environment' : 'environments'} running</p>
            </Link>)
        })}</div>)}
    </Page>
  )
}

const abilities: [string, string][] = [['environment.create', 'Create'], ['environment.deploy', 'Deploy'], ['environment.read', 'Read status'], ['environment.delete', 'Delete'], ['environment.stop', 'Stop'], ['environment.start', 'Start'], ['environment.ttl.extend', 'Extend time'], ['environment.logs.read', 'Read logs'], ['environment.events.read', 'Read history'], ['cluster.use', 'Use clusters behind an agent']]
const usual = [...abilities.slice(0, 7).map((a) => a[0]), 'cluster.use', 'environment.logs.read']
const Abilities = ({ value, onChange }: { value: string[]; onChange: (v: string[]) => void }) => (
  <fieldset><legend className="mb-2 font-medium">May do</legend><div className="grid grid-cols-2 gap-2">{abilities.map(([p, l]) => <label key={p} className="flex cursor-pointer items-center gap-2"><input type="checkbox" className="size-4 accent-accent" checked={value.includes(p)} onChange={(e) => onChange(e.target.checked ? [...value, p] : value.filter((x) => x !== p))} />{l}</label>)}</div></fieldset>
)

const appChoice = (apps: Application[]) => ({ label: 'Application', optional: true, none: 'Every application in the project', options: apps.map((a): [string, string] => [a.id, a.name]) })

function TrustForm({ project, apps }: { project: string; apps: Application[] }) {
  const [v, bind] = useFields({ repository: apps.length === 1 ? apps[0].repository : '', application_id: '', workflows: ['preview.yml'], branches: ['feature/**'], permissions: usual, max_ttl: '' })
  return (
    <Form request={['POST', `/projects/${project}/ci-policies`, { ...v, application_id: v.application_id || undefined, max_ttl: v.max_ttl || undefined }]} submit="Trust workflow" success="Workflow trusted">
      <Text label="Repository" placeholder="acme/storefront" autoFocus {...bind('repository')} />
      <Choice {...appChoice(apps)} {...bind('application_id')} />
      <Tags label="Workflow files" placeholder="preview.yml" {...bind('workflows')} />
      <Tags label="Branches" placeholder="feature/**" {...bind('branches')} />
      <Abilities {...bind('permissions')} />
      <Duration label="Longest time" optional hint="No longer than the policy allows either way." {...bind('max_ttl')} />
    </Form>
  )
}

function CredentialForm({ project, apps }: { project: string; apps: Application[] }) {
  const [v, bind] = useFields({ name: '', application_id: '', permissions: usual, expires_in: '90d' })
  return (
    <Form<{ token: string }> request={['POST', `/projects/${project}/api-credentials`, { ...v, application_id: v.application_id || undefined }]} submit="Create token" success="Token created"
      result={(r) => <><p>Copy this token now. It will not be shown again.</p><div className="flex items-center gap-2 rounded-lg bg-raise p-3"><code className="min-w-0 flex-1 text-xs break-all">{r.token}</code><CopyButton text={r.token} label="Copy token" /></div></>}>
      <Text label="Name" placeholder="Jenkins" autoFocus {...bind('name')} />
      <Choice {...appChoice(apps)} {...bind('application_id')} />
      <Abilities {...bind('permissions')} />
      <Text label="Valid for" hint="At most 365d." {...bind('expires_in')} />
    </Form>
  )
}

function Pipelines({ project, apps }: { project: string; apps: Application[] }) {
  const policies = useGet<TrustPolicy[]>(`/projects/${project}/ci-policies`)
  const credentials = useGet<Credential[]>(`/projects/${project}/api-credentials`)
  const name = (id: string | null) => (id ? apps.find((a) => a.id === id)?.name ?? 'One application' : 'Every application')
  const can = (list: string[]) => list.map((p) => abilities.find((a) => a[0] === p)?.[1] ?? p).join(', ')
  return (
    <div className="space-y-6">
      <Panel flush title="GitHub workflows" action={<Sheet title="Trust a workflow" text="It signs in with its own identity, so there is no token to store." trigger={<Button small icon={Plus}>Trust a workflow</Button>}><TrustForm {...{ project, apps }} /></Sheet>}>
        <Loaded query={policies} empty={<Empty icon={Workflow} title="No workflow may deploy here yet">Trust one to deploy with the GitHub Action, without storing a token.</Empty>}>{(rows) => <Rows>{rows.map((t) => (
          <Row key={t.id} end={<Confirm small look="ghost" icon={Trash2} aria-label={`Stop trusting ${t.repository}`} request={['DELETE', `/ci-policies/${t.id}`]} success="No longer trusted" title={`Stop trusting ${t.repository}?`} text="Runs in progress lose access at once." action="Stop trusting" />}>
            <p className="font-medium">{t.repository} <span className="font-normal text-quiet">for {name(t.application_id).toLowerCase()}</span></p>
            <div className="mt-1.5 flex flex-wrap gap-1.5">{[...t.workflows, ...t.branches].map((x) => <Chip mono key={x}>{x}</Chip>)}</div><p className="mt-1.5 text-[13px] text-quiet">{can(t.permissions)}</p>
          </Row>))}</Rows>}</Loaded>
      </Panel>
      <Panel flush title="Tokens for other CI systems" action={<Sheet title="Create token" trigger={<Button small icon={Plus}>Create token</Button>}><CredentialForm {...{ project, apps }} /></Sheet>}>
        <Loaded query={credentials} empty={<Empty icon={KeyRound} title="No tokens">Only needed for CI that cannot sign in as a GitHub workflow.</Empty>}>{(rows) => <Rows>{rows.map((c) => (
          <Row key={c.id} end={c.revoked_at ? <Chip>Revoked</Chip> : <Confirm small request={['DELETE', `/api-credentials/${c.id}`]} success="Token revoked" title={`Revoke ${c.name}?`} text="Anything using it stops working at once." action="Revoke token">Revoke</Confirm>}>
            <p className="font-medium">{c.name}</p><p className="mt-0.5 text-quiet">{can(c.permissions)}</p><p className="text-[13px] text-quiet">Ends {when(c.expires_at)}. {c.last_used_at ? <>Used <Ago t={c.last_used_at} /></> : 'Never used'}.</p>
          </Row>))}</Rows>}</Loaded>
      </Panel>
    </div>
  )
}

function ConnectDoppler({ project, known }: { project: string; known?: string }) {
  const [v, bind] = useFields({ name: known ?? 'doppler-preview', token: '' })
  return (
    <Form request={['POST', `/projects/${project}/secret-connections`, v]} submit="Connect" success={`${v.name} connected`}>
      {!known && <Text label="Name" autoFocus hint="Blueprints refer to it by this name." {...bind('name')} />}
      <Text label="Service token" type="password" placeholder="dp.st." hint="Read-only, for one Doppler config made for previews. Veyra tries it before saving it, encrypted." {...bind('token')} />
    </Form>
  )
}

function Secrets({ project }: { project: string }) {
  const list = useGet<SecretConnection[]>(`/projects/${project}/secret-connections`)
  return (
    <Panel flush title="Doppler" action={<Sheet title="Connect Doppler" trigger={<Button small icon={Plus}>Connect Doppler</Button>}><ConnectDoppler project={project} /></Sheet>}>
      <Loaded query={list} empty={<Empty icon={KeyRound} title="No Doppler config connected">Blueprints can name secrets in it. Their values are read for each deployment and not stored in Veyra.</Empty>}>{(rows) => <Rows>{rows.map((c) => (
        <Row key={c.name} end={<><Sheet title={`New token for ${c.name}`} trigger={<Button small>Change token</Button>}><ConnectDoppler project={project} known={c.name} /></Sheet>
          <Confirm small look="ghost" icon={Trash2} aria-label={`Disconnect ${c.name}`} request={['DELETE', `/projects/${project}/secret-connections/${c.name}`]} success={`${c.name} disconnected`} title={`Disconnect ${c.name}?`} text="Environments that use it keep running, and fail when they are deployed again." action="Disconnect" /></>}>
          <p className="font-medium">{c.name}</p><p className="text-quiet">Connected <Ago t={c.created_at} /></p>
        </Row>))}</Rows>}</Loaded>
    </Panel>
  )
}

function NewApplication({ project }: { project: string }) {
  const [v, bind] = useFields(emptyApplication)
  const slug = v.slug ?? slugify(v.name)
  return (
    <Form request={['POST', `/projects/${project}/applications`, { ...applicationBody(v), slug, policy: v.branches.length ? { triggers: { branch: { enabled: true, include: v.branches } } } : {} }]} submit="Add application" success={`${v.name} added`}>
      <Text label="Name" autoFocus placeholder="Storefront" {...bind('name')} />
      <Text label="Short name" hint="Used by workflows. Cannot be changed later." value={slug} onChange={bind('slug').onChange} />
      <ApplicationFields bind={bind} values={v} />
      <Tags label="Create environments for branches" optional placeholder="feature/**" hint="Pull requests always get one unless you turn that off later." {...bind('branches')} />
    </Form>
  )
}

function ProjectSettings({ project, deletable }: { project: Project; deletable: boolean }) {
  const go = useNavigate()
  const [v, bind] = useFields({ name: project.name })
  const [policy, editor] = usePolicy(project.policy)
  return (
    <div className="space-y-6">
      <Panel title="Rules for every application here"><Form request={['PATCH', `/projects/${project.id}`, { ...v, policy }]} submit="Save changes" success="Project saved"><Text label="Project name" {...bind('name')} />{editor}</Form></Panel>
      {deletable && <Panel title="Archive project"><div className="flex flex-wrap items-center justify-between gap-4"><p className="text-quiet">Hides the project and its applications. Delete its environments first.</p><Confirm look="danger" request={['DELETE', `/projects/${project.id}`]} success="Project archived" title={`Archive ${project.name}?`} text="Nobody will be able to deploy to it." action="Archive project" onDone={() => go('/projects')}>Archive project</Confirm></div></Panel>}
    </div>
  )
}

export function ProjectPage() {
  const { id } = useParams()
  const { me } = useShell()
  const project = useGet<Project>(`/projects/${id}`)
  const apps = useGet<Application[]>(`/projects/${id}/applications`)
  if (project.error) return <Page title="Project"><Unavailable error={project.error} what="project" /></Page>
  if (!project.data) return <Page title="Project"><Skeleton /></Page>
  const p = project.data, at = { organization_id: p.organization_id, project_id: p.id }
  const add = can(me, 'application.create', at) && <Sheet wide title="Add application" trigger={<Button look="main" icon={Plus}>Add application</Button>}><NewApplication project={p.id} /></Sheet>
  return (
    <Page back={['/projects', 'Projects']} title={p.name} text={<span className="font-mono text-xs">{p.slug}</span>} actions={add}>
      <Tabs tabs={[
        ['Applications', <div className="panel"><Loaded query={apps} empty={<Empty icon={AppWindow} title="No applications yet" action={add}>An application is a GitHub repository and how to run it.</Empty>}>{(rows) => <Rows>{rows.map((a) => <Row key={a.id} end={<Link to={`/applications/${a.id}`} className="link">Open</Link>}><Link to={`/applications/${a.id}`} className="font-semibold hover:text-accent">{a.name}</Link><p className="mt-0.5 text-quiet">{a.repository}, {a.default_branch}</p></Row>)}</Rows>}</Loaded></div>],
        can(me, 'rbac.roles.manage', at) && ['CI access', <Pipelines project={p.id} apps={apps.data ?? []} />],
        can(me, 'project.update', at) && ['Variables', <Variables path={`/projects/${p.id}/variables`} note="Given to every application here from its next deployment on, unless the application has one of the same name. Blueprints take the ones they name." />],
        can(me, 'project.update', at) && ['Secrets', <Secrets project={p.id} />],
        can(me, 'project.update', at) && ['Settings', <ProjectSettings key={p.id} project={p} deletable={can(me, 'project.delete', at)} />],
      ]} />
    </Page>
  )
}
