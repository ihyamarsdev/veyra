import assert from 'node:assert/strict'
import test from 'node:test'
import { npm, rust } from './check-dependencies.mjs'

test('reads both lock files, without what is ours', () => {
  const lock = '[[package]]\nname = "ours"\nversion = "0.1.0"\n\n[[package]]\nname = "serde"\nversion = "1.0.1"\nsource = "registry+x"\ndependencies = [\n "ours",\n]\n'
  assert.deepEqual(rust(lock), [{ ecosystem: 'crates.io', name: 'serde', version: '1.0.1' }])
  const packages = { '': { version: '1' }, 'node_modules/a/node_modules/@b/c': { version: '2.0.0' }, 'node_modules/alias': { name: 'real', version: '3.0.0' }, 'node_modules/link': { link: true } }
  assert.deepEqual(npm(JSON.stringify({ packages })), [{ ecosystem: 'npm', name: '@b/c', version: '2.0.0' }, { ecosystem: 'npm', name: 'real', version: '3.0.0' }])
})
