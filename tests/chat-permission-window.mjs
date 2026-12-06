import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pasteFixture } from './chat-window.mjs';

async function until(check, label) {
  const end = Date.now() + 15000;
  do { const result = await check(); if (result) return result; await delay(50); } while (Date.now() < end);
  throw Error(`Not observed: ${label}`);
}

export async function verifyChatPermission(computer, executable, inspect, {recovery=false}={}) {
  const root = await mkdtemp(join(tmpdir(), 'Phoenix Claude '));
  const profile = join(root,'profile'), project = join(root,'workspace');
  const shim = join(root,'fixture.cmd'), trace = join(root,'wire.jsonl');
  let app, closed, win;
  try {
    await Promise.all([mkdir(join(profile,'Phoenix IDE'),{recursive:true}), mkdir(project)]);
    await writeFile(shim, `@echo off\r\nnode.exe "${resolve('tests/fixtures/chat-claude.mjs')}" %*\r\n`);
    await writeFile(trace,'');
    await writeFile(join(profile,'Phoenix IDE','projects.json'), JSON.stringify({folders:[project],current:project,agent_chat:true,programs:[null,null,shim,null,null]}));
    app = spawn(executable, [], {cwd:project,env:{...process.env,LOCALAPPDATA:profile,PHOENIX_CHAT_TRACE:trace,PHOENIX_CHAT_LIVE_TEST:'1',PHOENIX_CHAT_RECOVERY:recovery?'1':'0'},stdio:'ignore'});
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
    if (recovery) {
      const click = async title => (await get(title)).click();
      const userFrames = async () => (await frames()).filter(f=>f.type==='user');
      const mark = stage => writeFile(`${trace}.${stage}`,'');
      await click('Mensagem ao agente'); await win.type('Confira o anexo ');
      await pasteFixture(win,'mixed',async()=>until(async()=>(await win.ax()).includes('linha 1'),'mixed clipboard retained text'));
      assert.equal(await find('Remover imagem #1'),undefined,'the bitmap representation is not a second attachment');
      await pasteFixture(win,'amber',()=>get('Remover imagem #1'));
      await click('Modelo: Alpha'); await get('Beta'); await win.type('Beta'); await win.press('enter');
      await until(async ()=>(await frames()).some(f=>f.request?.subtype==='set_model'),'model change pending');
      await click('Enviar');
      await get('Cancelar envio');
      await mark('reject-model');
      await until(async()=>(await get('Enviar')).enabled,'rejected draft can be sent again');
      assert.deepEqual(await userFrames(),[],'a rejected setting cannot send with the old model');
      assert.equal(await find('Sua mensagem'),undefined,'unsent prompt must not enter history');
      await get('Remover imagem #1');
      await click('Modelo: Alpha'); await get('Beta'); await mark('start-task');
      await get('Interromper'); await mark('finish-task'); await get('Modelo: Alpha');
      assert.equal(await find('Beta'),undefined,'background completion must not reopen the model picker');
      await click('Modelo: Alpha'); await get('Beta'); await mark('ask');
      await click('Negar'); await until(async()=>(await responses()).some(f=>f.response.response?.behavior==='deny'),'fixture permission denied');
      await get('Modelo: Alpha');
      assert.equal(await find('Beta'),undefined,'a permission request must dismiss the model picker');
      await click('Enviar');
      const outgoing = await until(async()=>(await userFrames())[0],'retry delivered');
      assert.equal(outgoing.message.content[0].text,'Confira o anexo linha 1\tvalor');
      assert.equal(outgoing.message.content[1].type,'image');
      await until(async()=>!await find('Remover imagem #1'),'accepted attachment left composer');
      await click('Interromper');
      await until(async()=>(await frames()).some(f=>f.request?.subtype==='interrupt') && (await get('Interromper')).enabled,'rejected interrupt can be retried');
      await click('Interromper'); await get('Enviar');
      assert.equal((await frames()).filter(f=>f.request?.subtype==='interrupt').length,2);
      assert.equal((await userFrames()).length,1);
      return {draftAndImageRecovered:true,closedPicker:true,interruptRetried:true};
    }
    await (await get('Mensagem ao agente')).click();
    await win.type('Crie o catálogo product.html'); await win.press('enter');
    for (let i=0; i<4; i++) {
      const label = `Conferindo a seção ${i+1} do catálogo.`;
      await until(async () => {
        const buttons = (await win.find({role:'button',limit:128})).map(e=>e.title ?? '');
        return buttons.filter(s=>s.startsWith('Recolher Raciocínio:')).length === 1
          && buttons.some(s=>s.startsWith('Recolher Raciocínio:') && s.includes(label))
          && buttons.filter(s=>s.startsWith('Expandir Raciocínio:')).length === i;
      },`only thought ${i+1} open`);
      await writeFile(`${trace}.thought-${i}`,'');
    }
    await get('Recolher alteração: product.html');
    assert.ok(await win.expect('The visible code preview shows <p>Antigo</p> on a minus row and the partial text <p>Novo on a plus row, not tool argument JSON.'), 'live edit shown before its final fragment');
    if (inspect) await inspect(win,'edit');
    await writeFile(`${trace}.edit-start`,'');
    assert.ok(await until(()=>win.expect('The live edit preview shows a separate added line containing <p>Disponível</p>.'),'decoded multiline edit before completion'));
    await writeFile(`${trace}.edit-end`,'');
    await get('Expandir alteração: product.html');
    await get('Recolher alteração: catalog.js');
    assert.ok(await win.expect('A live addition row shows the incomplete source line “const catalog = [” for catalog.js; no JSON wrapper around the source.'));
    await writeFile(`${trace}.write-start`,'');
    assert.ok(await until(()=>win.expect('The open catalog.js diff contains a separate new line with the quoted literal \"café\", rendered as source code.'),'write advances before close'));
    await writeFile(`${trace}.write-end`,'');
    await get('Negar'); await get('Permitir uma vez');
    await until(async () => (await win.find({role:'button',limit:128})).some(e=>e.title?.startsWith('Permitir nesta sessão')), 'explicit session choice');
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
    return {thoughtPhases:4,streamedTools:['Edit','Write'],sessionChoiceVisible:true,permission:'denied'};
  } catch (error) {
    if (win) error.message += `\n${await win.ax().catch(()=> 'Janela indisponível')}`;
    throw error;
  } finally {
    try { if (app?.pid && app.exitCode === null) app.kill(); if (closed) await closed; }
    finally { await rm(root,{recursive:true,force:true,maxRetries:5,retryDelay:150}); }
  }
}
