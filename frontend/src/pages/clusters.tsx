import { ArrowRight, Check as Tick, Cloud, KeyRound, Package, Plug, Plus, RefreshCw, Server, ShieldCheck, Trash2, Unplug } from 'lucide-react'
import { Dialog } from 'radix-ui'
import { useState, type ReactNode } from 'react'
import { Link, useNavigate, useParams } from 'react-router'
import { can, useCatalog, useGet, type Check, type Cluster, type ClusterHealth, type ClusterProject, type Quota, type Registry } from '../api'
import { commands, doppler, kustomization, registryHost, terraform, values, type Install } from '../eks'
import { Act, Ago, Button, Chip, Choice, Confirm, CopyButton, Empty, Form, Loaded, Page, Panel, Row, Rows, Segments, Sheet, Skeleton, Status, Tabs, Tags, Text, Toggle, Unavailable, buttonClass, cx, useFields, useShell, when } from '../ui'

function File({ name, children }: { name: string; children: string }) {
  return (
    <div className="overflow-hidden rounded-lg border border-line">
      <div className="flex items-center justify-between border-b border-line bg-raise px-3.5 py-1.5 font-mono text-xs"><span className="truncate">{name}</span><CopyButton text={children} label={`Copy ${name}`} /></div>
      <pre tabIndex={0} aria-label={name} className="max-h-96 overflow-auto p-3.5 font-mono text-xs leading-relaxed">{children}</pre>
    </div>
  )
}

const tones = { PASS: ['veyra-ready', 'Passed'], WARN: ['veyra-expired', 'Look at this'], FAIL: ['veyra-failed', 'Failed'], UNKNOWN: ['veyra-failed', 'Not known'] }
const Checks = ({ checks }: { checks: Check[] }) => (
  <Rows>{checks.map((c) => <Row key={c.name} end={<span className={cx('veyra-badge !py-0.5 font-medium tracking-normal', tones[c.verdict][0])}>{tones[c.verdict][1]}</span>}>
    <p className="font-medium">{c.name}</p><p className="wrap-anywhere text-quiet">{c.message}</p>{c.remedy && <p className="mt-1">{c.remedy}</p>}</Row>)}</Rows>
)

/* Adding ------------------------------------------------------------------------ */

const NewToken = ({ token }: { token: string }) => (
  <>
    <p>This token pairs the agent with this cluster. It works once, within 24 hours, and <strong>is not shown again</strong>. Put it in your secret manager, never in Git.</p>
    <div className="flex items-center gap-2 rounded-lg bg-raise px-3.5 py-2.5"><code className="min-w-0 flex-1 font-mono text-xs break-all">{token}</code><CopyButton text={token} label="Copy token" /></div>
  </>
)

function EksForm({ picker, registries }: { picker: ReactNode; registries: Registry[] }) {
  const { org } = useShell()
  const [v, bind] = useFields({ name: '', region: registries[0].region, registry_id: registries.length === 1 ? registries[0].id : '', preview_domain: '' })
  return (
    <Form<{ cluster: Cluster; enrollment_token: string }> request={['POST', '/clusters/register', { ...v, organization_id: org.id }]} submit="Register cluster" success={`${v.name} registered`}
      result={(r) => <><NewToken token={r.enrollment_token} /><Link to={`/clusters/${r.cluster.id}?tab=Installation`} className={buttonClass('main')}>Install the agent<ArrowRight size={16} /></Link></>}>
      {picker}
      <p className="rounded-lg bg-raise px-3.5 py-2.5">For an EKS cluster your team already runs. Veyra records it and gives you files for your GitOps repository. It never changes the cluster, its nodes, its network or IAM.</p>
      <Text label="EKS cluster name" autoFocus placeholder="acme-staging-eks" {...bind('name')} />
      <Text label="Region" {...bind('region')} />
      <Choice label="ECR role" options={registries.map((r) => [r.id, `${r.role_arn.split('/').at(-1)} in ${r.account_id}`])} {...bind('registry_id')} />
      <Text label="Preview domain" placeholder="veyra.aws-staging.example.com" hint="Used only by this cluster. Its wildcard DNS record and certificate must lead to your Gateway." {...bind('preview_domain')} />
    </Form>
  )
}

