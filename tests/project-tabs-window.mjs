import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pressButton } from './window-controls.mjs';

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
  const app = spawn(executable,[],{cwd:a,env:{...process.env,LOCALAPPDATA:profile},stdio:'ignore'});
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

export async function verifyProjectSafety(computer, executable) {
  const profile = await mkdtemp(join(tmpdir(), 'Phoenix project safety '));
  const repo = join(profile, 'repo'), linked = join(profile, 'linked');
  const registered = join(linked, 'component'), draft = join(registered, 'draft.txt');
  const settings = join(profile, 'Phoenix IDE');
  const launcher = join(profile, 'short-launcher.cmd'), worker = join(profile, 'worker.pid');
  // Do not inherit an index, object directory, hooks or user config from the caller.
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^git_/i.test(key)));
  Object.assign(env, {
    LOCALAPPDATA: profile, APPDATA: profile, HOME: profile, USERPROFILE: profile,
    GIT_CONFIG_GLOBAL: join(profile, 'gitconfig'), GIT_CONFIG_NOSYSTEM: '1',
  });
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
    let fixture;
    await until(async () => {
      fixture = (await computer.windows({ title: 'Phoenix IDE' })).find(w => w.pid === app.pid);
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
    const linkedRow = 'Abrir: linked (safety)';
    const warning = `Salve ou feche o arquivo com alterações não salvas antes de continuar: ${draft}`;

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

    await pressButton(win, linkedRow);
    await until(async () => !(await win.find({ title: warning })).length, 'Old worktree warning did not clear');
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
    return 'Parked drafts and independent worker processes survive destructive actions; the exact registered folder restores its editor';
  } finally {
    if (app && app.exitCode === null && app.signalCode === null) {
      const exited = new Promise(resolve => app.once('exit', resolve));
      app.kill();
      await exited;
    }
    await rm(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
}
