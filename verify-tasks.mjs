// Expand the Zed tab stops using their defaults, then compile an isolated package.
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import assert from 'node:assert/strict';

const json = path => JSON.parse(readFileSync(new URL(path, import.meta.url), 'utf8'));
const tasks = json('./tasks.json');
const snippets = Object.values(json('./snippets/blood.json'));
const snippet = prefix => {
  const {body} = snippets.find(s => s.prefix === prefix);
  return (Array.isArray(body) ? body.join('\n') : body)
    .replace(/\$\{\d+:([^}]*)\}/g, '$1').replace(/\$\d+/g, '');
};
const cwd = mkdtempSync(join(tmpdir(),'blood-zed-tasks-'));
try {
  writeFileSync(join(cwd,'package.blood'), `Package {
    name: "app"
    version: "0.1.0"
    entry: "app.main"
}\n`);
  const source = [snippet('ns'),snippet('main').replace(/\s*}$/,`\n    ${snippet('out')}\n}`),
    snippet('fn'),snippet('test'),snippet('struct'),snippet('enum').replace('Name','Choice'),
    `priv fn loops() { ${snippet('for')} }`,
    `priv fn unwrap(value: Option<u64>) -> u64 { ${snippet('match')} }`].join('\n\n');
  writeFileSync(join(cwd,'main.blood'),source+'\n');
  execFileSync('blood',['check'],{cwd,stdio:'inherit'});
  for (const {label,command, cwd:directory} of tasks) {
    assert.equal(directory,'$ZED_DIRNAME');
    const parts = command.replaceAll('$ZED_WORKTREE_ROOT',cwd).split(' ');
    const [binary,verb,...args] = parts;
    assert.equal(binary,'blood');
    assert(['build','run','test'].includes(verb));
    console.log(label);
    execFileSync(binary,[verb,...args],{cwd,stdio:'inherit'});
  }
  console.log(`PASS: ${snippets.length} snippets and ${tasks.length} tasks`);
} finally {
  rmSync(cwd,{recursive:true,force:true});
}
