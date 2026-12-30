// Compara el gateway en Rust con el de TypeScript: levanta los dos, vacíos, les manda los mismos pedidos y
// muestra en qué difieren. Sale con error si hay alguna diferencia.
//
//   node parity/compare.mjs [grupo…]
//
// Con SHOW=1 muestra también lo que contestó el TS: dos rechazos iguales no prueban nada.
// Usa el TS compilado (apps/gateway/dist) y el binario de Rust (crates/target/debug). Con
// KRAVN_TEST_POSTGRES=postgres://… cada uno corre además en un esquema propio de ese servidor.
import { spawn } from 'node:child_process';
import { mkdtempSync, readdirSync, rmSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const SIDES = {
  ts: [process.execPath, [path.join(root, 'apps/gateway/dist/main.js')]],
  rust: [path.join(root, 'crates/target/debug/kravn-gateway'), []],
};
// Dependen de la conexión o del momento, no del gateway.
const VOLATILE = new Set(['date', 'connection', 'keep-alive', 'transfer-encoding', 'last-modified', 'etag']);

const freePort = () => new Promise((done) => {
  const s = createServer().listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => done(port)); });
});

async function boot(side, vars, engine) {
  const dir = mkdtempSync(path.join(tmpdir(), `kravn-parity-${side}-`));
  const port = await freePort();
  const [command, args] = SIDES[side];
  let log = '';
  const child = spawn(command, args, {
    cwd: path.join(root, 'apps/gateway'),
    env: {
      PATH: process.env.PATH, HOME: process.env.HOME, PORT: port, HOST: '127.0.0.1', KRAVN_DATA_DIR: dir,
      KRAVN_STATIC_DIR: path.join(root, 'apps/gateway/public'), LOG_LEVEL: 'warn',
      ...(engine === 'postgres' && {
        DATABASE_URL: process.env.KRAVN_TEST_POSTGRES,
        KRAVN_DB_SCHEMA: `parity_${side}_${process.pid}_${port}`,
      }),
      ...vars,
    },
  });
  for (const out of [child.stdout, child.stderr]) out.on('data', (d) => { log += d; });
  const exited = new Promise((done) => child.once('exit', done));
  const stop = async () => { child.kill(); await exited; rmSync(dir, { recursive: true, force: true }); };
  const base = `http://127.0.0.1:${port}`;
  for (let i = 0; i < 200; i++) {
    if (child.exitCode !== null) break;
    if (await fetch(`${base}/healthz`).then((r) => r.ok, () => false)) return { base, stop, saved: {} };
    await new Promise((r) => setTimeout(r, 100));
  }
  await stop();
  throw new Error(`${side} no arrancó:\n${log.slice(-2000)}`);
}

/** Lo que cambia en cada corrida (tokens, identificadores, fechas) se reemplaza por su forma. */
const mask = (text) => text
  .replace(/eyJ[\w-]+\.[\w-]+\.[\w-]+/g, '<token>')
  .replace(/\bscim_[\w-]{43}/g, '<token>')
  .replace(/\b[0-9a-f]{64}\b/g, '<hash>')
  .replace(/\b[0-9a-f]{32}\b/g, '<id>')
  .replace(/("jti":")[\w-]{22}"/g, '$1<jti>"')
  .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, '<fecha>')
  .replace(/in \d+s\./g, 'in <n>s.');

