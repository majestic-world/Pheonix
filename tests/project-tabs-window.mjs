import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { copyFile, link, lstat, mkdir, mkdtemp, readFile, rename, rm, symlink, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { openPowerShellTab, pressButton } from './window-controls.mjs';
import { gitEnvironment } from './git-environment.mjs';
import { go, waitFor } from './browser-navigation.mjs';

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
    await openPowerShellTab(win);await prompt();await command("[IO.File]::WriteAllText('plus.txt',(Get-Location).Path)");await marker(b,'plus.txt',b);
    return 'Two isolated projects, Ctrl+T from the chooser, document and filter, Ctrl+Shift+T from the shell, +, duplicate-file reuse, inactive close and live shell restoration';
  } finally {
    const [close]=await win.find({role:'button',title:'Fechar'});await close.press();
    await pressButton(win,'Sair e encerrar');
  }
}

async function centerOf(win, node) {
  const shot = await win.screenshot({ silent: true });
  assert.ok(!shot.covered, 'Uncover the isolated Phoenix window before this scenario');
  const r = await node.bounds(), w = win.bounds;
  assert.ok(r.width > 0 && r.height > 0, 'Control must be laid out');
  return [
    Math.round((r.x + r.width / 2 - w.x) * shot.width / w.width),
    Math.round((r.y + r.height / 2 - w.y) * shot.height / w.height),
  ];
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
  // Reattach a cached inspector before looking up tree rows through UI Automation.
  const revealFiles = async title => {
    if (!(await win.find({ role: 'button', title })).some(row => row.title === title)) {
      await pressButton(win, 'Git');
      await pressButton(win, 'Arquivos');
    }
    await pressButton(win, title);
  };
  return { win, get, revealFiles, center: node => centerOf(win, node) };
}

