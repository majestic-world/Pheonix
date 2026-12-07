import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { clipboardFixture } from './chat-window.mjs';
import { pressButton } from './window-controls.mjs';

async function serve(name, port = 0) {
  const server = createServer((req,res) => {
    if (req.url === '/redirect') { res.writeHead(302, {location:'/checkout'}); res.end(); return; }
    if (req.url === '/large-path') { res.writeHead(302, {location:'/long'+'x'.repeat(8500)+'#target'}); res.end(); return; }
    res.setHeader('Content-Type','text/html; charset=utf-8');
    res.setHeader('Cache-Control','no-store');
    const long=req.url.startsWith('/long'), title=name+(long?'/long':req.url.split('?')[0]);
    let target = '<button>Salvar</button>';
    if (long) {
      target = '<span id="verb" aria-hidden="true">Salvar</span><span style="display:none"><span id="object">alterações</span></span><span id="when" style="visibility:hidden">agora</span><span id="extra"><span contenteditable="true" aria-hidden="true">private-edit</span></span><input type="submit" value="private-submit" aria-label="wrong-fallback" aria-labelledby="verb object when extra">';
    } else if (name === 'Checkout') {
      const decoration = '<span aria-hidden="true" style="position:absolute;clip-path:inset(100%)"><img alt="private-icon"></span><span style="display:none"><img alt="private-display"></span><img style="position:absolute;visibility:hidden" alt="private-visibility">';
      target = '<i hidden></i>'.repeat(2000) + `<button style="min-width:6em;min-height:2em">${decoration}<img alt="Salvar" style="position:absolute;width:1px;height:1px;clip-path:inset(100%);pointer-events:none"></button><i hidden></i>`;
    }
    res.end(`<title>${title}</title><h1>${title}</h1><button>Outro</button><form id="target" action="/submitted" style="margin-top:${long?'150vh':0}"><label>Senha<input type=password value=private-form-value></label>${target}</form><aside>Texto fora da seleção</aside><script>setInterval(()=>window.chrome?.webview?.postMessage({type:'selection',text:'unexpected-page-message'}),300)</script>`);
  });
  await new Promise((ok,fail) => { server.once('error',fail); server.listen(port,'127.0.0.1',ok); });
  return {port:server.address().port,close:()=>new Promise(ok=>{server.close(ok);server.closeAllConnections?.();})};
}

export async function waitFor(win,text) {
  const end=Date.now()+10000;
  do { const tree=await win.ax(); if(tree.includes(text)) return tree; await delay(80); } while(Date.now()<end);
  assert.fail(`Missing ${text}: ${(await win.ax()).slice(-2200)}`);
}

export async function go(win,url) {
  const [field]=await win.find({title:'Endereço do navegador',role:'textfield'});
  assert.ok(field,'Browser address field'); await field.click(); await win.press('ctrl+a'); await win.type(url); await win.press('enter');
}

export async function verifyNavigation(win) {
  let a=await serve('Alpha'); const b=await serve('Beta');
  const base=`http://127.0.0.1:${a.port}`,port=a.port;
  try {
    await go(win,'file:///C:/Windows');await waitFor(win,'Endereço inválido');
    await go(win,`127.0.0.1:${port}/first`);await waitFor(win,'Alpha/first');
    await go(win,base+'/redirect');await waitFor(win,'Alpha/checkout');
    await pressButton(win,'Voltar');await waitFor(win,'Alpha/first');
    await pressButton(win,'Avançar');await waitFor(win,'Alpha/checkout');
    await pressButton(win,'Navegador do projeto');await waitFor(win,'Sobre o preview');
    await go(win,base+'/second-tab');await waitFor(win,'Alpha/second-tab');
    await pressButton(win,'Navegador: Alpha/checkout');await waitFor(win,'Salvar');
    assert.equal(await (await win.find({title:'Endereço do navegador',role:'textfield'}))[0].value(),base+'/checkout');
    await pressButton(win,'Fechar aba 3');
    await pressButton(win,'Abrir: Beta');await pressButton(win,'Navegador do projeto');await waitFor(win,'Sobre o preview');
    await go(win,`http://127.0.0.1:${b.port}/other`);await waitFor(win,'Beta/other');
    await pressButton(win,'Abrir: project');await waitFor(win,'Alpha/checkout');
    await a.close();a=null;
    await pressButton(win,'Recarregar');await waitFor(win,'Servidor indisponível');
    a=await serve('Recuperado',port);await pressButton(win,'Recarregar');await waitFor(win,'Recuperado/checkout');
  } finally { await a?.close();await b.close(); }
}

async function clickWeb(win,title) {
  const [node]=await win.find({role:'button',title});
  let shot=await win.screenshot({silent:true});
  if(shot.covered){await win.raise();shot=await win.screenshot({silent:true});}
  assert.ok(!shot.covered,'Fixture window must be visible');
  const box=await node.bounds(),bounds=win.bounds;
  const x=Math.round((box.x+box.width/2-bounds.x)*shot.width/bounds.width),y=Math.round((box.y+box.height/2-bounds.y)*shot.height/bounds.height);
  await win.move(x,y);await win.click(x,y);
}

