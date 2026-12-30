// Graba lo que hace cada integración del TS, para probar que la de Rust hace lo mismo: qué le pide a su
// sistema y qué contesta. También saca su ficha y sus herramientas.
//
//   node parity/vectors/plugins.mjs [nombre…]
//
// Lee parity/plugins/<nombre>.mjs y escribe crates/kravn-gateway/src/plugins/native/<nombre>.json (la ficha) y
// crates/kravn-gateway/tests/fixtures/plugins/<nombre>.json (los casos). No sale nada a la red: las respuestas son las
// que da cada caso.
//
// Un archivo de casos exporta:
//   { module: 'confluence', make: (m) => m.confluencePlugin(), config: {…}, cases: [
//     { name, tool, args, replies: [ … ] },                  // una llamada
//     { name, config, steps: [{ tool, args, call }], replies } ] }  // varias, con otra configuración
// Si con otra configuración aparecen más herramientas, `optional` es esa configuración: las que agrega quedan aparte.
// Cada respuesta es { json } o { text } o { b64 }, con { status, headers } opcionales, o { error: 'texto' } si la conexión
// falla. `replies` también puede ser una función (pedido) => respuesta. Un caso puede traer además `env` (variables de
// entorno) y `files` (lo que hay en el disco, por ruta).
import crypto from 'node:crypto';
import fs, { readdirSync, writeFileSync } from 'node:fs';
import { STATUS_CODES } from 'node:http';
import { registerHooks, syncBuiltinESMExports } from 'node:module';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const gateway = path.join(root, 'crates/kravn-gateway');
export const NOW = 1767225600; // 2026-01-01T00:00:00Z

// Algunas usan `undici` para poner certificados: acá todo pasa por el mismo fetch de mentira.
const undici = 'data:text/javascript,' + encodeURIComponent(
  'export const fetch = (...a) => globalThis.fetch(...a); export class Agent { constructor(o) { this.options = o; } }');
registerHooks({ resolve: (name, ctx, next) => (name === 'undici' ? { url: undici, shortCircuit: true } : next(name, ctx)) });

// El reloj y el azar, fijos: iguales a los de `plugins/replay.rs`.
const RealDate = Date;
globalThis.Date = class extends RealDate {
  constructor(...a) { a.length ? super(...a) : super(NOW * 1000); }
  static now() { return NOW * 1000; }
};
crypto.randomBytes = (n) => Buffer.alloc(n, 7);
// Como en el contenedor, y no como en la máquina de quien graba.
process.env.TZ = 'UTC';
// Las esperas entre un intento y otro no esperan.
const realTimeout = globalThis.setTimeout;
globalThis.setTimeout = (run, _ms, ...args) => realTimeout(run, 0, ...args);
// El disco que ve la integración es el del caso.
let disk = null;
const realRead = fs.readFileSync;
fs.readFileSync = (file, ...rest) => {
  if (!disk || !String(file).startsWith('/var/run/')) return realRead(file, ...rest);
  if (disk[file] === undefined) throw new Error(`ENOENT: no such file or directory, open '${file}'`);
  return disk[file];
};
syncBuiltinESMExports();

const asBody = async (body) => {
  if (body === undefined || body === null) return null;
  const bytes = Buffer.from(await new Response(body).arrayBuffer());
  const text = bytes.toString('utf8');
  try { const v = JSON.parse(text); if (v && typeof v === 'object') return v; } catch { /* no es JSON */ }
  return Buffer.from(text).equals(bytes) ? text : { b64: bytes.toString('base64') };
};

