// End-to-end debugger check: build a debug-symbol Blood binary, then use the
// same LLDB DAP adapter the extension launches to hit a source breakpoint.
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import assert from 'node:assert/strict';

if (spawnSync('lldb-dap',['--version']).error) {
  console.log('SKIP: lldb-dap is not installed');
  process.exit(0);
}
const cwd = mkdtempSync(join(tmpdir(), 'blood-zed-dap-'));
rmSync(cwd, {recursive:true, force:true});
process.on('exit', () => rmSync(cwd, {recursive:true, force:true}));
mkdirSync(cwd);
writeFileSync(join(cwd,'package.blood'), 'Package { name: "debugapp", version: "0.1.0", entry: "debugapp.main" }\n');
writeFileSync(join(cwd,'main.blood'), `namespace debugapp

pub fn greet() -> str {
    "hello"
}

pub fn main() {
    let value: u64 = 40 + 2
    let message = greet()
    assert value == 42u64
}
`);
const program = join(cwd,'target/debug/debug-app');
execFileSync('blood',['build','--dev','--symbols','-o',program],{cwd,stdio:'pipe'});
console.log('Built debug binary:', program);

const p = spawn('lldb-dap', [], {cwd});
p.on('error', e => { throw e; });
let buf = Buffer.alloc(0), seq = 0;
const pending = new Map(), events = [];
p.stdout.on('data', chunk => {
  buf = Buffer.concat([buf,chunk]);
  for (;;) {
    const h = buf.indexOf('\r\n\r\n'); if (h < 0) return;
    const len = Number(/Content-Length: (\d+)/i.exec(buf.toString('ascii',0,h))[1]);
    if (buf.length < h + 4 + len) return;
    const msg = JSON.parse(buf.toString('utf8',h+4,h+4+len));
    buf = buf.subarray(h+4+len);
    if (msg.type === 'response') {
      const waiter = pending.get(msg.request_seq); pending.delete(msg.request_seq);
      if (waiter) msg.success === false ? waiter.reject(new Error(JSON.stringify(msg))) : waiter.resolve(msg);
    } else events.push(msg);
  }
});
const wait = ms => new Promise(r => setTimeout(r, ms));
const send = (method,params) => new Promise((resolve,reject) => {
  const id = ++seq; pending.set(id,{resolve,reject});
  const body = JSON.stringify({seq:id,type:'request',command:method,arguments:params});
  p.stdin.write(`Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`);
});
async function waitEvent(name, ms=8000) {
  const end = Date.now()+ms;
  while (Date.now() < end) {
    const event = events.find(e => e.event === name && !e.seen);
    if (event) { event.seen = true; return event; }
    await wait(25);
  }
  throw Error(`timed out waiting for DAP event ${name}`);
}
try {
  const init = await send('initialize',{adapterID:'lldb',linesStartAt1:true,columnsStartAt1:true,pathFormat:'path'});
  assert(init.success);
  const launched = send('launch',{program,args:[],cwd,stopOnEntry:false});
  await waitEvent('initialized');
  const bp = await send('setBreakpoints',{source:{path:join(cwd,'main.blood')},breakpoints:[{line:8}]});
  assert.equal(bp.body.breakpoints[0].verified, true);
  await send('configurationDone',{});
  await launched;
  const stopped = await waitEvent('stopped');
  assert.equal(stopped.body.reason, 'breakpoint');
  const trace = await send('stackTrace',{threadId:stopped.body.threadId,startFrame:0,levels:5});
  const top = trace.body.stackFrames[0];
  assert.equal(top.name, 'debugapp.main');
  assert.equal(top.line, 8);
  assert(top.source.path.endsWith('main.blood'));
  const scopes = await send('scopes',{frameId:top.id});
  assert(scopes.body.scopes.some(s => s.name === 'Locals'));
  console.log(`Breakpoint hit in ${top.name} at main.blood:${top.line}; scopes: ${scopes.body.scopes.map(s=>s.name).join(', ')}`);
  await send('disconnect',{terminateDebuggee:true}).catch(()=>{});
  console.log('PASS');
} finally {
  await wait(200);
  p.kill();
}
