// Proveedores de modelos de mentira, en 127.0.0.1: contestan como cada uno según la ruta que les piden. Con `/roto`
// adelante de la ruta fallan, y con `/ir` redirigen.
import { createServer } from 'node:http';

export async function models() {
  const answers = [
    [/\/v1\/messages$/, () => ({ type: 'message', role: 'assistant', content: [{ type: 'text', text: 'pong' }], usage: { input_tokens: 1, output_tokens: 1 } })],
    [/:generateContent\?/, () => ({ candidates: [{ content: { parts: [{ text: 'pong' }] } }] })],
    [/\/chat\/completions/, () => ({ choices: [{ message: { role: 'assistant', content: 'pong' } }] })],
    [/\/v1beta\/models\?/, () => ({ models: [{ name: 'models/gemini-b', supportedGenerationMethods: ['generateContent'] }, { name: 'models/gemini-a' }, { name: 'models/embedding', supportedGenerationMethods: ['embedContent'] }] })],
    [/\/models$/, () => ({ data: [{ id: 'modelo-b' }, { id: 'modelo-a' }, { id: 'modelo-b' }] })],
  ];
  const server = createServer((req, res) => {
    const send = (status, body) => { res.writeHead(status, { 'content-type': 'application/json' }); res.end(JSON.stringify(body)); };
    req.resume();
    req.on('end', () => {
      if (req.url.startsWith('/roto')) return send(401, { error: { type: 'authentication_error', message: 'invalid x-api-key' } });
      if (req.url.startsWith('/ir')) { res.writeHead(302, { location: 'http://127.0.0.1:1/' }); return res.end(); }
      const found = answers.find(([route]) => route.test(req.url));
      return found ? send(200, found[1]()) : send(404, { message: 'no hay nada acá' });
    });
  });
  await new Promise((done) => { server.listen(0, '127.0.0.1', done); });
  return { base: `http://127.0.0.1:${server.address().port}`, stop: () => new Promise((done) => { server.close(done); server.closeAllConnections(); }) };
}
