import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

async function until(check, label) {
  const end = Date.now() + 15000;
  do { const result = await check(); if (result) return result; await delay(50); } while (Date.now() < end);
  throw Error(`Not observed: ${label}`);
}

export async function verifyChatPermission(computer, executable, inspect) {
  const root = await mkdtemp(join(tmpdir(), 'Phoenix Claude '));
  const profile = join(root,'profile'), project = join(root,'workspace');
  const shim = join(root,'fixture.cmd'), trace = join(root,'wire.jsonl');
  let app, closed, win;
  try {
    await Promise.all([mkdir(join(profile,'Phoenix IDE'),{recursive:true}), mkdir(project)]);
    await writeFile(shim, `@echo off\r\nnode.exe "${resolve('tests/fixtures/chat-claude.mjs')}" %*\r\n`);
    await writeFile(trace,'');
    await writeFile(join(profile,'Phoenix IDE','projects.json'), JSON.stringify({folders:[project],current:project,agent_chat:true,programs:[null,null,shim,null,null]}));
    app = spawn(executable, [], {cwd:project,env:{...process.env,LOCALAPPDATA:profile,PHOENIX_CHAT_TRACE:trace},stdio:'ignore'});
    closed = new Promise(done => app.once('close',done));
    await new Promise((ok,fail) => { app.once('spawn',ok); app.once('error',fail); });
    win = await until(async () => {
      const found = (await computer.windows({title:'Phoenix IDE'})).find(w => w.pid === app.pid);
      return found && computer.window(found.id);
    }, 'Phoenix fixture window');
    const find = async title => (await win.find({title})).find(e=>e.title === title);
    const get = title => until(()=>find(title),title);
    const frames = async () => (await readFile(trace,'utf8')).split('\n').slice(0,-1).map(JSON.parse);
    const responses = async () => (await frames()).filter(f => f.type === 'control_response');
    await (await get('Abrir Claude Code')).click();
    await until(async () => (await frames()).some(f=>f.request?.subtype === 'get_settings'),'Claude handshake');
    await (await get('Mensagem ao agente')).click();
    await win.type('Crie o catálogo product.html'); await win.press('enter');
    await get('Negar'); await get('Permitir uma vez');
    // AX may expose clipped descendants. Verify the actual unscrolled window, not just their names.
    assert.ok(await win.expect('The currently visible permission card shows the heading “Gravar product.html?” and both action buttons “Negar” and “Permitir uma vez” fully visible simultaneously, without scrolling.', {threshold:0.9}), 'Write target and both actions must be visible before scrolling');
    if (inspect) await inspect(win,'permission');
    assert.deepEqual(await responses(), [], 'no decision before the native button click');
    await (await get('Negar')).click();
    await until(async () => !(await find('Interromper')) && !(await find('Negar')), 'denied turn completed');
    const decisions = await responses();
    assert.equal(decisions.length,1);
    const {subtype,request_id,response} = decisions[0].response;
    assert.equal(subtype,'success'); assert.equal(request_id,'permission-product-write');
    assert.deepEqual(Object.keys(response).sort(), ['behavior','message']);
    assert.equal(response.behavior,'deny'); assert.ok(response.message.trim());
    assert.deepEqual(await readdir(project), [], 'denied write leaves the disposable workspace unchanged');
    return {target:'product.html',bothActionsVisible:true,permission:'denied'};
  } finally {
    try { if (app?.pid && app.exitCode === null) app.kill(); if (closed) await closed; }
    finally { await rm(root,{recursive:true,force:true,maxRetries:5,retryDelay:150}); }
  }
}
