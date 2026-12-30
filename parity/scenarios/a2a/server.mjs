// Kravn como agente de otros: la tarjeta, los encargos y lo que se puede hacer con ellos.
import { accounts, ana, beto } from '../../chat.mjs';
import { settled, withoutPython } from '../../python.mjs';
import { remote } from '../../remote.mjs';
import { talker } from '../../talk.mjs';

/** De cada dato mal, el TS manda lo que guarda zod adentro; Rust, dónde está y qué pasa, como en el resto de la API. */
const issues = (line) => {
  const { error } = JSON.parse(line);
  return error?.data ? JSON.stringify({ ...JSON.parse(line), error: { ...error, data: error.data.map(({ path, message }) => ({ path: [path].flat().join('.'), message })) } }) : line;
};
const same = (body) => body.startsWith('{') ? issues(body) : body.replace(/(?<=^data: )\{.*$/gm, issues);

export default async () => {
  const [llm, mcp] = [await talker(), await remote()];
  const call = (as) => (name, method, params, more) => as(name, 'POST', '/a2a', { jsonrpc: '2.0', id: 1, method, params }, more);
  const [asAna, asBeto] = [call(ana), call(beto)];
  const text = (t, more) => ({ message: { role: 'user', parts: [{ kind: 'text', text: t }], ...more } });
  const to = (skill, t, more) => ({ ...text(t, { metadata: { 'kravn/skillId': skill } }), ...more });
  const task = (name) => ({ save: { [name]: (r) => r.result.id } });
  const agent = (name, model, more) => ana(`agente ${name}`, 'POST', '/api/agents', { name, providerId: '{p}', model, access: 'authenticated', instructions: `Sos ${name}`, ...more }, { save: { [name]: (r) => r.agent.id } });
  const settings = (name, a2a) => ana(name, 'PUT', '/api/settings', { a2a });
  const push = (id, config) => ({ taskId: id, pushNotificationConfig: config });
  const over = { until: (body) => /"state":"(completed|failed|canceled)"/.test(body) };

  return {
    stop: () => Promise.all([llm.stop(), mcp.stop()]),
    // Lo que se responde en vivo va sin los encabezados de seguridad en el TS.
    view: ({ status, headers, body }) => ({
      status, body: settled(same(body)).replaceAll(mcp.url, '<remoto>').replaceAll(llm.base, '<modelo>').replace(/127\.0\.0\.1:\d+/g, '<gateway>').replace(/\d{4}-\d\d-\d\d \d\d:\d\d/g, '<hora>').replace(/_[0-9a-f]{32}/g, '_<id>'),
      headers: body.startsWith(': connected') ? headers['content-type'] : Object.fromEntries(Object.entries(headers).map(([k, v]) => [k, v.replace(/127\.0\.0\.1:\d+/g, '<gateway>')])),
    }),
    known: {
      'sin esperar': 'el TS contesta que ya está en curso', 'una lenta': 'el TS contesta que ya está en curso', 'seguir otra lenta': 'el TS contesta que ya está en curso',
      'avisar a los metadatos': 'otro texto para el mismo rechazo',
      'tareas en el panel': 'la que no tenía a dónde avisar queda rechazada; en el TS, como si fuera a empezar', todas: 'la que no tenía a dónde avisar queda rechazada; en el TS, como si fuera a empezar',
      auditoría: 'Rust anota también de dónde vino la que termina',
    },
    steps: [
      ...accounts, ...withoutPython,
      { name: 'apagado: la tarjeta', path: '/.well-known/agent-card.json' }, asAna('apagado: un encargo', 'message/send', text('hola')), ana('apagado: lo que ve el panel', 'GET', '/api/a2a/card'),
      settings('prenderlo', { serverEnabled: true }), ana('permitir la red interna', 'PUT', '/api/settings', { security: { ssrfAllowPrivateNetworks: true } }),
      asAna('sin nada publicado', 'message/send', text('hola')),
      ana('proveedor', 'POST', '/api/llm/providers', { name: 'P', type: 'openai-compatible', baseUrl: `${llm.base}/v1`, defaultModel: 'eco', models: ['eco'] }, { save: { p: (r) => r.provider.id } }),
      agent('uno', 'eco', { description: 'El primero' }),
      { name: 'la tarjeta', path: '/.well-known/agent-card.json' }, asBeto('con uno solo no hace falta decir cuál', 'message/send', text('hola'), task('deBeto')),
      agent('dos', '', {}), agent('lenta', 'lento'), agent('rota', 'roto'), agent('cerrada', 'eco', { access: 'restricted' }), agent('apagada', 'eco', { enabled: false }),
      ana('servidor', 'POST', '/api/servers', { name: 'Remoto', transport: 'streamable-http', url: mcp.url }, { save: { servidor: (r) => r.server.id } }), ana('sincronizar', 'POST', '/api/servers/{servidor}/sync'),
      ana('herramientas', 'GET', '/api/tools', undefined, { until: (body) => body.includes('"eco"'), save: { eco: (r) => r.tools.find((t) => t.name === 'eco')?.id } }),
      ana('endpoint', 'POST', '/api/mcp-endpoints', { name: 'Ventas', toolIds: ['{eco}'], access: 'authenticated', description: 'Vende' }), ana('endpoint cerrado', 'POST', '/api/mcp-endpoints', { name: 'Cerrado', access: 'restricted' }),
      settings('con los endpoints', { exposeEndpoints: true }),
      { name: 'la tarjeta, completa', path: '/.well-known/agent-card.json' }, { name: 'la tarjeta con sesión es la misma', path: '/.well-known/agent-card.json', token: 'ana' },
      asBeto('la tarjeta de beto', 'agent/getAuthenticatedExtendedCard', {}), asAna('la tarjeta de ana', 'agent/getAuthenticatedExtendedCard'),
      ana('la tarjeta en el panel', 'GET', '/api/a2a/card'), beto('beto mira el panel', 'GET', '/api/a2a/card'), { name: 'el panel sin sesión', path: '/api/a2a/card' },

      // Lo que no es un encargo.
      { name: 'sin sesión', method: 'POST', path: '/a2a', body: { jsonrpc: '2.0', id: 1, method: 'message/send' } }, { name: 'con un token cualquiera', method: 'POST', path: '/a2a', token: 'nada', body: {} },
      ana('sin método', 'POST', '/a2a', { id: 'x' }), ana('un método que no es texto', 'POST', '/a2a', { id: 2, method: 3 }), ana('sin cuerpo', 'POST', '/a2a'), ana('una lista', 'POST', '/a2a', []), asAna('uno que no existe', 'nada', {}),
      asAna('sin datos', 'message/send'), asAna('datos inválidos', 'message/send', { message: { role: 'otro', parts: [] } }),
      asAna('varios y no dice cuál', 'message/send', text('hola')), asAna('uno que no existe, de los publicados', 'message/send', to('nada', 'hola')), asAna('el cerrado', 'message/send', to('{cerrada}', 'hola')), asAna('el apagado', 'message/send', to('{apagada}', 'hola')),

      // Encargos.
      asAna('a uno', 'message/send', to('{uno}', 'Hola'), task('t1')), asAna('a otro, sin modelo propio', 'message/send', { ...text('Hola'), metadata: { skillId: '{dos}' } }),
      asAna('a un endpoint', 'message/send', to('endpoint:ventas', 'Hola')), asAna('a un endpoint, sin el prefijo', 'message/send', to('ventas', 'Hola')),
      asAna('con datos', 'message/send', { message: { parts: [{ kind: 'data', data: { a: [1] } }, { kind: 'file', file: { uri: 'x' } }, { kind: 'text', text: 'y texto' }], metadata: { 'kravn/skillId': '{uno}' }, contextId: 'mi-contexto', messageId: 'mi-mensaje' } }),
      asAna('sin nada que leer', 'message/send', { message: { parts: [{ kind: 'file', file: {} }], metadata: { 'kravn/skillId': '{uno}' } } }),
      asAna('el proveedor falla', 'message/send', to('{rota}', 'Hola'), task('mala')), asAna('el que falló', 'tasks/get', { id: '{mala}' }),
      asAna('en vivo', 'message/stream', to('{uno}', 'Hola')), asAna('en vivo, y falla', 'message/stream', to('{rota}', 'Hola')), asAna('en vivo, a uno que no existe', 'message/stream', to('nada', 'Hola')), asAna('en vivo, sin datos', 'message/stream', {}),
      asAna('sin esperar', 'message/send', to('{uno}', 'Hola', { configuration: { blocking: false } }), task('t2')), asAna('ver cómo va', 'tasks/get', { id: '{t2}' }, over), asAna('sin historia', 'tasks/get', { id: '{t2}', historyLength: 0 }),
      asAna('ver una que no existe', 'tasks/get', { id: 'nada' }), asAna('ver sin decir cuál', 'tasks/get', {}), asBeto('beto no ve la de ana', 'tasks/get', { id: '{t1}' }), asAna('ana no ve la de beto', 'tasks/get', { id: '{deBeto}' }),
      asAna('seguir una terminada', 'tasks/resubscribe', { id: '{t1}' }), asAna('seguir una que no existe', 'tasks/resubscribe', { id: 'nada' }),

      // Cancelar.
      asAna('una lenta', 'message/send', to('{lenta}', 'Hola', { configuration: { blocking: false } }), task('t3')), asBeto('beto no la cancela', 'tasks/cancel', { id: '{t3}' }), asAna('cancelarla', 'tasks/cancel', { id: '{t3}' }), asAna('cancelada', 'tasks/get', { id: '{t3}' }),
      asAna('cancelarla de nuevo', 'tasks/cancel', { id: '{t3}' }), asAna('cancelar una terminada', 'tasks/cancel', { id: '{t1}' }), asAna('cancelar una que no existe', 'tasks/cancel', { id: 'nada' }),
      asAna('seguir otra lenta', 'message/send', to('{lenta}', 'Hola', { configuration: { blocking: false } }), task('t4')), asAna('hasta que termina', 'tasks/resubscribe', { id: '{t4}' }),

      // A dónde avisar. A la dirección pública nunca se le avisa: la tarea ya había terminado.
      asAna('avisar', 'tasks/pushNotificationConfig/set', push('{t1}', { id: 'uno', url: 'https://1.1.1.1/aviso', token: 'clave' })), asAna('avisar sin nombre', 'tasks/pushNotificationConfig/set', push('{t1}', { url: 'https://1.1.1.1/otro' })),
      asAna('avisar adentro', 'tasks/pushNotificationConfig/set', push('{t1}', { url: 'http://127.0.0.1:9/' })), asAna('avisar a los metadatos', 'tasks/pushNotificationConfig/set', push('{t1}', { url: 'http://169.254.169.254/' })), asAna('avisar a un archivo', 'tasks/pushNotificationConfig/set', push('{t1}', { url: 'file:///etc/passwd' })),
      asAna('avisar inválido', 'tasks/pushNotificationConfig/set', push('{t1}', { url: 'nada' })), asBeto('beto no pone avisos en la de ana', 'tasks/pushNotificationConfig/set', push('{t1}', { url: 'https://1.1.1.1/' })),
      asAna('un encargo que avisa adentro', 'message/send', to('{uno}', 'Hola', { configuration: { pushNotificationConfig: { url: 'http://127.0.0.1:9/' } } })),
      asAna('avisos', 'tasks/pushNotificationConfig/list', { id: '{t1}' }), asAna('un aviso', 'tasks/pushNotificationConfig/get', { id: '{t1}', pushNotificationConfigId: 'uno' }), asAna('el primero', 'tasks/pushNotificationConfig/get', { id: '{t1}' }), asAna('uno que no está', 'tasks/pushNotificationConfig/get', { id: '{t1}', pushNotificationConfigId: 'x' }),
      asAna('sacarlo', 'tasks/pushNotificationConfig/delete', { id: '{t1}', pushNotificationConfigId: 'uno' }), asAna('sacarlo de nuevo', 'tasks/pushNotificationConfig/delete', { id: '{t1}', pushNotificationConfigId: 'uno' }), asAna('avisos, después', 'tasks/pushNotificationConfig/list', { id: '{t1}' }), asBeto('beto no los ve', 'tasks/pushNotificationConfig/list', { id: '{t1}' }),

      ana('tareas en el panel', 'GET', '/api/a2a/tasks?limit=3'), ana('todas', 'GET', '/api/a2a/tasks'), beto('beto mira las tareas', 'GET', '/api/a2a/tasks'), { name: 'las tareas sin sesión', path: '/api/a2a/tasks' },
      ana('las conversaciones que dejaron', 'GET', '/api/chat/conversations'), ana('auditoría', 'GET', '/api/audit?limit=200'),
    ],
  };
};
