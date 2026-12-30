// Un cliente MCP que se registra, pide permiso y usa sus tokens, con los ataques de siempre.
import { createHash } from 'node:crypto';

const BACK = 'https://cliente.example/cb?propio=1';
const VERIFIER = 'un-verificador-que-solo-conoce-el-cliente-0001';
const challenge = createHash('sha256').update(VERIFIER).digest('base64url');
const FORM = { 'content-type': 'application/x-www-form-urlencoded' };

const query = (more) => new URLSearchParams({ response_type: 'code', redirect_uri: BACK, code_challenge: challenge, code_challenge_method: 'S256', state: ' a&b ', ...more });
/** `{cliente}` se completa con el id que dio cada gateway. */
const go = (name, more, extra) => ({ name, path: `/oauth/authorize?client_id={cliente}&${query(more)}`, ...extra });
const register = (name, body, extra) => ({ name: `registro: ${name}`, method: 'POST', path: '/oauth/register', body, ...extra });
const token = (name, form, extra) => ({ name: `token: ${name}`, method: 'POST', path: '/oauth/token', headers: FORM, raw: `${new URLSearchParams(form)}`, ...extra });

/** Pedir permiso y guardar qué se pidió y desde qué navegador. */
const ask = (name, n = '') => go(name, {}, { save: {
  [`pedido${n}`]: (_, h) => new URL(h.get('location'), 'http://x').searchParams.get('req'),
  [`cookie${n}`]: (_, h) => h.get('set-cookie').split(';')[0],
} });
const decide = (name, approve, { who = 'ana', cookie = '{cookie}', save } = {}) => ({
  name, method: 'POST', path: '/api/oauth/consent/{pedido}/decision', token: who, headers: { cookie }, body: { approve }, save,
});
const code = { codigo: (r) => new URL(r.redirect).searchParams.get('code') };
const approve = (name) => [ask(`${name}: pedir`), decide(`${name}: aprobar`, true, { save: code })];
/** `raw` no completa los nombres entre llaves, así que el canje va en JSON. */
const exchange = (name, more, save) => ({
  name: `canje: ${name}`, method: 'POST', path: '/oauth/token', save,
  body: { grant_type: 'authorization_code', code: '{codigo}', code_verifier: VERIFIER, redirect_uri: BACK, client_id: '{cliente}', ...more },
});
const refresh = (name, more, save) => ({ name: `renovar: ${name}`, method: 'POST', path: '/oauth/token', save, body: { grant_type: 'refresh_token', refresh_token: '{renovar}', ...more } });
const stolen = (name, more) => [...approve(name), exchange(name, more), exchange(`${name}, y después bien`)];

const hide = (text) => text
  .replace(/\b(mcp|pnd|cod|rt)_[\w-]{20,}/g, '$1_<x>')
  .replace(/kravn_oauth_binding=[\w-]{20,}/, 'kravn_oauth_binding=<x>')
  .replace(/("client_id_issued_at":)\d+/, '$1<ahora>')
  .replace(/http:\/\/127\.0\.0\.1:\d+/g, '<gateway>');