function DirectForm({ picker }: { picker: ReactNode }) {
  const { org } = useShell()
  const [v, bind] = useFields({ name: '', api_server: '', ca_certificate: '', token: '', preview_domain: '', ingress_class: 'traefik', ingress_namespace: 'kube-system', tls_cluster_issuer: '', build_allowed_cidrs: [] as string[] })
  return (
    <Form request={['POST', '/clusters', { ...v, tls_cluster_issuer: v.tls_cluster_issuer || undefined, organization_id: org.id }]} submit="Register cluster" success={`${v.name} registered, checking the connection`}>
      {picker}
      <p className="rounded-lg bg-raise px-3.5 py-2.5">First apply <code className="font-mono text-xs">deploy/kubernetes/cluster-access.yaml</code> to the cluster. It creates the limited account whose token goes below.</p>
      <Text label="Name" autoFocus {...bind('name')} />
      <Text label="API server" placeholder="https://10.0.0.1:6443" {...bind('api_server')} />
      <Text label="CA certificate" area placeholder="-----BEGIN CERTIFICATE-----" {...bind('ca_certificate')} />
      <Text label="Token" type="password" hint="Stored encrypted and never shown." {...bind('token')} />
      <Text label="Preview domain" placeholder="preview.example.com" hint="Point its wildcard DNS record at the ingress controller." {...bind('preview_domain')} />
      <div className="grid gap-5 sm:grid-cols-2"><Text label="Ingress class" {...bind('ingress_class')} /><Text label="Ingress namespace" {...bind('ingress_namespace')} /></div>
      <Text label="cert-manager ClusterIssuer" optional hint="Without one, previews use plain HTTP." {...bind('tls_cluster_issuer')} />
      <Tags label="Private networks builds may reach" optional placeholder="10.20.0.0/16" {...bind('build_allowed_cidrs')} />
    </Form>
  )
}

type Kind = 'aws' | 'kubernetes'
function AddCluster({ kinds }: { kinds: Kind[] }) {
  const { org } = useShell()
  const [kind, setKind] = useState(kinds[0])
  const registries = useGet<Registry[]>(kinds.includes('aws') ? `/registries?organization_id=${org.id}` : null, 5)
  const options: [Kind, typeof Cloud, string, string][] = [['aws', Cloud, 'AWS', 'Your own EKS cluster, connected by an agent from inside.'], ['kubernetes', Server, 'Kubernetes', 'k3s or another cluster whose API Veyra can reach.']]
  const picker = kinds.length > 1 && (
    <div role="group" aria-label="Where the cluster runs" className="grid gap-3 sm:grid-cols-2">{options.map(([k, Icon, name, text]) => (
      <button key={k} type="button" aria-pressed={k === kind} onClick={() => setKind(k)} className={cx('rounded-lg border p-3.5 text-left transition-colors', k === kind ? 'border-accent bg-accent-soft' : 'border-line hover:bg-raise')}>
        <span className="flex items-center gap-2 font-semibold"><Icon size={16} />{name}</span><span className="mt-1 block text-[13px] text-quiet">{text}</span></button>))}</div>)
  if (kind === 'kubernetes') return <DirectForm picker={picker} />
  const usable = registries.data?.filter((r) => r.status === 'verified') ?? []
  if (usable.length) return <EksForm picker={picker} registries={usable} />
  return (
    <div className="space-y-5 overflow-y-auto p-6">{picker}
      <Loaded query={registries}>{(all) => <div className="rounded-lg border border-line"><Empty icon={Package} title={all.length ? 'No ECR role has passed its test' : 'Connect ECR first'} action={<Dialog.Close asChild><Link to="/clusters?tab=Registries" className={buttonClass('main')}>{all.length ? 'Open registries' : 'Add an ECR role'}</Link></Dialog.Close>}>
        Veyra looks up the images of your previews through an IAM role that can read ECR and nothing else.</Empty></div>}</Loaded>
    </div>
  )
}

/* Registries ---------------------------------------------------------------------- */