async function verifyCopyAndPaste(win,profile,long) {
  const server=await serve('Checkout'),base=`http://127.0.0.1:${server.port}`;
  const prompts=async()=>(await readFile(join(profile,'rpc.jsonl'),'utf8')).trim().split('\n').map(s=>JSON.parse(s)).filter(f=>f.method==='session/prompt');
  try {
    // No chat exists in Beta. Copy there, then choose the original project's chat manually.
    await pressButton(win,'Abrir: Beta');await pressButton(win,'Navegador do projeto');await waitFor(win,'Sobre o preview');
    await go(win,base+(long?'/large-path':'/checkout?token=private-query#secret'));
    await waitFor(win,long?'Checkout/long':'Checkout/checkout');
    await pressButton(win,'Selecionar elemento');await waitFor(win,'Cancelar seleção');
    await clipboardFixture(['-Marker',base,'-SourcePid',String(win.pid)],async command=>{
      const target = long ? 'Salvar alterações agora' : 'Salvar';
      if (!long) {
        await command('lock','locked');
        try {
          await clickWeb(win,target);
          const tree=await waitFor(win,'Não foi possível copiar');
          assert.ok(!tree.includes('Elemento copiado'),'A locked clipboard must not produce a copy confirmation');
        } finally { await command('unlock','unlocked'); }
        await pressButton(win,'Selecionar elemento');await waitFor(win,'Cancelar seleção');
      }
      await clickWeb(win,target);await waitFor(win,'Elemento copiado');
      await command('copied','confirmed');
      const [toast]=await win.find({title:'Elemento copiado'}),[footer]=await win.find({title:'Status do projeto'});
      const t=await toast.bounds(),f=await footer.bounds();
      assert.ok(t.x>f.x+f.width/2 && t.y>=f.y,'Copy confirmation belongs to the right of the footer');
      const expires=Date.now()+5000;
      while((await win.ax()).includes('Elemento copiado') && Date.now()<expires) await delay(100);
      assert.ok(!(await win.ax()).includes('Elemento copiado'),'Copy confirmation must expire');
      assert.ok(!(await win.ax()).includes('Checkout/submitted'));
      await pressButton(win,'Abrir: project');await pressButton(win,'Chat 1: Oh My Pi');
      assert.ok(!(await win.ax()).includes(base),'Picking must not modify any draft');
      const [composer]=await win.find({title:'Mensagem ao agente'});await composer.click();await win.press('ctrl+v');
      await waitFor(win,base);assert.equal((await prompts()).length,0,'Paste does not send');
      await pressButton(win,'Enviar');
      const end=Date.now()+5000;let turns=await prompts();while(!turns.length && Date.now()<end){await delay(50);turns=await prompts();}
      assert.equal(turns.length,1);const [{text}]=turns[0].params.prompt;
      assert.ok(text.includes(base));assert.doesNotMatch(text,/private-query|private-form-value|private-submit|private-edit|private-icon|private-display|private-visibility|wrong-fallback|#secret|Texto fora da seleção|unexpected-page-message/);
      assert.ok(Buffer.byteLength(text)<=8192);
      assert.match(text,/Papel: button/);assert.match(text,/Estilos: \{[^\r\n]*"display":/);
      if(long){
        assert.ok(text.includes(`Página: ${base}/long${'x'.repeat(128)}`),'Copy must describe the long redirect destination');
        assert.ok(text.endsWith('[conteúdo truncado]'));
        assert.match(text,/Elemento: input Salvar alterações agora\r?\n/);
        assert.match(text,/Seletor: [^\r\n]*input:last-child\r?\n/);
        assert.match(text,/HTML: <input>\r?\n/);
      }else{
        assert.match(text,/Elemento: button Salvar\r?\n/);
        assert.ok(text.includes('<button>Salvar</button>'));
        assert.match(text,/Seletor: [^\r\n]*button:nth-last-child\(2\)\r?\n/);
      }
    });
  } finally {await server.close();}
}

export const verifyDelivery=(win,profile)=>verifyCopyAndPaste(win,profile,false);
export const verifyLongPage=(win,profile)=>verifyCopyAndPaste(win,profile,true);

export async function verifyCancellation(win) {
  const server=await serve('Guard');
  try {
    await go(win,`http://127.0.0.1:${server.port}/checkout`);await waitFor(win,'Guard/checkout');
    const arm=async()=>{await pressButton(win,'Selecionar elemento');await waitFor(win,'Cancelar seleção');};
    await arm();await win.press('escape');await waitFor(win,'Selecionar elemento');
    await arm();await pressButton(win,'Recarregar');await waitFor(win,'Selecionar elemento');
    await arm();await pressButton(win,'Chat 1: Oh My Pi');await pressButton(win,'Navegador: Guard/checkout');await waitFor(win,'Selecionar elemento');
    await clickWeb(win,'Salvar');await waitFor(win,'Guard/submitted');
  }finally{await server.close();}
}