async function closeFixture(app, profile) {
  if (app && app.exitCode === null && app.signalCode === null) {
    const exited = new Promise(resolve => app.once('exit', resolve));
    app.kill();
    await exited;
  }
  await rm(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
}

export async function verifyDocumentPreviews(computer, executable) {
  const profile = await mkdtemp(join(tmpdir(), 'Phoenix previews '));
  const repo = join(profile, 'project'), settings = join(profile, 'Phoenix IDE');
  let app;
  try {
    await Promise.all([mkdir(repo), mkdir(settings)]);
    const staging = join(repo, '.phoenix-staging');
    await mkdir(staging);
    const side = 128, bmp = Buffer.alloc(54 + side * side * 3);
    bmp.write('BM'); bmp.writeUInt32LE(bmp.length, 2); bmp.writeUInt32LE(54, 10);
    bmp.writeUInt32LE(40, 14); bmp.writeInt32LE(side, 18); bmp.writeInt32LE(side, 22);
    bmp.writeUInt16LE(1, 26); bmp.writeUInt16LE(24, 28);
    for (let red = 56; red < bmp.length; red += 3) bmp[red] = 255;
    const svgSource = '<svg fill="lime"\n xmlns="http://www.w3.org/2000/svg" viewBox="0 0 50 50"><circle cx="25" cy="25" r="22"/></svg>';
    await Promise.all([
      writeFile(join(repo, 'red.bmp'), bmp),
      writeFile(join(repo, 'markdown.txt'), '# Preview'),
      writeFile(join(repo, 'vector.txt'), svgSource.replace('lime', 'pink')),
      writeFile(join(staging, '.gitignore'), '# Phoenix IDE private save area v1\n*\n'),
      writeFile(join(settings, 'projects.json'), JSON.stringify({ folders: [repo], current: repo, inspector_mode: 'files' })),
    ]);
    app = spawn(executable, [], { cwd: repo, env: gitEnvironment(profile), stdio: 'ignore' });
    const { win, get, center } = await fixtureControls(computer, app.pid);
    const press = title => pressButton(win, title);
    const layout = async (code, preview) => until(async () => {
      const tree = await win.ax();
      return tree.includes('Conteúdo do arquivo') === code && tree.includes('Prévia do documento') === preview;
    }, `Expected code=${code}, preview=${preview}`);
    const fileRow = async name => {
      if (!(await win.find({ role: 'button', title: name })).some(node => node.title === name)) {
        // Reattach the cached inspector before querying its tree through UI Automation.
        await press('Git'); await press('Arquivos');
      }
      return get(name, 'button');
    };
    const open = async name => (await fileRow(name)).click();
    const focusSource = async () => {
      const source = await (await get('Conteúdo do arquivo')).bounds();
      const shot = await win.screenshot({ silent: true });
      assert.ok(!shot.covered, 'Uncover the fixture before editing its source');
      await win.click(Math.round((source.x + source.width * 0.75 - win.bounds.x) * shot.width / win.bounds.width),
        Math.round((source.y + 18 - win.bounds.y) * shot.height / win.bounds.height));
    };
    const fill = async (oldColor, newColor) => {
      await win.press('ctrl+home'); await win.press('end'); await win.press('left');
      for (let i = 0; i < oldColor.length; i++) await win.press('backspace');
      await win.type(newColor);
    };
    const closeButtons = async () => (await win.find({ role: 'button', title: 'Fechar aba' })).map(node => node.title);
    await open('red.bmp');
    await get('red.bmp', 'image');
    await until(() => win.expect('The central document shows a solid bright red square, not an error message'), 'BMP pixels are missing');
    for (const [plain, file, visual] of [
      ['markdown.txt', 'sample.md', 'The left editor displays a syntax-colored Markdown heading, and the right pane shows Preview heading as a large formatted heading'],
      ['vector.txt', 'sample.svg', 'The left editor shows XML tags and quoted attributes in different syntax colors, and the right pane shows a bright green circle'],
    ]) {
      const markdown = file.endsWith('.md');
      const path = join(repo, file);
      const original = await readFile(join(repo, plain), 'utf8');
      const before = await closeButtons();
      await open(plain); await layout(true, false);
      await get('Editor de documento', 'group');
      await focusSource();
      if (markdown) { await win.press('ctrl+end'); await win.type(' heading'); }
      else { await fill('pink', 'lime'); }
      await get('Salvar', 'button');
      await win.click(...await center(await fileRow(plain)), { button: 'right' });
      await (await get('Renomear')).click();
      await win.type(file); await win.press('enter');
      await get(`Arquivo: ${file}`, 'button');
      await layout(true, true);
      const left = await (await get('Conteúdo do arquivo')).bounds();
      const right = await (await get('Prévia do documento')).bounds();
      assert.ok(left.width > 0 && right.width > 0 && left.x + left.width <= right.x + 1);
      await until(() => win.expect(visual), `Renaming ${plain} must update syntax and preview without losing the draft`);
      assert.equal(await readFile(path, 'utf8'), original);
      await press('Código'); await layout(true, false);
      await focusSource();
      if (markdown) { await win.press('ctrl+a'); await win.type('# Unsaved heading'); }
      else { await fill('lime', 'blue'); }
      const edited = markdown ? '# Unsaved heading' : svgSource.replace('lime', 'blue');
      await get('Salvar', 'button');
      await press('Prévia'); await layout(false, true);
      await until(() => win.expect(markdown ? 'Unsaved heading is visible as a formatted heading, without Markdown source' : 'The SVG preview shows a blue circle instead of a green circle'), 'Preview lost the unsaved draft');
      assert.equal(await readFile(path, 'utf8'), original, 'Changing the preview must not write the draft');
      if (!markdown) {
        await press('Arquivo: red.bmp'); await get('red.bmp', 'image');
        await press(`Arquivo: ${file}`); await layout(false, true);
      }
      await win.press('ctrl+s');
      await until(async () => (await readFile(path, 'utf8').catch(() => null)) === edited,
        'Ctrl+S in Preview did not save the visible draft');
      await until(async () => !(await win.find({ title: 'Salvar', role: 'button' })).some(n => n.title === 'Salvar'),
        'The saved document is still dirty');
      await press('Dividido'); await layout(true, true);
      await focusSource(); await win.press('ctrl+end'); await win.type(' ');
      await get('Salvar', 'button');
      await press('Prévia'); await layout(false, true);
      const close = (await closeButtons()).find(title => !before.includes(title));
      assert.ok(close, `Missing close action for ${file}`);
      await press(close); await press('Descartar');
      await until(async () => !(await win.ax()).includes(`Arquivo: ${file}`), `Tab did not close: ${file}`);
      await open(file); await layout(true, true);
      const reloaded = markdown ? '# Heading from disk' : svgSource.replace('lime', 'orange');
      await writeFile(path, reloaded);
      await until(() => win.expect(markdown
        ? 'The preview on the right displays the formatted heading Heading from disk'
        : 'The preview shows an orange circle, not a blue or green circle'), 'External reload kept a stale preview');

      // Leave two ordinary versions of the missing file, as after an interrupted save.
      const draft = markdown ? '# Recovered draft' : svgSource.replace('lime', 'purple');
      const prior = markdown ? '# Recovered original' : svgSource.replace('lime', 'red');
      const stem = join(staging, `.phoenix-save-${markdown ? 'Markdown' : 'Vector'}`);
      await Promise.all([
        writeFile(`${stem}.target`, Buffer.from(file, 'utf16le')),
        writeFile(`${stem}.draft`, draft),
        writeFile(`${stem}.original`, prior),
      ]);
      await rm(path);
      const versions = () => win.find({ title: 'Ver versão', role: 'button' });
      await until(async () => (await versions()).length === 2, 'Expected both recoverable versions of the missing file');
      await (await versions())[0].click();
      await get('Restaurar sem substituir', 'button');
      const showsVersion = isDraft => win.expect(markdown
        ? `The right pane shows a formatted heading Recovered ${isDraft ? 'draft' : 'original'}`
        : `The right pane shows a ${isDraft ? 'purple' : 'red'} circle`);
      let firstIsDraft;
      await until(async () => {
        if (await showsVersion(true)) { firstIsDraft = true; return true; }
        if (await showsVersion(false)) { firstIsDraft = false; return true; }
        return false;
      }, 'The first recovery preview is stale');
      await press('Ver versão');
      await until(() => showsVersion(!firstIsDraft), 'Selecting the other recovery kept the first preview');
      await press('Restaurar sem substituir');
      await until(async () => (await readFile(path, 'utf8').catch(() => null)) === (firstIsDraft ? prior : draft),
        'The restored bytes must match the displayed version');
      await get('Editor de documento', 'group');
    }
    return 'Imagem aberta; renomeações preservam rascunho e realce; Ctrl+S em Prévia, recarga externa e troca entre versões recuperáveis em Markdown e SVG.';
  } finally {
    await closeFixture(app, profile);
  }
}

export async function verifyAgentResume(computer, executable) {
  const profile = await mkdtemp(join(tmpdir(), 'Phoenix resume '));
  const settings = join(profile, 'Phoenix IDE'), prefs = join(settings, 'projects.json');
  const names = ['Alpha', 'Beta', 'Gamma', 'Delta'];
  const folders = names.map(name => join(profile, name));
  const tools = ['Codex', 'Claude Code', 'OpenCode', 'Oh My Pi'];
  const launcher = join(profile, 'record.cmd'), isolated = join(profile, 'phoenix.exe');
  const trace = join(profile, 'acp.jsonl');
  let app, win, get;
  const start = async () => {
    const env = { ...gitEnvironment(profile), PHOENIX_CHAT_TRACE: trace };
    app = spawn(isolated, [], { cwd: profile, env, stdio: 'ignore' });
    ({ win, get } = await fixtureControls(computer, app.pid));
  };
  const click = title => pressButton(win, title);
  const exit = async () => {
    const closed = new Promise(resolve => app.once('exit', resolve));
    await (await get('Fechar', 'button')).press();
    await click('Sair e encerrar');
    await closed;
  };
  const launches = async i => {
    const log = await readFile(join(folders[i], 'launches.txt'), 'utf8').catch(error => {
      if (error.code !== 'ENOENT') throw error;
      return '';
    });
    return log.trim().split(/\r?\n/).filter(Boolean).map(line => line.slice(1).trim());
  };
  const expectLaunch = async (i, n) => {
    await until(async () => (await launches(i)).length >= n, `Missing launch ${n} in ${names[i]}`);
    const args = await launches(i);
    assert.equal(args.length, n);
    return args[n - 1];
  };
  const pending = async () => [...Object.keys(JSON.parse(await readFile(prefs, 'utf8')).pending_agents ?? {})].sort();
  try {
    await Promise.all([settings, ...folders].map(dir => mkdir(dir)));
    await copyFile(executable, isolated);
    await writeFile(launcher, [
      '@echo off',
      `if "%~1"=="acp" (node.exe "${resolve('tests/fixtures/chat-acp.mjs')}" %* & exit /b)`,
      '>>launches.txt echo X %*',
      '"%SystemRoot%\\System32\\WindowsPowerShell\\v1.0\\powershell.exe" -NoProfile -NonInteractive -Command "Start-Sleep -Seconds 180"',
    ].join('\r\n'));
    await writeFile(prefs, JSON.stringify({
      folders, current: folders[0], programs: [null, launcher, launcher, launcher, launcher],
      claude_limits: false, codex_limits: false,
    }));
    await start();
    await click('Abrir Codex');
    assert.equal(await expectLaunch(0, 1), '');
    await exit();
    assert.deepEqual(await pending(), []);

    await start();
    await click('Preferências');
    await (await get('Retomar sessões de agentes')).click();
    await until(async () => JSON.parse(await readFile(prefs, 'utf8')).resume_agents, 'Resume setting not saved');
    const ids = [];
    for (const [i, name] of names.entries()) {
      await click(`Abrir: ${name}`);
      await click(`Abrir ${tools[i]}`);
      const args = await expectLaunch(i, i === 0 ? 2 : 1);
      ids.push(args.split(' ').at(-1));
    }
    await openPowerShellTab(win);
    await get('Sessão 5: PowerShell', 'button');
    await exit();
    assert.deepEqual(await pending(), folders.toSorted());

    await start();
    assert.equal(await expectLaunch(3, 2), `--resume ${ids[3]}`);
    await get('Sessão 1: Oh My Pi', 'button');
    assert.deepEqual(await pending(), folders.slice(0, 3).sort());
    for (const i of [0, 1, 2]) assert.equal((await launches(i)).length, i === 0 ? 2 : 1);
    await click('Abrir: Beta');
    assert.equal(await expectLaunch(1, 2), `--resume ${ids[1]}`);
    await click('Abrir: Delta');
    await click('Abrir: Beta');
    await exit();
    assert.equal((await launches(3)).length, 2);
    assert.equal((await launches(1)).length, 2);

    // Alpha and Gamma were never selected in the second run. They must still be pending.
    await start();
    assert.equal(await expectLaunch(1, 3), `--resume ${ids[1]}`);
    await click('Abrir: Gamma');
    assert.equal(await expectLaunch(2, 2), `--session ${ids[2]}`);
    await click('Abrir: Alpha');
    assert.equal(await expectLaunch(0, 3), 'resume --last');
    assert.deepEqual(await pending(), [folders[3]]);

    // An existing terminal and a native chat must keep their own modes on restart.
    await click('Preferências');
    await (await get('Chat')).click();
    await click('Abrir: Alpha');
    await click('Nova aba');
    await (await get('Oh My Pi', 'menuitem')).click();
    await get('Chat 4: Oh My Pi', 'button');
    await get('Modelo local: Venice · DeepSeek');
    await exit();
    await start();
    await get('Sessão 1: Codex', 'button');
    await get('Chat 2: Oh My Pi', 'button');
    await get('Modelo local: Venice · DeepSeek');
    const requests = (await readFile(trace, 'utf8')).trim().split('\n').map(line => JSON.parse(line))
      .filter(frame => frame.method?.startsWith('session/'));
    assert.deepEqual([...requests.map(frame => frame.method)], ['session/new', 'session/load']);
    assert.equal(requests[1].params.sessionId, 'smoke');
    assert.equal(requests[1].params.cwd, folders[0]);
    await click('Preferências');
    await (await get('Retomar sessões de agentes')).click();
    await until(async () => !(await pending()).length, 'Disabling resume must clear pending agents');
    await exit();
    assert.deepEqual(await pending(), []);
    return 'Four agents resume by folder, once per visit, including across a second restart';
  } finally {
    await closeFixture(app, profile);
  }
}

export async function verifyProjectSafety(computer, executable) {
  const profile = await mkdtemp(join(tmpdir(), 'Phoenix project safety '));
  const checkouts = join(profile, 'checkouts');
  const repo = join(profile, 'repo'), linked = join(checkouts, 'linked');
  const registered = join(linked, 'component'), draft = join(registered, 'draft.txt');
  const settings = join(profile, 'Phoenix IDE');
  const launcher = join(profile, 'short-launcher.cmd'), worker = join(profile, 'worker.pid');
  const env = gitEnvironment(profile);
  const git = (cwd, ...args) => execFileSync('git', args, { cwd, env, windowsHide: true, encoding: 'utf8' }).trim();
  const original = 'Tracked text on disk', edited = 'Draft survives both removal attempts';
  let app;
  try {
    await Promise.all([mkdir(settings), mkdir(checkouts), mkdir(join(repo, 'component'), { recursive: true })]);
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
      folders: [registered, checkouts], current: registered, inspector_mode: 'files', programs: [null, launcher],
    }));
    app = spawn(executable, [], { cwd: registered, env, stdio: 'ignore' });
    const { win, get, center, revealFiles } = await fixtureControls(computer, app.pid);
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
    await pressButton(win, linkedRow);
    await revealFiles('draft.txt');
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
    // The worktree row opens component itself. Browse its parent from a separate project.
    await pressButton(win, 'Abrir: checkouts');
    await until(async () => !(await win.find({ title: warning })).length, 'Old worktree warning did not clear');
    await revealFiles('linked');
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

    await pressButton(win, linkedRow);
    await get('Arquivo: draft.txt', 'button');
    await pressButton(win, 'Salvar');
    await until(async () => (await readFile(draft, 'utf8')) === edited, 'Restored tab did not save its original draft');

    // Saving removes the focused Save button. Open a terminal to restore shortcut focus.
    await openPowerShellTab(win);
    await get('Sessão 2: PowerShell', 'button');
    await win.press('ctrl+2');
    await get('Sessão 3: Codex', 'button');
    await pressButton(win, 'Fechar aba 2');
    await until(async () => !(await win.find({ title: 'Sessão 2: PowerShell' })).length,
      'PowerShell should close without confirmation');

    // The agent still needs confirmation if its launcher exited but a worker remains.
    let pid;
    await until(async () => {
      pid = Number(await readFile(worker, 'utf8').catch(() => ''));
      return pid > 0;
    }, 'The launcher did not start its isolated worker');
    await until(() => win.expect('The selected Codex tab #3 shows its encerrada badge.'), 'The launcher must exit before testing the worker');
    await pressButton(win, 'Fechar aba 3');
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
  const recovered = 'Draft from a removed directory', recreated = 'Recreated draft';
  const original = `#${recovered}`;
  let app;
  try {
    await Promise.all([mkdir(settings), mkdir(join(profile, 'Desktop')), mkdir(notes, { recursive: true })]);
    await writeFile(draft, original);
    const single = join(root, 'single.txt');
    await writeFile(single, `#${recreated}`);
    // A second name for the same fixture file also requires safe copy publication,
    // even if this machine's volume itself supports transacted replacements.
    const alias = join(profile, 'second-name.txt');
    await link(draft, alias);
    await writeFile(join(settings, 'projects.json'), JSON.stringify({
      folders: [root], current: root, inspector_mode: 'files',
    }));
    app = spawn(executable, [], { cwd: profile, env: gitEnvironment(profile), stdio: 'ignore' });
    const { win, get, center, revealFiles } = await fixtureControls(computer, app.pid);
    // Modified shortcuts can switch focus on Windows. Remove the leading # without
    // modifiers and wait for the dirty editor before changing anything on disk.
    const removeMarker = async () => {
      await win.click(...await center(await get('Editor de documento', 'group')));
      await win.press('home');
      await win.press('delete');
      await get('Salvar', 'button');
    };
    await revealFiles('notes');
    await pressButton(win, 'draft.txt');
    await removeMarker();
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
    // Publication is atomic: wait for the file, not for the contents to change.
    const assertPublished = async (path, expected) => {
      await until(async () => {
        const text = await readFile(path, 'utf8').catch(error => {
          if (error.code !== 'ENOENT') throw error;
          return null;
        });
        if (text === null) return false;
        assert.equal(text, expected);
        return true;
      }, `Missing published file: ${path}`);
    };
    const copy = join(profile, 'recovered.txt');
    await exportDraft(copy);
    await assertPublished(copy, recovered);
    await originalIntact();
    await pressButton(win, 'Fechar aba 1');
    await get('Descartar alterações?');
    await pressButton(win, 'Cancelar');

    // Only the leaf is missing. Recreating it uses the original name, but a
    // different writer claiming that name first must still win without replacement.
    await revealFiles('single.txt');
    await removeMarker();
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
    await assertPublished(single, recreated);
    return 'Missing parents export a copy without consuming the draft; missing files can be recreated without replacing a concurrent writer';
  } finally {
    await closeFixture(app, profile);
  }
}

