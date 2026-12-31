import assert from 'node:assert/strict'
import test from 'node:test'
import { blank, browser, drop, fromFields, line, put, references, reorder, stageOf, toFields, users, words } from './edit.ts'
import { compare } from './compare.ts'
import { disks, graph, starter } from './spec.ts'

const plain = (v) => JSON.parse(JSON.stringify(v))
const find = (spec, name) => spec.services.find((s) => s.name === name)

test('a form that changes nothing changes nothing', () => {
  const probe = { type: 'http', path: '/up', port: 9000, interval: '5s', failure_threshold: 3 }
  const spec = {
    services: [
      { type: 'database', name: 'db', engine: 'postgresql', version: '16', storage: { size: '1Gi', class: 'gp3' }, resources: { requests: { cpu: '100m' }, limits: { memory: '1Gi' } } },
      { type: 'job', name: 'seed', image: { repository: 'a/b', digest: `sha256:${'a'.repeat(64)}` }, command: ['sh', '-ec', "echo 'it''s'\necho \"$X\" \\ done"], args: ['--x'], run_as_user: 70, hooks: ['after_deploy'], exclusive: 'db', timeout: '2m', retries: 2, on_failure: 'continue',
        variables: [{ key: 'A', value: '' }, { key: 'B', generated: 24 }, { key: 'C', secret_ref: { connection: 'application', name: 'K' } }], depends_on: ['db'] },
      { type: 'container', name: 'web', image: { repository: 'web', tag: 'v1-${{ deployment.commit_sha }}' }, command: [], port: 80, replicas: 2, exposure: 'public', required: false, health: { startup: probe, readiness: probe, verify: { path: '/', expected_status: [200] } }, variables: [], depends_on: [] },
    ],
    stages: [{ name: 'One', services: ['db', 'web'] }],
  }
  for (const s of [spec, starter('shop')]) for (const x of s.services) {
    const back = plain(fromFields(x, toFields(s, x)))
    for (const k of Object.keys(x)) assert.deepEqual(back[k], plain(x[k]), `${x.name}.${k}`)
    assert.deepEqual(plain(put(s, x.name, x, stageOf(s, x.name))).stages, s.stages)
  }
})

test('commands survive being shown and read again', () => {
  for (const all of [['/app/migrate', 'up'], ['sh', '-c', 'a "b" \'c\' \\d\n e'], ['', ' '], ['a\\'], []]) assert.deepEqual(words(line(all)), all)
  assert.deepEqual(words(`sh -c "say \\"hi\\" $X"  b\\ c`), ['sh', '-c', 'say "hi" $X', 'b c'])
})

test('a new name is followed everywhere', () => {
  const s = starter('shop')
  find(s, 'shop').variables.push({ key: 'URL', value: 'x=${{ services.postgres.host }}:${{services.postgres.port}} services.postgres.host $${{ services.postgres.host }} ${{ services.postgres-2.host }}' })
  const after = put(s, 'postgres', { ...find(s, 'postgres'), name: 'db' }, 'Infrastructure')
  assert.deepEqual([find(after, 'migrate').exclusive, find(after, 'migrate').depends_on, find(after, 'migrate').variables[0].alias], ['db', ['db'], 'services.db.connection_url'])
  assert.equal(find(after, 'shop').variables.at(-1).value, 'x=${{ services.db.host }}:${{services.db.port}} services.postgres.host $${{ services.postgres.host }} ${{ services.postgres-2.host }}')
  assert.deepEqual(after.stages[0].services, ['db'])
  assert.equal(find(put(s, 'shop', { ...find(s, 'shop'), name: 'web' }, 'Application'), 'migrate').image.from, 'web')
})

test('databases of each kind are offered under their own name', () => {
  let s = starter('shop')
  s = put(s, null, blank(s, 'redis'), 'Infrastructure')
  assert.deepEqual([find(s, 'redis').version, s.stages[0].services], ['8', ['postgres', 'redis']])
  assert.deepEqual(references(s).filter((r) => r.startsWith('services.redis.')), ['connection_url', 'host', 'port', 'password'].map((a) => `services.redis.${a}`))
  const web = blank(s, 'container'), job = blank(s, 'job')
  assert.deepEqual(web.variables, [{ key: 'DATABASE_URL', alias: 'services.postgres.connection_url' }, { key: 'REDIS_URL', alias: 'services.redis.connection_url' }])
  assert.deepEqual([job.depends_on, job.exclusive], [['postgres', 'redis'], 'postgres'])
  assert.equal(graph(s).nodes.find((n) => n.id === 'redis').note, 'TCP · 6379')
})

test('a job is set to run once, and back', () => {
  const s = starter('shop'), job = find(s, 'migrate')
  const once = fromFields(job, { ...toFields(s, job), once: true })
  assert.equal(once.once, true)
  assert.equal('once' in plain(fromFields(once, { ...toFields(s, once), once: false })), false)
})

