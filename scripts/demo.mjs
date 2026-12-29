// Fills the demo the way a team would: role, cluster, project, blueprint and two environments.
import { execFileSync } from 'node:child_process'
import { writeFileSync } from 'node:fs'
import net from 'node:net'

const server = 'http://localhost:18090', domain = 'veyra.127.0.0.2.nip.io', env = process.env

/** Keeps connections open to the relay inside Floci, through which the agent reaches this server. */
function relay() {
  const [host, port] = env.E2E_RELAY.split(':')
  const park = () => {
    const from = net.connect(+port, host)
    let used = false
    from.on('error', () => {})
    from.on('close', () => { if (!used) { used = true; setTimeout(park, 500) } })
    from.once('readable', () => {
      const first = from.read(1)
      if (!first) return
      used = true
      park()
      const to = net.connect(18090, '127.0.0.1')
      to.on('error', () => from.destroy())
      from.on('error', () => to.destroy())
      from.pipe(to)
      to.pipe(from)
    })
  }
  for (let i = 0; i < 8; i++) park()
}

let cookie = ''
async function call(method, path, body) {
  const r = await fetch(`${server}/api/v1${path}`, { method, headers: { origin: server, 'content-type': 'application/json', cookie }, body: body && JSON.stringify(body) })
  const set = r.headers.getSetCookie()
  if (set.length) cookie = set[0].split(';')[0]
  const text = await r.text()
  if (!r.ok) throw Error(`${method} ${path}: ${r.status} ${text}`)
  try { return JSON.parse(text) } catch { return text }
}
async function until(what, check) {
  for (let i = 0; i < 180; i++) {
    if (await check()) return console.log(`ok  ${what}`)
    await new Promise((r) => setTimeout(r, 1000))
  }
  throw Error(`timed out: ${what}`)
}