function fakeFetch(replies, exchanges) {
  const left = Array.isArray(replies) ? [...replies] : replies;
  return async (url, init = {}) => {
    const headers = {};
    for (const [k, v] of Object.entries(init.headers instanceof Headers ? Object.fromEntries(init.headers) : init.headers ?? {}).map(([k, v]) => [k.toLowerCase(), v]).sort(([a], [b]) => (a < b ? -1 : 1))) headers[k] = String(v);
    // Lo pone la conexión, con el mismo valor.
    if (headers.host === new URL(url).host) delete headers.host;
    const request = { method: init.method ?? 'GET', url: String(url), headers, body: await asBody(init.body) };
    // Los certificados propios, y cualquier otra opción de la conexión: `replay.rs` las compara todas.
    const tls = init.dispatcher?.options?.connect ?? {};
    if (Object.keys(tls).length) request.tls = tls;
    const reply = typeof left === 'function' ? left(request) : left?.shift();
    if (!reply) throw new Error(`falta una respuesta para ${request.method} ${request.url}`);
    if (reply.error) {
      exchanges.push({ request, reply });
      throw new TypeError(reply.error);
    }
    const bytes = reply.b64 !== undefined ? Buffer.from(reply.b64, 'base64') : Buffer.from(reply.json !== undefined ? JSON.stringify(reply.json) : reply.text ?? '');
    const status = reply.status ?? 200;
    const sent = { ...(reply.json !== undefined && { 'content-type': 'application/json' }), ...reply.headers };
    exchanges.push({ request, reply: { status, headers: sent, body: bytes.toString('base64') } });
    if (init.redirect === 'error' && status >= 300 && status < 400) throw new TypeError('the server answered with a redirect');
    const res = new Response([204, 205, 304].includes(status) ? null : bytes, { status, statusText: STATUS_CODES[status], headers: sent });
    Object.defineProperty(res, 'url', { value: String(url) });
    return res;
  };
}

const wanted = process.argv.slice(2);
const dir = path.join(root, 'parity/plugins');
for (const file of readdirSync(dir).filter((f) => f.endsWith('.mjs'))) {
  const name = file.replace(/\.mjs$/, '');
  if (wanted.length && !wanted.includes(name)) continue;
  const spec = (await import(pathToFileURL(path.join(dir, file)))).default;
  const load = (n) => import(pathToFileURL(path.join(root, `apps/gateway/dist/plugins/${spec.module ?? name}.js`)) + `?caso=${n}`);
  const plugin = spec.make(await load('ficha'));
  const definition = { manifest: plugin.manifest, tools: await plugin.server.listTools(spec.config ?? {}) };
  if (spec.optional) definition.optional = (await plugin.server.listTools(spec.optional)).slice(definition.tools.length);
  writeFileSync(path.join(gateway, `src/plugins/native/${name}.json`), `${JSON.stringify(definition, null, 2)}\n`);

  const out = [];
  for (const [i, c] of spec.cases.entries()) {
    const exchanges = [];
    globalThis.fetch = fakeFetch(c.replies ?? [], exchanges);
    disk = c.files ?? {};
    Object.assign(process.env, c.env);
    // Un módulo nuevo por caso: no comparten lo que guarde en memoria.
    const { server } = spec.make(await load(i));
    const config = c.config ?? spec.config ?? {};
    const steps = [];
    for (const s of c.steps ?? [c]) {
      const step = { tool: s.tool, args: s.args ?? {}, call: s.call ?? {} };
      const outcome = await Promise.resolve().then(() => server.callTool(step.tool, structuredClone(step.args), structuredClone(config), step.call))
        .then((result) => ({ result }), (error) => ({ error: error.message }));
      if (JSON.stringify(outcome).includes('falta una respuesta para')) throw new Error(`${name} · ${c.name}: ${JSON.stringify(outcome)}`);
      steps.push({ ...step, outcome });
    }
    disk = null;
    for (const name of Object.keys(c.env ?? {})) delete process.env[name];
    out.push({ name: c.name, config, ...(c.env && { env: c.env }), ...(c.files && { files: c.files }), exchanges, steps });
  }
  const used = new Set(out.flatMap((c) => c.steps.map((s) => s.tool)));
  const tools = [...definition.tools, ...(definition.optional ?? [])];
  const missing = tools.map((t) => t.name).filter((t) => !used.has(t));
  console.log(`${name}: ${out.length} casos, ${tools.length} herramientas${missing.length ? `, SIN CASOS: ${missing.join(', ')}` : ''}`);
  writeFileSync(path.join(gateway, `tests/fixtures/plugins/${name}.json`), `${JSON.stringify({ now: NOW, cases: out }, null, 1)}\n`);
}
