// Graba qué hace el gestor de plugins del TS con plugins escritos en JavaScript: si los acepta, con qué error los
// rechaza, y qué contestan sus ganchos y sus servidores.
//
//   node parity/vectors/js-plugins.mjs > crates/kravn-gateway/tests/fixtures/plugins/js-plugins.json
import { PluginManager } from '../../apps/gateway/dist/plugins/manager.js';
import { SEED_PLUGINS } from '../../apps/gateway/dist/plugins/examples.js';

const plugin = (manifest, rest) => `export default { manifest: ${JSON.stringify(manifest)}, ${rest} };`;
const hook = (hooks) => plugin({ id: 'gancho', name: 'G', type: 'hook' }, `hooks: { ${hooks} }`);
const server = (methods) => plugin({ id: 'servidor', name: 'S', type: 'mcp-server' }, `server: { ${methods} }`);
const ok = "listTools: () => [], callTool: () => ({ content: [] })";

// ─── Instalar ────────────────────────────────────────────────────────────────────────────────────
const sources = [
  SEED_PLUGINS[0].source,
  'export const x = 1;', 'export default 5;', 'export default null;', 'export default {};', 'export default { manifest: undefined };', "export default { manifest: 'x' };", 'throw new Error("se rompió al cargar");', "throw 'un texto';", 'await Promise.reject(new TypeError("tarde"));',
  "export const plugin = { manifest: { id: 'con-nombre', name: 'N', type: 'hook' }, hooks: {} };",
  plugin({ id: 'aa', name: 'N', type: 'hook' }, 'x: 1'), plugin({ id: 'aa', name: 'N', type: 'hook' }, 'hooks: 5'), plugin({ id: 'aa', name: 'N', type: 'hook' }, 'hooks: null'), hook('onToolCall() {}, onNada() {}, onToolResult: 5, onListTools: async () => {}'),
  plugin({ id: 'aa', name: 'N', type: 'mcp-server' }, 'x: 1'), server('listTools() {}'), server(ok),
  plugin({}, 'hooks: {}'), plugin({ id: 'A b', name: '', type: 'otro', version: 1, priority: 1.5, seedDisabled: 'no', setup: 3 }, 'hooks: {}'), plugin({ id: 'a', name: 'x'.repeat(81), type: 'hook' }, 'hooks: {}'),
  plugin({ id: 'todo', name: 'T', type: 'mcp-server', version: '2.0', description: 'D', author: 'Yo', priority: 3, seedDisabled: true, setup: 'S', configSchema: { type: 'object', required: ['k'], properties: { k: { type: 'string', secret: true } } }, otra: 1 }, `server: { ${ok} }`),
];

// ─── Ganchos ─────────────────────────────────────────────────────────────────────────────────────
const actor = { id: 'u1', email: 'ana@ejemplo.com', role: 'member' };
const tools = [{ name: 'a', server: 's1' }, { name: 'b', description: 'B', server: 's2' }];
const seen = (field) => `(ctx) => { const seen = Object.keys(ctx).filter((k) => ctx[k] !== undefined).sort(); ctx.${field} = { seen, was: ctx.${field}, server: ctx.server, tool: ctx.tool, uri: ctx.uri, prompt: ctx.prompt, actor: ctx.actor, vs: ctx.mcpEndpointId, config: ctx.config }; }`;
const result = { content: [{ type: 'text', text: 'hola sk-abc123' }] };
const run = {
  onListTools: (m, v, a, vs) => m.applyListTools(v, a, vs), onToolCall: (m, v, a, vs) => m.applyToolPre('s1', 'cosa', v, a, vs), onToolResult: (m, v, a, vs) => m.applyToolPost('s1', 'cosa', v, a, vs),
  onListResources: (m, v, a, vs) => m.applyListResources(v, a, vs), onResourceRead: (m, v, a, vs) => m.applyResourcePre('s1', v, a, vs), onResourceResult: (m, v, a, vs) => m.applyResourcePost('s1', 'cosa', v, a, vs),
  onListPrompts: (m, v, a, vs) => m.applyListPrompts(v, a, vs), onPromptGet: (m, v, a, vs) => m.applyPromptPre('s1', 'cosa', v, a, vs), onPromptResult: (m, v, a, vs) => m.applyPromptPost('s1', 'cosa', v, a, vs),
  onChatInput: (m, v, a, vs) => m.applyChatInput(v, a, vs), onResolveUser: (m, v) => m.applyResolveUser(v),
};
const field = { onListTools: 'tools', onListResources: 'resources', onListPrompts: 'prompts', onToolCall: 'arguments', onPromptGet: 'arguments', onResourceRead: 'uri', onChatInput: 'content', onResolveUser: 'user' };
const hooks = [
  ...Object.keys(run).map((point) => [hook(`${point}: ${seen(field[point] ?? 'result')}`), point, point.startsWith('onList') ? tools : point === 'onResourceRead' || point === 'onChatInput' ? 'texto' : point === 'onResolveUser' ? { ...actor, name: 'Ana', permissions: [] } : { a: 1 }, { k: 'v' }]),
  [SEED_PLUGINS[0].source, 'onListTools', tools, { deny: ['a'] }], [SEED_PLUGINS[0].source, 'onListTools', tools, {}], [SEED_PLUGINS[0].source, 'onToolCall', { q: 1 }, { deny: ['cosa'] }], [SEED_PLUGINS[0].source, 'onToolCall', { q: 1 }, {}], [SEED_PLUGINS[0].source, 'onToolResult', result, {}],
  [hook("onToolResult(ctx) { for (const part of ctx.result.content) if (part.type === 'text') part.text = part.text.replace(/sk-[a-z0-9]+/gi, '[redacted]'); }"), 'onToolResult', result, {}],
  [hook("async onToolCall(ctx) { await Promise.resolve(); ctx.arguments.max = Math.min(ctx.arguments.max ?? 10, 50); ctx.log('máx ' + ctx.arguments.max); }"), 'onToolCall', { max: 99, x: [1.5, null, '😀'] }, {}],
  [hook("onToolCall(ctx) { ctx.arguments = { nuevo: true }; }"), 'onToolCall', { viejo: 1 }, {}], [hook("async onToolCall(ctx) { await null; ctx.deny('Admins only.'); }"), 'onToolCall', {}, {}],
  [hook("onToolCall(ctx) { throw new Error('se rompió'); }"), 'onToolCall', { a: 1 }, {}], [hook("onToolResult(ctx) { ctx.deny('no se puede'); }"), 'onToolResult', result, {}], [hook("onListTools(ctx) { ctx.tools[0].name = 'cambiada'; }"), 'onListTools', tools, {}],
  [hook("limite: 3, onToolCall(ctx) { ctx.arguments.this = this.limite; }"), 'onToolCall', {}, {}], [`let n = 0; ${hook('onToolCall(ctx) { ctx.arguments.n = ++n; }')}`, 'onToolCall', {}, {}],
  [hook("onToolCall(ctx) { ctx.arguments = { b: 1, a: 2, 10: 3, f: undefined, d: new Date(0), n: NaN }; }"), 'onToolCall', {}, {}],
];

