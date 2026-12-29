import { useNavigate, useParams } from 'react-router'
import { can, useGet, type Application, type Environment, type Project } from '../api'
import { usePolicy } from '../policy'
import { Confirm, Empty, Form, Loaded, Page, Panel, Segments, Skeleton, Tabs, Text, Toggle, Unavailable, useFields, useShell } from '../ui'
import { EnvironmentList, NewEnvironment } from './environments'
import { Variables } from './variables'

type Build = { type: 'image'; image: string } | { type: 'dockerfile'; dockerfile: string; context: string; image_repository: string; insecure_registry: boolean }
type Deploy = { port: number; replicas: number; health_path: string | null; run_as_user: number | null; command: string[] }

export const emptyApplication = {
  name: '', slug: null as string | null, repository: '', default_branch: 'main', branches: [] as string[],
  build: 'image' as 'image' | 'dockerfile', image: '', dockerfile: 'Dockerfile', context: '', image_repository: '', insecure_registry: false,
  port: '8080', replicas: '1', health_path: '/', run_as_user: '', command: [] as string[], preview_domain: '', registry_server: '', registry_user: '', registry_password: '',
}
type Values = typeof emptyApplication
type Bind = <K extends keyof Values>(k: K) => { value: Values[K]; onChange: (v: Values[K]) => void }

export const applicationBody = (v: Values) => ({
  name: v.name, repository: v.repository, default_branch: v.default_branch, preview_domain: v.preview_domain || undefined,
  build: v.build === 'image' ? { type: 'image', image: v.image } : { type: 'dockerfile', dockerfile: v.dockerfile, context: v.context, image_repository: v.image_repository, insecure_registry: v.insecure_registry },
  deploy: { port: Number(v.port), replicas: Number(v.replicas), health_path: v.health_path || null, run_as_user: v.run_as_user ? Number(v.run_as_user) : null, command: v.command },
  registry: v.registry_server ? { server: v.registry_server, username: v.registry_user, password: v.registry_password } : undefined,
})

export function ApplicationFields({ bind, values }: { bind: Bind; values: Values }) {
  return (
    <>
      <div className="grid gap-5 sm:grid-cols-2">
        <Text label="GitHub repository" placeholder="acme/storefront" {...bind('repository')} />
        <Text label="Default branch" {...bind('default_branch')} />
      </div>
      <div className="space-y-4 rounded-xl border border-line p-4">
        <div className="space-y-2"><p className="font-medium">Where the image comes from</p><Segments label="Image source" {...bind('build')} options={[['image', 'Already built'], ['dockerfile', 'Build a Dockerfile']]} /></div>
        {values.build === 'image' ? <Text label="Image" placeholder="ghcr.io/acme/storefront:{commit_sha}" hint="{commit_sha} becomes the commit being deployed." {...bind('image')} /> : <>
          <Text label="Push it to" placeholder="ghcr.io/acme/storefront" {...bind('image_repository')} />
          <div className="grid gap-4 sm:grid-cols-2"><Text label="Dockerfile" {...bind('dockerfile')} /><Text label="Folder" optional placeholder="Repository root" {...bind('context')} /></div>
          <Toggle label="Registry without HTTPS" hint="Only for a registry inside your own network." {...bind('insecure_registry')} />
        </>}
      </div>
      <div className="grid gap-5 sm:grid-cols-3">
        <Text label="Port" type="number" {...bind('port')} /><Text label="Copies" type="number" {...bind('replicas')} />
        <Text label="Health check path" optional placeholder="/healthz" {...bind('health_path')} />
      </div>
      <details className="group rounded-xl border border-line"><summary className="cursor-pointer px-4 py-3 font-medium">Private registry and advanced</summary>
        <div className="space-y-4 border-t border-line p-4">
          <div className="grid gap-4 sm:grid-cols-3"><Text label="Registry" optional placeholder="ghcr.io" {...bind('registry_server')} /><Text label="User" optional {...bind('registry_user')} /><Text label="Password" optional type="password" {...bind('registry_password')} /></div>
          <p className="text-[13px] text-quiet">Stored encrypted. Leave empty to keep what is saved.</p>
          <div className="grid gap-4 sm:grid-cols-2"><Text label="Run as user ID" optional type="number" placeholder="1000" hint="For images that would run as root." {...bind('run_as_user')} />
            <Text label="Preview domain" optional placeholder="shop.preview.example.com" hint="Under the cluster's domain, for short addresses." {...bind('preview_domain')} /></div>
        </div>
      </details>
    </>
  )
}

