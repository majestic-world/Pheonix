import assert from 'node:assert/strict';
import { spawn, execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { access, copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { openPowerShellTab, pressButton } from './window-controls.mjs';
import { gitEnvironment } from './git-environment.mjs';
import { clipboardFixture } from './chat-window.mjs';

const timingScript = fileURLToPath(new URL('./window-timing.ps1', import.meta.url));

async function until(check, message, timeout = 10000) {
  const end = Date.now() + timeout;
  for (;;) {
    const value = await check();
    if (value) return value;
    assert.ok(Date.now() < end, message);
    await delay(50);
  }
}

function waitFile(path) {
  return until(async () => {
    try { await access(path); return true; }
    catch (error) { if (error.code !== 'ENOENT') throw error; return false; }
  }, `Terminal did not publish ${path}`);
}

async function withWindowFixture(computer, executable, prepare, run) {
  const source = resolve(executable);
  const profile = await mkdtemp(join(tmpdir(), 'PhoenixBench-'));
  const directory = join(profile, 'repo'), settings = join(profile, 'Phoenix IDE');
  const receipt = join(profile, 'key-receipt.txt');
  const env = gitEnvironment(profile);
  let app, primary, phase = 'preparing isolated profile';
  const step = async (name, action) => { phase = name; return action(); };
  try {
    // Checkout binaries use a build-specific profile. Launch this disposable copy with
    // the same installed layout as the projects.json prepared below.
    executable = join(profile, 'phoenix.exe');
    await copyFile(source, executable);
    await Promise.all([mkdir(directory), mkdir(settings)]);
    const overrides = await prepare(profile, directory, env);
    await writeFile(join(settings, 'projects.json'), JSON.stringify({folders:[directory], current:directory, ...overrides}));
    phase = 'starting isolated Phoenix';
    app = spawn(executable, [], {cwd:directory, env:{...env, PHOENIX_KEY_RECEIPT:receipt}, stdio:'ignore'});
    await once(app, 'spawn');
    phase = `finding Phoenix window for PID ${app.pid}`;
    const fixture = await until(async () => (await computer.windows({title:'Phoenix IDE'})).find(w => w.pid === app.pid), phase);
    const win = await computer.window(fixture.id);
    const timing = (mode, samples) => JSON.parse(execFileSync('pwsh', [
      '-NoProfile', '-File', timingScript, '-Mode', mode, '-Executable', executable, '-Directory', directory,
      '-ProfileRoot', profile, '-TargetPid', String(app.pid), '-Samples', String(samples),
    ], {encoding:'utf8', windowsHide:true}));
    return await run({win, step, timing, receipt, app});
  } catch (error) {
    primary = new Error(`${phase}: ${error.message}`, {cause:error});
    throw primary;
  } finally {
    const errors = [];
    try {
      // A benchmark owns exactly the process it spawned. Closing its handle also tears
      // down its terminal jobs; cleanup must not depend on the accessibility provider.
      if (app?.pid && app.exitCode === null && app.signalCode === null) {
        assert.ok(app.kill(), `Could not stop fixture PID ${app.pid}`);
        await until(() => app.exitCode !== null || app.signalCode !== null, `PID ${app.pid} did not exit`);
      }
    } catch (error) { errors.push(error); }
    try { await rm(profile, {recursive:true, force:true, maxRetries:10, retryDelay:100}); }
    catch (error) { errors.push(error); }
    if (errors.length) {
      const message = `Fixture cleanup (${profile}): ${errors.map(e => e.message).join('; ')}`;
      if (primary) primary.message += `\n${message}`;
      else throw new AggregateError(errors, message);
    }
  }
}

// Focused regression: an isolated, interactive console reads exactly one physical G/R
// pair. No Git, diff, extra sessions, UIA element lookup or performance claim.
export function verifyPhysicalKeys(computer, executable) {
  return withWindowFixture(computer, executable, async profile => {
    const fixture = join(profile, 'read-keys.cmd');
    const command = [
      '$receipt=$env:PHOENIX_KEY_RECEIPT; $keys=[Text.StringBuilder]::new();',
      "[IO.File]::WriteAllText(($receipt+'.ready'),'');",
      'while($true){$k=[Console]::ReadKey($true).KeyChar; if($k -eq [char]13){break}; [void]$keys.Append($k)};',
      "[IO.File]::WriteAllText(($receipt+'.tmp'),$keys.ToString()); [IO.File]::Move(($receipt+'.tmp'),$receipt)",
    ].join(' ');
    await writeFile(fixture, `@"%SystemRoot%\\System32\\WindowsPowerShell\\v1.0\\powershell.exe" -NoProfile -Command "${command}"\r\n`);
    return {programs:[fixture,null,null,null,null]};
  }, async ({win, step, receipt, timing}) => {
    await step('launching single keyboard fixture with Ctrl+1', () => win.press('ctrl+1'));
    await step('waiting for console ReadKey', () => waitFile(`${receipt}.ready`));
    return step('checking physical G/R receipt', () => timing('Keyboard', 1));
  });
}

// Both targets are copies of the local byte recorder. No pasted text reaches a shell.
export function verifyTerminalPaste(computer, executable) {
  return withWindowFixture(computer, executable, async profile => {
    const plain = join(profile, 'plain.exe'), framed = join(profile, 'framed.exe');
    const compiler = join(process.env.SystemRoot, 'Microsoft.NET', 'Framework64', 'v4.0.30319', 'csc.exe');
    execFileSync(compiler, ['/nologo', '/target:exe', `/out:${plain}`, fileURLToPath(new URL('./fixtures/terminal-paste.cs', import.meta.url))], {windowsHide:true});
    await copyFile(plain, framed);
    return {programs:[plain, framed, plain, plain, plain], agent_chat:false};
  }, async ({win, receipt}) => {
    const plain = `${receipt}.plain`, framed = `${receipt}.framed`;
    const payload = 'linha um\rlinha dois\r', title = 'Revisar colagem no terminal';
    const expectBytes = async (file, expected) => {
      await until(async () => (await readFile(file)).length >= expected.length, 'The recorder did not receive the expected input');
      assert.ok((await readFile(file)).equals(Buffer.from(expected)), 'Unexpected PTY bytes');
    };
    await openPowerShellTab(win); await waitFile(`${plain}.ready`);
    await clipboardFixture([], async command => {
      await command('multiline','text'); await win.press('ctrl+v');
      await until(async () => (await win.ax()).includes(title), 'Unprotected paste should open a review');
      const tree = await win.ax();
      assert.ok(tree.includes('linha um↵') && tree.includes('linha dois↵'), 'Show the full payload, including its final Enter');
      assert.equal((await readFile(plain)).length, 0);
      await pressButton(win,'Cancelar');
      await win.press('z'); await expectBytes(plain, 'z'); // FIFO fence: cancellation sent nothing.
      await win.press('shift+insert'); await pressButton(win,'Colar no terminal');
      await expectBytes(plain, 'z' + payload);
      await win.press('ctrl+2'); await waitFile(`${framed}.ready`);
      await win.press('ctrl+v'); await expectBytes(framed, '\x1b[200~' + payload + '\x1b[201~');
      assert.ok(!(await win.ax()).includes(title), 'Protected pastes are direct');
      await expectBytes(plain, 'z' + payload);
    });
    return {cancelledWithoutWriting:true,confirmedOnce:true,protectedFrame:true};
  });
}

// Reference Windows layout at 100% DPI. Measure visible pixels, not UI automation latency.
export function measureInteraction(computer, executable, samples = 20) {
  assert.ok(Number.isSafeInteger(samples) && samples > 0, 'samples must be a positive integer');
  return withWindowFixture(computer, executable, async (_, directory, env) => {
    const git = (...args) => execFileSync('git', args, {cwd:directory, env, windowsHide:true, stdio:'pipe'});
    git('init','-b','main'); git('config','user.name','Phoenix benchmark'); git('config','user.email','bench@example.invalid'); git('config','commit.gpgsign','false');
    const file = join(directory,'large.txt'), lines = prefix => Array.from({length:10000}, (_,i) => `${prefix} ${i}\n`).join('');
    await writeFile(file,lines('before')); git('add','large.txt'); git('commit','-m','base'); await writeFile(file,lines('after'));
    return {inspector_mode:'git'};
  }, async ({win, step, timing, receipt, app}) => {
    const click = title => step(`clicking button "${title}"`, () => pressButton(win,title));
    const expect = text => step(`waiting for "${text}"`, () => until(() => win.expect(text), text));
    const hasButton = async title => (await win.find({role:'button',title})).some(b => b.title === title);

    // A narrower initial viewport hides the entire inspector, including its Git segment.
    await step('waiting for the initial workspace header', () => until(() => hasButton('Inspetor de arquivos e Git'), 'No workspace header'));
    if (!await step('locating Git inspector', () => hasButton('Git'))) await click('Inspetor de arquivos e Git');
    await click('Git');
    await step('locating initial worktree diff row', () => until(() => hasButton('Alteração: large.txt'), 'No worktree diff row for large.txt'));

    const initial = 'Clear-Host; $e=[char]27; $receipt=$env:PHOENIX_KEY_RECEIPT; [Console]::Write("${e}[H${e}[48;2;255;0;0mR  ${e}[0m");';
    const echo = [
      '$keys=[Text.StringBuilder]::new(); while($true){$k=[Console]::ReadKey($true).KeyChar; if($k -eq [char]13){break}; [void]$keys.Append($k);',
      '$b=if($k -eq "g" -or $k -eq "G"){"0;255;0"}else{"255;0;0"}; [Console]::Write("${e}[H${e}[48;2;${b}m${k}  ${e}[0m")};',
      '[IO.File]::WriteAllText("$receipt.tmp",$keys.ToString()); [IO.File]::Move("$receipt.tmp",$receipt);',
      'while(![IO.File]::Exists("$receipt.exit")){Start-Sleep -Milliseconds 25}; exit 23',
    ].join(' ');
    const load = id => [
      'while(![IO.File]::Exists("$receipt.start")){Start-Sleep -Milliseconds 25}; $i=0; while($true){',
      '[Console]::Write("${e}[H${e}[48;2;255;0;0mR  ${e}[0m${e}[2;1H" + ("x"*120) + $i++);',
      `if($i -eq 1){[IO.File]::WriteAllText("$receipt.running-${id}",'')}; Start-Sleep -Milliseconds 50}`,
    ].join(' ');
    for (let id = 1; id <= 4; id++) {
      await openPowerShellTab(win);
      await expect('a PowerShell prompt with PS and directory is visible in the center');
      await step(`starting terminal fixture ${id}`, async () => {
        await win.type(`${initial} [IO.File]::WriteAllText("$receipt.ready-${id}",''); ${id===1 ? echo : load(id)}`);
        await win.press('enter');
        await waitFile(`${receipt}.ready-${id}`);
      });
    }
    // Open the diff and select the observed terminal before continuous output begins.
    // GPUI can reuse the inspector's painted frame while the terminal has focus;
    // reopen its view to obtain the current accessibility elements for the row.
    if (!await hasButton('Alteração: large.txt')) {
      await click('Arquivos');
      await click('Git');
    }
    await click('Alteração: large.txt');
    await expect('O painel central exibe o diff de large.txt com antes à esquerda e depois à direita');
    await click('Sessão 1: PowerShell');
    await step('starting output in the three hidden terminals', async () => {
      await writeFile(`${receipt}.start`, '');
      await Promise.all([2,3,4].map(id => waitFile(`${receipt}.running-${id}`)));
    });
    const measured = await step('timing physical keys and tab switches', () => timing('Interaction', samples));
    assert.equal(measured.samples.length, 2*samples); assert.equal(measured.switch_ms.length, 2*samples);
    const tree = await step('sampling the process tree', () => JSON.parse(execFileSync('pwsh',['-NoProfile','-Command',`$all=@(Get-CimInstance Win32_Process);$ids=@(${app.pid});do{$more=@($all|Where-Object {$_.ParentProcessId -in $ids -and $_.ProcessId -notin $ids}|ForEach-Object ProcessId);$ids+=$more}while($more.Count);@(Get-Process -Id $ids|Select-Object ProcessName,PrivateMemorySize64)|ConvertTo-Json -Compress`],{encoding:'utf8',windowsHide:true})));
    await click('Nova sessão'); await expect('The central panel shows the session chooser, including PowerShell and Codex, instead of the terminal grid');
    await step('allowing the hidden terminal to exit', () => writeFile(`${receipt}.exit`,''));
    await expect('The first PowerShell tab is marked encerrada while the central session chooser remains open');
    return {timing:measured, tree};
  });
}
