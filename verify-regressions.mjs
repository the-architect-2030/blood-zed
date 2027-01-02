// Regression and edge-case checks for the completion server.
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import assert from 'node:assert/strict';

const here = dirname(fileURLToPath(import.meta.url));
const root = mkdtempSync(join(tmpdir(), 'blood-zed-regress-'));
process.on('exit', () => rmSync(root, {recursive:true, force:true}));
const main = join(root, 'main.blood');
const other = join(root, 'other.blood');
writeFileSync(join(root, 'package.blood'), 'Package { name: "regress", version: "0.1.0", entry: "regress.main" }\n');
writeFileSync(main, 'namespace regress\npub fn main() {}\n');
writeFileSync(other, 'namespace regress\npub fn helper() {}\n');
const uri = pathToFileURL(main).href;
const otherUri = pathToFileURL(other).href;
const server = process.env.BLOOD_COMPLETION || resolve(here, 'completion/target/release/blood-completion');
const child = spawn(server, [], {cwd: root, env: {...process.env, BLOOD_ZED_NO_DYNAMIC_STD: '1'}});
child.stderr.pipe(process.stderr);
const exit = once(child, 'exit');
const timer = setTimeout(() => { child.kill(); throw Error('LSP timed out'); }, 60000);
const pending = new Map();
let bytes = Buffer.alloc(0), next = 0, version = 1;
child.stdout.on('data', chunk => {
  bytes = Buffer.concat([bytes, chunk]);
  for (;;) {
    const h = bytes.indexOf('\r\n\r\n');
    if (h < 0) return;
    const len = Number(/Content-Length: (\d+)/i.exec(bytes.toString('ascii', 0, h))[1]);
    if (bytes.length < h + 4 + len) return;
    const msg = JSON.parse(bytes.toString('utf8', h + 4, h + 4 + len));
    bytes = bytes.subarray(h + 4 + len);
    if (msg.id != null) {
      const {resolve, reject} = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) reject(new Error(msg.error.message)); else resolve(msg.result);
    }
  }
});
const send = (method, params, id) => {
  const body = JSON.stringify({method, params, id, jsonrpc: '2.0'});
  child.stdin.write(`Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`);
};
const request = (method, params) => new Promise((resolve, reject) => {
  pending.set(++next, {resolve, reject});
  send(method, params, next);
});
const open = (text, path = main, id = uri) => send('textDocument/didOpen', {
  textDocument: {uri: id, languageId: 'blood', version: 1, text},
});
const change = (text, id = uri) => {
  version++;
  send('textDocument/didChange', {textDocument: {uri: id, version}, contentChanges: [{text}]});
};
const pos = (text, index) => {
  const lines = text.slice(0, index).split('\n');
  return {line: lines.length - 1, character: lines.at(-1).length};
};
const position = (text, index) => ({textDocument: {uri}, position: pos(text, index)});
const indexOf = (text, needle, offset = 0) => {
  const i = text.indexOf(needle, offset);
  assert(i >= 0, `missing ${needle}`);
  return i;
};
try {
  await request('initialize', {processId: process.pid, rootUri: pathToFileURL(root).href, capabilities: {}});
  send('initialized', {});
  open('namespace regress\npub fn main() {}\n');
  open('namespace regress\npub fn helper() {}\n', other, otherUri);

  // Struct fields after `{` and after a comma.
  let text = `namespace regress

pub struct Person { pub name: str, pub age: u64 }

pub fn demo() {
    let local = Person { | }
}
`;
  let i = indexOf(text, '|');
  let clean = text.replace('|', '');
  await change(clean);
  let cursor = clean.indexOf('let local = Person { ') + 'let local = Person { '.length;
  let items = await request('textDocument/completion', position(clean, cursor));
  assert(items.some(x => x.label === 'name') && items.some(x => x.label === 'age'));
  text = `namespace regress

pub struct Person { pub name: str, pub age: u64 }

pub fn demo() {
    let local = Person { name: "A", | }
}
`;
  clean = text.replace('|', '');
  await change(clean);
  cursor = clean.indexOf('name: "A", ', clean.indexOf('let local')) + 'name: "A", '.length;
  items = await request('textDocument/completion', position(clean, cursor));
  assert.deepEqual(items.map(x => x.label).filter(x => x === 'age').length, 1);
  assert(!items.some(x => x.label === 'name'));
  console.log('Struct field completion OK');

  // Generic Vec<T> local used as method receiver.
  text = `namespace regress

pub struct Identity { pub id: u64, pub name: str }

pub fn demo() {
    let identities: Vec<Identity> = []
    identities.|
}
`;
  clean = text.replace('|', '');
  await change(clean);
  cursor = clean.indexOf('identities.') + 'identities.'.length;
  items = await request('textDocument/completion', position(clean, cursor));
  const pushItem = items.find(x => x.label === 'push');
  assert(pushItem, `push missing from ${items.map(x => x.label).slice(0, 20)}`);
  assert.equal(pushItem.insertText, 'push($0)');
  console.log('Vec<T> method completion OK');

  // For-loop element type and interpolation expression completion.
  text = `namespace regress

pub struct Identity { pub id: u64, pub name: str }

pub fn demo() {
    let identities: Vec<Identity> = []
    for identity in identities {
        identity.
        let a = "\${identity.id}"
        let b = "\${ide}"
        let c = "\${identity.name}"
        let d = "\${}"
    }
}
`;
  await change(text);
  cursor = indexOf(text, 'identity.') + 'identity.'.length;
  items = await request('textDocument/completion', position(text, cursor));
  assert(items.some(x => x.label === 'id') && items.some(x => x.label === 'name'), 'for-loop receiver fields');
  const interpVar = indexOf(text, '${ide}') + '${ide'.length;
  items = await request('textDocument/completion', position(text, interpVar));
  assert(items.some(x => x.label === 'identity'), `interpolation variable completion: ${items.map(x=>x.label).slice(0,20)}`);
  const interpField = indexOf(text, '${identity.name}') + '${identity.'.length;
  items = await request('textDocument/completion', position(text, interpField));
  assert(items.some(x => x.label === 'name') && items.some(x => x.label === 'id'), 'interpolation field completion');
  const interpEmpty = indexOf(text, '${}') + 2;
  items = await request('textDocument/completion', position(text, interpEmpty));
  assert(items.some(x => x.label === 'identity'), `empty interpolation completion: ${items.map(x=>x.label).slice(0,20)}`);
  console.log('For-loop and interpolation completion OK');

  // Signature help active parameter tracks nested commas and method receiver.
  text = `namespace regress

pub struct Person { pub name: str, pub age: u64 }
pub fn Person.greet(p: Person, prefix: str, suffix: str) -> str { p.name.clone() }
pub fn combine(a: u64, b: str, c: Vec<u64>) -> u64 { a }

pub fn demo(local: Person) {
    let count: u64 = combine(1, "a, b", 0)
    let call = local.greet("Hi", "")
}
`;
  await change(text);
  i = indexOf(text, 'combine(1, "a, b", ') + 'combine(1, "a, b", '.length;
  let sig = await request('textDocument/signatureHelp', position(text, i));
  assert.equal(sig.activeParameter, 2);
  assert.match(sig.signatures[0].label, /combine\(a: u64, b: str, c: Vec<u64>\)/);
  i = indexOf(text, 'local.greet("Hi", ') + 'local.greet("Hi", '.length;
  sig = await request('textDocument/signatureHelp', position(text, i));
  assert.equal(sig.activeParameter, 1);
  assert.match(sig.signatures[0].label, /Person\.greet\(prefix: str, suffix: str\)/);
  console.log('Signature help active arguments OK');

  // Inlay hints for locals and calls, never inside comments/strings.
  text = 'namespace regress\npub fn f(x: u64) -> u64 { x }\npub fn g() {\n    let value = f(1)\n    let s = "f(2) $value"\n    // f(3)\n}\n';
  await change(text);
  let hints = await request('textDocument/inlayHint', {textDocument: {uri}, range: {start: {line: 0, character: 0}, end: {line: 10, character: 0}}});
  assert(hints.some(h => h.label === ': u64'));
  const paramHints = hints.filter(h => typeof h.label === 'string' && h.label.startsWith('x'));
  assert.equal(paramHints.length, 1);
  console.log('Inlay hint edge cases OK');

  // Cross-file references and rename.
  text = 'namespace regress\npub fn main() { helper() }\n';
  const otherText = 'namespace regress\npub fn helper() {}\npub fn caller() { helper() }\n';
  await change(text);
  open(otherText, other, otherUri);
  let refs = await request('textDocument/references', {...position(text, indexOf(text, 'helper')), context: {includeDeclaration: true}});
  assert.equal(refs.length, 3);
  let rename = await request('textDocument/rename', {...position(text, indexOf(text, 'helper')), newName: 'renamed'});
  assert.equal(rename.changes[uri].length, 1);
  assert.equal(rename.changes[otherUri].length, 2);
  console.log('Cross-file references and rename OK');

  // Local shadowing: renaming outer or inner binding must not cross scopes.
  text = 'namespace regress\npub fn f() {\n    let value = 1u64\n    if true {\n        let value = 2u64\n        let inner = value\n    }\n    let outer = value\n}\n';
  await change(text);
  rename = await request('textDocument/rename', {...position(text, indexOf(text, 'value')), newName: 'renamed_outer'});
  assert.equal(rename.changes[uri].length, 2, 'outer binding + outer use');
  assert(rename.changes[uri].every(e => e.newText === 'renamed_outer'));
  const innerAt = indexOf(text, 'let value', indexOf(text, 'let value') + 1) + 4;
  rename = await request('textDocument/rename', {...position(text, innerAt), newName: 'renamed_inner'});
  assert.equal(rename.changes[uri].length, 2, 'inner binding + inner use');
  console.log('Scoped local rename OK');

  // Field rename must not touch unrelated locals/params with the same name.
  text = 'namespace regress\npub struct Person {\n    name: str,\n}\npub fn show(p: Person, name: str) -> str {\n    let x = Person { name: "Ada" }\n    let y = p.name.clone()\n    "$x $y $name"\n}\n';
  await change(text);
  const fieldAt = indexOf(text, 'name: str') + 1;
  rename = await request('textDocument/rename', {...position(text, fieldAt), newName: 'full_name'});
  if (rename.changes[uri].length !== 3) console.log('DEBUG field rename', JSON.stringify(rename.changes[uri]));
  assert(rename.changes[uri].length === 3, `field + initializer + access expected, got ${rename.changes[uri].length}`);
  assert(rename.changes[uri].every(e => e.newText === 'full_name'));
  console.log('Field rename scope isolation OK');

  // Enum variant rename covers declaration, leading-dot, and qualified uses.
  text = 'namespace regress\npub enum Color { Red, Blue }\npub fn f(c: Color) -> bool {\n    match c {\n        .Red => true,\n        Color.Blue => false,\n        _ => false,\n    }\n}\n';
  await change(text);
  rename = await request('textDocument/rename', {...position(text, indexOf(text, 'Red,') + 1), newName: 'Crimson'});
  assert.equal(rename.changes[uri].length, 2, 'variant declaration + .Red use');
  assert(rename.changes[uri].every(e => e.newText === 'Crimson'));
  console.log('Enum variant rename OK');

  // Same-named fields on different structs must not collide.
  text = 'namespace regress\npub struct A { pub name: str }\npub struct B { pub name: str }\npub fn f(a: A, b: B) -> str {\n    let x = A { name: a.name.clone() }\n    let y = B { name: b.name.clone() }\n    x.name\n}\n';
  await change(text);
  let fieldADecl = indexOf(text, 'A { pub name') + 'A { pub '.length;
  rename = await request('textDocument/rename', {...position(text, fieldADecl), newName: 'label'});
  if (rename.changes[uri].length !== 3) console.log('DEBUG duplicate field rename count', rename.changes[uri].length, JSON.stringify(rename.changes[uri]));
  assert.equal(rename.changes[uri].length, 3, 'A.name declaration + A initializer + a.name/x.name accesses only');
  console.log('Same-named field isolation OK');

  // Same-named methods on different types must not collide.
  text = 'namespace regress\npub struct A {}\npub fn A.run(a: A) -> u64 { 1 }\npub struct B {}\npub fn B.run(b: B) -> u64 { 2 }\npub fn f(a: A, b: B) -> u64 { a.run() + b.run() }\n';
  await change(text);
  const methodDecl = indexOf(text, 'A.run') + 2;
  rename = await request('textDocument/rename', {...position(text, methodDecl), newName: 'execute'});
  assert.equal(rename.changes[uri].length, 2, 'A.run declaration + a.run call');
  assert(rename.changes[uri].every(e => e.newText === 'execute'));
  console.log('Same-named method isolation OK');

  // Local rename must update interpolation references and expressions.
  text = 'namespace regress\npub fn f(name: str) -> str {\n    let greeting = "Hi $name ${name}!"\n    greeting\n}\n';
  await change(text);
  rename = await request('textDocument/rename', {...position(text, indexOf(text, 'name: str') + 1), newName: 'person_name'});
  assert.equal(rename.changes[uri].length, 3, 'param decl + $name + ${name}');
  assert(rename.changes[uri].every(e => e.newText === 'person_name'));
  console.log('Interpolation rename OK');
  let keywordRejected = false;
  try {
    await request('textDocument/rename', {...position(text, indexOf(text, 'name: str') + 1), newName: 'loop'});
  } catch (e) {
    keywordRejected = /valid Blood identifier/i.test(e.message);
  }
  assert(keywordRejected, 'rename to keyword loop must be refused');
  console.log('Rename keyword guard OK');

  // Quick fix appends to an existing needs list instead of duplicating it.
  text = 'namespace regress\npub fn main() needs { std.sys.Fs } fails { std.sys.IoError } {\n    std.sys.Stdio.write_out("hi\\n")?\n}\n';
  await change(text);
  const diag = {range:{start:{line:2,character:4},end:{line:2,character:40}},severity:1,code:'service_wiring',source:'blood',
    message:'rejected service_wiring: this call needs `std.sys.Stdio`, which the enclosing definition does not hold'};
  let actions = await request('textDocument/codeAction',{textDocument:{uri},range:diag.range,context:{diagnostics:[diag]}});
  assert.equal(actions.length, 1);
  const edit = actions[0].edit.changes[uri][0];
  const start = text.split('\n').slice(0, edit.range.start.line).join('\n').length + 1 + edit.range.start.character;
  const fixed = text.slice(0, start) + edit.newText + text.slice(start);
  assert.match(fixed, /needs \{ std\.sys\.Fs, std\.sys\.Stdio \}/);
  writeFileSync(main, fixed);
  execFileSync('blood',['check'],{cwd:root,stdio:'pipe'});
  await change(fixed);
  actions = await request('textDocument/codeAction',{textDocument:{uri},range:diag.range,context:{diagnostics:[diag]}});
  assert.equal(actions.length, 0);
  console.log('Existing needs code action OK');

  // Keyword completion inside blocks includes try/catch and other missing heads.
  text = 'namespace regress\n\npub fn demo() {\n    tr\n    ca\n}\n';
  await change(text);
  cursor = indexOf(text, 'tr') + 2;
  items = await request('textDocument/completion', position(text, cursor));
  assert(items.some(x => x.label === 'try'), `try missing from ${items.map(x=>x.label).slice(0,30)}`);
  cursor = indexOf(text, 'ca') + 2;
  items = await request('textDocument/completion', position(text, cursor));
  assert(items.some(x => x.label === 'catch'), `catch missing from ${items.map(x=>x.label).slice(0,30)}`);
  cursor = indexOf(text, '    ca') + 4;
  items = await request('textDocument/completion', position(text, cursor));
  for (const keyword of ['try','catch','defer','errdefer','fail','scope','fork','all','race','race_ok','with_timeout','quote']) {
    assert(items.some(x => x.label === keyword), `${keyword} missing from block keywords`);
  }
  console.log('Keyword completion OK');

  // Malformed/incomplete buffers must never crash or stall the server.
  const malformed = [
    '', 'namespace', 'namespace regress\npub fn f() {', 'let s = "unterminated',
    'let s = """unterminated\n  spaces', 'pub fn f(x: Vec<Vec<Option<u64>>>) {}',
    'pub fn f() { } // comment', '/* block */', 'let s = "🚀 ${x}"', '}}}}',
    'pub fn f() { let x = foo(1, "a, b" }',
  ];
  for (const src of malformed) {
    await change(src);
    for (const [method, extra] of [
      ['textDocument/completion', {textDocument:{uri},position:{line:0,character:0}}],
      ['textDocument/inlayHint', {textDocument:{uri},range:{start:{line:0,character:0},end:{line:100,character:0}}}],
      ['textDocument/semanticTokens/full', {textDocument:{uri}}],
      ['textDocument/formatting', {textDocument:{uri},options:{tabSize:4,insertSpaces:true}}],
      ['textDocument/codeAction', {textDocument:{uri},range:{start:{line:0,character:0},end:{line:0,character:0}},context:{diagnostics:[]}}],
      ['textDocument/references', {textDocument:{uri},position:{line:0,character:0},context:{includeDeclaration:true}}],
    ]) {
      await request(method, extra);
    }
  }
  await change('namespace regress\npub fn main() {}\n');
  assert(Array.isArray(await request('textDocument/completion', {textDocument:{uri},position:{line:1,character:19}})));
  console.log('Malformed buffer resilience OK');
  console.log('PASS');
} finally {
  clearTimeout(timer);
  send('shutdown', null);
  send('exit', null);
  child.stdin.end();
  await Promise.race([exit, new Promise(r => setTimeout(r, 1000))]);
  if (child.exitCode == null) child.kill();
}