function Configuration({ app }: { app: Application }) {
  const b = app.build as Build, d = app.deploy as Deploy
  const [v, bind] = useFields<Values>({
    ...emptyApplication, name: app.name, repository: app.repository, default_branch: app.default_branch, preview_domain: app.preview_domain ?? '',
    ...(b.type === 'image' ? { build: 'image', image: b.image } : { build: 'dockerfile', dockerfile: b.dockerfile, context: b.context, image_repository: b.image_repository, insecure_registry: b.insecure_registry }),
    port: String(d.port), replicas: String(d.replicas), health_path: d.health_path ?? '', run_as_user: d.run_as_user ? String(d.run_as_user) : '', command: d.command,
  })
  return <Panel title="How it runs"><Form request={['PATCH', `/applications/${app.id}`, applicationBody(v)]} submit="Save changes" success="Saved. Applies to the next deployment."><Text label="Name" {...bind('name')} /><ApplicationFields bind={bind} values={v} /></Form></Panel>
}

function Rules({ app }: { app: Application }) {
  const [policy, editor] = usePolicy(app.policy)
  return <Panel title="Rules for this application"><Form request={['PATCH', `/applications/${app.id}`, { policy }]} submit="Save changes" success="Rules saved">{editor}</Form></Panel>
}

export function ApplicationPage() {
  const { id } = useParams()
  const { me } = useShell()
  const go = useNavigate()
  const app = useGet<Application>(`/applications/${id}`)
  const project = useGet<Project>(app.data ? `/projects/${app.data.project_id}` : null)
  const envs = useGet<Environment[]>(`/applications/${id}/environments`, 4)
  if (app.error) return <Page title="Application"><Unavailable error={app.error} what="application" /></Page>
  if (!app.data) return <Page title="Application"><Skeleton /></Page>
  const a = app.data, at = { organization_id: a.organization_id, project_id: a.project_id, application_id: a.id }
  const edit = can(me, 'application.update', at)
  const create = can(me, 'environment.create', at) && <NewEnvironment apps={[a]} />
  return (
    <Page back={project.data ? [`/projects/${a.project_id}`, project.data.name] : undefined} title={a.name} text={`${a.repository}, ${a.default_branch}`} actions={create}>
      <Tabs tabs={[
        ['Environments', <div className="panel overflow-hidden"><Loaded query={envs} empty={<Empty art="environments" title="Nothing is running" action={create}>Open a pull request in {a.repository}, or create one by hand.</Empty>}>{(rows) => <EnvironmentList rows={rows} apps={[a]} />}</Loaded></div>],
        edit && ['Variables', <Variables path={`/applications/${id}/variables`} note="Given to every environment of this application from its next deployment on. They replace those of the project and the organization with the same name. Blueprints take the ones they name." />],
        edit && ['Configuration', <Configuration key={a.id} app={a} />],
        edit && ['Rules', <Rules key={a.id} app={a} />],
        can(me, 'application.delete', at) && ['Delete', <Panel title="Delete application"><div className="flex flex-wrap items-center justify-between gap-4"><p className="text-quiet">Also removes its variables and CI access. Delete its environments first.</p><Confirm look="danger" request={['DELETE', `/applications/${id}`]} success={`${a.name} deleted`} title={`Delete ${a.name}?`} text="This cannot be undone." action="Delete application" onDone={() => go(`/projects/${a.project_id}`)}>Delete application</Confirm></div></Panel>],
      ]} />
    </Page>
  )
}
