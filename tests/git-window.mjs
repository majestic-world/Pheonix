import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdtemp, writeFile, readFile, mkdir } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { pressButton } from './window-controls.mjs';

// Operate Phoenix through its window and check the resulting index independently.
export async function verifyIndex(computer, executable) {
  const profile = await mkdtemp(join(tmpdir(), 'Phoenix review '));
  const root = join(profile, 'repo');
  await mkdir(root);
  const git = (...args) => execFileSync('git', args, { cwd: root, windowsHide: true, encoding: 'utf8' }).trimEnd();
  git('init','-b','main');git('config','user.name','Phoenix test');git('config','user.email','test@example.invalid');git('config','commit.gpgsign','false');
  const original = join(root, 'old.js'), renamed = join(root, 'renamed.js');
  const first = 'const version = "first";', second = 'const version = "second";', third = 'const version = "third";';
  await writeFile(original, first+'\n');git('add','old.js');await writeFile(original,second+'\n');
  const app = spawn(executable, [], { cwd:root, env:{...process.env, LOCALAPPDATA:profile}, stdio:'ignore' });
  const window = await computer.window({app:executable, title:'Phoenix IDE', wait:8000});
  assert.equal(window.pid,app.pid,'Test needs its own Phoenix window');
  const waitTree = async (check, description) => {
    const end = Date.now()+12000;
    while (!check(await window.ax())) {assert.ok(Date.now()<end,description);await sleep(100)}
  };
  const comparison = (tree, old, current) => tree.includes('group "Comparação Git"') &&
    tree.includes('textarea "Diff for ') && tree.includes('listitem "Depois"') &&
    tree.includes('listitem "Antes"') === Boolean(old) && (!old || tree.includes(old)) && tree.includes(current);
  try {
    await pressButton(window,'Git');
    await pressButton(window,'Preparada: old.js');
    await waitTree(t=>comparison(t,null,'first') && !t.includes('second') && t.includes('Alteração: old.js'),'staged addition must show only the index, with Git still visible');
    await pressButton(window,'Alteração: old.js');
    await waitTree(t=>comparison(t,'first','second'),'worktree comparison must show index and current text');
    await pressButton(window,'Alteração: old.js');
    const tabs=(await window.find({role:'button',title:'Comparação: old.js'})).map(e=>e.title);
    assert.deepEqual(tabs.sort(),['Comparação: old.js (diff do índice)','Comparação: old.js (diff)'].sort());
    await pressButton(window,'Preparada: old.js');await pressButton(window,'Despreparar: old.js');
    await waitTree(t=>t.includes('Alteração: old.js')&&!t.includes('Preparada: old.js'),'unstaged row');assert.equal(git('ls-files'),'');assert.equal(await readFile(original,'utf8'),second+'\n');
    await pressButton(window,'Alteração: old.js');await waitTree(t=>comparison(t,null,'second'),'untracked addition must show one column');
    git('add','old.js');git('commit','-m','initial');git('mv','old.js','renamed.js');await writeFile(renamed,third+'\n');
    await pressButton(window,'Alteração: renamed.js');await waitTree(t=>comparison(t,'second','third'),'renamed worktree diff');await pressButton(window,'Preparar: renamed.js');
    await waitTree(t=>t.includes('Preparada: renamed.js')&&!t.includes('Alteração: renamed.js'),'stage renamed.js');assert.equal(git('show',':renamed.js'),third);assert.equal(git('diff','--name-only'),'');
    await writeFile(join(root,'bin.dat'),Buffer.from([0,1,2,3]));await waitTree(t=>t.includes('Alteração: bin.dat'),'automatic working-tree refresh');
    return {verified:['unborn index unstage preserves newer edits','RM worktree side stages new content','external index and working-tree refresh'],fixture:root};
  } finally {
    const [button]=await window.find({role:'button',title:'Fechar'});await button.press();app.unref();
  }
}
