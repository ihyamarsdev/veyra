const test = require('node:test')
const assert = require('node:assert')
const http = require('node:http')
const { execFile } = require('node:child_process')
const { mkdtempSync, readFileSync, writeFileSync } = require('node:fs')
const { join } = require('node:path')

/** Runs the action against a server that answers from `routes`; returns what it did. */
async function run(inputs, routes) {
  const seen = []
  const server = http.createServer(async (req, res) => {
    let body = ''
    for await (const c of req) body += c
    const path = req.url.split('?')[0]
    seen.push({ path, query: req.url.split('?')[1], body: body && JSON.parse(body), key: req.headers['idempotency-key'], auth: req.headers.authorization })
    const answer = { '/oidc': [{ value: 'jwt' }], '/api/v1/auth/github/oidc': [{ access_token: 'session' }], ...routes }[path]
    const [reply, status = 200] = [answer.length > 1 ? answer.shift() : answer[0]].flat()
    res.writeHead(status).end(JSON.stringify(reply))
  })
  await new Promise((r) => server.listen(0, '127.0.0.1', r))
  const url = `http://127.0.0.1:${server.address().port}`
  const file = join(mkdtempSync(join(require('node:os').tmpdir(), 'action-')), 'out')
  writeFileSync(file, '')
  const env = { PATH: process.env.PATH, GITHUB_OUTPUT: file, EPHEMERAL_API_URL: `${url}/`, EPHEMERAL_POLL_MS: '1', EPHEMERAL_RETRY_MS: '1',
    ACTIONS_ID_TOKEN_REQUEST_URL: `${url}/oidc?v=1`, ACTIONS_ID_TOKEN_REQUEST_TOKEN: 'runner' }
  for (const [k, v] of Object.entries({ project: 'shop', application: 'web', ...inputs })) env[`INPUT_${k.toUpperCase()}`] = v
  const { code, stdout } = await new Promise((r) => execFile(process.execPath, [join(__dirname, 'index.js')], { env }, (e, stdout) => r({ code: e?.code ?? 0, stdout })))
  server.close()
  const outputs = Object.fromEntries([...readFileSync(file, 'utf8').matchAll(/^(\S+)<<(\S+)\n(.*)\n\2$/gm)].map((m) => [m[1], m[3]]))
  return { code, stdout, outputs, seen, url }
}

const env = (status, extra) => ({ id: 'e1', name: 'pr-5', status, preview_url: null, ...extra })

test('deploy survives a server error, waits, and sets outputs', async () => {
  const r = await run({ action: 'deploy', branch: 'feature/a', 'commit-sha': 'abc', 'pr-number': '5', ttl: '24h' }, {
    '/api/v1/ci/environments/deploy': [[{}, 502], env('pending')],
    '/api/v1/ci/environments/status': [env('building'), env('ready', { preview_url: 'https://p' })],
  })
  assert.equal(r.code, 0, r.stdout)
  assert.deepEqual(r.outputs, { 'environment-id': 'e1', 'environment-name': 'pr-5', url: 'https://p', status: 'ready' })
  assert.equal(r.seen[0].query, `v=1&audience=${encodeURIComponent(r.url)}`)
  const deploys = r.seen.filter((s) => s.path.endsWith('/deploy'))
  assert.deepEqual(deploys[0].body, { project: 'shop', application: 'web', ttl: '24h',
    source: { type: 'pull_request', branch: 'feature/a', pull_request_number: 5, commit_sha: 'abc' } })
  assert.ok(deploys.length === 2 && deploys[0].key && deploys[0].key === deploys[1].key)
  assert.equal(deploys[0].auth, 'Bearer session')
  assert.match(r.stdout, /::add-mask::session/)
})

test('a failed environment and a refused request fail the step', async () => {
  const failed = await run({ action: 'wait', branch: 'a' }, { '/api/v1/ci/environments/status': [env('build_failed', { message: 'x\ny' })] })
  assert.equal(failed.code, 1)
  assert.equal(failed.outputs.status, 'build_failed')
  const calledOff = await run({ action: 'wait', branch: 'a' }, { '/api/v1/ci/environments/status': [env('cancelled')] })
  assert.equal(calledOff.outputs.status, 'cancelled')
  assert.match(failed.stdout, /::error::.*x%0Ay/)
  const denied = await run({ action: 'cleanup', 'pr-number': '5' }, { '/api/v1/ci/environments/cleanup': [[{ error: { message: 'no' } }, 403]] })
  assert.equal(denied.code, 1)
  assert.equal(denied.seen.filter((s) => s.path.endsWith('/cleanup')).length, 1, 'refusals are not retried')
})

test('cleanup, extend and status', async () => {
  for (const [action, inputs] of [['cleanup', { 'pr-number': '5' }], ['extend', { branch: 'a', ttl: '2h' }], ['status', { 'environment-id': 'e1' }]]) {
    const r = await run({ action, ...inputs }, { [`/api/v1/ci/environments/${action}`]: [env('ready')] })
    assert.equal(r.code, 0, r.stdout)
    assert.equal(r.outputs.status, 'ready')
  }
})