test('ports and paths are kept, renamed and compared', () => {
  let s = starter('shop')
  s = put(s, null, { type: 'container', name: 'api', image: { repository: 'api' }, port: 81 }, 'Application')
  const web = find(s, 'shop'), routes = [{ path: '/api', service: 'api' }, { path: '/ws', service: 'shop', port: 9090 }]
  const full = put(s, 'shop', fromFields(web, { ...toFields(s, web), ports: '9090, 9100', routes }), 'Application')
  assert.deepEqual([find(full, 'shop').ports, plain(find(full, 'shop').routes)], [[9090, 9100], routes])
  assert.deepEqual(plain(fromFields(find(full, 'shop'), toFields(full, find(full, 'shop')))), plain(find(full, 'shop')))
  assert.ok(graph(full).edges.some((e) => e.from === 'gateway:shop' && e.to === 'api' && e.label === '/api'))
  assert.ok(users(full, 'api').includes('shop'))
  const moved = put(full, 'api', { ...find(full, 'api'), name: 'backend' }, 'Application')
  assert.equal(find(moved, 'shop').routes[0].service, 'backend')
  assert.deepEqual(compare(s, full)[0].changes.filter((c) => /^(ports|path)/.test(c.what)), [{ what: 'ports', from: undefined, to: '9090, 9100' }, { what: 'path /api', from: undefined, to: 'api' }, { what: 'path /ws', from: undefined, to: 'shop:9090' }])
  assert.equal(plain(fromFields(find(full, 'shop'), { ...toFields(full, find(full, 'shop')), open: false })).routes, undefined, 'no address, nothing to divide')
})

test('a placement is set and taken away', () => {
  const s = starter('shop'), db = find(s, 'postgres')
  const spot = fromFields(db, { ...toFields(s, db), placement: ' spot ' })
  assert.equal(spot.placement, 'spot')
  assert.equal('placement' in plain(fromFields(spot, { ...toFields(s, spot), placement: '' })), false)
})

test('a schedule takes the place of hooks', () => {
  const s = starter('shop'), job = find(s, 'migrate')
  const night = fromFields(job, { ...toFields(s, job), schedule: ' 0  3 * * * ', once: true })
  assert.deepEqual([night.schedule, night.hooks, night.once, night.exclusive], ['0 3 * * *', [], undefined, undefined])
  assert.deepEqual(put(s, 'migrate', night, 'Initialization').stages[1].services, [])
  assert.equal(graph(put(s, 'migrate', night, '')).nodes.find((n) => n.id === 'migrate').note, '0 3 * * *')
  assert.equal('schedule' in plain(fromFields(job, toFields(s, job))), false)
})

test('files and volumes are kept, renamed and compared', () => {
  const s = starter('shop'), web = find(s, 'shop')
  assert.deepEqual(['files', 'volumes'].filter((k) => k in plain(fromFields(web, toFields(s, web)))), [], 'nothing is written where there is none')
  const files = [{ path: ' /etc/a ', content: 'host=${{ services.postgres.host }} $${{ services.postgres.host }}\n' }], volumes = [{ name: 'data', path: '/data', size: '1Gi', class: 'gp3' }]
  const full = put(s, 'shop', fromFields(web, { ...toFields(s, web), files, volumes }), 'Application')
  assert.deepEqual([find(full, 'shop').files[0].path, find(full, 'shop').volumes], ['/etc/a', volumes])
  assert.equal(disks(full), 2)
  const db = find(full, 'postgres'), moved = put(full, 'postgres', { ...db, name: 'pg' }, 'Infrastructure')
  assert.equal(find(moved, 'shop').files[0].content, 'host=${{ services.pg.host }} $${{ services.postgres.host }}\n')
  find(full, 'shop').variables = []; find(full, 'shop').depends_on = []
  assert.ok(users(full, 'postgres').includes('shop'))
  assert.ok(graph(full).edges.some((e) => e.from === 'shop' && e.to === 'postgres'))
  const later = plain(full); find(later, 'shop').files[0].content = 'x'; find(later, 'shop').volumes[0].size = '2Gi'
  assert.deepEqual(compare(full, later)[0].changes, [{ what: 'file /etc/a', from: files[0].content, to: 'x' }, { what: 'volume data', from: '/data, 1Gi, gp3', to: '/data, 2Gi, gp3' }])
})

