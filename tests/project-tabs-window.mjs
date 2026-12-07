import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { link, lstat, mkdir, mkdtemp, readFile, rename, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pressButton } from './window-controls.mjs';
import { gitEnvironment } from './git-environment.mjs';

async function until(check, description) {
  const end = Date.now() + 12000;
  do { if (await check()) return; await delay(100); } while (Date.now() < end);
  assert.fail(description);
}

export async function verifyProjectTabs(computer, executable) {
  const profile = await mkdtemp(join(tmpdir(), 'Phoenix tabs '));
  const a = join(profile, 'Alpha'), b = join(profile, 'Beta');
  await Promise.all([a,b,join(profile,'Phoenix IDE')].map(p => mkdir(p)));
  await Promise.all([writeFile(join(a,'notes.txt'),'Alpha document contents\n'),writeFile(join(b,'notes.txt'),'Beta document contents\n'),writeFile(join(profile,'Phoenix IDE','projects.json'),JSON.stringify({folders:[a,b],current:a}))]);
  const app = spawn(executable,[],{cwd:a,env:gitEnvironment(profile),stdio:'ignore'});
  app.unref();
  const win = await computer.window({app:executable,title:'Phoenix IDE',wait:8000});
  assert.equal(win.pid,app.pid);
  const click = name => pressButton(win,name);
  const count = async name => (await win.find({role:'button',title:name})).filter(e=>e.title===name).length;
  const prompt = () => until(()=>win.expect('The central terminal shows an interactive PowerShell PS prompt ending in >'),'PowerShell did not open');
  const command = async text => {await win.type(text);await win.press('enter')};
  const marker = async (dir,file,expected) => until(async()=> (await readFile(join(dir,file),'utf8').catch(()=>''))===expected,'Wrong terminal or directory: '+file);
  try {
    await win.press('ctrl+t');await prompt();await command("[IO.File]::WriteAllText('from-shell.txt',(Get-Location).Path)");await marker(a,'from-shell.txt',a);
    await win.press('ctrl+shift+t');await prompt();await command("$tabMarker='original'; [IO.File]::WriteAllText('first.txt',(Get-Location).Path)");await marker(a,'first.txt',a);
    await click('notes.txt');await until(()=>win.expect('Alpha document contents is visible in the main center panel, separate from the right file tree'),'File did not open in the center');
    await click('notes.txt');assert.equal(await count('Arquivo: notes.txt'),1);
    await win.press('ctrl+t');await prompt();await command("[IO.File]::WriteAllText('second.txt',(Get-Location).Path)");await marker(a,'second.txt',a);
    await click('Arquivo: notes.txt');await click('Abrir: Beta');await until(async()=>await count('Arquivo: notes.txt')===0,'File tab leaked to Beta');assert.equal(await count('Sessão 1: PowerShell'),0);
    await click('notes.txt');await until(()=>win.expect('Beta document contents is visible in the main center panel'),'Wrong document in Beta');
    const [filter] = await win.find({role:'textfield',title:'Filtrar nas pastas abertas'});await filter.click();await win.press('ctrl+t');await prompt();await command("[IO.File]::WriteAllText('cwd.txt',(Get-Location).Path)");await marker(b,'cwd.txt',b);
    await click('Abrir: Alpha');await until(()=>win.expect('Alpha document contents is visible in the main center panel'),'Active file tab not restored');
    await click('Sessão 2: PowerShell');await command("[IO.File]::WriteAllText('restored.txt',$tabMarker)");await marker(a,'restored.txt','original');
    await click('Fechar aba 3');await until(async()=>await count('Arquivo: notes.txt')===0,'Closing the inactive document did not remove it');
    await click('Abrir: Beta');await prompt();assert.equal(await count('Arquivo: notes.txt'),1);
    await click('Nova aba PowerShell');await prompt();await command("[IO.File]::WriteAllText('plus.txt',(Get-Location).Path)");await marker(b,'plus.txt',b);
    return 'Two isolated projects, Ctrl+T from the chooser, document and filter, Ctrl+Shift+T from the shell, +, duplicate-file reuse, inactive close and live shell restoration';
  } finally {
    const [close]=await win.find({role:'button',title:'Fechar'});await close.press();
    await pressButton(win,'Sair e encerrar');
  }
}

