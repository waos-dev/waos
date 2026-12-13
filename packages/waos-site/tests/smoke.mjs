/**
 * Lightweight WaOS4 site smoke test: boots `next start` (or targets `WAOS_SITE_URL`)
 * and verifies that core pages, generated WIT reference pages, and agent endpoints
 * respond 200 with expected content.
 */
import { spawn } from 'node:child_process';
import { dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const siteRoot = dirname(dirname(fileURLToPath(import.meta.url)));
const SITE_URL = process.env.WAOS_SITE_URL?.replace(/\/$/, '');
const PORT = Number(process.env.WAOS_SITE_PORT ?? 3312);
const BASE = SITE_URL ?? `http://127.0.0.1:${PORT}`;

const ROUTES = [
  ['/', 'Real desktop apps.'],
  ['/', 'Software shouldn'],
  ['/', 'waos.app/ripgrep'],
  ['/', '/images/screenshots/launcher-desktop.png'],
  ['/images/screenshots/launcher-desktop.png', null],
  ['/images/screenshots/launcher-phone.png', null],
  ['/images/icons/zed.png', null],
  ['/images/icons/ruffle.png', null],
  ['/images/icons/hummingbird.png', null],
  ['/images/icon.png', null],
  ['/ios', 'Add to AltStore'],
  ['/altstore.json', 'dev.waos.app'],
  ['/docs', 'WaOS'],
  ['/docs/start', 'wasm32-wasip3'],
  ['/docs/concepts', 'Publisher-Path IDs'],
  ['/docs/tools', 'waos pack'],
  ['/docs/porting', 'Porting apps'],
  ['/docs/porting/cli', 'ports/verify.sh'],
  ['/docs/porting/ruffle', 'Ruffle'],
  ['/docs/reference', 'wasdk:views'],
  ['/agents.md', 'waos.app/ripgrep'],
  ['/llms.txt', 'WaOS'],
];

async function waitForServer(url) {
  for (let i = 0; i < 60; i++) {
    try {
      const res = await fetch(url);
      if (res.ok) return;
    } catch {
      // starting
    }
    await new Promise((r) => setTimeout(r, 250));
  }
  throw new Error(`Server did not become ready at ${url}`);
}

let server;
if (!SITE_URL) {
  server = spawn('npx', ['next', 'start', '-p', String(PORT), '-H', '127.0.0.1'], {
    cwd: siteRoot,
    stdio: 'ignore',
  });
}

try {
  await waitForServer(`${BASE}/`);
  for (const [route, expected] of ROUTES) {
    const res = await fetch(`${BASE}${route}`);
    if (!res.ok) {
      throw new Error(`${route} returned HTTP ${res.status}`);
    }
    if (expected === null) continue;
    const body = await res.text();
    const visible = body.replace(/<[^>]+>/g, '');
    if (!body.includes(expected) && !visible.includes(expected)) {
      throw new Error(`${route} missing expected substring: ${JSON.stringify(expected)}`);
    }
  }
  console.log(`OK: ${ROUTES.length} checks passed against ${BASE}`);
} finally {
  if (server) server.kill('SIGTERM');
}
