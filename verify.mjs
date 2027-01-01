// End-to-end stdio check in a disposable package.
import { execFileSync, spawn } from 'node:child_process';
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
const messages = [];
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
    if (msg.method === 'window/showMessage') messages.push(msg.params);
    if (msg.id != null) {
      const {resolve, reject} = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) reject(new Error(msg.error.message)); else resolve(msg.result);
    }
  }
});
function send(method,params,id) {
  const body = JSON.stringify({jsonrpc:'2.0',method,params,id});
  child.stdin.write(`Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`);
}
function request(method,params) {
  return new Promise((resolve,reject) => { pending.set(++next,{resolve,reject}); send(method,params,next); });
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
pub fn Person.greet(p: Person, prefix: str) -> str { p.name.clone() }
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
    assert.equal(out.insertText, 'write_out($0)');
    assert.equal(out.insertTextFormat, 2);
    await check('test_0.',['Person','demo']);
    await check('', ['arg','message','local','Person'],['hidden','later']);
    await check('arg.', ['name','age','greet'],['create','len']);
    const greetItems = await check('local.', ['name','age','greet'],['create']);
    assert.equal(greetItems.find(i => i.label === 'greet').insertText, 'greet($0)');
    assert.equal(greetItems.find(i => i.label === 'greet').insertTextFormat, 2);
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
    const vecItems = await check('let items: Vec<str> = []\n    items.', ['push','len'],['new']);
    assert.equal(vecItems.find(i => i.label === 'push').insertText, 'push($0)');
    assert.equal(vecItems.find(i => i.label === 'push').insertTextFormat, 2);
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

    // Phase 3/4 features on one representative Blood package.
    const feature = `namespace test_0
pub struct Person { pub name: str, pub age: u64 }
pub fn Person.greet(p: Person, prefix: str) -> str { p.name.clone() }
pub fn Person.create() -> Person { Person { name: "Ada", age: 20 } }
pub fn demo(arg: Person) {
    let local = Person.create()
    let text = local.greet("Hi")
}
test "greets" {
    let person = Person.create()
    let result = person.greet("Hello")
    assert result == "Ada"
}
`;
    const at = (text, snippet, offset=0) => text.indexOf(snippet) + offset;
    const requestAt = (method, text, index, extra={}) =>
      request(method, {textDocument:{uri}, position:position(text,index).position, ...extra});
    change(feature);

    const sem = await request('textDocument/semanticTokens/full',{textDocument:{uri}});
    assert(sem.data.length > 0 && sem.data.length % 5 === 0);
    console.log(`Semantic tokens: ${sem.data.length/5} tokens`);
    assert(init.capabilities.semanticTokensProvider.legend.tokenTypes.includes('function'));
    assert(init.capabilities.semanticTokensProvider.legend.tokenTypes.includes('method'));

    const hints = await request('textDocument/inlayHint',{textDocument:{uri},range:{start:{line:0,character:0},end:{line:100,character:0}}});
    const labels = hints.map(h => h.label);
    console.log('Inlay hints:', labels);
    assert(labels.includes(': Person'));
    assert(labels.includes(': str'));
    assert(labels.includes('prefix:'));

    const localRefs = await requestAt('textDocument/references', feature, at(feature,'let local') + 4);
    assert.equal(localRefs.length, 2);
    const greetRefs = await requestAt('textDocument/references', feature, at(feature,'Person.greet') + 7);
    console.log('References to greet:', greetRefs.length);
    assert(greetRefs.length >= 3);
    assert(greetRefs.every(r => r.uri === uri));

    const prepared = await requestAt('textDocument/prepareRename', feature, at(feature,'let local') + 4);
    assert.equal(prepared.placeholder, 'local');
    const renamed = await requestAt('textDocument/rename', feature, at(feature,'let local') + 4, {newName:'person_local'});
    assert.equal(renamed.changes[uri].length, 2);
    const greetRename = await requestAt('textDocument/rename', feature, at(feature,'Person.greet') + 7, {newName:'welcome'});
    assert.equal(greetRename.changes[uri].length, 3);
    assert(greetRename.changes[uri].every(e => e.newText === 'welcome'));
    const lenses = await request('textDocument/codeLens',{textDocument:{uri}});
    console.log('Code lenses:', lenses.map(l => l.command.title));
    assert(lenses.some(l => l.command.title === 'Run test: greets' && l.command.command === 'blood.runTest'));

    // Quick fix adds a missing needs clause; applying it must compile.
    const broken = `namespace test_0
pub fn main() fails { std.sys.IoError } {
    std.sys.Stdio.write_out("Hi\\n")?
}
`;
    change(broken);
    const diag = {range:{start:{line:2,character:4},end:{line:2,character:40}},severity:1,code:'service_wiring',source:'blood',
      message:'rejected service_wiring: this call needs `std.sys.Stdio`, which the enclosing definition does not hold — write `needs { std.sys.Stdio }` on it'};
    const actions = await request('textDocument/codeAction',{textDocument:{uri},range:diag.range,context:{diagnostics:[diag]}});
    assert.equal(actions.length, 1);
    assert.match(actions[0].title, /needs \{ std\.sys\.Stdio \}/);
    const edit = actions[0].edit.changes[uri][0];
    const startOff = broken.split('\n').slice(0, edit.range.start.line).join('\n').length + 1 + edit.range.start.character;
    const fixed = broken.slice(0, startOff) + edit.newText + broken.slice(startOff);
    assert.match(fixed, /needs \{ std\.sys\.Stdio \}/);
    writeFileSync(resolve(cwd,'main.blood'), fixed);
    execFileSync('blood',['check'],{cwd,stdio:'pipe'});
    console.log('Quick fix applied and blood check passed');
    let stdRenameRefused = false;
    try {
      await requestAt('textDocument/prepareRename', broken, at(broken,'write_out'));
    } catch (e) {
      stdRenameRefused = /standard library/i.test(e.message);
    }
    assert(stdRenameRefused, 'renaming a std symbol must be refused');

    const ugly = 'namespace test_0\npub fn main() {\nlet x = 1\nif true {\nlet y = 2   \n}\n}\n';
    change(ugly);
    const fmt = await request('textDocument/formatting',{textDocument:{uri},options:{tabSize:4,insertSpaces:true}});
    assert.equal(fmt.length, 1);
    assert.equal(fmt[0].newText, 'namespace test_0\n\npub fn main() {\n    let x = 1\n    if true {\n        let y = 2\n    }\n}\n');
    change(fmt[0].newText);
    const fmt2 = await request('textDocument/formatting',{textDocument:{uri},options:{tabSize:4,insertSpaces:true}});
    assert.deepEqual(fmt2, []);
    console.log('Formatter normalized indentation and is idempotent');

    const unformatted = `namespace test_0
pub fn add(a:u64,b:u64)->u64{a+b}
pub fn demo(values:Vec<u64>)->u64{
let total:u64=0u64
let text="a   b"   // keep   spaces
for i in 0..values.len(){total=std.u64.wrapping_add(total,values[i])}
if total>0u64{return total}else{return 0u64}
}
`;
    change(unformatted);
    const rich = await request('textDocument/formatting',{textDocument:{uri},options:{tabSize:4,insertSpaces:true}});
    assert.equal(rich.length, 1);
    const formatted = rich[0].newText;
    assert.match(formatted, /pub fn add\(a: u64, b: u64\) -> u64 \{ a \+ b \}/);
    assert.match(formatted, /let total: u64 = 0u64/);
    assert.match(formatted, /let text = "a   b" \/\/ keep   spaces/);
    assert.match(formatted, /for i in 0\.\.values\.len\(\) \{ total = std\.u64\.wrapping_add\(total, values\[i\]\) \}/);
    assert.match(formatted, /if total > 0u64 \{ return total \} else \{ return 0u64 \}/);
    writeFileSync(resolve(cwd,'main.blood'), formatted);
    execFileSync('blood',['check'],{cwd,stdio:'pipe'});
    change(formatted);
    const rich2 = await request('textDocument/formatting',{textDocument:{uri},options:{tabSize:4,insertSpaces:true}});
    assert.deepEqual(rich2, []);
    console.log('Formatter canonicalized spacing, ranges, blocks and compiled the result');

    writeFileSync(resolve(cwd,'main.blood'), feature);
    change(feature);
    await request('workspace/executeCommand',{command:'blood.runTest',arguments:lenses[0].command.arguments});
    const deadline = Date.now() + 30000;
    while (!messages.some(m => /Blood test 'greets'/.test(m.message)) && Date.now() < deadline) {
      await new Promise(r => setTimeout(r, 50));
    }
    assert(messages.some(m => /Blood test 'greets' passed/.test(m.message)), JSON.stringify(messages));
    console.log('Test discovery command:', messages.find(m => /Blood test 'greets'/.test(m.message)).message.split('\n')[0]);

    // Manifest completion (package.blood / workspace.blood).
    const manifestUri = pathToFileURL(resolve(cwd,'package.blood')).href;
    const askManifest = async (template, docUri = manifestUri) => {
      const i = template.indexOf('|');
      const doc = template.replace('|','');
      send('textDocument/didOpen',{textDocument:{uri:docUri,languageId:'blood',version:1,text:doc}});
      const res = await request('textDocument/completion',{textDocument:{uri:docUri},position:position(doc,i).position});
      send('textDocument/didClose',{textDocument:{uri:docUri}});
      return (Array.isArray(res) ? res : res?.items ?? []).map(item => item.label);
    };
    let manifest = await askManifest('Package {\n    |\n}');
    assert(manifest.includes('deps') && manifest.includes('test_caps') && manifest.includes('windows'), manifest.join(','));
    manifest = await askManifest('Package {\n    name: "x"\n    |\n}');
    assert(!manifest.includes('name') && manifest.includes('entry'), manifest.join(','));
    manifest = await askManifest('Package {\n    caps: [.|\n}');
    assert(manifest.includes('Fs') && manifest.includes('Scheduler'), manifest.join(','));
    manifest = await askManifest('Package {\n    deps: [Dep { name: "x", source: .|\n    }]\n}');
    assert(manifest.includes('Workspace') && manifest.includes('Git'), manifest.join(','));
    manifest = await askManifest('Package {\n    deps: [Dep { name: "x", source: .Git {\n        |\n    } }]\n}');
    assert(manifest.includes('url') && manifest.includes('hash'), manifest.join(','));
    manifest = await askManifest('Package {\n    ffi: Ffi { links: [Link {\n        |\n    }] }\n}');
    assert(manifest.includes('target') && manifest.includes('c_sources'), manifest.join(','));
    manifest = await askManifest('Package {\n    ffi: Ffi { common: Link {\n        |\n    } }\n}');
    assert(manifest.includes('c_sources') && !manifest.includes('target'), manifest.join(','));
    manifest = await askManifest('Workspace {\n    |\n}', pathToFileURL(resolve(cwd,'workspace.blood')).href);
    assert(manifest.includes('members') && manifest.includes('toolchain'), manifest.join(','));
    console.log('Manifest completion: package.blood and workspace.blood fields, constructors and enum words');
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
