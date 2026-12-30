// Graba cómo le habla el TS a cada proveedor de modelos: qué pide, cómo lee la respuesta y qué dice cuando falla. La
// prueba de Rust (`llm/tests.rs`) repite los casos. No sale nada a la red.
//
//   node parity/vectors/llm.mjs > crates/kravn-gateway/tests/fixtures/llm.json
import { ChatService } from '../../apps/gateway/dist/chat/chat.service.js';
import { LlmService } from '../../apps/gateway/dist/llm/llm.service.js';

const KEY = 'clave-secreta/1 2';
const TYPES = ['openai', 'anthropic', 'gemini', 'azure-openai', 'ollama', 'openai-compatible'];
const base = (type) => ({ type, baseUrl: 'https://modelos.example/raiz/', apiKey: KEY, defaultModel: 'uno', models: ['dos'] });
const json = (body, status = 200) => ({ status, body: JSON.stringify(body) });
const text = (body, status = 200) => ({ status, body });

// ── Conversación ──────────────────────────────────────────────────────────────────────────────────────────────────
const call = (id, name, args, more) => ({ id, type: 'function', function: { name, arguments: args }, ...more });
const tools = [
  { type: 'function', function: { name: 'buscar', description: 'Busca algo', parameters: { type: 'object', properties: { q: { type: 'string' } } } } },
  { type: 'function', function: { name: 'hora', parameters: { type: 'object', properties: {} } } },
];
const hi = [{ role: 'system', content: 'Sos Kravn.' }, { role: 'user', content: 'Hola' }];
const image = [{ role: 'user', content: [{ type: 'text', text: '¿Qué es?' }, { type: 'image', mime: 'image/png', b64: 'iVBORw0=' }, { type: 'image', mime: 'image/jpeg', b64: '/9j/' }] }];
const reasoning = [{ type: 'thinking', thinking: ' Busco primero ', signature: 'firma==' }, { type: 'redacted_thinking', data: 'xyz' }];
const history = (withReasoning) => [
  ...hi, { role: 'assistant', content: 'Buenas.' }, { role: 'user', content: 'Buscá dos cosas' },
  { role: 'assistant', content: 'Voy.', tool_calls: [call('c1', 'buscar', '{"q":"ñandú","n":2.0}', withReasoning ? {} : { extra_content: { google: { thought_signature: 'abc' } } }), call('c2', 'hora', ''), call('c3', 'hora', '{roto')], ...(withReasoning && { reasoning }) },
  { role: 'tool', tool_call_id: 'c1', name: 'buscar', content: 'nada' }, { role: 'tool', tool_call_id: 'c2', name: 'hora', content: '' },
  { role: 'tool', tool_call_id: 'c3', name: 'hora', content: 'Error: x' },
  { role: 'assistant', content: '', tool_calls: [call('c4', 'hora', '{}')] }, { role: 'tool', tool_call_id: 'c4', name: 'hora', content: '10' },
  { role: 'assistant', content: '' }, { role: 'user', content: '¿Y?' },
];
const openai = (message, usage = { prompt_tokens: 12, completion_tokens: 3 }) => json({ id: 'x', choices: [{ index: 0, message, finish_reason: 'stop' }], usage });
const claude = (content, usage = { input_tokens: 9, output_tokens: 4 }) => json({ type: 'message', role: 'assistant', content, usage });
const gemini = (candidate, usageMetadata = { promptTokenCount: 5, candidatesTokenCount: 6 }) => json({ candidates: [candidate], usageMetadata });
const answers = {
  anthropic: claude([{ type: 'text', text: 'Hola' }, { type: 'text', text: ' Ana' }]),
  gemini: gemini({ content: { parts: [{ text: 'Hola' }, { inlineData: {} }, { text: ' Ana' }] } }),
};
const answer = (type) => answers[type] ?? openai({ role: 'assistant', content: 'Hola Ana' });