async function fixtureControls(computer, pid) {
  let fixture;
  await until(async () => {
    fixture = (await computer.windows({ title: 'Phoenix IDE' })).find(w => w.pid === pid);
    return fixture;
  }, 'Isolated Phoenix window did not open');
  const win = await computer.window(fixture.id);
  const get = async (title, role) => {
    let node;
    await until(async () => {
      node = (await win.find(role ? { title, role } : { title })).find(e => e.title === title);
      return node;
    }, `Missing accessible control: ${title}`);
    return node;
  };
  const center = async node => {
    const shot = await win.screenshot({ silent: true });
    assert.ok(!shot.covered, 'Uncover the isolated Phoenix window before this scenario');
    const r = await node.bounds(), w = win.bounds;
    assert.ok(r.width > 0 && r.height > 0, 'Control must be laid out');
    return [
      Math.round((r.x + r.width / 2 - w.x) * shot.width / w.width),
      Math.round((r.y + r.height / 2 - w.y) * shot.height / w.height),
    ];
  };
  return { win, get, center };
}

async function closeFixture(app, profile) {
  if (app && app.exitCode === null && app.signalCode === null) {
    const exited = new Promise(resolve => app.once('exit', resolve));
    app.kill();
    await exited;
  }
  await rm(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
}

export async function verifyProjectSafety(computer, executable) {
  const profile = await mkdtemp(join(tmpdir(), 'Phoenix project safety '));
  const repo = join(profile, 'repo'), linked = join(profile, 'linked');
  const registered = join(linked, 'component'), draft = join(registered, 'draft.txt');
  const settings = join(profile, 'Phoenix IDE');
  const launcher = join(profile, 'short-launcher.cmd'), worker = join(profile, 'worker.pid');
  const env = gitEnvironment(profile);
  const git = (cwd, ...args) => execFileSync('git', args, { cwd, env, windowsHide: true, encoding: 'utf8' }).trim();
  const original = 'Tracked text on disk', edited = 'Draft survives both removal attempts';
  let app;
  try {
    await Promise.all([mkdir(settings), mkdir(join(repo, 'component'), { recursive: true })]);
    git(repo, 'init', '--template=', '-b', 'main');
    await writeFile(join(repo, 'component', 'draft.txt'), original);
    git(repo, 'add', '--', 'component/draft.txt');
    git(repo, '-c', 'user.name=Phoenix test', '-c', 'user.email=test@example.invalid', 'commit', '-m', 'fixture');
    git(repo, 'worktree', 'add', '-b', 'safety', linked);
    await writeFile(launcher, [
      '@echo off',
      `start "" /b "%SystemRoot%\\System32\\WindowsPowerShell\\v1.0\\powershell.exe" -NoProfile -NonInteractive -Command "[IO.File]::WriteAllText('${worker.replaceAll("'", "''")}', [string]$PID); Start-Sleep -Seconds 120"`,
      'exit /b %errorlevel%',
    ].join('\r\n'));
    await writeFile(join(settings, 'projects.json'), JSON.stringify({
      folders: [registered], current: registered, inspector_mode: 'files', programs: [launcher],
    }));
    app = spawn(executable, [], { cwd: registered, env, stdio: 'ignore' });
    const { win, get, center } = await fixtureControls(computer, app.pid);
    const linkedRow = 'Abrir: linked (safety)';
    const warning = `Salve ou feche o arquivo com alterações não salvas antes de continuar: ${draft}`;

    // A previous Phoenix version could leave the only two copies of an ignored
    // file here. Git considers the worktree clean; the IDE must still refuse.
    const recovery = join(registered, '.phoenix-staging');
    const stem = join(recovery, '.phoenix-save-prior');
    await mkdir(recovery);
    await writeFile(join(recovery, '.gitignore'), '# Phoenix IDE private save area v1\n*\n');
    await Promise.all([
      writeFile(`${stem}.target`, Buffer.from('.env', 'utf16le')),
      writeFile(`${stem}.original`, 'old fixture value'),
      writeFile(`${stem}.draft`, 'new fixture value'),
    ]);
    assert.equal(git(linked, 'status', '--porcelain'), '');
    await pressButton(win, 'Abrir: repo (main)');
    await win.move(...await center(await get(linkedRow, 'button')));
    await pressButton(win, 'Remover worktree: linked');
    await pressButton(win, 'Remover');
    await until(async () => (await win.ax()).includes('Há uma recuperação pendente'), 'A clean Git status must not authorize destroying a recovery');
    assert.equal(await readFile(`${stem}.draft`, 'utf8'), 'new fixture value');
    assert.equal(await readFile(`${stem}.original`, 'utf8'), 'old fixture value');
    await rm(recovery, { recursive: true });
    await pressButton(win, 'Abrir: component');

    await pressButton(win, 'draft.txt');
    await win.click(...await center(await get('Editor de documento', 'group')));
    await win.press('ctrl+a');
    await win.type(edited);
    await get('Salvar', 'button');
    assert.equal(git(linked, 'status', '--porcelain'), '', 'Draft must not be detectable by Git');

    await pressButton(win, 'Abrir: repo (main)');
    // The removal button appears on hover. Hover the row without selecting the worktree.
    await win.move(...await center(await get(linkedRow, 'button')));
    await pressButton(win, 'Remover worktree: linked');
    await get(warning);
    assert.equal(await readFile(draft, 'utf8'), original);

    // Removing this entry, unlike removing component itself, cannot affect its target's tab.
    const shortcut = join(linked, 'component-shortcut');
    await symlink(registered, shortcut, 'junction');
    await pressButton(win, linkedRow);
    await until(async () => !(await win.find({ title: warning })).length, 'Old worktree warning did not clear');
    await win.click(...await center(await get('component-shortcut', 'button')), { button: 'right' });
    await (await get('Mover para a Lixeira')).click();
    await get('Mover para a Lixeira?');
    await pressButton(win, 'Mover para a Lixeira');
    await until(() => lstat(shortcut).then(() => false, e => e.code === 'ENOENT'), 'The junction was not recycled');
    assert.equal(await readFile(draft, 'utf8'), original);
    // Operate on the containing folder from a different tab context than the parked file.
    const folder = await get('component', 'button');
    await win.click(...await center(folder), { button: 'right' });
    await (await get('Mover para a Lixeira')).click();
    await get(warning);
    assert.equal(await readFile(draft, 'utf8'), original);

    await pressButton(win, 'Abrir: component');
    await get('Arquivo: draft.txt', 'button');
    await pressButton(win, 'Salvar');
    await until(async () => (await readFile(draft, 'utf8')) === edited, 'Restored tab did not save its original draft');

    // Only the worker remains: neither Git nor the launcher's exit status can tell
    // whether closing this tab would terminate a running process.
    // Saving removes the focused Save button. Use the tab-bar action instead of
    // assuming that a shortcut still targets a mounted focus context.
    await pressButton(win, 'Nova aba PowerShell');
    await get('Sessão 2: PowerShell', 'button');
    let pid;
    await until(async () => {
      pid = Number(await readFile(worker, 'utf8').catch(() => ''));
      return pid > 0;
    }, 'The launcher did not start its isolated worker');
    await until(() => win.expect('The selected PowerShell tab #2 shows its encerrada badge.'), 'The launcher must exit before testing the worker');
    await pressButton(win, 'Fechar aba 2');
    await get('Encerrar sessão', 'button');
    await pressButton(win, 'Cancelar');
    await pressButton(win, 'Abrir: repo (main)');
    await win.move(...await center(await get(linkedRow, 'button')));
    await pressButton(win, 'Remover worktree: linked');
    await get('Encerre as sessões desta worktree antes de removê-la.');
    await win.click(...await center(await get('Projeto: component', 'button')), { button: 'right' });
    await (await get('Remover da lista')).click();
    await get('Remover component da lista?');
    await pressButton(win, 'Cancelar');
    await win.press('alt+f4');
    await get('Sair e encerrar', 'button');
    await pressButton(win, 'Cancelar');
    process.kill(pid, 0); // Liveness only; none of the cancelled actions may kill the worker.
    return 'Parked drafts and workers survive removal; recycling a junction leaves the target and its dirty tab intact';
  } finally {
    await closeFixture(app, profile);
  }
}

export async function verifySaveCopy(computer, executable) {
  const profile = await mkdtemp(join(tmpdir(), 'Phoenix copy '));
  const root = join(profile, 'project'), notes = join(root, 'notes'), archived = join(profile, 'archive');
  const settings = join(profile, 'Phoenix IDE'), draft = join(notes, 'draft.txt');
  const original = 'Original on disk', recovered = 'Draft from a removed directory';
  let app;
  try {
    await Promise.all([mkdir(settings), mkdir(join(profile, 'Desktop')), mkdir(notes, { recursive: true })]);
    await writeFile(draft, original);
    const single = join(root, 'single.txt');
    await writeFile(single, original);
    // A second name for the same fixture file also requires safe copy publication,
    // even if this machine's volume itself supports transacted replacements.
    const alias = join(profile, 'second-name.txt');
    await link(draft, alias);
    await writeFile(join(settings, 'projects.json'), JSON.stringify({
      folders: [root], current: root, inspector_mode: 'files',
    }));
    app = spawn(executable, [], { cwd: profile, env: gitEnvironment(profile), stdio: 'ignore' });
    const { win, get, center } = await fixtureControls(computer, app.pid);
    // Reattach a cached inspector before looking up tree rows through UI Automation.
    const revealFiles = async title => {
      if (!(await win.find({ role: 'button', title })).some(row => row.title === title)) {
        await pressButton(win, 'Git');
        await pressButton(win, 'Arquivos');
      }
      await pressButton(win, title);
    };
    await revealFiles('notes');
    await pressButton(win, 'draft.txt');
    await win.click(...await center(await get('Editor de documento', 'group')));
    await win.press('ctrl+a');
    await win.type(recovered);
    await pressButton(win, 'Salvar');
    const openPicker = async () => {
      await pressButton(win, 'Salvar uma cópia');
      let picker;
      await until(async () => {
        picker = (await computer.windows({ title: 'Salvar uma cópia' }))
          .find(w => w.pid === app.pid && w.title === 'Salvar uma cópia' && w.id !== win.id);
        return picker;
      }, 'The isolated native save picker did not open');
      return computer.window(picker.id);
    };
    const exportDraft = async (destination, occupy = false) => {
      const picker = await openPicker();
      const name = (await picker.find({ role: 'textfield' }))
        .find(n => /^(file name:?|nome:|nome (?:do|de) arquivo:?)$/i.test(n.title));
      assert.ok(name, 'Missing native file-name field');
      await name.setValue(destination);
      assert.equal(await name.value(), destination);
      if (occupy) await writeFile(destination, 'A different writer', { flag: 'wx' });
      await picker.press('enter');
      if (!occupy) return;
      // If the native picker asks, only answer for our own fixture filename/PID.
      // Even its affirmative answer is not permission for Phoenix to replace bytes.
      await until(async () => {
        const owned = (await computer.windows()).filter(w => w.pid === app.pid && w.id !== win.id);
        if (!owned.length) return true;
        for (const item of owned) {
          const dialog = await computer.window(item.id);
          if (!(await dialog.ax()).includes('occupied.txt')) continue;
          const yes = (await dialog.find({ role: 'button' })).find(b => /^(yes|sim)$/i.test(b.title));
          if (yes) { await yes.click(); return true; }
        }
        return false;
      }, 'Native overwrite confirmation did not finish');
    };
    const originalIntact = async () => {
      assert.equal(await readFile(join(archived, 'draft.txt'), 'utf8'), original);
      await assert.rejects(lstat(draft), { code: 'ENOENT' });
      await get('Arquivo: draft.txt', 'button');
    };
    await (await openPicker()).press('escape');
    await get('Salvar uma cópia', 'button');
    assert.equal(await readFile(draft, 'utf8'), original);
    assert.equal(await readFile(alias, 'utf8'), original);
    // Now the parent itself disappears; keep its bytes under a different name.
    await rename(notes, archived);
    await pressButton(win, 'Salvar');
    await get('A pasta do arquivo foi removida. Salve uma cópia para conservar o rascunho.');
    assert.equal((await win.find({ role: 'button', title: 'Recriar arquivo' })).length, 0);
    await originalIntact();
    const occupied = join(profile, 'occupied.txt');
    await exportDraft(occupied, true);
    await get('O destino já existe. Nenhum arquivo foi substituído.');
    assert.equal(await readFile(occupied, 'utf8'), 'A different writer');
    await originalIntact();
    const copy = join(profile, 'recovered.txt');
    await exportDraft(copy);
    await until(async () => (await readFile(copy, 'utf8').catch(() => null)) === recovered,
      'The recovered copy must contain the unsaved editor contents');
    await originalIntact();
    await pressButton(win, 'Fechar aba 1');
    await get('Descartar alterações?');
    await pressButton(win, 'Cancelar');

    // Only the leaf is missing. Recreating it uses the original name, but a
    // different writer claiming that name first must still win without replacement.
    await revealFiles('single.txt');
    await win.click(...await center(await get('Editor de documento', 'group')));
    await win.press('ctrl+a');
    await win.type('Recreated draft');
    await rm(single);
    await pressButton(win, 'Salvar');
    await get('Recriar arquivo', 'button');
    await writeFile(single, 'Created while deciding', { flag: 'wx' });
    await pressButton(win, 'Recriar arquivo');
    await get('O arquivo mudou no disco. O rascunho foi mantido.');
    assert.equal(await readFile(single, 'utf8'), 'Created while deciding');
    await rm(single);
    await pressButton(win, 'Sobrescrever');
    await pressButton(win, 'Recriar arquivo');
    await until(async () => (await readFile(single, 'utf8').catch(() => null)) === 'Recreated draft',
      'Recreate must publish the missing leaf at its original name');
    return 'Missing parents export a copy without consuming the draft; missing files can be recreated without replacing a concurrent writer';
  } finally {
    await closeFixture(app, profile);
  }
}