function RegistryForm() {
  const { org } = useShell()
  const [v, bind] = useFields({ role_arn: '', region: 'ap-southeast-3', repositories: [] as string[] })
  return (
    <Form request={['POST', '/registries/ecr', { ...v, organization_id: org.id }]} submit="Add role" success="Role added. Set its trust policy next">
      <p className="rounded-lg bg-raise px-3.5 py-2.5">The role does not have to exist yet. Choose its name now; Veyra then shows the Terraform for it, with the External ID its trust policy needs.</p>
      <Text label="Role ARN" autoFocus placeholder="arn:aws:iam::123456789012:role/veyra-ecr-read" {...bind('role_arn')} />
      <Text label="Region" hint="Where the ECR repositories are." {...bind('region')} />
      <Tags label="Repositories" placeholder="shared/checkout-api" hint="Names without the registry address. Only images from these can run in previews." {...bind('repositories')} />
    </Form>
  )
}

function RepositoriesForm({ registry }: { registry: Registry }) {
  const [v, bind] = useFields({ repositories: registry.repositories })
  return (
    <Form request={['PATCH', `/registries/${registry.id}`, v]} submit="Save" success="Saved. Apply the new Terraform, then test">
      <Tags label="Repositories" hint="The role in AWS and the agent's allowed images need the same names. Databases need one called postgres or redis." {...bind('repositories')} />
    </Form>
  )
}

function Registries() {
  const { me, org } = useShell()
  const list = useGet<Registry[]>(`/registries?organization_id=${org.id}`, 5)
  const manage = can(me, 'registry.verify', { organization_id: org.id })
  const add = manage && <Sheet title="Add ECR role" trigger={<Button look="main" icon={Plus}>Add ECR role</Button>}><RegistryForm /></Sheet>
  return (
    <Loaded query={list} empty={<div className="panel"><Empty icon={Package} title="No ECR role yet" action={add}>An AWS cluster needs one, so that Veyra can look up images. No access key is stored.</Empty></div>}>{(rows) => <div className="space-y-4">
      {rows.map((r) => (
        <Panel key={r.id} flush title={<span className="wrap-anywhere">{r.role_arn.split('/').at(-1)}</span>} action={<div className="flex items-center gap-2">
          <span className={cx('veyra-badge !py-0.5 font-medium tracking-normal', r.status === 'verified' ? 'veyra-ready' : r.status === 'failed' ? 'veyra-failed' : 'veyra-expired')}>{{ verified: 'Verified', failed: 'Failed', pending: 'Not tested' }[r.status]}</span>
          {manage && <><Act small icon={RefreshCw} request={['POST', '/registries/ecr/verify', { registry_id: r.id }]} success="Testing the role">Test</Act>
            <Sheet title="Change repositories" trigger={<Button small>Change</Button>}><RepositoriesForm registry={r} /></Sheet>
            <Confirm small look="ghost" icon={Trash2} aria-label={`Remove ${r.role_arn}`} request={['DELETE', `/registries/${r.id}`]} success="Role removed" title="Remove this role?" text="Veyra forgets it. The role stays in AWS." action="Remove role" /></>}</div>}>
          <div className="space-y-4 p-5"><p className="font-mono text-xs break-all text-quiet">{r.role_arn}, {r.region}</p><div className="flex flex-wrap gap-1.5">{r.repositories.map((n) => <Chip key={n} mono>{n}</Chip>)}</div>
            <details open={r.status !== 'verified'}><summary className="cursor-pointer font-medium">Terraform for this role</summary>
              <p className="my-3 text-quiet">Apply it in your own repository, then test. If the worker's role still shows in capitals, test once: the result says which identity Veyra runs as.</p><File name="veyra-ecr.tf">{terraform(r)}</File></details></div>
          {r.checks.length > 0 && <div className="border-t border-line"><Checks checks={r.checks} /></div>}
        </Panel>))}
      {add}</div>}</Loaded>
  )
}

/* The list ------------------------------------------------------------------------- */

const Fact = ({ name, children }: { name: string; children: ReactNode }) => <div><dt className="text-[13px] text-quiet">{name}</dt><dd className="break-all">{children}</dd></div>

