import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { setTimeout as delay } from 'node:timers/promises';
import { pressButton } from './window-controls.mjs';

async function serve(name, port = 0) {
  const server = createServer((req,res) => {
    if (req.url === '/redirect') { res.writeHead(302, {location:'/checkout'}); res.end(); return; }
    res.setHeader('Content-Type','text/html; charset=utf-8');
    res.setHeader('Cache-Control','no-store');
    res.end(`<title>${name}${req.url.split('?')[0]}</title><h1>${name}${req.url.split('?')[0]}</h1><form action="/submitted"><label>Senha<input type=password value=private-form-value></label><button>Salvar</button></form><aside>Texto fora da seleção</aside>`);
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

export async function verifyNavigation(win, inspect) {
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
    if (inspect) await inspect(win,base);
  } finally { await a?.close(); await b.close(); }
}

export async function verifyPicker(win, after) {
  const server = await serve('Checkout');
  try {
    const base = `http://127.0.0.1:${server.port}`;
    await go(win,base+'/checkout?token=private-query#secret');
    await waitFor(win,'Checkout/checkout');
    await pressButton(win,'Selecionar elemento');
    await waitFor(win,'Cancelar seleção');
    const [button] = await win.find({role:'button',title:'Salvar'});
    const shot = await win.screenshot({silent:true}), box = await button.bounds(), bounds = win.bounds;
    assert.ok(!shot.covered, 'Fixture window must be visible');
    const x=Math.round((box.x+box.width/2-bounds.x)*shot.width/bounds.width), y=Math.round((box.y+box.height/2-bounds.y)*shot.height/bounds.height);
    await win.move(x,y);
    await win.click(x,y);
    const tree = await waitFor(win,'Seleção: button Salvar');
    assert.ok(!tree.includes('Checkout/submitted'), 'Selection must not submit the form');
    if (after) await after(base);
  } finally { await server.close(); }
}
