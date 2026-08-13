// cargo-mirror.mjs — local plain-HTTP mirror of the crates.io sparse registry.
//
// Why: the DSH sandbox blocks schannel TLS (cargo/git/.NET all fail with
// SEC_E_NO_CREDENTIALS) while Node's bundled TLS works. Cargo is pointed at
// this mirror with `sparse+http://127.0.0.1:8787/` (env vars or
// CARGO_REGISTRIES_* config), so cargo speaks only plain HTTP and Node does
// the TLS. The mirror:
//
//   GET /config.json                       -> index.crates.io/config.json,
//                                            with "dl" rewritten to this mirror
//   GET /<prefix>/<crate>                  -> index.crates.io/<prefix>/<crate>
//   GET /api/v1/crates/<c>/<v>/download    -> static.crates.io .crate bytes
//
// Run: node scripts/cargo-mirror.mjs [port]   (default 8787)

import http from 'node:http';
import { createHash } from 'node:crypto';

const PORT = Number(process.argv[2] ?? 8787);
const INDEX = 'https://index.crates.io';
const DL = 'https://static.crates.io/crates';

const cache = new Map(); // path -> { body: Buffer, type: string }

async function fetchBytes(url, headers = {}) {
  const res = await fetch(url, { headers, redirect: 'follow' });
  if (!res.ok) throw new Error(`fetch ${url} -> ${res.status}`);
  return Buffer.from(await res.arrayBuffer());
}

function respond(res, status, body, type) {
  res.writeHead(status, {
    'content-type': type,
    'content-length': body.length,
    'cache-control': 'no-cache',
  });
  res.end(body);
}

const server = http.createServer(async (req, res) => {
  const path = decodeURIComponent(new URL(req.url, 'http://x').pathname);
  try {
    if (path === '/config.json') {
      const body = await fetchBytes(`${INDEX}/config.json`);
      const cfg = JSON.parse(body.toString('utf8'));
      cfg.dl = `http://127.0.0.1:${PORT}/api/v1/crates`;
      respond(res, 200, Buffer.from(JSON.stringify(cfg)), 'application/json');
      return;
    }
    if (path.startsWith('/api/v1/crates/') && path.endsWith('/download')) {
      const m = path.match(/^\/api\/v1\/crates\/([^/]+)\/([^/]+)\/download$/);
      if (!m) return respond(res, 404, Buffer.from('bad path'), 'text/plain');
      const [, crate, version] = m;
      const body = await fetchBytes(`${DL}/${crate}/${crate}-${version}.crate`);
      respond(res, 200, body, 'application/octet-stream');
      return;
    }
    // Sparse index file: /<prefix>/<crate> (cached in memory). Cargo requests
    // hyphenated crate names with underscores in the path; the real index
    // keeps the hyphen, so a 404 falls back to the swapped spelling.
    const hit = cache.get(path);
    if (hit) return respond(res, 200, hit.body, hit.type);
    let body;
    try {
      body = await fetchBytes(`${INDEX}${path}`);
    } catch (e) {
      if (e.message.includes('-> 404')) {
        const swapped = path.replaceAll('_', '-');
        if (swapped !== path) {
          body = await fetchBytes(`${INDEX}${swapped}`);
        } else {
          throw e;
        }
      } else {
        throw e;
      }
    }
    const type = 'application/json';
    cache.set(path, { body, type });
    respond(res, 200, body, type);
  } catch (e) {
    console.error(`[mirror] ${req.method} ${path} -> ${e.message}`);
    respond(res, 502, Buffer.from(`mirror error: ${e.message}`), 'text/plain');
  }
});

server.listen(PORT, '127.0.0.1', () => {
  console.log(`[mirror] crates.io sparse mirror on http://127.0.0.1:${PORT}/`);
});
