// Proveedores de modelos: alta, cambios, prueba y lista de modelos, contra proveedores de mentira.
import { models } from '../../llm.mjs';

const TYPES = ['openai', 'anthropic', 'gemini', 'azure-openai', 'ollama', 'openai-compatible'];
const P = '/api/llm/providers';

export default async () => {
  const fake = await models();
  const as = (token) => (name, method, path, body, extra) => ({ name, method, path, token, body, ...extra });
  const [ana, beto] = [as('ana'), as('beto')];
  return {
    stop: fake.stop,
    // Si no contesta, el TS dice “fetch failed” y Rust la causa.
    view: ({ status, headers, body }) => ({ status, headers, body: body.replace(/"latencyMs":\d+/, '"latencyMs":<n>').replace(/fetch failed|Connection refused \(os error \d+\)/g, '<no contesta>') }),
    steps: [
      { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1' }, save: { ana: (r) => r.token } },
      ana('otra cuenta', 'POST', '/api/users', { email: 'beto@example.com', password: 'clave-larga-2', role: 'viewer' }),
      { name: 'su ingreso', method: 'POST', path: '/api/auth/login', body: { email: 'beto@example.com', password: 'clave-larga-2' }, save: { beto: (r) => r.token } },
      { name: 'sin token', path: P },
      ana('lista vacía', 'GET', P),
      ana('datos inválidos', 'POST', P, { name: '', type: 'otro' }),
      ana('sin datos', 'POST', P),
      ...TYPES.flatMap((type) => [
        ana(`${type}: crear`, 'POST', P, { name: `De ${type}`, type, baseUrl: `${fake.base}/`, apiKey: 'clave-de-prueba', defaultModel: 'uno', models: ['uno', 'dos'] }, { save: { [type.replace(/\W/g, '')]: (r) => r.provider.id } }),
        ana(`${type}: probar`, 'POST', `${P}/{${type.replace(/\W/g, '')}}/test`),
        ana(`${type}: probar otro modelo`, 'POST', `${P}/{${type.replace(/\W/g, '')}}/test`, { model: 'a/b' }),
        ana(`${type}: lista de modelos`, 'POST', '/api/llm/discover', { providerId: `{${type.replace(/\W/g, '')}}` }),
        ana(`${type}: lista de uno sin guardar`, 'POST', '/api/llm/discover', { type, baseUrl: `${fake.base}/roto`, apiKey: 'clave-de-prueba' }),
        ana(`${type}: lista sin clave`, 'POST', '/api/llm/discover', { type, baseUrl: fake.base }),
      ]),
      ana('con lo mínimo', 'POST', P, { name: 'Mínimo', type: 'openai-compatible' }, { save: { id: (r) => r.provider.id } }),
      ana('mínimo: probar', 'POST', `${P}/{id}/test`, {}),
      ana('con dirección y sin modelo', 'PATCH', `${P}/{id}`, { baseUrl: `${fake.base}/roto` }),
      ana('sin modelo: probar', 'POST', `${P}/{id}/test`, { model: '' }),
      ana('una clave mala', 'POST', `${P}/{id}/test`, { model: 'm' }),
      ana('una redirección', 'PATCH', `${P}/{id}`, { baseUrl: `${fake.base}/ir`, models: ['m'], enabled: false }),
      ana('una redirección: probar', 'POST', `${P}/{id}/test`, {}),
      ana('uno que no contesta', 'PATCH', `${P}/{id}`, { baseUrl: 'http://127.0.0.1:1', apiKey: 'nueva' }),
      ana('uno que no contesta, prueba', 'POST', `${P}/{id}/test`, {}),
      ana('uno que no contesta, lista', 'POST', '/api/llm/discover', { providerId: '{id}' }),
      ana('uno que no contesta, después', 'GET', P),
      ana('la clave vacía no la borra', 'PATCH', `${P}/{id}`, { apiKey: '', name: 'Otro nombre' }),
      ana('cambiar nada', 'PATCH', `${P}/{id}`, {}),
      ana('cambio inválido', 'PATCH', `${P}/{id}`, { name: '', models: 'x' }),
      ana('cambiar uno que no existe', 'PATCH', `${P}/nada`, { name: 'x' }),
      ana('probar uno que no existe', 'POST', `${P}/nada/test`, {}),
      ana('lista de uno que no existe', 'POST', '/api/llm/discover', { providerId: 'nada' }),
      ana('lista de nadie', 'POST', '/api/llm/discover'),
      ana('lista de un tipo desconocido', 'POST', '/api/llm/discover', { type: 'otro' }),
      ana('con otra clave y otra dirección', 'POST', '/api/llm/discover', { providerId: '{openai}', baseUrl: `${fake.base}/roto`, apiKey: 'otra' }),
      ana('la clave guardada no va a otra dirección', 'POST', '/api/llm/discover', { providerId: '{openai}', baseUrl: `${fake.base}/roto` }),
      ana('auditoría', 'GET', '/api/audit'),
      beto('beto ve', 'GET', P),
      beto('beto no crea', 'POST', P, { name: 'x', type: 'openai' }),
      beto('beto no cambia', 'PATCH', `${P}/{id}`, { name: 'x' }),
      beto('beto no prueba', 'POST', `${P}/{id}/test`, {}),
      beto('beto no lista modelos', 'POST', '/api/llm/discover', { type: 'openai' }),
      beto('beto no borra', 'DELETE', `${P}/{id}`),
      ana('borrar', 'DELETE', `${P}/{id}`),
      ana('borrar de nuevo', 'DELETE', `${P}/{id}`),
    ],
  };
};