async function send(gateway, step) {
  const fill = (text) => text.replace(/\{(\w+)\}/g, (_, name) => gateway.saved[name] ?? `{${name}}`);
  const headers = Object.fromEntries(Object.entries(step.headers ?? {}).map(([k, v]) => [k, fill(v)]));
  if (step.token) headers.authorization = `Bearer ${gateway.saved[step.token] ?? step.token}`;
  let body = step.raw;
  if (step.body !== undefined) {
    body = fill(JSON.stringify(step.body));
    headers['content-type'] ??= 'application/json';
  }
  const res = await fetch(gateway.base + fill(step.path), { method: step.method ?? 'GET', headers, body, redirect: 'manual' });
  const text = await res.text();
  if (step.save) {
    const json = res.headers.get('content-type')?.includes('json') ? JSON.parse(text) : undefined;
    for (const [name, pick] of Object.entries(step.save)) gateway.saved[name] = pick(json, res.headers);
  }
  const shown = {};
  for (const [name, value] of res.headers) {
    if (VOLATILE.has(name) || name === 'content-length') continue;
    shown[name] = name === 'retry-after' ? '<n>' : value;
  }
  return { status: res.status, headers: shown, body: mask(text) };
}

function differences(ts, rust) {
  const out = [];
  if (ts.status !== rust.status) out.push(['status', ts.status, rust.status]);
  for (const name of new Set([...Object.keys(ts.headers), ...Object.keys(rust.headers)])) {
    if (ts.headers[name] !== rust.headers[name]) out.push([name, ts.headers[name], rust.headers[name]]);
  }
  if (ts.body !== rust.body) {
    // Desde un poco antes de donde se separan: en una respuesta larga, el principio no dice nada.
    let at = 0;
    while (ts.body[at] === rust.body[at]) at++;
    out.push(['body', ...[ts, rust].map((side) => side.body.slice(Math.max(0, at - 150), at + 450))]);
  }
  return out;
}

async function runGroup(name, scenario, engine) {
  // Un escenario que necesita un servidor propio es una función que lo levanta, y dice cómo cerrarlo en `stop`.
  const group = typeof scenario === 'function' ? await scenario() : scenario;
  const [ts, rust] = await Promise.all(['ts', 'rust'].map((side) => boot(side, group.env ?? {}, engine)));
  let failed = 0;
  try {
    for (const step of group.steps) {
      const answers = await Promise.all([ts, rust].map(async (g) => {
        let answer = await send(g, step);
        // `until` espera a que termine lo que cada gateway hace de fondo.
        for (let i = 0; step.until && !step.until(answer.body) && i < 100; i++) {
          await new Promise((r) => setTimeout(r, 50));
          answer = await send(g, step);
        }
        return group.view?.(answer) ?? answer;
      }));
      const found = differences(...answers);
      const known = group.known?.[step.name];
      if (found.length && !known) failed++;
      const mark = !found.length ? 'igual    ' : known ? 'conocida ' : 'DIFIERE  ';
      console.log(`${mark} ${engine} · ${name} · ${step.name}${found.length && known ? ` (${known})` : ''}`);
      if (process.env.SHOW) console.log(`    ${answers[0].status} ${answers[0].body.slice(0, 300)}`);
      if (!known) for (const [what, a, b] of found) console.log(`    ${what}\n      ts:   ${a}\n      rust: ${b}`);
    }
  } finally {
    await Promise.all([ts.stop(), rust.stop(), group.stop?.()]);
  }
  return [group.steps.length, failed];
}

const wanted = process.argv.slice(2);
const dir = path.join(root, 'parity/scenarios');
const names = readdirSync(dir, { recursive: true }).filter((f) => f.endsWith('.mjs')).map((f) => f.replace(/\.mjs$/, ''))
  .filter((n) => !wanted.length || wanted.some((w) => n.startsWith(w)));
const engines = process.env.KRAVN_TEST_POSTGRES ? ['sqlite', 'postgres'] : ['sqlite'];
const runs = [];
for (const name of names) {
  const group = (await import(pathToFileURL(path.join(dir, `${name}.mjs`)))).default;
  for (const engine of engines) runs.push(runGroup(name, group, engine));
}
const results = await Promise.all(runs);
const total = results.reduce((n, [steps]) => n + steps, 0);
const failed = results.reduce((n, [, bad]) => n + bad, 0);
console.log(`\n${total} pedidos comparados, ${failed} con diferencias`);
process.exit(failed ? 1 : 0);
