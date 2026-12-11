import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rename, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { pressButton } from './window-controls.mjs';
import { gitEnvironment } from './git-environment.mjs';

// Operate Phoenix through its window and check the resulting index independently.
export async function verifyIndex(computer, executable) {
  const profile = await mkdtemp(join(tmpdir(), 'Phoenix review '));
  const env = gitEnvironment(profile);
  const root = join(profile, 'repo');
  await mkdir(root);
  const git = (...args) => execFileSync('git', args, { cwd: root, env, windowsHide: true, encoding: 'utf8' }).trimEnd();
  git('init','-b','main');git('config','user.name','Phoenix test');git('config','user.email','test@example.invalid');git('config','commit.gpgsign','false');
  const original = join(root, 'old.js'), renamed = join(root, 'renamed.js');
  const first = 'const version = "first";', second = 'const version = "second";', third = 'const version = "third";';
  await writeFile(original, first+'\n');git('add','old.js');await writeFile(original,second+'\n');
  const app = spawn(executable, [], { cwd:root, env, stdio:'ignore' });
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

// Verify the filesystem watcher from the user's surface, before and after git init.
export async function verifyWorkspaceChanges(computer, executable) {
  const profile = await mkdtemp(join(tmpdir(), 'Phoenix watcher '));
  const env = gitEnvironment(profile);
  const root = join(profile, 'repo');
  const settings = join(profile, 'Phoenix IDE');
  let app;
  try {
    await Promise.all([mkdir(settings), mkdir(join(root, 'nested'), { recursive: true })]);
    await writeFile(join(settings, 'projects.json'), JSON.stringify({ folders: [root], current: root, inspector_mode: 'split' }));
    await writeFile(join(root, 'nested', 'old.txt'), 'first');
    app = spawn(executable, [], { cwd: root, env, stdio: 'ignore' });
    const deadline = Date.now() + 10000;
    let fixture;
    while (!(fixture = (await computer.windows({ title: 'Phoenix IDE' })).find(w => w.pid === app.pid))) {
      assert.ok(Date.now() < deadline, 'Isolated Phoenix window did not open');
      await sleep(100);
    }
    const win = await computer.window(fixture.id);
    const seen = async (title, present = true) => {
      const end = Date.now() + 12000;
      while ((await win.find({ role: 'button', title })).some(b => b.title === title) !== present) {
        assert.ok(Date.now() < end, `${title}: expected presence=${present}`);
        await sleep(100);
      }
    };
    await seen('Iniciar repositório');
    await pressButton(win, 'nested');
    await seen('old.txt');
    await pressButton(win, 'nested');
    await rename(join(root, 'nested', 'old.txt'), join(root, 'nested', 'new.txt'));
    await writeFile(join(root, 'created-outside.txt'), 'outside');
    await seen('created-outside.txt');
    await seen('new.txt', false);
    await pressButton(win, 'nested');
    await seen('new.txt');
    await seen('old.txt', false);
    const git = (...args) => execFileSync('git', args, { cwd: root, env, windowsHide: true, stdio: 'pipe' });
    git('init', '-b', 'main');
    git('-c', 'user.name=Phoenix test', '-c', 'user.email=test@example.invalid', '-c', 'commit.gpgsign=false', 'commit', '--allow-empty', '-m', 'initial');
    await seen('Iniciar repositório', false);
    const linked = join(profile, 'linked');
    git('worktree', 'add', '-b', 'linked', linked);
    await seen('Abrir: linked (linked)');
    git('worktree', 'remove', linked);
    await seen('Abrir: linked (linked)', false);
    return 'Explorer updated without Git; collapsed folder refreshed on reopen; external worktree creation and removal updated the rail';
  } finally {
    if (app && app.exitCode === null && app.signalCode === null) {
      const exited = new Promise(resolve => app.once('exit', resolve));
      app.kill();
      await exited;
    }
    await rm(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
}

// Hold a real local push until both the next write and the project switch have happened.
export async function verifyParkedGitQueue(computer, executable, { switchBranch = false } = {}) {
  const profile = await mkdtemp(join(tmpdir(), 'Phoenix Git queue '));
  const env = gitEnvironment(profile);
  const a = join(profile, 'Alpha'), b = join(profile, 'Beta');
  const sub = join(a, 'Console');
  const prefs = join(profile, 'Phoenix IDE'), origin = join(profile, 'origin.git');
  const git = (cwd, ...args) => execFileSync('git', args, { cwd, env, windowsHide: true, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).replaceAll('\r\n', '\n').trimEnd();
  const release = join(a, '.git', 'release-push');
  const until = async (check, message) => {
    const end = Date.now() + 12000;
    while (!await check()) {
      assert.ok(Date.now() < end, message);
      await sleep(100);
    }
  };
  let app, primary;
  try {
    await Promise.all([a, b, prefs].map(path => mkdir(path)));
    await mkdir(sub);
    git(profile, 'init', '--bare', '-b', 'main', origin);
    git(a, 'init', '-b', 'main');
    const hooks = join(a, '.git', 'hooks');
    await mkdir(hooks, { recursive: true });
    git(a, 'config', 'core.hooksPath', hooks.replaceAll('\\', '/'));
    git(a, '-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', '-c', 'commit.gpgsign=false', 'commit', '--allow-empty', '-qm', 'initial');
    git(a, 'remote', 'add', 'origin', origin);
    git(b, 'init', '-b', 'main');
    if (switchBranch) git(a, 'branch', 'queued-branch');
    await Promise.all([
      writeFile(join(a, 'selected.txt'), 'Alpha edit'),
      writeFile(join(a, 'vanishing.txt'), 'edit queued for preparation'),
      writeFile(join(a, 'other.txt'), 'selected from the subfolder'),
      writeFile(join(b, 'selected.txt'), 'Beta edit'),
      writeFile(join(prefs, 'projects.json'), JSON.stringify({
        folders: [a, sub, b], current: a, inspector_mode: 'git', claude_limits: false, codex_limits: false,
      })),
      writeFile(join(hooks, 'pre-push'), [
        '#!/bin/sh',
        'dir=$(git rev-parse --absolute-git-dir) || exit 1',
        'printf waiting > "$dir/push-started" || exit 1',
        'n=0',
        'while [ "$n" -lt 180 ]; do',
        '  [ ! -f "$dir/release-push" ] || exit 0',
        '  n=$((n+1)); sleep 1',
        'done',
        'exit 1',
        '',
      ].join('\n'), { mode: 0o755 }),
    ]);
    assert.equal(git(a, 'ls-files'), '', 'The initial commit must have an empty tree');
    app = spawn(executable, [], { cwd: a, env, stdio: 'ignore' });
    let fixture;
    await until(async () => (fixture = (await computer.windows({ title: 'Phoenix IDE' })).find(w => w.pid === app.pid)), 'Isolated Phoenix window did not open');
    const win = await computer.window(fixture.id);
    const openProject = async name => {
      const label = `Abrir: ${name}`;
      let row;
      await until(async () => {
        for (const title of [label, `${label} (main)`]) {
          row = (await win.find({ role: 'button', title })).find(e => e.title === title);
          if (row) return true;
        }
        return false;
      }, `Project row did not appear: ${name}`);
      await row.click();
    };
    const get = async (title, role) => {
      let item;
      await until(async () => {
        item = (await win.find(role ? { title, role } : { title })).find(e => e.title === title);
        return item;
      }, `Missing accessible control: ${title}`);
      return item;
    };
    const stageFromMenu = async file => {
      // A left click opens the diff, not the stage action. Use the row's context
      // menu directly; its Preparar item does not depend on hover or selection.
      const row = await get(`Alteração: ${file}`, 'button');
      const shot = await win.screenshot({ silent: true });
      assert.ok(!shot.covered, 'Uncover the isolated Phoenix window before this scenario');
      const rect = await row.bounds(), bounds = win.bounds;
      assert.ok(rect.width > 0 && rect.height > 0, `Git row is not laid out: ${file}`);
      const x = Math.round((rect.x + rect.width / 2 - bounds.x) * shot.width / bounds.width);
      const y = Math.round((rect.y + rect.height / 2 - bounds.y) * shot.height / bounds.height);
      await win.click(x, y, { button: 'right' });
      await (await get('Preparar')).click();
      await get(`Preparada: ${file}`, 'button');
    };
    await pressButton(win, 'Publicar branch');
    await until(async () => (await readFile(join(a, '.git', 'push-started'), 'utf8').catch(() => '')) === 'waiting', 'The local push did not reach its hook');
    assert.equal((await get('Publicar branch', 'button')).enabled, false);
    assert.doesNotMatch(await win.ax(), /Publicando branch|Enviando commits/);
    if (switchBranch) {
      await pressButton(win, 'Trocar de branch');
      await (await get('queued-branch')).click();
      await openProject('Beta');
      assert.equal(git(a, 'branch', '--show-current'), 'main');
      await writeFile(release, '');
      await until(() => git(a, 'branch', '--show-current') === 'queued-branch', 'The parked checkout did not switch branches');
      await get('Abrir: Alpha (queued-branch)', 'button');
      return 'A switch queued behind a local push refreshes the parked project rail without activating its tab';
    }
    await stageFromMenu('vanishing.txt');
    await pressButton(win, 'Mais opções de commit');
    await (await get('Commit amend')).click();
    await pressButton(win, 'Mais ações do Git');
    assert.equal((await get('Merge local…', 'menuitem')).enabled, false,
      'Opening merge must not take the modal reserved for the queued amend');
    await win.press('escape');
    await rm(join(a, 'vanishing.txt'));
    await stageFromMenu('selected.txt');
    await openProject('Console');
    await until(async () => (await win.ax()).includes('Preparada: selected.txt'), 'The subfolder did not inherit its checkout queue');
    await stageFromMenu('other.txt');
    await openProject('Beta');
    await until(async () => (await win.ax()).includes('Alteração: selected.txt'), 'Beta did not become the inspected project');
    assert.equal(git(a, 'ls-files'), '', 'Stage must still be waiting for the push');
    await writeFile(release, '');
    await until(() => git(a, 'diff', '--cached', '--name-only') === 'other.txt\nselected.txt', 'The parked checkout lost a pending stage');
    assert.equal(git(b, 'ls-files'), '', 'The queued stage must not act on the current project');
    await openProject('Console');
    await until(async () => (await win.ax()).includes('Preparada: selected.txt'), 'Returning did not show the completed write');
    await until(async () => (await win.ax()).includes('Commit cancelado: uma operação anterior do Git falhou.'), 'The failed preparation did not cancel the dependent amend or its result was lost');
    assert.equal(git(a, 'rev-parse', 'HEAD'), git(a, 'rev-parse', 'origin/main'), 'A failed preparation must not rewrite the pushed HEAD');
    return 'Failed preparation cancels the dependent amend; independent writes finish in the parked repository and the failure remains visible on return';
  } catch (error) {
    primary = error;
    try {
      const fixture = app?.pid && (await computer.windows({ title: 'Phoenix IDE' })).find(w => w.pid === app.pid);
      if (fixture) error.message += `\n${await (await computer.window(fixture.id)).ax()}`;
    } catch (captureError) {
      error.message += `\nCould not capture the fixture window: ${captureError.message}`;
    }
    throw error;
  } finally {
    const cleanupErrors = [];
    const attempt = async fn => {
      try { await fn(); } catch (error) { cleanupErrors.push(error); }
    };
    if (app?.pid) {
      await attempt(async () => {
        await writeFile(release, '');
        if (await readFile(join(a, '.git', 'push-started'), 'utf8').catch(() => '')) {
          await until(() => {
            try { return git(a, 'rev-parse', '--verify', '--quiet', 'refs/remotes/origin/main'); }
            catch (error) { if (error.status === 1) return false; throw error; }
          }, 'The fixture push did not finish after releasing its hook');
        }
      });
      await attempt(async () => {
        const exited = () => app.exitCode !== null || app.signalCode !== null;
        if (exited()) return;
        // Killing only Phoenix strands any Git/hook children with a cwd in the
        // fixture on Windows. Target this test's spawned PID and its own tree.
        try {
          execFileSync('taskkill.exe', ['/PID', String(app.pid), '/T', '/F'], { windowsHide: true, stdio: 'pipe' });
        } catch (error) {
          if (!exited() && !app.kill()) throw error;
        }
        await until(exited, 'The fixture Phoenix process did not exit');
      });
    }
    await attempt(() => rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 150 }));
    if (cleanupErrors.length) {
      const detail = `Fixture cleanup (${profile}): ${cleanupErrors.map(e => e.message).join('; ')}`;
      if (primary) primary.message += `\n${detail}`;
      else throw new AggregateError(cleanupErrors, detail);
    }
  }
}