const chats = [];
const chat = (name, provider, more, reply) => chats.push({ name, provider: typeof provider === 'string' ? base(provider) : provider, model: 'modelo/1 ñ', messages: hi, tools: [], webSearch: false, reply, ...more });
for (const type of TYPES) {
  chat(`${type}: saludo`, type, {}, answer(type));
  chat(`${type}: sin instrucciones, sin clave y en su dirección`, { ...base(type), apiKey: '', baseUrl: '' }, { messages: hi.slice(1) }, answer(type));
  chat(`${type}: con herramientas y búsqueda`, type, { tools, webSearch: true }, answer(type));
  chat(`${type}: solo búsqueda`, type, { webSearch: true }, answer(type));
  chat(`${type}: imágenes`, type, { messages: image }, answer(type));
  chat(`${type}: una conversación con herramientas`, type, { messages: history(type === 'anthropic'), tools }, answer(type));
  chat(`${type}: sin modelo`, type, { model: '' });
  for (const [what, body] of [['vacía', {}], ['sin nada adentro', { choices: [], candidates: [], content: [] }]]) chat(`${type}: respuesta ${what}`, type, {}, json(body));
}
const models = ['claude-opus-4-8', 'Claude-Opus-4-7', 'claude-opus-4-6', 'claude-sonnet-5', 'claude-sonnet-4-6', 'claude-haiku-4-5', 'claude-haiku-4-6', 'claude-fable-5', 'claude-mythos-5',
  'claude-sonnet-4-20250514', 'claude-opus-4-1', 'claude-opus-4-0', 'claude-3-7-sonnet-latest', 'claude-3-5-sonnet-latest', 'claude-3-haiku', 'us.anthropic.claude-sonnet-4-5', 'otro'];
for (const model of models) chat(`anthropic: razonar con ${model}`, 'anthropic', { model }, answer('anthropic'));
chat('anthropic: pide herramientas y razona', 'anthropic', { tools }, claude([...reasoning, { type: 'text', text: 'Voy.' }, { type: 'tool_use', id: 't1', name: 'buscar', input: { q: 'a', n: 1.0, m: 0.5 } }, { type: 'tool_use', id: 't2', name: 'hora' }, { type: 'server_tool_use', id: 's' }], { input_tokens: 9, output_tokens: '4', cache_read_input_tokens: 7 }));
chat('anthropic: cuentas raras', 'anthropic', {}, claude([], { input_tokens: 'muchos', output_tokens: null }));
chat('openai: pide herramientas', 'openai', { tools }, openai({ role: 'assistant', content: null, tool_calls: [call('c1', 'buscar', '{"q":"a"}', { extra: { a: 1 } })] }));
chat('openai: sin cuentas', 'openai', {}, json({ choices: [{ message: { content: 'x', tool_calls: [] } }] }));
chat('openai-compatible: sin dirección', { ...base('openai-compatible'), baseUrl: '' }, {});
chat('gemini: gastó todo pensando', 'gemini', {}, gemini({ finishReason: 'MAX_TOKENS' }));
chat('gemini: bloqueado', 'gemini', {}, gemini({ finishReason: 'SAFETY' }));

const error = (message, type) => ({ type: 'error', error: { type, message } });
const failures = {
  'demasiado largo': json(error('prompt is too long: 210000 tokens > 200000 maximum', 'invalid_request_error'), 400),
  'demasiado largo, OpenAI': json(error("This model's maximum context length is 8192 tokens.", 'invalid_request_error'), 400),
  'muchos pedidos': json(error('Slow down', 'rate_limit_error'), 429),
  'límite sin 429': text('Rate-Limit exceeded', 400),
  saturado: json(error('Overloaded', 'overloaded_error'), 529),
  'saturado con otro estado': json(error('Overloaded', 'overloaded_error'), 500),
  'clave mala': json(error('invalid x-api-key', 'authentication_error'), 401),
  prohibido: text('', 403),
  'sin saldo': json(error('Your credit balance is too low', 'invalid_request_error'), 400),
  'modelo retirado': json(error('model: claude-1', 'not_found_error'), 404),
  'modelo que no existe': json({ error: 'model "x" not found, try pulling it first' }, 400),
  'no está': text('<html>404</html>', 404),
  'se cayó': text('<html>Bad gateway</html>', 502),
  'algo mal': json(error('messages: at least one message is required', 'invalid_request_error'), 400),
  'algo mal, sin envolver': json({ message: 'Unsupported parameter' }, 422),
  'algo mal, sin explicación': text('no', 418),
  'una redirección': text('', 302),
  'error nulo': text('null', 400),
};
for (const [name, reply] of Object.entries(failures)) chat(`falla: ${name}`, 'openai', {}, reply);