test('services find their stage, and leave it', () => {
  let s = { services: [], stages: [] }
  for (const kind of ['container', 'job', 'postgresql']) { const x = blank(s, kind); s = put(s, null, x, toFields(s, x).stage) }
  assert.deepEqual(s.stages.map((x) => [x.name, x.services]), [['Infrastructure', ['postgres']], ['Initialization', ['migrate']], ['Application', ['web']]])
  const job = find(s, 'migrate')
  assert.deepEqual(put(s, 'migrate', { ...job, hooks: ['before_delete'] }, 'Initialization').stages[1].services, [], 'it no longer runs in a deployment')
  assert.deepEqual(put(s, 'migrate', job, 'Application').stages.map((x) => x.services), [['postgres'], [], ['web', 'migrate']])
  const full = starter('shop'), left = drop(full, 'postgres')
  assert.deepEqual([find(left, 'migrate').exclusive, find(left, 'shop').depends_on, left.stages[0].services], [undefined, ['migrate'], []])
  assert.deepEqual([users(full, 'postgres'), users(full, 'shop')], [['migrate', 'shop'], ['migrate']])
})

test('a stage goes where it is put', () => {
  const s = { services: [], stages: ['a', 'b', 'c'].map((name) => ({ name, services: [] })) }
  const order = (from, to) => reorder(s, from, to).stages.map((x) => x.name).join('')
  assert.deepEqual([order(0, 2), order(2, 0), order(1, 2), order(1, 1)], ['bca', 'cab', 'acb', 'abc'])
})

test('a browser is named from what it calls itself', () => {
  assert.equal(browser('Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36'), 'Chrome on Linux')
  assert.equal(browser('Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15'), 'Safari on macOS')
  assert.equal(browser('Mozilla/5.0 (Linux; Android 15) AppleWebKit/537.36 Chrome/140.0.0.0 Mobile Safari/537.36 EdgA/140.0'), 'Edge on Android')
  assert.equal(browser('curl/8'), 'Unknown browser')
})

test('versions are compared setting by setting', () => {
  const now = starter('shop'), web = find(now, 'shop'), db = find(now, 'postgres')
  assert.deepEqual(compare(starter('shop'), now), [])
  Object.assign(web, { port: 9000, replicas: 2, health: { readiness: { type: 'http', path: '/up' } }, something_new: { deep: true } })
  web.variables = [{ key: 'APP_URL', value: '' }, { key: 'KEY', generated: 32 }]
  db.storage.size = '20Gi'
  now.services = [...now.services.filter((s) => s.name !== 'migrate'), { type: 'container', name: 'mock', image: { repository: 'mock' }, port: 80 }].reverse()
  now.stages = [now.stages[2], now.stages[0]]
  now.lifecycle = { default_ttl: '8h' }
  const found = compare(starter('shop'), now), of = (name) => Object.fromEntries(found.find((s) => s.name === name).changes.map((c) => [c.what, [c.from, c.to]]))
  assert.deepEqual(found.map((s) => [s.name, s.kind]), [['mock', 'added'], ['shop', 'changed'], ['postgres', 'changed'], ['migrate', 'removed'], ['Stages', 'changed'], ['Address and time', 'changed']])
  assert.deepEqual(of('shop'), {
    port: ['8080', '9000'], replicas: [undefined, '2'], 'health readiness path': ['/health', '/up'], 'something new deep': [undefined, 'true'],
    'variable DATABASE_URL': ['${{ services.postgres.connection_url }}', undefined], 'variable APP_URL': ['${{ environment.public_url }}', '(empty)'], 'variable KEY': [undefined, 'generated, 32 characters'],
  })
  assert.deepEqual(of('postgres'), { 'storage size': ['10Gi', '20Gi'] })
  assert.deepEqual(of('Stages'), { Initialization: ['migrate', undefined], order: ['Infrastructure → Initialization → Application', 'Application → Infrastructure'] })
  assert.deepEqual(of('Address and time'), { 'lifecycle default ttl': [undefined, '8h'] })
  // Written in another order, it is still the same.
  const same = starter('shop'); same.services.reverse(); find(same, 'shop').variables.reverse(); find(same, 'shop').depends_on.reverse()
  assert.deepEqual(compare(starter('shop'), same), [])
})

test('parameters are compared one by one', () => {
  const before = starter('shop'), now = starter('shop')
  before.parameters = [{ name: 'LEVEL', default: 'info', choices: ['debug', 'info'] }, { name: 'GONE' }]
  now.parameters = [{ name: 'TOKEN', secret: true }, { name: 'LEVEL', default: '', description: 'Log level' }]
  const found = compare(before, now)
  assert.deepEqual(found.map((s) => s.name), ['Parameters'])
  assert.deepEqual(Object.fromEntries(found[0].changes.map((c) => [c.what, [c.from, c.to]])), {
    LEVEL: ['default info', 'default (empty)'], 'LEVEL choices': ['debug, info', undefined], 'LEVEL description': [undefined, 'Log level'], GONE: ['required', undefined], TOKEN: [undefined, 'secret'],
  })
})
