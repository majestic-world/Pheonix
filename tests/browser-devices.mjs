import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { setTimeout as delay } from 'node:timers/promises';
import { go, waitFor } from './browser-navigation.mjs';
import { pressButton } from './window-controls.mjs';

const page = `<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1"><title>Device fixture</title>
<style>body{margin:0}button{position:fixed;inset:0;width:100%;height:100%;border:0;touch-action:manipulation}</style>
<button>Área de teste</button><script>
const id = crypto.randomUUID(); let last, hit;
function report() {
  const value = JSON.stringify({id, path:location.pathname, width:innerWidth, height:innerHeight,
    screen:[screen.width,screen.height], dpr:devicePixelRatio, touch:navigator.maxTouchPoints,
    ua:navigator.userAgent, platform:navigator.platform, hit});
  if (value !== last) { last = value; fetch('/report', {method:'POST',body:value}); }
}
addEventListener('pointerdown', e=>{ hit=[e.clientX/innerWidth,e.clientY/innerHeight,e.pointerType]; report(); });
setInterval(report,60); report();</script>`;

async function until(read, predicate, message) {
  const deadline = Date.now() + 8000;
  let value;
  do { value = await read(); if (value && predicate(value)) return value; await delay(60); } while (Date.now() < deadline);
  assert.fail(`${message}: ${JSON.stringify(value)}`);
}

export async function verifyDevices(win, profile) {
  let latest, requestUA;
  const server = createServer(async (req, res) => {
    if (req.url === '/report') {
      let body = ''; for await (const chunk of req) body += chunk;
      latest = JSON.parse(body); res.writeHead(204).end();
    } else if (req.url === '/favicon.ico') {
      res.writeHead(204).end();
    } else {
      requestUA = req.headers['user-agent'];
      res.writeHead(200, {'content-type':'text/html; charset=utf-8','cache-control':'no-store'}).end(page);
    }
  });
  await new Promise((ok, fail) => { server.once('error', fail); server.listen(0, '127.0.0.1', ok); });
  try {
    const base = `http://127.0.0.1:${server.address().port}`;
    let current = 'Desktop';
    const select = async next => {
      await pressButton(win, `Dispositivo: ${current}`);
      const item = await until(async () => (await win.find({role:'menuitem', title:next})).find(e => e.title === next), Boolean, `Opção ${next}`);
      await item.click(); current = next;
    };
    await go(win,base+'/desktop'); await waitFor(win,'Área de teste');
    const native = await until(() => latest, r => r.path === '/desktop' && r.width > 0, 'Viewport nativa');
    assert.match(native.ua,/Windows/); assert.equal(native.ua, requestUA);
    const [surface] = await win.find({role:'button',title:'Área de teste'});
    const area = await surface.bounds();
    let doc = native.id;
    for (const [model, width, height, dpr, touch, agent, platform] of [
      ['iPhone 17 Pro Max',440,956,3,5,/iPhone.*Mobile\/.+Safari\//,'iPhone'],
      ['iPad Air 11″ (M2)',820,1180,2,5,/iPad.*Mobile\/.+Safari\//,'iPad'],
      ['MacBook Pro 14″ (M4)',1512,982,2,0,/Macintosh.*Safari\//,'MacIntel'],
    ]) {
      await select(model);
      const matches = r => r.width === width && r.height === height && r.dpr === dpr &&
        r.screen[0] === width && r.screen[1] === height && r.touch === touch && agent.test(r.ua) && r.platform === platform;
      const live = await until(() => latest, matches, `Emulação ao vivo: ${model}`);
      assert.equal(live.id,doc,'Changing devices must not reload or recreate the page');
      // Click near the bottom right of the fitted page, using the native surface as our ruler.
      const scale = Math.min(1,native.width/width,native.height/height);
      const x = area.x + area.width*(0.5 + 0.4*width*scale/native.width);
      const y = area.y + area.height*(0.5 + 0.4*height*scale/native.height);
      let shot = await win.screenshot({silent:true});
      if (shot.covered) { await win.raise(); shot = await win.screenshot({silent:true}); }
      assert.ok(!shot.covered,'Fixture must be visible');
      const clickX = Math.round((x-win.bounds.x)*shot.width/win.bounds.width);
      const clickY = Math.round((y-win.bounds.y)*shot.height/win.bounds.height);
      await win.move(clickX,clickY); await win.click(clickX,clickY);
      await until(() => latest, r => r.hit && Math.abs(r.hit[0]-.9)<.025 && Math.abs(r.hit[1]-.9)<.025 &&
        r.hit[2] === (touch ? 'touch' : 'mouse'), `Hit testing in fitted ${model} viewport`);
      const path = `/page-${width}`;
      await go(win,(touch ? base.replace('127.0.0.1','localhost') : base)+path);
      const navigated = await until(() => latest, r => r.path === path && matches(r), `Emulação após navegação: ${model}`);
      assert.equal(requestUA,navigated.ua,'Navigation must send the selected user agent over HTTP');
      doc = navigated.id;
    }
    await select('Desktop');
    const restored = r => ['width','height','dpr','touch','ua','platform'].every(k => r[k] === native[k]) &&
      r.screen.every((n,i) => n === native.screen[i]);
    const desktop = await until(() => latest,restored,'Restauração dos valores nativos');
    assert.equal(desktop.id,doc);
    await go(win,base+'/native-again');
    await until(() => latest,r => r.path === '/native-again' && restored(r),'Navegação com o desktop nativo');
    assert.equal(requestUA,native.ua);
  } finally {
    await new Promise(ok => { server.close(ok); server.closeAllConnections(); });
  }
}
