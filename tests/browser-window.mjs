import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { copyFile, mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { gitEnvironment } from './git-environment.mjs';
import { pressButton } from './window-controls.mjs';
import { waitFor } from './browser-navigation.mjs';
import { verifyViewportResize } from './browser-devices.mjs';

function runtimeCount(pid) {
  const command = `@(Get-CimInstance Win32_Process -Filter "ParentProcessId=${pid} AND Name='msedgewebview2.exe'").Count`;
  return Number(execFileSync('powershell.exe',['-NoProfile','-Command',command],{encoding:'utf8',windowsHide:true}).trim());
}

export async function verifyBrowserPanel(computer, executable, { missingRuntime = false, installed = false, scenario, earlyScenario } = {}) {
  const profile = await mkdtemp(join(tmpdir(), 'Phoenix browser '));
  const config = join(profile, 'Phoenix IDE');
  let app;
  try {
    await mkdir(config);
    const project = join(profile, 'project'), shim = join(profile, 'agent.cmd');
    await mkdir(project);
    await writeFile(shim, `@echo off\r\nnode.exe "${resolve('tests/fixtures/chat-acp.mjs')}" %*\r\n`);
    const beta = join(profile, 'Beta');
    await mkdir(beta);
    await writeFile(join(config, 'projects.json'), JSON.stringify({folders:[project,beta], current:project, agent_chat:true, programs:[null,null,null,shim]}));
    const env = {...gitEnvironment(profile), PHOENIX_CHAT_TRACE:join(profile,'rpc.jsonl')};
    if (missingRuntime) env.WEBVIEW2_BROWSER_EXECUTABLE_FOLDER = join(profile, 'missing-runtime');
    const isolatedExe = installed ? executable : join(profile, 'phoenix.exe');
    if (!installed) await copyFile(executable, isolatedExe);
    app = spawn(isolatedExe, [], { cwd: project, env, stdio: 'ignore' });
    const deadline = Date.now() + 12000;
    let record;
    while (!record && Date.now() < deadline) {
      record = (await computer.windows({title:'Phoenix IDE'})).find(w => w.pid === app.pid);
      if (!record) await delay(100);
    }
    assert.ok(record, 'Isolated Phoenix window must open');
    const win = await computer.window(record.id);
    const welcome = async () => (await win.ax()).includes('Sobre o preview');
    await pressButton(win, 'Abrir Oh My Pi');
    if (!scenario) assert.equal(runtimeCount(app.pid),0,'No browser runtime on chat startup');
    await pressButton(win, 'Navegador do projeto');
    if (earlyScenario) { await earlyScenario(win, profile); return; }
    if (missingRuntime) {
      const deadline = Date.now() + 8000;
      while (!(await win.ax()).includes('WebView2:') && Date.now() < deadline) await delay(100);
      assert.match(await win.ax(), /Não foi possível (abrir|iniciar) o WebView2:/);
      await pressButton(win,'Fechar aba 2');
      const [chat] = await win.find({title:'Mensagem ao agente'});
      assert.ok(chat, await win.ax());
      await chat.type('Rascunho sem navegador');
      assert.match(await win.ax(), /Rascunho sem navegador/);
      return;
    }
    const loaded = Date.now() + 12000;
    while (!await welcome() && Date.now() < loaded) await delay(100);
    assert.ok(await welcome(), 'WebView2 must display its start page');
    assert.ok(!(await win.ax()).includes('Mensagem ao agente'), 'Browser occupies its own tab');
    if (scenario) { await scenario(win, profile); return; }
    const resize = async maximized => {
      // UIA refuses caption actions on some background windows; resize only the fixture HWND.
      const script = `Add-Type 'using System;using System.Runtime.InteropServices;public class FixtureWindow {
        [DllImport("user32")] public static extern bool ShowWindow(IntPtr w,int c);
        [DllImport("user32")] public static extern bool SetWindowPos(IntPtr w,IntPtr after,int x,int y,int width,int height,uint flags);
      }'; $handle = [IntPtr]${Number(record.id)}; [void][FixtureWindow]::ShowWindow($handle,${maximized ? 3 : 9});
      ${maximized ? '' : `Add-Type -AssemblyName System.Windows.Forms
        $area = [System.Windows.Forms.Screen]::FromHandle($handle).WorkingArea
        $width = [Math]::Min(900,[int]($area.Width * 0.75)); $height = [Math]::Min(640,[int]($area.Height * 0.75))
        if (-not [FixtureWindow]::SetWindowPos($handle,[IntPtr]::Zero,0,0,$width,$height,0x16)) {throw "Could not size the fixture"}`}`;
      execFileSync('powershell.exe',['-NoProfile','-Command',script],{windowsHide:true});
      await waitFor(win, maximized ? 'Restaurar' : 'Maximizar');
      return computer.window(record.id);
    };
    assert.ok(runtimeCount(app.pid)>0,'The fixture owns a running WebView2');
    await pressButton(win,'Nova aba');
    const [browserItem] = await win.find({role:'menuitem',title:'Navegador'});
    assert.ok(browserItem,'Nova aba must offer the browser');
    await browserItem.click();
    await waitFor(win,'Fechar aba 3');
    await waitFor(win,'Sobre o preview');
    assert.equal((await win.find({role:'button',title:'Navegador: Preview do projeto'})).length,2);
    await pressButton(win,'Fechar aba 3');
    await waitFor(win,'Sobre o preview');
    await pressButton(win,'Chat 1: Oh My Pi');
    assert.equal(await welcome(),false,'Inactive browser must not intercept the chat');
    await pressButton(win,'Navegador: Preview do projeto');
    await waitFor(win,'Sobre o preview');
    await pressButton(win, 'Novo workspace');
    assert.equal(await welcome(), false, 'Modal obscures the native page');
    const [field] = await win.find({role:'textfield', title:'Nome'});
    await field.type('Texto no Phoenix');
    assert.match(await win.ax(), /Texto no Phoenix/);
    await pressButton(win, 'Cancelar');
    await waitFor(win,'Sobre o preview');
    await pressButton(win,'Fechar aba 2');
    assert.equal(await welcome(), false, 'Closing removes the native page');
    const end=Date.now()+15000;
    while(runtimeCount(app.pid)>0 && Date.now()<end) await delay(200);
    assert.equal(runtimeCount(app.pid),0,'Closing the last browser releases the fixture runtime');
    const [chat]=await win.find({title:'Mensagem ao agente'});
    await chat.type('Rascunho após fechar o navegador');
    assert.match(await win.ax(),/Rascunho após fechar o navegador/);
    await pressButton(win, 'Navegador do projeto');
    const reopened = Date.now() + 12000;
    while (!await welcome() && Date.now() < reopened) await delay(100);
    assert.ok(await welcome(), 'Closed browser must reopen');
    await verifyViewportResize(win, resize);
    await pressButton(win,'Fechar aba 4');
  } finally {
    if (app && app.exitCode === null && app.signalCode === null) {
      const exited = new Promise(resolve => app.once('exit', resolve));
      app.kill(); await exited;
    }
    // Node retries locked Windows profile files while the shared runtime shuts down.
    execFileSync('node.exe', ['-e', "require('fs').rmSync(process.argv[1], {recursive:true,force:true,maxRetries:12,retryDelay:150})", profile], {windowsHide:true});
  }
}