// ─── Servidores ──────────────────────────────────────────────────────────────────────────────────
const full = `const wait = (v) => new Promise((done) => setTimeout(done, 5, v));
export default { manifest: { id: 'servidor', name: 'S', type: 'mcp-server' }, server: {
  nombre: 'yo',
  listTools(config) { return [{ name: 'eco', description: config.d, inputSchema: { type: 'object' } }]; },
  async callTool(name, args, config, ctx) {
    if (name === 'falla') throw new Error('falló ' + args.x);
    if (name === 'lanza') throw 'un texto';
    if (name === 'error') return { content: [{ type: 'text', text: 'mal' }], isError: true };
    if (name === 'archivo') return { content: [], files: [{ name: 'a.txt', b64: 'aG9sYQ==', mime: 'text/plain' }], structuredContent: { x: 1 }, _meta: { y: 2 } };
    return { content: [{ type: 'text', text: JSON.stringify([this.nombre, name, await wait(args), config, ctx]) }] };
  },
  async listResources() { return [{ uri: 'a:b' }]; }, readResource: (uri, config) => ({ contents: [{ uri, text: config.d }] }),
  listPrompts: () => [{ name: 'p' }], getPrompt: async (name, args) => ({ messages: [{ role: 'user', content: { type: 'text', text: name + args.x } }] }),
} };`;
const calls = [
  [full, 'serverListTools', [], { d: 'D' }], [full, 'serverCallTool', ['eco', { a: [1, { b: 'ñ' }] }, { files: [{ name: 'f', b64: 'AA==' }], actor, mcpEndpointId: 'e1', model: 'm', clientLabel: 'chat' }], { d: 'D' }],
  ...['falla', 'lanza', 'error', 'archivo'].map((name) => [full, 'serverCallTool', [name, { x: 7 }, { files: [] }], {}]),
  [full, 'serverListResources', [], {}], [full, 'serverReadResource', ['a:b'], { d: 'D' }], [full, 'serverListPrompts', [], {}], [full, 'serverGetPrompt', ['p', { x: 1 }], {}],
  ...[['serverListResources', []], ['serverReadResource', ['x']], ['serverListPrompts', []], ['serverGetPrompt', ['p', {}]]].map(([m, args]) => [server(ok), m, args, {}]),
];

/** Un gestor con un solo plugin instalado, prendido y puesto en un momento. */
async function manager(source, point, config) {
  let record;
  const logs = [];
  const repos = {
    plugins: { list: async () => (record ? [record] : []), upsertDiscovered: async (r) => { record = { ...r, enabled: true, config, error: '' }; }, setError: async () => {} },
    pipeline: { list: async () => (record ? [{ scope: 'global', hookPoint: point, pluginId: record.id, enabled: true }] : []) },
    servers: { getPluginConfig: async () => null },
  };
  const m = new PluginManager('/no/existe', repos, { info() {}, warn: (e) => logs.push(e) }, { add: (_, line) => logs.push(line) });
  await m.ingest(source, 'x');
  await m.scan();
  return { m, logs, record };
}
const outcome = (work) => work.then((value) => ({ value: value ?? null }), (e) => ({ [e.name === 'PluginDenied' ? 'denied' : 'error']: e instanceof Error ? e.message : String(e) }));

const out = { load: [], hooks: [], servers: [] };
for (const source of sources) {
  const done = await outcome(manager(source, 'onToolCall', {}).then(({ m, record }) => ({ manifest: record.manifest, points: record.type === 'hook' ? m.hookMethodsOf(record.id) : [] })));
  out.load.push({ source, ...done });
}
for (const [source, point, content, config] of hooks) {
  const { m, logs } = await manager(source, point, config);
  for (let i = 0; i < (source.startsWith('let n') ? 3 : 1); i++) {
    const done = await outcome(run[point](m, structuredClone(content), actor, 'e1'));
    const failed = logs.find((l) => typeof l !== 'string');
    out.hooks.push({ source, turn: i, point, content, config, ...(failed ? { error: failed.err.message } : done), logs: logs.splice(0).filter((l) => typeof l === 'string') });
  }
}
for (const [source, method, args, config] of calls) {
  const { m, record } = await manager(source, 'onToolCall', config);
  out.servers.push({ source, method, args, config, ...(await outcome(m[method](record.id, ...args))) });
}
process.stdout.write(`${JSON.stringify(out, null, 1)}\n`);
