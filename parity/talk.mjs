// Un modelo de mentira para conversar, con la forma de OpenAI y la de Anthropic. Lo que hace depende del modelo que le
// piden; así se compara también lo que cada gateway le mandó, que es la mitad de lo que hace el chat.
//
//   eco     contesta el pedido que recibió, entero
//   usa     si le escriben `usar <herramienta> {…}` la llama, y después cuenta qué le devolvió
//   bucle   llama siempre a la primera herramienta
//   corto   rechaza por largas las conversaciones de más de 4 mensajes
//   lento   tarda, para poder cancelar
//   memo    deja una nota para la próxima corrida, con lo último que le escribieron
//   vacio   no contesta nada
//   roto    falla
import { createServer } from 'node:http';

const sorted = (v) => Array.isArray(v) ? v.map(sorted)
  : v && typeof v === 'object' ? Object.fromEntries(Object.keys(v).sort().map((k) => [k, sorted(v[k])])) : v;
const text = (content) => typeof content === 'string' ? content
  : (content ?? []).map((part) => part.text ?? (typeof part.content === 'string' ? part.content : text(part.content))).join('');

/** Los mensajes sin importar el proveedor: quién habla y qué dice. */
const read = (messages) => messages.map((m) => ({
  role: Array.isArray(m.content) && m.content.some((p) => p.type === 'tool_result') ? 'tool' : m.role, text: text(m.content),
}));

function decide(asked) {
  const said = read(asked.messages);
  const last = said.at(-1);
  const tools = (asked.tools ?? []).map((t) => t.function?.name ?? t.name).filter(Boolean);
  switch (asked.model) {
    case 'roto': return { fail: [401, { error: { type: 'authentication_error', message: 'invalid x-api-key' } }] };
    case 'corto': return said.filter((m) => m.role !== 'system').length > 4
      ? { fail: [400, { error: { code: 'context_length_exceeded', message: 'prompt is too long: maximum context length exceeded' } }] }
      : { text: `entraron ${said.map((m) => m.role).join(', ')}` };
    case 'memo': return { text: `Listo.\nMEMO: decidí sobre ${last.text.match(/"n": \d+/)}\n` };
    case 'vacio': return { text: '' };
    case 'bucle': return tools.length ? { text: 'sigo', call: [tools[0], '{}'] } : { text: 'sin herramientas' };
    case 'usa': {
      if (last.role === 'tool') return { text: `devolvió: ${last.text}` };
      const [, name, args] = last.text.match(/usar (\S+) ?(\{.*\})?/s) ?? [];
      return name ? { text: 'voy a usarla', call: [name, args ?? '{}'] } : { text: `puedo usar: ${tools.join(', ')}` };
    }
    default: return { text: JSON.stringify(sorted(asked)) };
  }
}

function openai({ text, call }) {
  const message = { role: 'assistant', content: text };
  if (call) message.tool_calls = [{ id: 'call_1', type: 'function', function: { name: call[0], arguments: call[1] } }];
  return { choices: [{ message, finish_reason: call ? 'tool_calls' : 'stop' }], usage: { prompt_tokens: 10, completion_tokens: 5 } };
}

function anthropic({ text, call }) {
  const content = text ? [{ type: 'text', text }] : [];
  if (call) content.push({ type: 'tool_use', id: 'toolu_1', name: call[0], input: JSON.parse(call[1]) });
  return { type: 'message', role: 'assistant', content, stop_reason: call ? 'tool_use' : 'end_turn', usage: { input_tokens: 10, output_tokens: 5 } };
}

export async function talker() {
  const server = createServer((req, res) => {
    let body = '';
    req.on('data', (d) => { body += d; }).on('end', async () => {
      const asked = JSON.parse(body);
      if (asked.model === 'lento') await new Promise((done) => { setTimeout(done, 1500); });
      const answer = decide(asked);
      const [status, out] = answer.fail ?? [200, (req.url.endsWith('/v1/messages') ? anthropic : openai)(answer)];
      res.writeHead(status, { 'content-type': 'application/json' });
      res.end(JSON.stringify(out));
    });
  });
  await new Promise((done) => { server.listen(0, '127.0.0.1', done); });
  return { base: `http://127.0.0.1:${server.address().port}`, stop: () => new Promise((done) => { server.close(done); server.closeAllConnections(); }) };
}
