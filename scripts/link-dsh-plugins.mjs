// link-dsh-plugins.mjs — materialize the wrapper's plugin registry
// (configs/plugins.json) under the config-dir module anchor. Bare plugin
// names in configs/tui.cordis.yml resolve from configs/node_modules, so each
// registry entry becomes a junction (Windows) or directory symlink (unix)
// there, pointing at the real package (vendored dsh packages or the
// wrapper-owned tui-bridge package). Idempotent: existing links are left
// alone. No vendored source is modified.

import { existsSync, mkdirSync, readFileSync, symlinkSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const configDir = resolve(here, '../configs')
const registry = JSON.parse(readFileSync(join(configDir, 'plugins.json'), 'utf8'))

if (!Array.isArray(registry.plugins)) {
  throw new Error('configs/plugins.json must contain a "plugins" array')
}

let created = 0
for (const entry of registry.plugins) {
  if (typeof entry.name !== 'string' || typeof entry.target !== 'string') {
    throw new Error(`configs/plugins.json entry must have string "name" and "target": ${JSON.stringify(entry)}`)
  }
  const target = resolve(configDir, entry.target)
  if (!existsSync(target)) {
    throw new Error(`plugin target missing: ${entry.name} -> ${target}`)
  }
  const scopeDir = join(configDir, 'node_modules', dirname(entry.name))
  const linkPath = join(configDir, 'node_modules', entry.name)
  mkdirSync(scopeDir, { recursive: true })
  if (existsSync(linkPath)) continue
  // Junction points (Windows) require absolute targets; unix symlinks work
  // with them too, so one absolute form covers both.
  symlinkSync(target, linkPath, process.platform === 'win32' ? 'junction' : 'dir')
  created += 1
}

console.log(`linked ${created} plugin(s) under configs/node_modules (${registry.plugins.length} registered)`)
