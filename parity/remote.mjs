// Un servidor MCP de mentira, para que los dos gateways se conecten al mismo. Contesta siempre igual; lo que
// ofrece se cambia desde un escenario con `offer`.
import { createServer } from 'node:http';

const tool = (name, more) => ({ name, description: `Hace ${name}.`, inputSchema: { type: 'object', properties: { texto: { type: 'string' } } }, ...more });

export const CATALOG = {
  tools: [
    tool('eco'), tool('falla'), tool('rota'), tool('con espacio y ñ'),
    tool('sin_esquema', { inputSchema: { type: 'object' }, description: undefined }),
    tool('anotada', { annotations: { readOnlyHint: true }, title: 'Con título', outputSchema: { type: 'object' } }),
  ],
  resources: [
    { uri: 'nota://1', name: 'Nota uno', description: 'La primera', mimeType: 'text/plain' },
    { uri: 'nota://2', name: 'Nota dos' },
    { uri: 'nota://rota', name: 'Rota' },
  ],
  prompts: [
    { name: 'saludo', description: 'Saluda', arguments: [{ name: 'quien', description: 'A quién', required: true }, { name: 'tono' }] },
    { name: 'pelado' },
  ],
};

const error = (code, message) => ({ error: { code, message } });

function answer({ method, params }, offer, headers) {
  switch (method) {
    case 'initialize':
      return { result: { protocolVersion: params.protocolVersion, capabilities: { tools: {}, resources: {}, prompts: {} }, serverInfo: { name: 'remoto', version: '1' } } };
    case 'tools/list': return { result: { tools: offer.tools } };
    case 'resources/list': return { result: { resources: offer.resources } };
    case 'prompts/list': return { result: { prompts: offer.prompts } };
    case 'resources/read':
      return params.uri === 'nota://rota' ? error(-32002, 'No existe esa nota')
        : { result: { contents: [{ uri: params.uri, mimeType: 'text/plain', text: `texto de ${params.uri}` }] } };
    case 'prompts/get':
      return { result: { description: 'Saluda', messages: [{ role: 'user', content: { type: 'text', text: `Hola ${params.arguments?.quien}` } }] } };
    case 'tools/call':
      if (params.name === 'rota') return error(-32000, 'Se rompió adentro');
      if (params.name === 'falla') return { result: { content: [{ type: 'text', text: 'no se pudo' }], isError: true } };
      if (params.name === 'anotada') return { result: { content: [], structuredContent: { ok: true } } };
      return { result: { content: [{ type: 'text', text: JSON.stringify({ args: params.arguments, auth: headers.authorization ?? null, propio: headers['x-propio'] ?? null }) }] } };
    default: return error(-32601, 'Method not found');
  }
}

export async function remote() {
  let offer = CATALOG;
  let up = true;
  const server = createServer((req, res) => {
    let body = '';
    req.on('data', (d) => { body += d; }).on('end', () => {
      if (!up) return res.writeHead(503).end('caído');
      if (req.method !== 'POST') return res.writeHead(405).end();
      const asked = JSON.parse(body);
      if (asked.id === undefined) return res.writeHead(202).end();
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(JSON.stringify({ jsonrpc: '2.0', id: asked.id, ...answer(asked, offer, req.headers) }));
    });
  });
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  return {
    url: `http://127.0.0.1:${server.address().port}/mcp`,
    offer: (next) => { offer = { ...CATALOG, ...next }; },
    up: (is) => { up = is; },
    stop: () => new Promise((done) => { server.closeAllConnections(); server.close(done); }),
  };
}
