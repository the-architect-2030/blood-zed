// End-to-end stdio check in a disposable package.
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { resolve } from 'node:path';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import assert from 'node:assert/strict';

const here = fileURLToPath(new URL('.', import.meta.url));
const cwd = mkdtempSync(resolve(tmpdir(), 'blood-zed-lsp-'));
process.on('exit', () => rmSync(cwd, {recursive:true, force:true}));
const uri = pathToFileURL(resolve(cwd, 'main.blood')).href;
const original = 'namespace test_0\npub fn main() {}\n';
writeFileSync(resolve(cwd,'package.blood'), 'Package { name: "test_0", version: "0.1.0", entry: "test_0.main" }\n');
writeFileSync(resolve(cwd,'main.blood'), original);
const target = resolve(here,process.env.CARGO_TARGET_DIR || 'completion/target');
const native = process.argv[2] === 'native';
const child = native ? spawn('blood', ['lsp', '--stdio'], {cwd})
  : spawn(process.env.BLOOD_COMPLETION || resolve(target, 'release/blood-completion'), [], {cwd});
child.stderr.pipe(process.stderr);
const exit = once(child, 'exit');
const timer = setTimeout(() => { child.kill(); throw Error('LSP timed out'); }, 60000);
const pending = new Map();
let bytes = Buffer.alloc(0), next = 0, version = 1;
const diagnostics = [];
child.stdout.on('data', chunk => {
  bytes = Buffer.concat([bytes,chunk]);
  for (;;) {
    const header = bytes.indexOf('\r\n\r\n');
    if (header < 0) return;
    const length = Number(/Content-Length: (\d+)/i.exec(bytes.toString('ascii',0,header))[1]);
    const end = header+4+length;
    if (bytes.length < end) return;
    const msg = JSON.parse(bytes.toString('utf8',header+4,end));
    bytes = bytes.subarray(end);
    if (msg.method === 'textDocument/publishDiagnostics') diagnostics.push(msg.params);
    if (msg.id != null) {
      assert(!msg.error, JSON.stringify(msg.error));
      pending.get(msg.id)(msg.result);
      pending.delete(msg.id);
    }
  }
});
function send(method,params,id) {
  const body = JSON.stringify({jsonrpc:'2.0',method,params,id});
  child.stdin.write(`Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`);
}
function request(method,params) {
  return new Promise(resolve => { pending.set(++next,resolve); send(method,params,next); });
}
function change(text) {
  send('textDocument/didChange',{textDocument:{uri,version:++version},contentChanges:[{text}]});
}
function position(text,at) {
  const lines = text.slice(0,at).split('\n');
  return {textDocument:{uri},position:{line:lines.length-1,character:lines.at(-1).length}};
}
try {
  const init = await request('initialize',{processId:process.pid,rootUri:pathToFileURL(cwd).href,capabilities:{}});
  console.log('Capabilities:', Object.keys(init.capabilities).join(', '));
  send('initialized',{});
  send('textDocument/didOpen',{textDocument:{uri,languageId:'blood',version,text:original}});
  if (native) {
    const text = 'namespace test_0\n/// Test greeting.\npriv fn greet() -> str { "hello" }\n' +
      'pub fn main() needs { std.sys.Stdio } fails { std.sys.IoError } {\n    std.sys.Stdio.write_out(greet())?\n}\n';
    change(text);
    const pos = position(text,text.lastIndexOf('greet')+2);
    const hover = await request('textDocument/hover',pos);
    const def = await request('textDocument/definition',pos);
    console.log('Hover:',hover,'Definition:',def);
    assert.match(JSON.stringify(hover),/greet/);
    assert.equal(def.range.start.line,2);
    change(text.replace('needs { std.sys.Stdio }',''));
    const symbols = await request('textDocument/documentSymbol',{textDocument:{uri}});
    console.log('Symbols:',symbols.map(s=>s.name),'Diagnostic:',diagnostics.at(-1)?.diagnostics[0]?.message);
    assert(diagnostics.at(-1)?.diagnostics.some(d=>JSON.stringify(d).includes('Stdio')));
    change(text);
    await request('textDocument/documentSymbol',{textDocument:{uri}});
    assert.equal(diagnostics.at(-1).diagnostics.length,0);
  } else {
    const fixture = `namespace test_0
pub struct Person { pub name: str, pub age: u64 }
/// Format this person's name.
pub fn Person.greet(p: Person, prefix: str) -> str { p.name }
pub fn Person.create() -> Person { Person { name: "Ada", age: 20 } }
pub fn demo(arg: Person) {
    let message = "Hello 🌎"
    let local = Person.create()
    if true { let hidden = "no" }
    |
    let later = 3
}`;
    async function ask(fragment,method='completion',source=fixture) {
      const i = source.indexOf('|');
      const doc = source.replace('|',fragment);
      change(doc);
      return await request(`textDocument/${method}`,position(doc,i+fragment.length));
    }
    async function check(fragment, expected, rejected=[], source=fixture) {
      const result = await ask(fragment,'completion',source) ?? [];
      const names = result.map(i=>i.label);
      for (const key of expected) assert(names.includes(key),`${fragment} missing ${key}: ${names.slice(0,30)}`);
      for (const key of rejected) assert(!names.includes(key),`${fragment} unexpected ${key}`);
      console.log(`${fragment || '<scope>'} → ${expected.join(', ')} (${names.length} suggestions)`);
      return result;
    }
    await check('std.',['sys','text','Vec']);
    await check('std.sys.',['Stdio','Fs','Clock']);
    const out = (await check('std.sys.Stdio.wr',['write_out'],['read_in','write_out_progress'])).find(i=>i.label==='write_out');
    console.log(out.documentation.value);
    assert.match(out.documentation.value,/Writes all/);
    await check('test_0.',['Person','demo']);
    await check('', ['arg','message','local','Person'],['hidden','later']);
    await check('arg.', ['name','age','greet'],['create','len']);
    await check('local.', ['name','age','greet'],['create']);
    await check('message.', ['len','trim','contains'],['age']);
    await check('local.name.', ['trim','is_empty']);
    await check('local.age.', ['wrapping_add'], ['trim']);
    await check('let new_person = Person { name: "Amy", ', ['age'],['greet','name','arg'],fixture.replace('|','| }'));
    await check('let new_person = Person { name: "Amy", age: 1 }\n    new_person.', ['age','greet']);
    await check('message.trim().', ['len','trim']);
    await check('if true { let message = local\n        message.', ['age'],['trim'],fixture.replace('|','| }'));
    await check('let names = ["foo"]\n    names.map { word => wo', ['word'],[],fixture.replace('|','| }'));
    await check('let x: ', ['Person','str','Vec'],['local','demo'],fixture.replace('|','| = arg'));
    await check('let s = "🚀"; message.tr', ['trim']);
    await check('let items: Vec<str> = []\n    items.', ['push','len'],['new']);
    await check('std.sys.', ['Stdio'],['IoError','stdin_stat'],'namespace test_0\npub fn main() needs { | } {}');
    assert.equal((await ask('// std.'))?.length ?? 0,0);
    assert.equal((await ask('"std.'))?.length ?? 0,0);
    const sig = await ask('local.greet(', 'signatureHelp', fixture.replace('|','|)'));
    console.log('Signature:',sig?.signatures[0]);
    assert.match(sig.signatures[0].label,/greet\(prefix: str\)/);
    assert.match(sig.signatures[0].documentation,/Format this/);
    const write = await ask('std.sys.Stdio.write_out(', 'signatureHelp', fixture.replace('|','|)'));
    assert.match(write.signatures[0].label,/write_out\(bytes: \[u8\]\)/);
    const other = new URL('other.blood',uri).href;
    send('textDocument/didOpen',{textDocument:{uri:other,languageId:'blood',version:1,text:
      'namespace other.lib\npub struct Book { pub title: str }\npriv fn secret() {}\npub fn read() -> Book { Book { title: "test" } }'}});
    await check('other.lib.', ['Book','read'], ['secret']);
    await check('let book = other.lib.read()\n    book.', ['title']);
    send('textDocument/didClose',{textDocument:{uri:other}});
    assert.deepEqual(await ask('other.lib.'),[]);
  }
  send('textDocument/didClose',{textDocument:{uri}});
  await request('shutdown',null);
  send('exit',null);
  child.stdin.end();
  assert.equal((await exit)[0],0);
  console.log('PASS');
} finally {
  clearTimeout(timer);
  child.kill();
}