export default {
  view: ({ status, headers, body }) => ({
    status, body: hide(body), headers: Object.fromEntries(Object.entries(headers).map(([k, v]) => [k, hide(v)])),
  }),
  known: {
    'desafío que no es un hash': 'el TS lo acepta y falla al final; en PostgreSQL, si es largo, es un 500',
    'aplicación: ver': 'Rust muestra también el esquema: `malo://claude.ai` no es claude.ai',
  },
  steps: [
    { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1' }, save: { ana: (r) => r.token } },
    ...['oauth-authorization-server', 'oauth-authorization-server/', 'oauth-authorization-server/endpoints/x/mcp', 'openid-configuration', 'oauth-protected-resource', 'oauth-protected-resource/', 'oauth-protected-resource/mcp', 'openid-configuration/x']
      .map((doc) => ({ name: doc, path: `/.well-known/${doc}` })),
    { name: 'metadata detrás de un proxy', path: '/.well-known/oauth-protected-resource', headers: { 'x-forwarded-proto': 'https', 'x-forwarded-host': 'k.example' } },

    register('nada', undefined),
    register('sin direcciones', { redirect_uris: [] }),
    register('no es una lista', { redirect_uris: 'https://a.co' }),
    register('no son textos', { redirect_uris: [1, null] }),
    register('insegura', { redirect_uris: ['http://a.co/cb'] }),
    register('peligrosa', { redirect_uris: ['https://a.co', 'JavaScript:alert(1)'] }),
    register('demasiadas', { redirect_uris: Array(11).fill('https://a.co') }),
    register('muy larga', { redirect_uris: [`https://a.co/${'a'.repeat(2048)}`] }),
    register('propia de esta máquina', { redirect_uris: ['http://localhost:1/', 'http://127.0.0.1/', 'http://[::1]:2/', 'cursor://x/cb', 'com.example.app:/cb'], grant_types: ['password', 'refresh_token'], scope: 'x'.repeat(300), client_name: 'ñ'.repeat(300) }, { save: { solo: (r) => r.client_id } }),
    register('valores raros', { redirect_uris: [BACK], client_name: 5, scope: null, grant_types: 'x' }),
    { ...register('como formulario', undefined), headers: FORM, raw: 'redirect_uris=https://a.co' },
    register('buena', { redirect_uris: [BACK], client_name: 'Un <cliente>' }, { save: { cliente: (r) => r.client_id } }),

    { name: 'pedir sin nada', path: '/oauth/authorize' },
    { name: 'cliente inventado', path: `/oauth/authorize?client_id=mcp_x&${query()}` },
    { name: 'cliente que no pidió códigos', path: `/oauth/authorize?client_id={solo}&${query({ redirect_uri: 'http://localhost:1/' })}` },
    go('dirección parecida', { redirect_uri: 'https://cliente.example/cb' }),
    go('dirección ajena', { redirect_uri: 'https://malo.example/' }),
    go('otro tipo de respuesta', { response_type: 'token' }),
    go('sin desafío', { code_challenge: '' }),
    go('desafío sin hash', { code_challenge_method: 'plain' }),
    go('desafío que no es un hash', { code_challenge: 'corto' }),
    go('sin estado', { state: '', code_challenge: '' }),

    ask('pedir'), ask('pedir en otro navegador', 2),
    { name: 'ver', path: '/api/oauth/consent/{pedido}', token: 'ana', headers: { cookie: '{cookie}' } },
    { name: 'ver sin sesión', path: '/api/oauth/consent/{pedido}', headers: { cookie: '{cookie}' } },
    { name: 'ver desde otro navegador', path: '/api/oauth/consent/{pedido}', token: 'ana', headers: { cookie: '{cookie2}' } },
    { name: 'ver uno inventado', path: '/api/oauth/consent/pnd_x', token: 'ana', headers: { cookie: '{cookie}' } },
    decide('aprobar desde otro navegador', true, { cookie: '{cookie2}' }),
    decide('aprobar sin cookie', true, { cookie: '' }),
    decide('decir que no', false),
    decide('decir que sí después', true),
    ask('sin decir que sí'), decide('un sí que no es un booleano', 'true'),

    ...stolen('otro verificador', { code_verifier: 'otro' }),
    ...stolen('el desafío como verificador', { code_verifier: challenge }),
    ...stolen('otra dirección', { redirect_uri: 'https://cliente.example/cb' }),
    ...stolen('otro cliente', { client_id: 'mcp_x' }),
    ...approve('todo bien'),
    exchange('todo bien', {}, { acceso: (r) => r.access_token, renovar: (r) => r.refresh_token }),
    exchange('el mismo código'),
    { name: 'el token no entra a la consola', path: '/api/auth/me', token: 'acceso' },
    { ...refresh('todo bien', {}, { nuevo: (r) => r.refresh_token }) },
    refresh('el mismo'),
    refresh('de otro cliente', { refresh_token: '{nuevo}', client_id: 'mcp_x' }),
    refresh('el gastado por otro cliente', { refresh_token: '{nuevo}' }),
    token('nada', {}),
    token('otra forma', { grant_type: 'password' }),
    token('sin código', { grant_type: 'authorization_code' }),
    token('código inventado', { grant_type: 'authorization_code', code: 'x', code_verifier: 'y' }),
    token('sin token de renovación', { grant_type: 'refresh_token' }),
    { name: 'token: sin cuerpo', method: 'POST', path: '/oauth/token' },

    register('de una aplicación', { redirect_uris: ['malo://claude.ai/cb'], client_name: '' }, { save: { cliente: (r) => r.client_id } }),
    { ...ask('aplicación: pedir'), path: `/oauth/authorize?client_id={cliente}&${query({ redirect_uri: 'malo://claude.ai/cb', scope: 'todo' })}` },
    { name: 'aplicación: ver', path: '/api/oauth/consent/{pedido}', token: 'ana', headers: { cookie: '{cookie}' } },
    decide('aplicación: aprobar', true),
    ...Array.from({ length: 27 }, (_, i) => register(`ráfaga ${i}`, {})),
    { name: 'auditoría', path: '/api/audit', token: 'ana' },
    { name: 'la pantalla', path: '/oauth/consent?req=x' },
  ],
};