// Move the fixture's top-level window without changing the WebView's client-relative
// bounds. A resize-only test cannot detect stale screen coordinates in the child HWND.
function moveBrowserFixture(win, dx) {
  const hwnd = Number(win.id);
  assert.ok(Number.isSafeInteger(hwnd) && hwnd > 0);
  const script = `Add-Type @'
using System;
using System.Runtime.InteropServices;
public class BrowserMove {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32")] public static extern bool GetWindowRect(IntPtr h, out Rect r);
    [DllImport("user32")] public static extern bool SetWindowPos(IntPtr h, IntPtr z, int x, int y, int w, int ht, uint flags);
    [DllImport("user32")] public static extern bool IsZoomed(IntPtr h);
    [DllImport("user32")] public static extern bool ShowWindow(IntPtr h, int command);
}
'@
$h = [IntPtr]${hwnd}
if ([BrowserMove]::IsZoomed($h)) { [void][BrowserMove]::ShowWindow($h, 9) }
$r = New-Object BrowserMove+Rect
if (![BrowserMove]::GetWindowRect($h, [ref]$r)) { throw 'Missing fixture window' }
if (![BrowserMove]::SetWindowPos($h, [IntPtr]::Zero, $r.Left + (${dx}), $r.Top, 0, 0, 21)) { throw 'Fixture move failed' }`;
  execFileSync('powershell.exe', ['-NoProfile', '-Command', script], { windowsHide: true });
}

