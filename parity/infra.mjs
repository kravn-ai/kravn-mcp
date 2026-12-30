// Prueba que el gateway en Rust y el de TypeScript conviven sobre la misma infraestructura opcional: los dos
// cuentan los intentos de ingreso en el mismo Redis, y cada uno lee las credenciales que guardó el otro
// con la clave en un Vault (de mentira, en esta máquina).
//
//   KRAVN_TEST_REDIS=redis://… node parity/infra.mjs
//
// Usa el TS compilado y el binario de Rust, como compare.mjs. Con KRAVN_TEST_POSTGRES prueba también ese motor.
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { randomBytes, randomInt } from 'node:crypto';
import { mkdtempSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const SIDES = {
  ts: [process.execPath, [path.join(root, 'apps/gateway/dist/main.js')]],
  rust: [path.join(root, 'crates/target/debug/kravn-gateway'), []],
};
const sleep = (ms) => new Promise((done) => { setTimeout(done, ms); });
const listen = (server) => new Promise((done) => {
  server.listen(0, '127.0.0.1', () => done(server.address().port));
});

const running = new Set();
process.on('exit', () => { for (const child of running) child.kill(); });

async function boot(side, dir, vars) {
  const probe = createServer();
  const port = await listen(probe);
  await new Promise((done) => { probe.close(done); });
  const [command, args] = SIDES[side];
  const child = spawn(command, args, {
    cwd: path.join(root, 'apps/gateway'),
    env: { PATH: process.env.PATH, HOME: process.env.HOME, PORT: port, HOST: '127.0.0.1', KRAVN_DATA_DIR: dir, LOG_LEVEL: 'warn', ...vars },
  });
  running.add(child);
  child.once('exit', () => { running.delete(child); });
  let log = '';
  for (const out of [child.stdout, child.stderr]) out.on('data', (d) => { log += d; });
  const exited = new Promise((done) => { child.once('exit', done); });
  const stop = async () => { child.kill(); await exited; };
  const base = `http://127.0.0.1:${port}`;
  const call = (method, route, { token, ip, body } = {}) => fetch(base + route, {
    method,
    headers: {
      ...(body && { 'content-type': 'application/json' }),
      ...(token && { authorization: `Bearer ${token}` }),
      ...(ip && { 'x-forwarded-for': ip }),
    },
    body: body && JSON.stringify(body),
  });
  for (let i = 0; i < 200 && child.exitCode === null; i++) {
    if (await fetch(`${base}/healthz`).then((r) => r.ok, () => false)) return { side, call, stop, log: () => log };
    await sleep(100);
  }
  await stop();
  throw new Error(`${side} no arrancó:\n${log.slice(-2000)}`);
}

const owner = { email: 'ana@example.com', password: 'clave-larga-1' };
const signUp = async (g) => (await (await g.call('POST', '/api/setup', { body: owner })).json()).token;
const newDir = () => mkdtempSync(path.join(tmpdir(), 'kravn-infra-'));

async function sharedAttempts() {
  const dirs = [newDir(), newDir()];
  const vars = { KRAVN_REDIS_URL: process.env.KRAVN_TEST_REDIS };
  const both = await Promise.all(['ts', 'rust'].map((side, i) => boot(side, dirs[i], vars)));
  try {
    for (const g of both) {
      const token = await signUp(g);
      const limit = { auth: { loginRateLimit: { maxAttempts: 3 } } };
      assert.equal((await g.call('PUT', '/api/settings', { token, body: limit })).status, 200);
    }
    for (const [first, second] of [both, [...both].reverse()]) {
      const ip = `10.${randomInt(256)}.${randomInt(256)}.${randomInt(256)}`;
      const email = `${randomBytes(6).toString('hex')}@example.com`;
      const fail = async (g) => (await g.call('POST', '/api/auth/login', { ip, body: { email, password: 'x' } })).status;
      assert.deepEqual([await fail(first), await fail(second), await fail(first)], [401, 401, 429]);
      const blocked = await Promise.all(both.map((g) => g.call('POST', '/api/auth/login', { ip, body: owner })));
      assert.deepEqual(blocked.map((r) => r.status), [429, 429]);
      const [a, b] = blocked.map((r) => Number(r.headers.get('retry-after')));
      assert.ok(a > 0 && Math.abs(a - b) <= 1, `retry-after: ${a} y ${b}`);
      console.log(`igual     redis · ${first.side} y ${second.side} suman los mismos intentos`);
    }
  } finally {
    await Promise.all(both.map((g) => g.stop()));
    for (const dir of dirs) rmSync(dir, { recursive: true, force: true });
  }
}

/** Vault y, a la vez, el servidor MCP que tiene que recibir la credencial descifrada. */
async function fakeServer() {
  const seen = { credentials: [], vault: [] };
  const server = createServer(async (req, res) => {
    let body = '';
    for await (const chunk of req) body += chunk;
    if (!req.url.startsWith('/v1/transit/')) {
      seen.credentials.push(req.headers.authorization);
      return res.writeHead(500).end();
    }
    seen.vault.push([req.method, req.url, req.headers['x-vault-token'], req.headers['x-vault-namespace'], Object.keys(JSON.parse(body))]);
    const turn = (text) => [...text].reverse().join('');
    const { plaintext, ciphertext } = JSON.parse(body);
    const data = plaintext ? { ciphertext: `vault:v1:${turn(plaintext)}` } : { plaintext: turn(ciphertext.slice(9)) };
    return res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ data }));
  });
  return { url: `http://127.0.0.1:${await listen(server)}`, seen, close: () => server.close() };
}

