import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pressButton } from './window-controls.mjs';
import { pasteFixture } from './chat-window.mjs';

async function serve(name, port = 0) {
  const server = createServer((req,res) => {
    if (req.url === '/redirect') { res.writeHead(302, {location:'/checkout'}); res.end(); return; }
    res.setHeader('Content-Type','text/html; charset=utf-8');
    res.setHeader('Cache-Control','no-store');
    const long = req.url.startsWith('/long'), title = name+(long ? '/long' : req.url.split('?')[0]);
    res.end(`<title>${title}</title><h1>${title}</h1><button>Outro</button><form id="target" action="/submitted" style="margin-top:${long ? '150vh' : 0}"><label>Senha<input type=password value=private-form-value></label><button>Salvar</button></form><aside>Texto fora da seleção</aside><script>setInterval(()=>window.chrome?.webview?.postMessage({type:'selection',text:'unexpected-page-message'}),300)</script>`);
  });
  await new Promise((ok,fail) => { server.once('error',fail); server.listen(port,'127.0.0.1',ok); });
  return { port:server.address().port, close:()=>new Promise(ok=>{server.close(ok);server.closeAllConnections?.();}) };
}

export async function waitFor(win,text) {
  const end = Date.now()+10000;
  do { const tree = await win.ax(); if (tree.includes(text)) return tree; await delay(80); } while(Date.now()<end);
  assert.fail(`Missing ${text}: ${(await win.ax()).slice(-2200)}`);
}

export async function go(win,url) {
  const [field] = await win.find({title:'Endereço do navegador',role:'textfield'});
  assert.ok(field,'Browser address field'); await field.click(); await win.press('ctrl+a'); await win.type(url); await win.press('enter');
}

export async function verifyNavigation(win) {
  let a = await serve('Alpha'); const b = await serve('Beta');
  const base = `http://127.0.0.1:${a.port}`, port = a.port;
  try {
    await go(win,'file:///C:/Windows');await waitFor(win,'Endereço inválido');
    await go(win,base+'/first'); await waitFor(win,'Alpha/first');
    await go(win,base+'/redirect');await waitFor(win,'Alpha/checkout');
    await pressButton(win,'Voltar');await waitFor(win,'Alpha/first');
    await pressButton(win,'Avançar');await waitFor(win,'Alpha/checkout');
    await pressButton(win,'Abrir: Beta');await pressButton(win,'Navegador do projeto');await waitFor(win,'Sobre o preview');
    await go(win,`http://127.0.0.1:${b.port}/other`);await waitFor(win,'Beta/other');
    await pressButton(win,'Abrir: project');await waitFor(win,'Alpha/checkout');
    await a.close(); a = null;
    await pressButton(win,'Recarregar');await waitFor(win,'Servidor indisponível');
    a = await serve('Recuperado',port);await pressButton(win,'Recarregar');await waitFor(win,'Recuperado/checkout');
  } finally { await a?.close(); await b.close(); }
}

async function clickWeb(win,title) {
  await win.raise();
  const [node] = await win.find({role:'button',title});
  const shot=await win.screenshot({silent:true}), box=await node.bounds(), bounds=win.bounds;
  assert.ok(!shot.covered,'Fixture window must be visible');
  const x=Math.round((box.x+box.width/2-bounds.x)*shot.width/bounds.width), y=Math.round((box.y+box.height/2-bounds.y)*shot.height/bounds.height);
  await win.move(x,y); await win.click(x,y);
}

function clipboardSequence() {
  return execFileSync('powershell.exe',['-NoProfile','-Command',`Add-Type 'using System.Runtime.InteropServices;public class Sequence{[DllImport("user32")] public static extern uint GetClipboardSequenceNumber();}';[Sequence]::GetClipboardSequenceNumber()`],{windowsHide:true,encoding:'utf8'}).trim();
}

