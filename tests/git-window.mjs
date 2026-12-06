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
  const original = join(root, 'old.txt'), renamed = join(root, 'renamed.txt');
  await writeFile(original, 'first\n');git('add','old.txt');await writeFile(original,'second\n');
  const app = spawn(executable, [], { cwd:root, env:{...process.env, LOCALAPPDATA:profile}, stdio:'ignore' });
  const window = await computer.window({app:executable, title:'Phoenix IDE', wait:8000});
  assert.equal(window.pid,app.pid,'Test needs its own Phoenix window');
  const expect = async text => {const end=Date.now()+12000;while(!(await window.expect(text))){assert.ok(Date.now()<end,text);await sleep(100)}};
  try {
    await pressButton(window,'Git');
    await pressButton(window,'Preparada: old.txt');await pressButton(window,'Despreparar');
    await expect('old.txt aparece somente nas alterações não preparadas');assert.equal(git('ls-files'),'');assert.equal(await readFile(original,'utf8'),'second\n');
    git('add','old.txt');git('commit','-m','initial');git('mv','old.txt','renamed.txt');await writeFile(renamed,'third\n');
    await pressButton(window,'Alteração: renamed.txt');await expect('O diff contém third');await pressButton(window,'Preparar');
    await expect('renamed.txt aparece apenas nas alterações preparadas');assert.equal(git('show',':renamed.txt'),'third');assert.equal(git('diff','--name-only'),'');
    await writeFile(join(root,'bin.dat'),Buffer.from([0,1,2,3]));await expect('bin.dat aparece automaticamente nas alterações');
    return {verified:['unborn index unstage preserves newer edits','RM worktree side stages new content','external index and working-tree refresh'],fixture:root};
  } finally {
    const [button]=await window.find({role:'button',title:'Fechar'});await button.press();app.unref();
  }
}