async function fill() {
  const kubectl = (args, input) => execFileSync('kubectl', ['--kubeconfig', env.E2E_KUBECONFIG, ...args], { input })
  const repositories = ['storefront', 'postgres']
  await call('POST', '/auth/setup', { email: 'demo@example.com', name: 'Demo Owner', password: 'demo-password-local' })
  const org = (await call('POST', '/organizations', { slug: 'demo', name: 'Demo Org' })).id
  const role = await call('POST', '/registries/ecr', { organization_id: org, role_arn: 'arn:aws:iam::123456789012:role/veyra-ecr', region: 'ap-southeast-3', repositories })
  execFileSync('terraform', [`-chdir=${env.E2E_ROLE_MODULE}`, 'apply', '-auto-approve', '-input=false', '-var=name=veyra-ecr', '-var=trusted_principal_arn=arn:aws:iam::123456789012:user/veyra-worker',
    `-var=external_id=${role.external_id}`, `-var=repository_arns=${JSON.stringify(repositories.map((r) => `arn:aws:ecr:ap-southeast-3:123456789012:repository/${r}`))}`],
  { env: { ...env, AWS_ACCESS_KEY_ID: 'floci', AWS_SECRET_ACCESS_KEY: 'floci' } })
  await call('POST', '/registries/ecr/verify', { registry_id: role.id })
  await until('ECR role', async () => (await call('GET', `/registries?organization_id=${org}`))[0].status === 'verified')

  const { cluster, enrollment_token: token } = await call('POST', '/clusters/register', { organization_id: org, name: 'acme-staging-eks', region: 'ap-southeast-3', registry_id: role.id, preview_domain: domain })
  kubectl(['create', 'namespace', 'veyra'])
  kubectl(['apply', '-f', '-'], JSON.stringify({ apiVersion: 'v1', kind: 'Secret', metadata: { name: 'veyra-enrollment', namespace: 'veyra' }, stringData: { token } }))
  const values = `${env.E2E_KUBECONFIG}-values.json`
  writeFileSync(values, JSON.stringify({
    veyra: { url: env.E2E_VEYRA_URL, clusterId: cluster.id }, image: { repository: `${env.E2E_ECR}/veyra-agent`, digest: env.E2E_AGENT_DIGEST },
    preview: { domain, scheme: 'http' }, gateway: { name: 'shared', namespace: 'gateway-system' },
    // Verifying a new agent borrows two, so there are some to spare.
    pool: { namespaces: [1, 2, 3, 4, 5].map((n) => `veyra-preview-0${n}`) },
    workloads: { allowedImages: repositories.map((r) => `${env.E2E_ECR}/${r}`) }, databases: { storageClasses: ['local-path'], maxStorage: '1Gi', runAsUser: 70 },
    network: { ingressPeers: [{ namespaceSelector: { matchLabels: { 'kubernetes.io/metadata.name': 'kube-system' } }, podSelector: { matchLabels: { 'app.kubernetes.io/name': 'traefik' } } }] },
    verification: { stagingEndpoints: ['api.staging.svc.cluster.local:80'], gatewayAddress: 'traefik.kube-system.svc.cluster.local:80' }, extraEnv: { ALLOW_HTTP: 'true' },
  }))
  execFileSync('helm', ['--kubeconfig', env.E2E_KUBECONFIG, 'upgrade', '--install', 'veyra-agent', 'deploy/helm/veyra-agent', '-n', 'veyra', '-f', values])
  const health = () => call('GET', `/clusters/${cluster.id}/health`)
  await until('agent', async () => (await health()).online)
  await call('POST', `/clusters/${cluster.id}/verify`)
  await until('cluster', async () => (await health()).cluster.status === 'deployed')

  const project = await call('POST', '/projects', { organization_id: org, slug: 'shop', name: 'Shop' })
  await call('POST', `/clusters/${cluster.id}/assignments`, { project_id: project.id })
  const app = await call('POST', `/projects/${project.id}/applications`, { slug: 'storefront', name: 'Storefront', repository: 'example/storefront', build: { type: 'image', image: `${env.E2E_ECR}/storefront:v1` }, deploy: { port: 8080, health_path: '/' } })
  const url = { key: 'DATABASE_URL', alias: 'services.postgres.connection_url' }
  const sql = 'psql "$DATABASE_URL" -c "create table if not exists deployments (at timestamptz default now()); insert into deployments default values; select count(*) as deployments_so_far from deployments"'
  const blueprint = await call('POST', `/projects/${project.id}/blueprints`, { slug: 'lengkap', name: 'Toko lengkap', application_id: app.id, spec: {
    services: [
      { name: 'postgres', type: 'database', engine: 'postgresql', version: '17', storage: { size: '256Mi' } },
      { name: 'mock-api', type: 'container', image: { repository: 'storefront', tag: 'v1' }, port: 8080 },
      { name: 'migrate', type: 'job', image: { repository: 'postgres', tag: '17' }, run_as_user: 70, hooks: ['before_deploy'], exclusive: 'postgres', timeout: '2m', command: ['sh', '-ec', sql], depends_on: ['postgres'], variables: [url] },
      { name: 'storefront', type: 'container', image: { repository: 'storefront', tag: 'v1' }, port: 8080, exposure: 'public', depends_on: ['postgres', 'migrate', 'mock-api'], health: { readiness: { type: 'http', path: '/' } },
        variables: [url, { key: 'MOCK_URL', alias: 'services.mock-api.internal_url' }, { key: 'APP_URL', alias: 'environment.public_url' }, { key: 'SESSION_KEY', generated: 32 }] },
    ],
    stages: [{ name: 'Infrastructure', services: ['postgres', 'mock-api'] }, { name: 'Initialization', services: ['migrate'] }, { name: 'Application', services: ['storefront'] }],
  } })
  await call('POST', `/blueprints/${blueprint.id}/publish`, { draft_revision: 1, note: 'Aplikasi, database, migrasi dan mock' })
  const made = await Promise.all(['checkout-baru', 'uji-bayar'].map((name) => call('POST', `/blueprints/${blueprint.id}/clone`, { name, ttl: '72h' })))
  for (const { id, name } of made) await until(name, async () => (await call('GET', `/environments/${id}`)).status === 'ready')
}

/** After an agent of another version was installed. */
async function verify() {
  await call('POST', '/auth/password', { email: 'demo@example.com', password: 'demo-password-local' })
  const org = (await call('GET', '/organizations'))[0].id
  const cluster = (await call('GET', `/clusters?organization_id=${org}`))[0].id
  const health = () => call('GET', `/clusters/${cluster}/health`)
  await until('agent', async () => (await health()).online)
  await call('POST', `/clusters/${cluster}/verify`)
  await until('cluster', async () => (await health()).cluster.status === 'deployed')
}

if (process.argv[2] === 'relay') relay()
else if (process.argv[2] === 'verify') await verify()
else await fill()
