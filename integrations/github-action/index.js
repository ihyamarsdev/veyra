// No dependencies, so there is no bundle to build or audit.
const { appendFileSync } = require('node:fs')
const { createHash, randomUUID } = require('node:crypto')
const { setTimeout: sleep } = require('node:timers/promises')

const input = (name) => (process.env[`INPUT_${name.toUpperCase()}`] ?? '').trim()

async function request(url, { method = 'GET', token, body } = {}) {
  const headers = { authorization: `Bearer ${token}`, accept: 'application/json' }
  if (body) {
    headers['content-type'] = 'application/json'
    // The same request from the same job is the same operation, however often it is sent.
    const { GITHUB_RUN_ID, GITHUB_RUN_ATTEMPT, GITHUB_JOB } = process.env
    headers['idempotency-key'] = createHash('sha256')
      .update([GITHUB_RUN_ID, GITHUB_RUN_ATTEMPT, GITHUB_JOB, url, JSON.stringify(body)].join('\n')).digest('hex')
  }
  for (let attempt = 1; ; attempt++) {
    let problem
    try {
      const r = await fetch(url, { method, headers, body: body && JSON.stringify(body), signal: AbortSignal.timeout(30_000) })
      const text = await r.text()
      if (r.ok) return text ? JSON.parse(text) : {}
      let message = text.slice(0, 300)
      try { message = JSON.parse(text).error.message } catch {}
      problem = Object.assign(new Error(`${new URL(url).pathname}: ${r.status} ${message}`), { final: r.status < 500 && r.status !== 429 })
    } catch (e) {
      problem = e
    }
    if (problem.final || attempt === 4) throw problem
    await sleep(attempt * Number(process.env.EPHEMERAL_RETRY_MS ?? 3000))
  }
}

async function signIn(api, audience) {
  const { ACTIONS_ID_TOKEN_REQUEST_URL: url, ACTIONS_ID_TOKEN_REQUEST_TOKEN: token } = process.env
  if (!url) throw new Error('No OIDC token available: the job needs "permissions: id-token: write" (never granted to forks)')
  const { value } = await request(`${url}&audience=${encodeURIComponent(audience)}`, { token })
  const body = { token: value, project: input('project') }
  if (input('application')) body.application = input('application')
  if (input('organization')) body.organization = input('organization')
  const { access_token } = await request(`${api}/auth/github/oidc`, { method: 'POST', body })
  console.log(`::add-mask::${access_token}`)
  return access_token
}

function output(env) {
  const values = { 'environment-id': env.id, 'environment-name': env.name, url: env.preview_url, status: env.status }
  for (const [name, value] of Object.entries(values)) {
    const end = randomUUID()
    appendFileSync(process.env.GITHUB_OUTPUT, `${name}<<${end}\n${value ?? ''}\n${end}\n`)
  }
}

async function main() {
  const base = (input('api-url') || process.env.EPHEMERAL_API_URL || '').replace(/\/+$/, '')
  if (!base) throw new Error('Set the api-url input or the EPHEMERAL_API_URL environment variable')
  const api = `${base}/api/v1`
  const action = input('action')
  const number = input('pr-number') && Number(input('pr-number'))
  const token = await signIn(api, input('audience') || base)

  const selector = { project: input('project') }
  if (input('application')) selector.application = input('application')
  if (input('environment-id')) selector.environment_id = input('environment-id')
  else if (input('name')) selector.name = input('name')
  else if (number) selector.pull_request_number = number
  else if (input('branch')) selector.branch = input('branch')

  const status = () => request(`${api}/ci/environments/status?${new URLSearchParams(selector)}`, { token })
  const send = (path, body) => request(`${api}/ci/environments/${path}`, { method: 'POST', token, body })

  const wait = async () => {
    const deadline = Date.now() + Number(input('timeout') || 1500) * 1000
    for (let last; ;) {
      const env = await status()
      if (env.status !== last) console.log(`Environment ${env.name}: ${last = env.status}`)
      if (env.status === 'ready') return env
      if (/_failed$|^(cancelled|expired|deleting|deleted)$/.test(env.status)) {
        output(env)
        throw new Error(`Environment ${env.name} is ${env.status}: ${env.message ?? 'no details'}`)
      }
      if (Date.now() > deadline) {
        output(env)
        throw new Error(`Environment ${env.name} is still ${env.status}`)
      }
      await sleep(Number(process.env.EPHEMERAL_POLL_MS ?? 5000))
    }
  }

  const actions = {
    async deploy() {
      const source = { type: input('name') ? 'manual' : number ? 'pull_request' : 'branch', branch: input('branch') }
      if (input('name')) source.name = input('name')
      else if (number) source.pull_request_number = number
      if (input('commit-sha')) source.commit_sha = input('commit-sha')
      const body = { project: input('project'), source }
      for (const k of ['application', 'blueprint', 'domain']) if (input(k)) body[k] = input(k)
      if (input('ttl')) body.ttl = input('ttl')
      if (input('image-digest')) body.image_digest = input('image-digest')
      const env = await send('deploy', body)
      selector.environment_id = env.id
      return input('timeout') === '0' ? env : wait()
    },
    cleanup: () => send('cleanup', selector),
    extend: () => send('extend', { ...selector, ttl: input('ttl') }),
    status,
    wait,
  }
  if (!Object.hasOwn(actions, action)) throw new Error(`Unknown action "${action}"`)
  const env = await actions[action]()
  output(env)
  console.log(`${action}: ${env.status}${env.preview_url ? ` ${env.preview_url}` : ''}`)
}

main().catch((e) => {
  // Workflow commands end at a newline.
  console.log(`::error::${String(e.message).replace(/%/g, '%25').replace(/\r?\n/g, '%0A')}`)
  process.exitCode = 1
})
