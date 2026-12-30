// Looks up every library in the lock files at osv.dev, which gets their public names and versions and nothing
// else. Fails if one has a known vulnerability; libraries that are only no longer maintained are named.
import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'

export function rust(lock) {
  const field = (block, name) => block.match(new RegExp(`^${name} = "(.*)"$`, 'm'))?.[1]
  // Without a source it is part of this repository.
  return lock.split('[[package]]').slice(1).filter((b) => field(b, 'source')).map((b) => ({ ecosystem: 'crates.io', name: field(b, 'name'), version: field(b, 'version') }))
}
export function npm(lock) {
  return Object.entries(JSON.parse(lock).packages).filter(([path, p]) => path && p.version && !p.link)
    .map(([path, p]) => ({ ecosystem: 'npm', name: p.name ?? path.slice(path.lastIndexOf('node_modules/') + 13), version: p.version }))
}

async function ask(url, body) {
  const r = await fetch(`https://api.osv.dev/v1/${url}`, { ...(body && { method: 'POST', body: JSON.stringify(body) }), signal: AbortSignal.timeout(30_000) })
  if (!r.ok) throw Error(`osv.dev answered ${r.status}`)
  return r.json()
}

async function main() {
  const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8')
  const all = [...rust(read('Cargo.lock')), ...npm(read('frontend/package-lock.json'))]
  let bad = 0
  for (let i = 0; i < all.length; i += 500) {
    const part = all.slice(i, i + 500)
    const { results } = await ask('querybatch', { queries: part.map(({ version, ...p }) => ({ package: p, version })) })
    if (results.length !== part.length) throw Error('osv.dev left some out')
    for (const [n, { vulns = [] }] of results.entries()) for (const { id } of vulns) {
      const v = await ask(`vulns/${id}`), notice = v.affected?.length && v.affected.every((a) => a.database_specific?.informational)
      if (v.withdrawn) continue
      if (!notice) bad++
      console.log(`${notice ? 'note' : 'VULNERABLE'}  ${part[n].name} ${part[n].version}  https://osv.dev/${id}  ${v.summary ?? ''}`)
    }
  }
  console.log(`${all.length} libraries checked, ${bad} known vulnerabilities`)
  if (bad) process.exitCode = 1
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) await main()