async function sharedKey(engine) {
  for (const [creator, reader] of [['ts', 'rust'], ['rust', 'ts']]) {
    const fake = await fakeServer();
    const dir = newDir();
    const vars = {
      KRAVN_KMS_PROVIDER: 'vault', KRAVN_KMS_VAULT_ADDR: fake.url, KRAVN_KMS_VAULT_TOKEN: 'hvs.prueba',
      KRAVN_KMS_VAULT_KEY: 'mi-clave (kravn)', KRAVN_KMS_VAULT_NAMESPACE: 'equipo',
      ...(engine === 'postgres' && { DATABASE_URL: process.env.KRAVN_TEST_POSTGRES, KRAVN_DB_SCHEMA: `infra_${creator}_${process.pid}` }),
    };
    const secret = `Bearer ${randomBytes(12).toString('hex')}`;
    try {
      // Las tablas son siempre las del TS: Knex no abre una base donde no anotó sus migraciones.
      const [node, [main]] = SIDES.ts;
      const env = { PATH: process.env.PATH, KRAVN_DATA_DIR: dir, ...vars };
      assert.equal(spawnSync(node, [main, 'migrate'], { env, stdio: 'ignore' }).status, 0);
      const first = await boot(creator, dir, vars);
      const token = await signUp(first);
      const body = { name: 'Interno', transport: 'streamable-http', url: `${fake.url}/mcp`, authType: 'bearer', authValue: secret.slice(7) };
      const made = await first.call('POST', '/api/servers', { token, body });
      assert.ok(made.ok, `${creator}: ${made.status} ${await made.text()}`);
      await first.stop();
      fake.seen.credentials.length = 0;
      const second = await boot(reader, dir, vars);
      for (let i = 0; i < 100 && !fake.seen.credentials.length; i++) await sleep(100);
      await second.stop();
      assert.equal(fake.seen.credentials[0], secret, `${reader}: ${second.log()}`);
      // Los dos le hablan a Vault igual: uno envuelve la clave y el otro la abre.
      const [wrap, unwrap] = fake.seen.vault;
      assert.deepEqual(wrap, ['POST', '/v1/transit/encrypt/mi-clave%20(kravn)', 'hvs.prueba', 'equipo', ['plaintext']]);
      assert.deepEqual(unwrap, ['POST', '/v1/transit/decrypt/mi-clave%20(kravn)', 'hvs.prueba', 'equipo', ['ciphertext']]);
      // Sin el KMS, el otro no puede leer la credencial: no la manda cifrada como si sirviera.
      fake.seen.credentials.length = 0;
      const without = await boot(reader, dir, { ...vars, KRAVN_KMS_PROVIDER: 'none' });
      await sleep(1000);
      await without.stop();
      assert.ok(!fake.seen.credentials.some((c) => c?.includes('enc:')), `${reader} mandó la credencial cifrada`);
      console.log(`igual     vault · ${engine} · ${reader} abre lo que guardó ${creator}`);
    } finally {
      fake.close();
      rmSync(dir, { recursive: true, force: true });
    }
  }
}

if (process.env.KRAVN_TEST_REDIS) await sharedAttempts();
else console.log('salteado  redis: falta KRAVN_TEST_REDIS');
await sharedKey('sqlite');
if (process.env.KRAVN_TEST_POSTGRES) await sharedKey('postgres');