// ── Prueba y lista de modelos ─────────────────────────────────────────────────────────────────────────────────────
const probes = [];
const probe = (name, tool, provider, args, reply) => probes.push({ name, tool, provider: typeof provider === 'string' ? base(provider) : provider, args, reply });
for (const type of TYPES) {
  probe(`${type}: prueba`, 'test', type, { model: '' }, json({}));
  probe(`${type}: prueba con otro modelo`, 'test', { ...base(type), apiKey: '' }, { model: 'a/b c' }, json({}));
  probe(`${type}: prueba con el primer modelo`, 'test', { ...base(type), defaultModel: '' }, { model: '' }, text('x'.repeat(300), 500));
  probe(`${type}: prueba sin modelo`, 'test', { ...base(type), defaultModel: '', models: [] }, { model: '' });
  probe(`${type}: prueba en su dirección`, 'test', { ...base(type), baseUrl: '' }, { model: '' }, json(error('No va', 'x'), 401));
  const listed = type === 'gemini'
    ? { models: [{ name: 'models/b', supportedGenerationMethods: ['generateContent'] }, { name: 'models/a' }, { name: 'models/e', supportedGenerationMethods: ['embedContent'] }, {}, null] }
    : { data: [{ id: 'b' }, { id: 'a' }, { id: 'b' }, { id: '' }, {}, null, { id: 3 }] };
  probe(`${type}: lista`, 'discover', type, {}, json(listed));
  probe(`${type}: lista sin clave`, 'discover', { ...base(type), apiKey: '', baseUrl: '' }, {}, json(listed));
  probe(`${type}: lista vacía`, 'discover', type, {}, json({}));
  probe(`${type}: lista que falla`, 'discover', type, {}, json({ message: 'No va' }, 403));
}

// ── Grabación ─────────────────────────────────────────────────────────────────────────────────────────────────────
function record(reply) {
  const exchanges = [];
  globalThis.fetch = async (url, init = {}) => {
    const headers = Object.fromEntries(Object.entries(init.headers ?? {}).map(([k, v]) => [k.toLowerCase(), v]).sort(([a], [b]) => (a < b ? -1 : 1)));
    if (!reply) throw new Error(`falta una respuesta para ${url}`);
    exchanges.push({ request: { method: init.method ?? 'GET', url, headers, body: init.body ? JSON.parse(init.body) : null }, reply: { status: reply.status, headers: {}, body: Buffer.from(reply.body).toString('base64') } });
    return new Response(reply.body, { status: reply.status });
  };
  return exchanges;
}
const quiet = { warn() {}, info() {}, debug() {} };
const step = (tool, args, result) => ({ tool, args, call: {}, outcome: { result: { content: [{ type: 'text', text: JSON.stringify(result) }], isError: false } } });

const out = [];
for (const { name, provider, reply, ...args } of chats) {
  const exchanges = record(reply);
  let tokens;
  const usage = { meterTokens: (_actor, _model, input, output) => { tokens = { input, output }; } };
  const service = new ChatService({}, {}, {}, quiet, {}, {}, usage);
  const result = await service.completeInner({ id: 'u' }, provider, provider.apiKey, args.model, structuredClone(args.messages), structuredClone(args.tools), args.webSearch).then(
    (m) => ({ text: m.content, toolCalls: m.tool_calls ?? [], reasoning: m.reasoning ?? [], tokens }),
    (e) => ({ error: e.message, contextOverflow: e.contextOverflow ?? false }));
  if (result.error?.includes('falta una respuesta')) throw new Error(`${name}: ${result.error}`);
  out.push({ name, config: provider, exchanges, steps: [step('complete', args, result)] });
}
for (const { name, tool, provider, args, reply } of probes) {
  const exchanges = record(reply);
  const llmProviders = { getById: async () => provider, getApiKeyEncrypted: async () => provider.apiKey, update: async () => {} };
  const service = new LlmService({ llmProviders }, { decrypt: (x) => x }, quiet);
  const result = await (tool === 'test' ? service.test('p', args.model) : service.discoverModels({ providerId: 'p' }));
  if (result.message.includes('falta una respuesta')) throw new Error(`${name}: ${result.message}`);
  delete result.latencyMs;
  out.push({ name, config: provider, exchanges, steps: [step(tool, args, result)] });
}
process.stdout.write(`{"now":0,"cases":[\n${out.map((c) => JSON.stringify(c)).join(',\n')}\n]}\n`);
