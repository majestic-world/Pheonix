import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { copyFile, mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { gitEnvironment } from './git-environment.mjs';
import { pressButton } from './window-controls.mjs';

export async function verifyBrowserPanel(computer, executable, { missingRuntime = false, installed = false, scenario } = {}) {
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
    const welcome = async () => (await win.ax()).includes('Preview do projeto');
    await pressButton(win, 'Abrir Oh My Pi');
    await pressButton(win, 'Navegador do projeto');
    if (missingRuntime) {
      const deadline = Date.now() + 8000;
      while (!(await win.ax()).includes('WebView2:') && Date.now() < deadline) await delay(100);
      assert.match(await win.ax(), /Não foi possível (abrir|iniciar) o WebView2:/);
      const [chat] = await win.find({title:'Mensagem ao agente'});
      assert.ok(chat, await win.ax());
      await chat.type('Rascunho sem navegador');
      assert.match(await win.ax(), /Rascunho sem navegador/);
      return;
    }
    const loaded = Date.now() + 12000;
    while (!await welcome() && Date.now() < loaded) await delay(100);
    assert.ok(await welcome(), 'WebView2 must display its start page');
    if (scenario) { await scenario(win, profile); return; }
    const resize = async command => {
      // UIA refuses caption actions on some background windows; target the fixture HWND only.
      const script = `Add-Type 'using System;using System.Runtime.InteropServices;public class FixtureWindow{[DllImport("user32")] public static extern bool ShowWindowAsync(IntPtr w,int c);}'; [void][FixtureWindow]::ShowWindowAsync([IntPtr]${Number(record.id)},${command})`;
      execFileSync('powershell.exe',['-NoProfile','-Command',script],{windowsHide:true});
      const caption = command === 3 ? 'Restaurar' : 'Maximizar';
      const deadline = Date.now() + 3000;
      while (!(await win.find({role:'button',title:caption})).length && Date.now() < deadline) await delay(100);
      const [page] = await win.find({role:'button',title:'Sobre o preview'});
      assert.ok(page, 'Interactive page must remain available after resizing');
      return (await page.bounds()).x;
    };
    const maximizedX = await resize(3);
    const restoredX = await resize(9);
    assert.notEqual(maximizedX, restoredX, 'The page must follow the resized layout');
    const [tab] = await win.find({role:'button', title:'Chat 1: Oh My Pi'});
    await tab.click({button:'right'});
    assert.match(await win.ax(), /menuitem "Fechar à direita"/);
    assert.equal(await welcome(), false, 'Context menu must obscure the native surface');
    await win.press('escape');
    assert.ok(await welcome(), 'Closing a context menu restores the page');
    const [chat] = await win.find({title:'Mensagem ao agente'});
    assert.ok(chat, await win.ax());
    await chat.click();
    await chat.type('Rascunho ao lado da página');
    assert.match(await win.ax(), /Rascunho ao lado da página/);
    await pressButton(win, 'Novo workspace');
    assert.equal(await welcome(), false, 'Modal obscures the native page');
    const [field] = await win.find({role:'textfield', title:'Nome'});
    await field.type('Texto no Phoenix');
    assert.match(await win.ax(), /Texto no Phoenix/);
    await pressButton(win, 'Cancelar');
    assert.ok(await welcome(), 'Dismissing the modal restores the page');
    await pressButton(win, 'Navegador do projeto');
    assert.equal(await welcome(), false, 'Closing removes the native page');
    await pressButton(win, 'Navegador do projeto');
    const reopened = Date.now() + 12000;
    while (!await welcome() && Date.now() < reopened) await delay(100);
    assert.ok(await welcome(), 'Closed browser must reopen');
    await pressButton(win, 'Navegador do projeto');
  } finally {
    if (app && app.exitCode === null && app.signalCode === null) {
      const exited = new Promise(resolve => app.once('exit', resolve));
      app.kill(); await exited;
    }
    // Node retries locked Windows profile files while the shared runtime shuts down.
    execFileSync('node.exe', ['-e', "require('fs').rmSync(process.argv[1], {recursive:true,force:true,maxRetries:12,retryDelay:150})", profile], {windowsHide:true});
  }
}