function DirectCard({ c, manage }: { c: Cluster; manage: boolean }) {
  return (
    <section className="panel p-5">
      <div className="flex items-start justify-between gap-3"><div className="min-w-0"><h2>{c.name}</h2><p className="truncate font-mono text-xs text-quiet">{c.api_server}</p></div><Status value={c.status} /></div>
      {c.status_message && <p className="mt-3 rounded-lg bg-bad-soft px-3 py-2 break-words text-bad">{c.status_message}</p>}
      <dl className="mt-4 grid grid-cols-2 gap-3"><Fact name="Previews at">{c.preview_domain}</Fact><Fact name="HTTPS">{c.tls_cluster_issuer ?? 'Off'}</Fact><Fact name="Kubernetes">{c.kubernetes_version ?? 'Not known yet'}</Fact><Fact name="Nodes">{c.capacity?.nodes.length ?? 'Not known yet'}</Fact></dl>
      <div className="mt-5 flex items-center gap-2 border-t border-line pt-4">{manage && <><Act small icon={RefreshCw} request={['POST', `/clusters/${c.id}/check`]} success="Checking the connection">Check now</Act><Confirm small look="ghost" icon={Trash2} aria-label={`Remove ${c.name}`} request={['DELETE', `/clusters/${c.id}`]} success={`${c.name} removed`} title={`Remove ${c.name}?`} text="Its stored token is erased. Delete its environments first." action="Remove cluster" /></>}<span className="ml-auto text-[13px] text-quiet">{c.last_checked_at && <>Checked <Ago t={c.last_checked_at} /></>}</span></div>
    </section>
  )
}

const AgentCard = ({ c }: { c: Cluster }) => (
  <Link to={`/clusters/${c.id}`} className="panel lift block p-5 hover:border-accent/60">
    <div className="flex items-start justify-between gap-3"><div className="min-w-0"><h2>{c.name}</h2><p className="flex items-center gap-1.5 text-xs text-quiet"><Cloud size={13} />AWS EKS, {c.region}</p></div><Status value={c.status} /></div>
    <dl className="mt-4 grid grid-cols-2 gap-3"><Fact name="Previews at">{c.preview_domain}</Fact><Fact name="Verified">{c.draining_at ? 'Disconnecting' : c.status === 'deployed' && c.verified_at ? <Ago t={c.verified_at} /> : 'Not yet'}</Fact><Fact name="Kubernetes">{c.kubernetes_version ?? 'Not known yet'}</Fact><Fact name="Agent">{c.agent_version ?? 'Not installed'}</Fact></dl>
  </Link>
)

export function Clusters() {
  const { me, org } = useShell()
  const at = { organization_id: org.id }
  const list = useGet<Cluster[]>(`/clusters?organization_id=${org.id}`, 5)
  const manage = can(me, 'cluster.manage', at)
  const kinds = ([can(me, 'cluster.register', at) && 'aws', manage && 'kubernetes'] as (Kind | false)[]).filter((k) => k !== false)
  const add = kinds.length > 0 && <Sheet wide title="Add cluster" trigger={<Button look="main" icon={Plus}>Add cluster</Button>}><AddCluster kinds={kinds} /></Sheet>
  return (
    <Page title="Clusters" text="Where previews run." actions={add}>
      <Tabs tabs={[
        ['Clusters', <Loaded query={list} empty={<div className="panel"><Empty icon={Server} title="No clusters yet">Previews need a Kubernetes cluster to run on, such as EKS on AWS.</Empty></div>}>{(rows) => <div className="grid gap-4 lg:grid-cols-2">{rows.map((c) => c.mode === 'agent' ? <AgentCard key={c.id} c={c} /> : <DirectCard key={c.id} c={c} manage={manage} />)}</div>}</Loaded>],
        ['Registries', <Registries />],
      ]} />
    </Page>
  )
}

/* One EKS cluster --------------------------------------------------------------------- */