function terminateFixtureRuntime(win, profile) {
  assert.ok(Number.isSafeInteger(win.pid) && win.pid > 0);
  // Both parent PID and private profile must match. Refuse to terminate an ambiguous
  // process or a renderer; this scenario needs the main browser process's exit.
  const script = `$ErrorActionPreference='Stop'
$p = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=${win.pid} AND Name='msedgewebview2.exe'" | Where-Object {
    $_.CommandLine -notmatch '(?:^|\\s)--type=' -and $_.CommandLine.IndexOf($env:PHOENIX_FIXTURE_DATA, [StringComparison]::OrdinalIgnoreCase) -ge 0
})
if ($p.Count -ne 1) { throw 'Could not identify a unique isolated browser process' }
if ((Invoke-CimMethod -InputObject $p[0] -MethodName Terminate).ReturnValue -ne 0) { throw 'Could not terminate fixture browser process' }`;
  execFileSync('powershell.exe', ['-NoProfile', '-Command', script], {
    windowsHide: true, env: { ...process.env, PHOENIX_FIXTURE_DATA: join(profile, 'Phoenix IDE', 'WebView2') },
  });
}

export async function verifyBrowserHost(win, profile) {
  const server = createServer((req, res) => {
    const name = req.url === '/alpha' ? 'alpha' : req.url === '/beta' ? 'beta' : null;
    if (!name) { res.writeHead(404).end(); return; }
    res.setHeader('Content-Type', 'text/html; charset=utf-8');
    res.end(`<title>Host ${name}</title><style>button{position:fixed;inset:0;width:100%;height:100%}output{position:relative;pointer-events:none}</style>
      <button>Native ${name}</button><output></output>
      <script>let clicks=0,keys='';const button=document.querySelector('button'),out=document.querySelector('output');
      function report(){out.textContent='Native ${name}: Clicks '+clicks+'; keys '+(keys||'none');out.setAttribute('aria-label',out.textContent)}
      button.onclick=()=>{++clicks;report()};button.onkeydown=e=>{if(e.key==='g'){keys+=e.key;report()}};report()</script>`);
  });
  await new Promise((ok, fail) => { server.once('error', fail); server.listen(0, '127.0.0.1', ok); });
  const base = `http://127.0.0.1:${server.address().port}`;
  const field = async () => (await win.find({ role: 'textfield', title: 'Endereço do navegador' }))[0];
  const native = async name => (await win.find({role:'button', title:`Native ${name}` }))[0];
  const geometry = async () => ({ chrome: await (await field()).bounds(), web: await (await native('alpha')).bounds() });
  const tracksMove = async (before, direction) => until(async () => {
    const after = await geometry(), d = after.chrome.x - before.chrome.x;
    return direction * d > 4 && Math.abs((after.web.x - before.web.x) - d) <= 2
      && Math.abs(after.web.width - before.web.width) <= 2;
  }, 'WebView accessibility bounds did not follow the top-level window move');
  const title = name => `Navegador: Host ${name}`;
  try {
    await go(win, `${base}/alpha`); await waitFor(win, 'Native alpha: Clicks 0; keys none');
    moveBrowserFixture(win, 0);
    const before = await geometry();
    moveBrowserFixture(win, 32); await tracksMove(before, 1);
    const moved = await geometry();
    await pressButton(win, 'Abrir: Beta');
    moveBrowserFixture(win, -32);
    await pressButton(win, 'Abrir: project'); await waitFor(win, 'Native alpha:');
    await tracksMove(moved, -1);

    // An outside click over the page dismisses the palette, not the HTML button.
    const point = await centerOf(win, await native('alpha'));
    await pressButton(win, 'Selecionar elemento'); await waitFor(win, 'Cancelar seleção');
    const [palette] = await win.find({ title: 'Cor do projeto project' });
    await palette.click(); await waitFor(win, 'HSLA');
    const overlay = await win.ax();
    assert.ok(!overlay.includes('Native alpha:') && !overlay.includes('Cancelar seleção'), 'Project palette must hide the page and disarm the picker');
    await win.click(...point); await waitFor(win, 'Native alpha: Clicks 0; keys none');

    for (const [index, chord] of ['ctrl+t', 'ctrl+shift+t'].entries()) {
      await win.click(...await centerOf(win, await native('alpha')));
      await win.press('g');
      await waitFor(win, `Native alpha: Clicks ${index + 1}; keys ${'g'.repeat(index + 1)}`);
      await win.press(chord); await waitFor(win, `Sessão ${3 + index}: PowerShell`);
      await pressButton(win, title('alpha')); await waitFor(win, 'Native alpha:');
    }
    await win.click(...await centerOf(win, await native('alpha')));
    await win.press('ctrl+,'); await until(async () => (await win.find({role:'group', title:'Preferências'})).length, 'Settings did not open from the page');
    await pressButton(win, 'Preferências'); await waitFor(win, 'Native alpha:');
    await win.click(...await centerOf(win, await native('alpha')));
    await win.press('f1'); await waitFor(win, 'Nova configuração');
    await win.press('ctrl+t'); await pressButton(win, 'Cancelar');
    await waitFor(win, 'Native alpha:');
    assert.ok(!(await win.ax()).includes('Sessão 5: PowerShell'), 'The run dialog must keep its shortcut guard');
    await (await field()).click(); await win.press('ctrl+a'); await win.type(`${base}/unsubmitted`);
    await pressButton(win, 'Abrir: Beta'); await pressButton(win, 'Navegador do projeto');
    await waitFor(win, 'Sobre o preview'); await go(win, `${base}/beta`); await waitFor(win, 'Native beta:');
    terminateFixtureRuntime(win, profile);
    for (const name of ['beta', 'alpha']) {
      if (name === 'alpha') await pressButton(win, 'Abrir: project');
      await waitFor(win, 'O processo do navegador foi encerrado');
      await pressButton(win, 'Tentar novamente');
      await waitFor(win, `Native ${name}: Clicks 0; keys none`);
      assert.equal(await (await field()).value(), `${base}/${name}`, 'Retry restores the committed URL of this tab, never a draft or another project');
    }
  } finally {
    await new Promise(ok => { server.close(ok); server.closeAllConnections(); });
  }
}
