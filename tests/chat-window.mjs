import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

async function until(check, label) {
  const end = Date.now() + 15000;
  do { const value = await check(); if (value) return value; await delay(50); } while (Date.now() < end);
  throw Error(`Not observed: ${label}`);
}

// Replay a real ACP handshake offline, including a burst, a declined permission and cancellation.
export async function verifyChat(computer, executable, inspect) {
  const root = await mkdtemp(join(tmpdir(), 'Phoenix chat '));
  const profile = join(root, 'profile'), project = join(root, 'workspace');
  const settings = join(profile, 'Phoenix IDE', 'projects.json');
  const shim = join(root, 'fixture.cmd'), trace = join(root, 'wire.jsonl');
  await Promise.all([mkdir(join(profile,'Phoenix IDE'),{recursive:true}), mkdir(project)]);
  await writeFile(shim, `@echo off\r\nnode.exe "${resolve('tests/fixtures/chat-acp.mjs')}" %*\r\n`);
  await writeFile(settings, JSON.stringify({folders:[project],current:project,programs:[null,process.env.ComSpec,null,shim]}));
  const app = spawn(executable, [], {cwd:project,env:{...process.env,LOCALAPPDATA:profile,PHOENIX_CHAT_TRACE:trace},stdio:'ignore'});
  const exited = new Promise(resolve => app.once('exit',resolve));
  let win;
  try {
    win = await until(async () => {
      const found = (await computer.windows({title:'Phoenix IDE'})).find(w => w.pid === app.pid);
      return found && computer.window(found.id);
    }, 'test window');
    const find = async (title, role) => {
      const activity = /^(Expandir|Recolher) (Ferramenta|Raciocínio)$/.test(title);
      const nodes = await win.find(activity ? {role:'button',limit:128} : {title, ...(role && {role})});
      return nodes.find(e => e.title === title || (activity && e.title?.startsWith(`${title}: `)));
    };
    const get = title => until(()=>find(title),title);
    const click = async title => (await get(title)).click();
    const frames = async () => (await readFile(trace,'utf8').catch(()=>'' )).split('\n').filter(Boolean).map(l=>JSON.parse(l));
    await click('Abrir Codex'); await get('Sessão 1: Codex');
    await click('Preferências'); await click('Chat');
    await until(async () => JSON.parse(await readFile(settings,'utf8')).agent_chat, 'saved chat mode');
    await click('Nova sessão'); await click('Abrir Oh My Pi'); await get('Chat 2: Oh My Pi');
    await click('Modelo local: Atlas Mini'); await win.type('Atlas Pro'); await win.press('enter');
    await until(async () => (await frames()).some(f => f.method==='session/set_config_option' && f.params.value==='Atlas Pro'),'filtered model reached provider');
    await get('Modelo local: Atlas Pro');
    await click('Nível de pensamento: Baixo'); await click('Alto');
    await until(async () => (await frames()).some(f => f.method==='session/set_config_option' && f.params.value==='Alto'),'chosen effort reached provider');
    await click('Mais opções'); await click('Modo: Leitura'); await click('Plano');
    await until(async () => (await frames()).some(f => f.method==='session/set_config_option' && f.params.value==='Plano'),'advanced option reached provider');
    await click('Fechar opções');
    const send = async (text, button=false) => { const field=await get('Mensagem ao agente'); await field.click(); await win.type(text); if(button) await click('Enviar'); else await win.press('enter'); };
    const start = performance.now();
    await send('Como funciona o chat nativo?', true);
    const tool = () => find('Expandir Ferramenta');
    const description = async () => (await tool())?.title ?? '';
    await until(async () => (await description()).includes('Em andamento'), 'live tool start before its result');
    const burstMs = Math.round(performance.now()-start);
    const liveClock = async () => (await win.ax()).match(/Trabalhando há (\d+)s/);
    await until(async () => Number((await liveClock())?.[1]) >= 1, 'clock advances during provider silence');
    if (inspect) await inspect(win, 'live');
    await writeFile(`${trace}.tool`, '');
    await until(async () => (await description()).includes('Concluído'), 'tool completion within the same turn');
    await until(async () => (await win.ax({all:true})).includes('A leitura começou.') || await win.expect('A resposta do agente já exibe o texto “A leitura começou.”'), 'partial response visible before the next frame');
    await writeFile(`${trace}.partial`, '');
    await get('Negar uma vez: Recusar teste');
    await click('Expandir Ferramenta'); await get('Recolher Ferramenta');
    await click('Expandir Raciocínio'); await get('Recolher Raciocínio');
    assert.ok(!(await frames()).some(f => f.id==='approval' && f.result),'permission must wait for user');
    await click('Recolher Raciocínio'); await click('Recolher Ferramenta');
    await click('Negar uma vez: Recusar teste');
    await until(async () => !(await find('Interromper')), 'first turn finished');
    const receipt = await until(async () => (await win.ax()).match(/Trabalhou por \d+s/)?.[0], 'elapsed receipt');
    assert.equal(await tool(), undefined, 'finished activity collapses without hiding the answer');
    await click(receipt); await get('Expandir Ferramenta'); await get('Expandir Raciocínio');
    assert.equal(await find('Copiar mensagem'), undefined, 'no copy buttons in the transcript');
    assert.equal((await get('Enviar')).enabled, false, 'clearing the submitted draft disables send');
    await get('Modelo local: Atlas Pro');
    if (inspect) await inspect(win, 'finished');
    await until(async () => (await frames()).some(f=>f.id==='approval' && f.result?.outcome?.optionId==='deny'),'declined response');
    await send('Interromper este turno');
    await until(async () => (await frames()).filter(f=>f.method==='session/prompt').length===2,'second turn');
    await click('Interromper');
    await until(async () => (await frames()).some(f => f.method==='session/cancel'),'cancel reached provider');
    await until(async () => !(await liveClock()) && !(await find('Interromper')), 'cancellation freezes the second clock');
    await get(receipt);
    await click('Preferências'); await click('Terminal');
    await click('Nova sessão'); await click('Abrir Codex'); await get('Sessão 3: Codex'); await get('Chat 2: Oh My Pi');
    return {deltas:1000,burstToActionableMs:burstMs,permission:'declined',cancelled:true};
  } catch (error) {
    if (win && inspect) await inspect(win);
    if (win) error.message += `\n${await win.ax()}`;
    throw error;
  } finally {
    if(app.exitCode===null) app.kill();
    await exited;
    await rm(root,{recursive:true,force:true,maxRetries:5,retryDelay:150});
  }
}
