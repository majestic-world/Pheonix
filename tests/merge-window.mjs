import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { gitEnvironment } from './git-environment.mjs';

// Run the real menu and confirm the resulting refs with an independent Git child.
// The IDE inherits a foreign Git environment, but the project is a subfolder of dev.
export async function verifyMerge(computer, executable) {
  const profile = await mkdtemp(join(tmpdir(), 'PhoenixMergeUI-'));
  const env = gitEnvironment(profile), root = join(profile, 'project'), subdir = join(root, 'sub');
  const foreign = join(profile, 'unrelated');
  const git = (cwd, ...args) => execFileSync('git', args, { cwd, env, windowsHide: true, encoding: 'utf8', stdio: 'pipe' }).trim();
  const until = async (check, description) => {
    const deadline = Date.now() + 10000;
    do { const result = await check(); if (result) return result; await delay(80); } while (Date.now() < deadline);
    throw new Error(description);
  };
  let app;
  try {
    const prefs = join(profile, 'Phoenix IDE');
    await Promise.all([mkdir(subdir, {recursive:true}), mkdir(foreign), mkdir(prefs)]);
    for (const dir of [root, foreign]) {
      git(dir, 'init', '-b', 'main');
      git(dir, 'config', 'user.name', 'Merge Test'); git(dir, 'config', 'user.email', 'merge@example.invalid');
      git(dir, 'commit', '--allow-empty', '-m', 'base'); git(dir, 'switch', '-c', 'dev');
      git(dir, 'commit', '--allow-empty', '-m', 'incoming');
    }
    const old = git(root, 'rev-parse', 'main'), unrelated = git(foreign, 'show-ref');
    git(root, 'symbolic-ref', 'refs/heads/alias', 'refs/heads/main');
    git(root, 'branch', 'temporary', 'main');
    await writeFile(join(prefs, 'projects.json'), JSON.stringify({folders:[subdir], current:subdir}));
    app = spawn(resolve(executable), [], { cwd:subdir, env:{...env, GIT_DIR:join(foreign,'.git'), GIT_WORK_TREE:foreign}, stdio:'ignore' });
    const record = await until(async () => (await computer.windows({title:'Phoenix IDE'})).find(w => w.pid === app.pid), 'Phoenix window missing');
    const win = await computer.window(record.id);
    const click = async (role, title) => {
      const element = await until(async () => (await win.find({role,title})).find(e => e.title === title), `Missing: ${title}`);
      await element.click();
    };
    const open = async () => { await click('button', 'Mais ações do Git'); await click('menuitem', 'Merge local…'); };
    await click('button','Git'); await open();
    // Crossing both ends must leave Escape attached to the modal, not the workspace.
    for (const key of ['tab','tab','tab','tab','shift+tab','shift+tab','shift+tab','shift+tab']) await win.press(key);
    await win.press('escape');
    await until(async () => !(await win.ax()).includes('window "Merge local"'), 'Escape did not dismiss the form');
    assert.equal(git(root,'rev-parse','main'), old);
    await win.press('enter');
    await click('menuitem','Merge local…');
    await click('button','Destino: Escolher branch');
    await click('menuitem','temporary');
    git(root,'branch','-D','temporary');
    await until(async () => {
      const tree = await win.ax();
      return tree.includes('Destino: Escolher branch') && tree.includes('Verificar e fazer merge') &&
        tree.split('\n').some(line => line.includes('Verificar e fazer merge') && line.includes('(disabled)'));
    }, 'Removed destination stayed selected');
    await click('button','Destino: Escolher branch');
    const choices = await win.ax(); assert.ok(!choices.includes('menuitem "alias"'));
    await click('menuitem','main'); await click('button','Verificar e fazer merge');
    await until(() => git(root,'rev-parse','main') !== old, 'Selected target did not advance');
    await until(async () => (await win.ax()).includes('Merge local concluído: dev → main.'), 'Merge result was not shown');
    await click('button','Fechar resultado do merge');
    assert.equal(git(root,'branch','--show-current'), 'dev');
    assert.equal(git(root,'rev-parse','main'), git(root,'rev-parse','dev'));
    assert.equal(git(foreign,'show-ref'), unrelated);
    return 'Merge via modal: Escape, alias filtering, active subfolder, inherited foreign environment and target ref verified';
  } finally {
    if (app && app.exitCode === null && app.signalCode === null) {
      const exited = new Promise(resolve => app.once('exit',resolve)); app.kill(); await exited;
    }
    await rm(profile,{recursive:true,force:true,maxRetries:12,retryDelay:150});
  }
}
