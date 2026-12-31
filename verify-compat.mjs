// Future-version compatibility: a fake compiler reports a new version and
// supplies a refreshed std index; the next run must reuse the versioned cache.
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import assert from 'node:assert/strict';

const here = dirname(fileURLToPath(import.meta.url));
const root = mkdtempSync(join(tmpdir(), 'blood-zed-compat-'));
process.on('exit', () => rmSync(root, {recursive:true, force:true}));
const pkg = join(root, 'pkg');
const fakeDir = join(root, 'fake');
const cache = join(root, 'cache');
mkdirSync(pkg); mkdirSync(fakeDir); mkdirSync(cache);
writeFileSync(join(pkg, 'package.blood'), 'Package { name: "compat", version: "0.1.0", entry: "compat.main" }\n');
writeFileSync(join(pkg, 'main.blood'), 'namespace compat\npub fn main() {}\n');
const server = process.env.BLOOD_COMPLETION || join(here, 'completion/target/release/blood-completion');
const fake = join(fakeDir, 'blood');
const required = [
  ['std.text.len','pub fn std.text.len(s: str) -> u64'],
  ['std.Vec','pub struct std.Vec<T>'],
  ['std.sys.Stdio','pub shareable service std.sys.Stdio default std.sys.SystemStdio'],
];
writeFileSync(fake, `#!/usr/bin/env node
const args = process.argv.slice(2);
if (args[0] === '--version') {
  console.log('blood 9.9.9-fake (#fake, store vintage #fake)');
} else if (args[0] === 'map' && process.env.FAKE_BLOOD_MAP !== '0') {
  const sigs = ${JSON.stringify(required.map(([name,sig]) => ({name,sig,kind:name==='std.Vec'?'struct':name==='std.sys.Stdio'?'service':'fn',visibility:'pub',module:name==='std.sys.Stdio'?'std/sys':'std',doc:'Required API.'})))};
  for (let i = 0; i < 100; i++) sigs.push({name: 'std.compat.fn' + i, kind: 'fn', visibility: 'pub', module: 'std',
    sig: 'pub fn std.compat.fn' + i + '(x: u64) -> u64', doc: 'Fresh API ' + i + '.'});
  process.stdout.write(JSON.stringify({sigs}));
} else if (args[0] === 'show' && args[2] === 'std.sys.Stdio') {
  console.log('pub shareable service std.sys.Stdio default std.sys.SystemStdio');
  console.log('  fn write_out(bytes: [u8]) fails { std.sys.IoError }');
  console.log('  fn compat_service(x: u64) -> u64');
} else {
  process.exit(1);
}
`);
chmodSync(fake, 0o755);

async function withServer(env, fn) {
  const child = spawn(server, [], {cwd: pkg, env: {...process.env, ...env}});
  child.stderr.pipe(process.stderr);
  const pending = new Map();
  let bytes = Buffer.alloc(0), next = 0;
  child.stdout.on('data', chunk => {
    bytes = Buffer.concat([bytes, chunk]);
    for (;;) {
      const h = bytes.indexOf('\r\n\r\n');
      if (h < 0) return;
      const len = Number(/Content-Length: (\d+)/i.exec(bytes.toString('ascii', 0, h))[1]);
      const end = h + 4 + len;
      if (bytes.length < end) return;
      const msg = JSON.parse(bytes.toString('utf8', h + 4, end));
      bytes = bytes.subarray(end);
      if (msg.id != null) {
        const {resolve, reject} = pending.get(msg.id);
        pending.delete(msg.id);
        if (msg.error) reject(new Error(msg.error.message)); else resolve(msg.result);
      }
    }
  });
  const send = (method, params, id) => {
    const body = JSON.stringify({jsonrpc:'2.0', method, params, id});
    child.stdin.write(`Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`);
  };
  const request = (method, params) => new Promise((resolve, reject) => {
    pending.set(++next, {resolve, reject});
    send(method, params, next);
  });
  const timer = setTimeout(() => child.kill(), 60000);
  try {
    await request('initialize', {processId: process.pid, rootUri: pathToFileURL(pkg).href, capabilities: {}});
    send('initialized', {});
    const uri = pathToFileURL(join(pkg, 'main.blood')).href;
    send('textDocument/didOpen', {textDocument:{uri, languageId:'blood', version:1, text:'namespace compat\npub fn main() {}\n'}});
    const complete = async (text) => {
      send('textDocument/didChange', {textDocument:{uri,version:2},contentChanges:[{text}]});
      const lines = text.split('\n');
      return await request('textDocument/completion', {textDocument:{uri}, position:{line:lines.length-1, character:lines.at(-1).length}});
    };
    await fn(complete, request);
  } finally {
    clearTimeout(timer);
    send('shutdown', null);
    send('exit', null);
    child.stdin.end();
    await Promise.race([once(child, 'exit'), new Promise(r => setTimeout(r, 1000))]);
    if (child.exitCode == null) child.kill();
  }
}

try {
  const common = {PATH: `${fakeDir}:${process.env.PATH}`, BLOOD_ZED_CACHE: cache};
  if (process.argv[2] !== 'offline') {
    await withServer(common, async (complete) => {
      const text = 'namespace compat\npub fn main() { std.compat.';
      const items = await complete(text);
      const fresh = items.find(i => i.label === 'fn42');
      if (!fresh) console.error('compat items:', items.length, items.slice(0, 5).map(i => i.label));
      assert(fresh, 'refreshed std index should contain fn42');
      assert.match(fresh.documentation.value, /Fresh API 42/);
      console.log('New compiler API appears:', fresh.label, fresh.detail);
      const ops = await complete('namespace compat\npub fn main() { std.sys.Stdio.');
      const out = ops.find(i => i.label === 'write_out');
      const freshOp = ops.find(i => i.label === 'compat_service');
      assert(out && /standard output/.test(out.documentation.value));
      assert(freshOp, 'member operation from show must appear');
      console.log('Service operations restored:', out.label, freshOp.label);
    });
    assert(existsSync(join(cache, 'std-9.9.9-fake.jsonl')));
    console.log('Versioned std cache created');
  }
  // Second run: map fails, so this proves the cached index is used.
  await withServer({...common, FAKE_BLOOD_MAP: '0'}, async (complete) => {
    const items = await complete('namespace compat\npub fn main() { std.compat.');
    if (process.argv[2] !== 'offline') {
      assert(items.some(i => i.label === 'fn42'), 'cache must survive an unavailable compiler map');
      console.log('Cache reused offline: fn42 still available');
    } else {
      assert(!items.some(i => i.label === 'fn42'));
      console.log('Failed refresh falls back to bundled index');
    }
  });
  await withServer({...common, BLOOD_ZED_NO_DYNAMIC_STD: '1'}, async (complete) => {
    const items = await complete('namespace compat\npub fn main() { std.sys.Stdio.');
    assert(items.some(i => i.label === 'write_out'), 'bundled fallback remains usable');
    console.log('Bundled std fallback works when dynamic refresh is disabled');
  });
  console.log('PASS');
} catch (e) {
  console.error(e);
  process.exitCode = 1;
}
