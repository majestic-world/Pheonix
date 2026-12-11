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
  const remote = join(profile, 'origin.git'), receiver = join(profile, 'main-worktree');
  const git = (cwd, ...args) => execFileSync('git', args, { cwd, env, windowsHide: true, encoding: 'utf8', stdio: 'pipe' }).trim();
  const until = async (check, description) => {
    const deadline = Date.now() + 10000;
    do { const result = await check(); if (result) return result; await delay(80); } while (Date.now() < deadline);
    throw new Error(description);
  };
  let app, win, failure;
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
    git(profile, 'init', '--bare', '-b', 'release', remote);
    git(root, 'remote', 'add', 'origin', remote);
    git(root, 'push', '-u', 'origin', 'main:release');
    git(root, 'push', 'origin', 'main:dev');
    git(root, 'worktree', 'add', receiver, 'main');
    git(root, 'symbolic-ref', 'refs/heads/alias', 'refs/heads/main');
    git(root, 'branch', 'temporary', 'main');
    await writeFile(join(prefs, 'projects.json'), JSON.stringify({
      folders:[subdir], current:subdir, claude_limits:false, codex_limits:false,
    }));
    app = spawn(resolve(executable), [], { cwd:subdir, env:{...env, GIT_DIR:join(foreign,'.git'), GIT_WORK_TREE:foreign}, stdio:'ignore' });
    const record = await until(async () => (await computer.windows({title:'Phoenix IDE'})).find(w => w.pid === app.pid), 'Phoenix window missing');
    win = await computer.window(record.id);
    const click = async (role, title) => {
      const element = await until(async () => (await win.find({role,title})).find(e => e.title === title), `Missing: ${title}`);
      await element.click();
    };
    const open = async () => { await click('button', 'Mais ações do Git'); await click('menuitem', 'Merge local…'); };
    await click('button','Git'); await open();
    // Crossing the end of the tab order must leave Escape attached to the modal.
    for (let i = 0; i < 4; i++) await win.press('tab');
    await win.press('escape');
    await until(async () => !(await win.ax()).includes('window "Merge local"'), 'Escape did not dismiss the form');
    assert.equal(git(root,'rev-parse','main'), old);
    await open();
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
    await until(async () => (await win.ax()).includes('Fazer push'), 'Optional push is missing');
    await click('button','OK');
    assert.equal(git(remote,'rev-parse','refs/heads/release'), old, 'OK must not push');
    await open(); await click('button','Destino: Escolher branch');
    await click('menuitem','main'); await click('button','Verificar e fazer merge');
    await until(async () => (await win.ax()).includes('main já contém os commits de dev.'), 'Repeat merge result did not appear');
    const hook = join(root, '.git', 'hooks', 'pre-push');
    await writeFile(hook, '#!/bin/sh\necho Envio recusado no teste >&2\nexit 1\n', {mode:0o755});
    await click('button','Fazer push');
    await until(async () => (await win.ax()).includes('Envio recusado no teste'), 'Push error was not shown in the result modal');
    assert.equal(git(remote,'rev-parse','refs/heads/release'), old);
    await rm(hook);
    await click('button','Fazer push');
    await until(() => git(remote,'rev-parse','refs/heads/release') === git(root,'rev-parse','main'), 'Target upstream did not receive the merge');
    await until(async () => !(await win.ax()).includes('Fazer push'), 'Completed push action did not clear');
    await click('button','OK');
    assert.equal(git(root,'branch','--show-current'), 'dev');
    assert.equal(git(receiver,'branch','--show-current'), 'main');
    assert.equal(git(remote,'rev-parse','refs/heads/dev'), old, 'Source branch was pushed');
    assert.equal(git(root,'rev-parse','main'), git(root,'rev-parse','dev'));
    assert.equal(git(foreign,'show-ref'), unrelated);
    return 'Merge via modal: Escape, target validation, OK without push, optional push, failure and retry, no checkout switch';
  } catch (error) {
    failure = error;
    if (win) {
      try { error.message += `\n${await win.ax()}`; } catch { /* The fixture may have exited. */ }
    }
    throw error;
  } finally {
    if (app && app.exitCode === null && app.signalCode === null) {
      const exited = new Promise(resolve => app.once('exit',resolve));
      try {
        execFileSync('taskkill.exe', ['/PID', String(app.pid), '/T', '/F'], {windowsHide:true, stdio:'pipe'});
      } catch (error) {
        if (app.exitCode === null && app.signalCode === null && !app.kill()) throw error;
      }
      await exited;
    }
    try { await rm(profile,{recursive:true,force:true,maxRetries:12,retryDelay:150}); }
    catch (error) { if (!failure) throw error; failure.message += `\nCleanup: ${error.message}`; }
  }
}
