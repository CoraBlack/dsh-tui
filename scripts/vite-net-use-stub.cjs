// vite-net-use-stub.cjs — sandbox shim for vitest's Vite config loading.
//
// Vite's `windowsSafeRealPathSync` probes `net use` once at startup to map
// network drives; the DSH sandbox blocks child_process spawns (EPERM), which
// otherwise aborts vitest's config bundling before any test runs. This
// preload stubs that one probe to report no network mappings.
//
// Usage: node --require scripts/vite-net-use-stub.cjs node_modules/vitest/vitest.mjs run ...
//
// Normal machines do not need this; it only exists for the sandboxed shell.

'use strict'

const cp = require('node:child_process')

const originalExec = cp.exec

function stubNetUseProbe(command, callback) {
  if (typeof command === 'string' && /^\s*net\s+use\b/i.test(command)) {
    // Report an empty mapping table without spawning anything.
    if (typeof callback === 'function') {
      process.nextTick(callback, null, '', '')
    }
    return {
      on() { return this },
      once() { return this },
      emit() { return false },
      kill() { return true },
      exitCode: null,
      signalCode: null,
    }
  }
  return undefined
}

cp.exec = function exec(command, ...rest) {
  const callback = typeof rest.at(-1) === 'function' ? rest.at(-1) : undefined
  const stub = stubNetUseProbe(command, callback)
  if (stub !== undefined) return stub
  return originalExec.call(this, command, ...rest)
}