function Installation({ cluster, registry, pair }: { cluster: Cluster; registry: Registry; pair: ReactNode }) {
  const [v, bind] = useFields<Install>({ gateway: '', gateway_namespace: '', digest: '', chart: '', staging: [], doppler_project: '', doppler_config: '', namespaces: true })
  const [way, setWay] = useState<'gitops' | 'helm'>('gitops')
  return (
    <div className="grid items-start gap-6 *:min-w-0 xl:grid-cols-[1fr_1.5fr]">
      <Panel title="Your cluster"><div className="space-y-5">
        <Segments label="How to install" value={way} onChange={setWay} options={[['gitops', 'ArgoCD and Doppler'], ['helm', 'Helm']]} />
        <Text label="Gateway" optional placeholder="shared-gateway" {...bind('gateway')} />
        <Text label="Gateway namespace" optional hint="The Gateway must admit routes from namespaces labelled veyra.dev/preview-pool." {...bind('gateway_namespace')} />
        <Text label="Agent image digest" optional placeholder="sha256:…" hint={<>Push the agent to <code className="font-mono text-xs break-all">{registryHost(registry)}/veyra-agent</code> first.</>} {...bind('digest')} />
        <Tags label="Services previews must not reach" optional placeholder="api.staging.svc.cluster.local:80" hint="Tested during verification." {...bind('staging')} />
        <Toggle label="Add namespaces from Veyra" hint="Installs a second, small program that may create namespaces, held to names that start with veyra-preview-." {...bind('namespaces')} />
        {way === 'gitops' && <><Text label="Chart repository" optional placeholder="oci://…" {...bind('chart')} /><Text label="Doppler project" optional {...bind('doppler_project')} /><Text label="Doppler config" optional hint="One used only for this agent." {...bind('doppler_config')} /></>}
      </div></Panel>
      <Panel title="Files" action={pair}><div className="space-y-4">
        {location.protocol !== 'https:' && <p role="note" className="rounded-lg bg-warn-soft px-3.5 py-2.5 text-warn">You opened Veyra at {location.origin}. An agent in AWS needs an https:// address it can reach, so change <code className="font-mono text-xs">veyra.url</code> before you install.</p>}
        <p className="text-quiet">{way === 'gitops' ? 'Add these as a folder named veyra in your GitOps repository and open a pull request. Save the token in Doppler as VEYRA_ENROLLMENT_TOKEN before you merge.' : 'Save values.yaml, then run the commands against this cluster.'} Replace what is still in capitals.</p>
        {way === 'gitops' && <><File name="veyra/kustomization.yaml">{kustomization(v)}</File><File name="veyra/doppler-secret.yaml">{doppler(v)}</File></>}
        <File name={way === 'gitops' ? 'veyra/values.yaml' : 'values.yaml'}>{values(cluster, registry, v, location.origin)}</File>
        {way === 'helm' && <><p>First make sure the next command names {cluster.name}. The others change whichever cluster it names.</p><File name="Check the target">{'kubectl config current-context\n'}</File><File name="Install from the Veyra repository">{commands}</File></>}
      </div></Panel>
    </div>
  )
}

function Assign({ cluster, taken }: { cluster: Cluster; taken: string[] }) {
  const { org } = useShell()
  const { projects } = useCatalog(org.id)
  const [v, bind] = useFields({ project_id: '' })
  return (
    <Form request={['POST', `/clusters/${cluster.id}/assignments`, v]} submit="Add project" success="Project added">
      <Choice label="Project" hint="New environments of this project will run here." options={projects.filter((p) => !taken.includes(p.id)).map((p) => [p.id, p.name])} {...bind('project_id')} />
    </Form>
  )
}

type Slot = ClusterHealth['slots'][number]
type Rules = NonNullable<NonNullable<ClusterHealth['provision']>['quota']>
const keys = ['requests.cpu', 'limits.cpu', 'requests.memory', 'limits.memory'] as const
/** Thousandths of a CPU and bytes, as people write them. */
const cpus = (m: number) => String(m / 1000)
const bytes = (b: number) => (b >= 2 ** 30 && Number.isInteger(b / 2 ** 27) ? `${b / 2 ** 30} GiB` : `${Math.round(b / 2 ** 20)} MiB`)
/** The server writes 3000m for 3. */
const plain = (v: string) => (/^\d+m$/.test(v) ? cpus(parseInt(v)) : v)
const tidy = (q: Quota) => Object.fromEntries(keys.map((k) => [k, plain(String(q[k]))])) as Quota
const current = (s: Slot, normal: Quota): Quota => {
  const q = s.quota, memory = (b: number) => (Number.isInteger(b / 2 ** 30) ? `${b / 2 ** 30}Gi` : `${Math.round(b / 2 ** 20)}Mi`)
  return q ? { 'requests.cpu': q.requests_cpu === null ? '' : cpus(q.requests_cpu), 'limits.cpu': q.limits_cpu === null ? '' : cpus(q.limits_cpu), 'requests.memory': q.requests_memory === null ? '' : memory(q.requests_memory), 'limits.memory': q.limits_memory === null ? '' : memory(q.limits_memory) } : tidy(normal)
}

function QuotaFields({ rules, value, onChange }: { rules: Rules; value: Quota; onChange: (q: Quota) => void }) {
  const max = tidy(rules.max), field = (k: keyof Quota, label: string) => <Text label={label} hint={`At most ${max[k]}`} value={value[k]} onChange={(v) => onChange({ ...value, [k]: v.trim() })} />
  const usual = keys.every((k) => value[k] === tidy(rules.normal)[k])
  return (
    <fieldset className="space-y-4"><legend className="mb-3 font-medium">What an environment in it may use</legend>
      <div className="grid grid-cols-2 gap-4">{field('requests.cpu', 'CPU requested')}{field('limits.cpu', 'CPU limit')}{field('requests.memory', 'Memory requested')}{field('limits.memory', 'Memory limit')}</div>
      <p className="text-[13px] text-quiet">For all its services together. Requested is kept free for it on the nodes; the limit is the most it can take. {!usual && <button type="button" className="link" onClick={() => onChange(tidy(rules.normal))}>Same as the others</button>}</p>
    </fieldset>
  )
}
/** Nothing is sent for the usual, so that such a namespace follows the installation if that changes. */
const asked = (rules: Rules | null | undefined, q: Quota) => (!rules || keys.every((k) => q[k] === tidy(rules.normal)[k]) ? null : q)

function ChangeQuota({ cluster, slot, rules }: { cluster: Cluster; slot: Slot; rules: Rules }) {
  const [v, bind] = useFields({ quota: current(slot, rules.normal) })
  return (
    <Form request={['PUT', `/clusters/${cluster.id}/namespaces/${slot.namespace}`, { quota: asked(rules, v.quota) }]} submit="Change limits" success="The cluster is changing it">
      <QuotaFields rules={rules} value={v.quota} onChange={bind('quota').onChange} />
      {slot.environment_id && <p className="rounded-lg bg-warn-soft px-3.5 py-2.5 text-warn">{slot.environment_name} runs in it. With less than it uses now, it goes on, but nothing in it can start again until there is room.</p>}
    </Form>
  )
}
function AddNamespace({ cluster, prefix, slots, rules }: { cluster: Cluster; prefix: string; slots: Slot[]; rules?: Rules | null }) {
  // The next number after the highest in use, written as the others are.
  const last = Math.max(0, ...slots.map((s) => Number(s.namespace.slice(prefix.length)) || 0))
  const [v, bind] = useFields({ rest: String(last + 1).padStart(2, '0'), quota: rules ? tidy(rules.normal) : ({} as Quota) })
  return (
    <Form request={['POST', `/clusters/${cluster.id}/namespaces`, { name: prefix + v.rest.trim(), quota: asked(rules, v.quota) }]} submit="Add namespace" success="The cluster is making it">
      <Text label="Name" autoFocus hint={<>Will be called <code className="font-mono text-xs">{prefix + v.rest.trim()}</code>.</>} {...bind('rest')} />
      <p className="text-quiet">One more environment can then run at the same time. It gets the same isolation as the others{!rules && ', and the same limits'}.</p>
      {rules && <QuotaFields rules={rules} value={v.quota} onChange={bind('quota').onChange} />}
    </Form>
  )
}

function Namespaces({ health, may }: { health: ClusterHealth; may: (p: string) => boolean }) {
  const { cluster: c, slots, provision, online } = health
  const manage = may('namespaces.manage') && !c.draining_at, busy = (s: Slot) => (s.adding || s.removing || s.changing) && !s.problem
  const own = slots.filter((s) => s.managed).length
  return (
    <Panel flush title="Namespaces for previews" action={manage && provision && online && own < provision.max && <Sheet title="Add namespace" trigger={<Button small icon={Plus}>Add namespace</Button>}><AddNamespace cluster={c} prefix={provision.prefix} slots={slots} rules={provision.quota} /></Sheet>}>
      <Rows>{slots.map((s) => { const at = `/clusters/${c.id}/namespaces`, failed = (s.adding || s.removing) && !!s.problem, unchanged = s.changing && !!s.problem; return (
        <Row key={s.namespace} end={<>
          {manage && failed && <Act small icon={RefreshCw} request={s.removing ? ['DELETE', `${at}/${s.namespace}`] : ['POST', at, { name: s.namespace }]} success="Trying again">Try again</Act>}
          {s.stranger && may('connect') && <Confirm small request={['POST', `/clusters/${c.id}/slots/${s.namespace}/clean`]} success="Cleaning the namespace" title={`Clean ${s.namespace}?`} text="The environment in it, which Veyra does not know, is deleted with its data. This cannot be undone." action="Delete and clean">Clean</Confirm>}
          {!s.managed && !s.stranger && s.quarantined_at && may('connect') && <Act small request={['POST', `/clusters/${c.id}/slots/${s.namespace}/clean`]} success="Cleaning the namespace">Clean again</Act>}
          {manage && online && s.managed && !s.adding && !s.removing && !busy(s) && provision?.quota && <Sheet title={`Limits of ${s.namespace}`} trigger={<Button small>{unchanged ? 'Try other limits' : 'Limits'}</Button>}><ChangeQuota cluster={c} slot={s} rules={provision.quota} /></Sheet>}
          {busy(s) ? <Status value={s.removing ? 'deleting' : s.adding ? 'adding' : 'updating'} /> : <Chip>{failed ? s.removing ? 'Could not remove' : 'Could not add' : s.quarantined_at ? 'Set aside' : !s.usable ? 'Not usable' : s.environment_id ? 'In use' : 'Free'}</Chip>}
          {manage && s.managed && !s.removing && !s.stranger && !s.environment_id && <Confirm small look="ghost" icon={Trash2} aria-label={`Remove ${s.namespace}`} request={['DELETE', `${at}/${s.namespace}`]} success={`Removing ${s.namespace}`} title={`Remove ${s.namespace}?`} text="The namespace is deleted from the cluster. One environment fewer can run at the same time." action="Remove namespace" />}
        </>}>
          <p className="font-mono text-xs">{s.namespace}</p>{s.quota?.limits_cpu != null && s.quota.limits_memory != null && <p className="text-[13px] text-quiet">Up to {cpus(s.quota.limits_cpu)} CPU and {bytes(s.quota.limits_memory)}</p>}{s.problem && !busy(s) ? <p className="wrap-anywhere text-bad">{s.problem}</p> : s.environment_id && <Link className="link" to={`/environments/${s.environment_id}`}>{s.environment_name}</Link>}</Row>) })}</Rows>
      <p className="border-t border-line px-5 py-3 text-[13px] text-quiet">{provision ? `Each holds one environment. ${own ? "The ones that came with the agent's installation are" : "These came with the agent's installation and are"} changed there.` : 'Each holds one environment. To add more from here, turn on provisioner.enabled where the agent is installed.'}</p>
    </Panel>
  )
}

export function ClusterPage() {
  const { me, org } = useShell()
  const { id } = useParams()
  const go = useNavigate()
  const health = useGet<ClusterHealth>(`/clusters/${id}/health`, 5)
  const projects = useGet<ClusterProject[]>(`/clusters/${id}/assignments`)
  const registries = useGet<Registry[]>(`/registries?organization_id=${org.id}`)
  if (!health.data) return health.error ? <Page title="Cluster"><Unavailable error={health.error} what="cluster" /></Page> : <Skeleton />
  const { cluster: c, online, enrolled, slots, token_expires_at: expires, renewing } = health.data
  const may = (p: string) => can(me, `cluster.${p}`, { organization_id: c.organization_id })
  const registry = registries.data?.find((r) => r.id === c.registry_id)
  const deployed = c.status === 'deployed'
  const steps: [done: boolean, title: string, text: ReactNode][] = [
    [true, 'Registered', c.registry_id && registry ? `Images come from ${registryHost(registry)}.` : 'Veyra knows this cluster.'],
    [enrolled, 'Agent installed', enrolled ? `Version ${c.agent_version ?? 'not reported yet'}.` : <><Link className="link" to="?tab=Installation">Install it</Link> with your GitOps tool or Helm. {expires ? <>The token works until {when(expires)}.</> : 'There is no token waiting; make a new one.'}</>],
    [online, 'Connected', online ? 'The agent called out to Veyra. Nothing connects in.' : c.last_heartbeat_at ? <>Last heard <Ago t={c.last_heartbeat_at} />. New deployments wait.</> : 'Happens by itself once the agent runs.'],
    [deployed, 'Verified', deployed ? 'The cluster passed every required test.' : renewing ? 'The agent changed, so it is tested again as soon as two places are free. Environments that have a place can still be deployed; new ones wait.' : 'Runs two short previews to test image pulls, isolation, routing, TLS and cleanup.'],
    [!!projects.data?.length, 'Project added', projects.data?.map((p) => p.project_name).join(', ') || 'Choose which projects may run here.'],
  ]
  const pair = may('pair') && <Sheet title="New token" trigger={<Button small icon={KeyRound}>New token</Button>}>
    <Form<{ enrollment_token: string }> request={['POST', `/clusters/${c.id}/enrollment-tokens`]} submit="Make a token" success="Token made" result={(r) => <NewToken token={r.enrollment_token} />}><p>Earlier tokens stop working. {enrolled && 'A connected agent keeps running; it needs a token only after it lost its identity.'}</p></Form></Sheet>
  return (
    <Page title={<>{c.name}<Status value={c.status} /></>} back={['/clusters', 'Clusters']} text={`AWS EKS in ${c.region}, previews at ${c.preview_domain}`} actions={<>
      {may('connect') && <Act icon={ShieldCheck} look={online && !deployed ? 'main' : 'plain'} disabled={!online || !!c.draining_at} request={['POST', `/clusters/${c.id}/verify`]} success="Verification started">Verify</Act>}
      {may('disconnect') && <Confirm look="danger" icon={Unplug} request={['POST', `/clusters/${c.id}/disconnect`]} success={`Disconnecting ${c.name}`} title={`Disconnect ${c.name}?`} action="Disconnect" onDone={() => go('/clusters')}
        text="Its previews are deleted and its agent loses access. The EKS cluster and everything Veyra did not create stay. If previews are still being deleted, disconnect again once they are gone.">{c.draining_at ? 'Finish disconnecting' : 'Disconnect'}</Confirm>}</>}>
      {c.draining_at && <p role="note" className="mb-5 rounded-lg bg-warn-soft px-3.5 py-2.5 text-warn">Disconnecting. Once its previews are gone, choose “Finish disconnecting”.</p>}
      <Tabs tabs={[
        ['Status', <div className="grid items-start gap-6 *:min-w-0 xl:grid-cols-[1fr_1.5fr]">
          <Panel title="Setup"><ol className="space-y-5">{steps.map(([done, title, text], i) => (
            <li key={title} className="flex gap-3"><span className={cx('grid size-6 shrink-0 place-items-center rounded-full text-xs font-semibold', done ? 'bg-ok-soft text-ok' : 'bg-raise text-quiet')}>{done ? <Tick size={14} aria-label="Done" /> : i + 1}</span><div className="min-w-0"><p className="font-medium">{title}</p><p className="wrap-anywhere text-quiet">{text}</p></div></li>))}</ol></Panel>
          <div className="space-y-6">
            <Panel flush title="Verification" action={c.verified_at && <span className="text-[13px] text-quiet"><Ago t={c.verified_at} /></span>}>{c.checks.length ? <Checks checks={c.checks} /> : <Empty icon={ShieldCheck} title="Not verified yet">{online ? 'Choose Verify to test the cluster.' : 'Possible once the agent is connected.'}</Empty>}</Panel>
            <Panel flush title="Projects" action={may('assign') && deployed && !c.draining_at && <Sheet title="Add project" trigger={<Button small icon={Plus}>Add project</Button>}><Assign cluster={c} taken={projects.data?.map((p) => p.project_id) ?? []} /></Sheet>}>
              <Loaded query={projects} empty={<Empty icon={Plug} title="No projects yet">{deployed ? 'Add one to let its environments run here.' : 'Possible once the cluster is verified.'}</Empty>}>{(rows) => <Rows>{rows.map((p) => <Row key={p.project_id} end={may('assign') && <Confirm small request={['DELETE', `/clusters/${c.id}/assignments/${p.project_id}`]} success={`${p.project_name} removed`} title={`Remove ${p.project_name}?`} text="It cannot create new environments here. Running ones stay until they end." action="Remove project">Remove</Confirm>}><Link className="font-medium hover:text-accent" to={`/projects/${p.project_id}`}>{p.project_name}</Link></Row>)}</Rows>}</Loaded></Panel>
            {slots.length > 0 && <Namespaces health={health.data} may={may} />}
          </div></div>],
        ['Installation', registry ? <Installation cluster={c} registry={registry} pair={pair} /> : <Loaded query={registries}>{() => <div className="panel"><Empty icon={Package} title="The ECR role of this cluster is gone" /></div>}</Loaded>],
      ]} />
    </Page>
  )
}
