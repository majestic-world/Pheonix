import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { go, waitFor } from './browser-navigation.mjs';

export async function verifyFirstAddress(win) {
  const server = createServer((_, response) => response.end('<h1>Primeiro destino</h1>'));
  await new Promise((ok, fail) => server.once('error', fail).listen(0, '127.0.0.1', ok));
  try {
    await go(win, `http://127.0.0.1:${server.address().port}/primeiro`);
    await waitFor(win, 'Primeiro destino');
  } finally { server.closeAllConnections(); await new Promise(ok => server.close(ok)); }
}

// Hold the HTTP response until a second edit has reached the real address field.
export async function verifyAddressEditing(win) {
  let requested;
  const server = createServer((req, response) => {
    if (req.url.startsWith('/carregando-')) requested(response);
    else { response.writeHead(404); response.end(); }
  });
  await new Promise((ok, fail) => server.once('error', fail).listen(0, '127.0.0.1', ok));
  const base = `http://127.0.0.1:${server.address().port}`;
  try {
    for (const invalid of [false, true]) {
      const draft = invalid ? 'C:\\Meu Projeto\\README.md' : `${base}/rascunho`;
      const request = new Promise((ok, fail) => {
        const timer = setTimeout(() => fail(new Error('Navegação não chegou ao servidor local')), 10000);
        requested = response => { clearTimeout(timer); ok(response); };
      });
      await go(win, `${base}/carregando-${invalid}`);
      const response = await request;
      const [field] = await win.find({role:'textfield', title:'Endereço do navegador'});
      await field.click(); await win.press('ctrl+a'); await win.type(draft);
      if (invalid) { await win.press('enter'); await waitFor(win, 'Endereço inválido'); }
      response.setHeader('Content-Type', 'text/html; charset=utf-8');
      response.end(`<title>Resposta ${invalid}</title><h1>Resposta ${invalid}</h1>`);
      await waitFor(win, `Resposta ${invalid}`);
      assert.equal(await field.value(), draft);
      if (invalid) assert.match(await win.ax(), /Endereço inválido/);
    }
  } finally { server.closeAllConnections(); await new Promise(ok => server.close(ok)); }
}