async function withPickedButton(win, after) {
  const server = await serve('Checkout');
  try {
    const base = `http://127.0.0.1:${server.port}`;
    await go(win,base+'/checkout?token=private-query#secret');
    await waitFor(win,'Checkout/checkout');
    const clipboard = clipboardSequence();
    await pressButton(win,'Selecionar elemento');
    await waitFor(win,'Cancelar seleção');
    await clickWeb(win,'Salvar');
    const tree = await waitFor(win,'Seleção: button Salvar');
    assert.ok(!tree.includes('Checkout/submitted'), 'Selection must not submit the form');
    assert.equal(clipboardSequence(),clipboard,'Selection must not touch the clipboard');
    if (after) await after(base);
  } finally { await server.close(); }
}

export async function verifyPicker(win) { await withPickedButton(win); }

export async function verifyDelivery(win, profile) {
  const frames = async () => (await readFile(join(profile,'rpc.jsonl'),'utf8')).trim().split('\n').map(line=>JSON.parse(line)).filter(f=>f.method==='session/prompt');
  await withPickedButton(win,async base=>{
    assert.equal((await frames()).length,0,'Picking must not send a message');
    await win.type(' Alinhe este botão.');
    await waitFor(win,'Alinhe este botão.');
    await pressButton(win,'Seleção: button Salvar');
    await waitFor(win,'Contexto do elemento');
    const [panel]=await win.find({title:'Contexto do elemento'});
    const [paragraph]=await panel.children();
    const expected=paragraph.title;
    await go(win,base+'/next');await waitFor(win,'Checkout/next');
    await pressButton(win,'Enviar');
    const end=Date.now()+5000;
    let turns=await frames();
    while(!turns.length && Date.now()<end) {await delay(50);turns=await frames();}
    assert.equal(turns.length,1);
    const parts=turns[0].params.prompt;
    assert.equal(parts[0].text,expected);
    assert.equal(parts.length,2);assert.ok(parts[0].text.includes(`Página: ${base}/checkout\n`));
    assert.ok(parts[0].text.includes('<button>Salvar</button>'));
    assert.match(parts[0].text,/Papel: button\nSeletor: html:nth-child\(1\) > body:nth-child\(2\) > form:nth-child\(3\) > button:nth-child\(2\)\n/);
    assert.doesNotMatch(parts[0].text,/private-query|private-form-value|#secret|Texto fora da seleção/);
    assert.ok(Buffer.byteLength(parts[0].text)<=8192);
    assert.equal(parts[1].text.trim(),'Alinhe este botão.');
  });
}

export async function verifyCancellation(win) {
  const server=await serve('Guard');
  try {
    await go(win,`http://127.0.0.1:${server.port}/checkout`);
    await waitFor(win,'Guard/checkout');
    const arm=async()=>{await pressButton(win,'Selecionar elemento');await waitFor(win,'Cancelar seleção');};
    await arm(); await win.press('escape'); await waitFor(win,'Selecionar elemento');
    assert.ok(!(await win.ax()).includes('Remover elemento'));
    await arm(); await pressButton(win,'Recarregar'); await waitFor(win,'Selecionar elemento');
    await arm(); await pressButton(win,'Abrir: Beta'); await pressButton(win,'Abrir: project');
    await waitFor(win,'Selecionar elemento');
    await clickWeb(win,'Salvar'); await waitFor(win,'Guard/submitted');
    assert.ok(!(await win.ax()).includes('Remover elemento'));
    await pressButton(win,'Abrir: Beta'); await pressButton(win,'Navegador do projeto');
    await waitFor(win,'Sobre o preview'); await pressButton(win,'Selecionar elemento');
    await waitFor(win,'Abra ou escolha um chat');
  } finally { await server.close(); }
}

export async function verifyMixedDraft(win, profile) {
  await withPickedButton(win,async base=>{
    await win.type(' comparar ');
    await pasteFixture(win,'blue',()=>waitFor(win,'Remover imagem #2'));
    await pressButton(win,'Selecionar elemento');await waitFor(win,'Cancelar seleção');await clickWeb(win,'Outro');
    await waitFor(win,'Remover elemento #3');
    await pressButton(win,'Remover elemento #1');
    assert.ok(!(await win.ax()).includes('Remover elemento #1'));
    await win.press('ctrl+z');await waitFor(win,'Remover elemento #1');
    await win.press('ctrl+y');assert.ok(!(await win.ax()).includes('Remover elemento #1'));
    await go(win,base+'/next');await waitFor(win,'Checkout/next');
    await pressButton(win,'Enviar');
    const end=Date.now()+5000;
    do {
      const frames=(await readFile(join(profile,'rpc.jsonl'),'utf8')).trim().split('\n').map(s=>JSON.parse(s));
      const parts=frames.find(f=>f.method==='session/prompt')?.params.prompt;
      if(parts){assert.deepEqual(parts.map(p=>p.type),['text','image','text']);assert.equal(parts[0].text.trim(),'comparar');assert.ok(parts[2].text.includes('<button>Outro</button>'));return;}
      await delay(50);
    } while(Date.now()<end);
    assert.fail('Mixed draft not delivered');
  });
}

export async function verifyLongPage(win, profile) {
  const server=await serve('Large');
  try {
    await go(win,`http://127.0.0.1:${server.port}/long${'x'.repeat(8500)}#target`);
    await waitFor(win,'Large/long');
    await pressButton(win,'Selecionar elemento');await waitFor(win,'Cancelar seleção');await clickWeb(win,'Salvar');
    await waitFor(win,'Seleção: button Salvar');await pressButton(win,'Enviar');
    const deadline=Date.now()+5000;
    while(Date.now()<deadline) {
      const frames=(await readFile(join(profile,'rpc.jsonl'),'utf8')).trim().split('\n').map(s=>JSON.parse(s));
      const parts=frames.find(f=>f.method==='session/prompt')?.params.prompt;
      if(parts){assert.equal(parts.length,1);assert.ok(Buffer.byteLength(parts[0].text)<=8192);assert.ok(parts[0].text.endsWith('[conteúdo truncado]'));return;}
      await delay(50);
    }
    assert.fail('Truncated capture not delivered');
  } finally { await server.close(); }
}

export async function verifyDestinations(win) {
  await withPickedButton(win,async base=>{
    await pressButton(win,'Selecionar elemento');await waitFor(win,'Cancelar seleção');
    await pressButton(win,'Nova sessão');await pressButton(win,'Abrir Oh My Pi');
    await waitFor(win,'Selecionar elemento');
    assert.ok(!(await win.ax()).includes('Remover elemento #1'));
    await pressButton(win,'Selecionar elemento');await waitFor(win,'Cancelar seleção');
    await pressButton(win,'Fechar aba 2');await waitFor(win,'Encerrar sessão');await pressButton(win,'Encerrar sessão');await waitFor(win,'Selecionar elemento');
    await waitFor(win,'Remover elemento #1');
    await pressButton(win,'Abrir: Beta');await pressButton(win,'Abrir Oh My Pi');
    await pressButton(win,'Navegador do projeto');await waitFor(win,'Sobre o preview');
    assert.ok(!(await win.ax()).includes('Remover elemento #1'));
    await go(win,base+'/segundo');await waitFor(win,'Checkout/segundo');
    await pressButton(win,'Selecionar elemento');await waitFor(win,'Cancelar seleção');await clickWeb(win,'Outro');
    await waitFor(win,'Seleção: button Outro');
    await pressButton(win,'Abrir: project');await waitFor(win,'Seleção: button Salvar');
    assert.ok(!(await win.ax()).includes('Seleção: button Outro'));
    await pressButton(win,'Navegador do projeto');
    const [chat]=await win.find({title:'Mensagem ao agente'});await chat.type('Continuar no projeto');
    await waitFor(win,'Continuar no projeto');
  });
}
