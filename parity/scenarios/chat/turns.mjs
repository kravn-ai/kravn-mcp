// Conversar: qué le llega al modelo, qué herramientas usa y qué queda guardado. El modelo de mentira contesta con lo que
// recibió, así que cada respuesta compara también el pedido de cada gateway.
import { accessLast, accounts, ana, beto } from '../../chat.mjs';
import { settled, withoutPython } from '../../python.mjs';
import { remote } from '../../remote.mjs';
import { talker } from '../../talk.mjs';

const C = '/api/chat/conversations';
const MODELS = ['eco', 'usa', 'bucle', 'corto', 'vacio', 'roto'];
const HOOK = `export default {
  manifest: { id: 'censor', name: 'Censor', version: '1.0.0', type: 'hook', description: 'Prueba', priority: 40 },
  hooks: {
    onChatInput(ctx) {
      if (ctx.content.includes('prohibido')) ctx.deny('De eso no se habla');
      ctx.content = ctx.content.replaceAll('secreto', '***');
    },
  },
};`;

export default async () => {
  const [llm, mcp] = [await talker(), await remote()];
  const provider = (name, type) => ana(`proveedor ${name}`, 'POST', '/api/llm/providers', { name, type, baseUrl: type === 'anthropic' ? llm.base : `${llm.base}/v1`, apiKey: 'clave', defaultModel: 'eco', models: MODELS }, { save: { [name]: (r) => r.provider.id } });
  const chat = (as, name, provider, model, more) => as(`chat ${name}`, 'POST', C, { providerId: `{${provider}}`, model, ...more }, { save: { [name]: (r) => r.conversation.id } });
  const say = (as, name, id, content, more) => as(name, 'POST', `${C}/{${id}}/messages`, { content, ...more });
  const live = (name, id, content) => ana(name, 'POST', `${C}/{${id}}/messages/stream`, { content });
  const ids = (names) => (r) => names.map((n) => r.tools.find((t) => t.name === n)?.id).join('","');

  return {
    stop: () => Promise.all([llm.stop(), mcp.stop()]),
    // El TS contesta en vivo sin los encabezados de seguridad.
    view: ({ status, headers, body }) => ({ status, headers: body.startsWith(': connected') ? headers['content-type'] : headers, body: accessLast(settled(body)).replaceAll(mcp.url, '<remoto>').replaceAll(llm.base, '<modelo>').replace(/_[0-9a-f]{32}/g, '_<id>') }),
    steps: [
      ...accounts, ...withoutPython,
      ana('permitir la red interna', 'PUT', '/api/settings', { security: { ssrfAllowPrivateNetworks: true } }),
      provider('abierto', 'openai-compatible'), provider('anthropic', 'anthropic'),

      ana('sin herramientas a mano', 'GET', '/api/chat/available-tools'),
      ana('servidor', 'POST', '/api/servers', { name: 'Remoto', transport: 'streamable-http', url: mcp.url }, { save: { servidor: (r) => r.server.id } }),
      ana('sincronizar', 'POST', '/api/servers/{servidor}/sync'),
      ana('herramientas', 'GET', '/api/tools', undefined, { until: (body) => ['eco', 'falla', 'rota', 'sin_esquema'].every((n) => body.includes(`"${n}"`)), save: { tools: ids(['eco', 'falla', 'rota', 'con espacio y ñ']), eco: ids(['eco']), falla: ids(['falla']) } }),
      ana('endpoint', 'POST', '/api/mcp-endpoints', { name: 'Ventas', toolIds: ['{tools}'], access: 'authenticated' }),
      ana('endpoint cerrado', 'POST', '/api/mcp-endpoints', { name: 'Cerrado', toolIds: ['{tools}'], access: 'restricted' }),
      ana('herramientas de ana', 'GET', '/api/chat/available-tools', undefined, { until: (body) => body.includes('"eco"') }),
      beto('herramientas de beto', 'GET', '/api/chat/available-tools'),

      // Lo que recibe el modelo.
      chat(ana, 'simple', 'abierto', 'eco'),
      say(ana, 'hola', 'simple', 'Hola, ¿cómo va?'),
      say(ana, 'la segunda lleva la primera', 'simple', 'Y ahora'),
      ana('los mensajes', 'GET', `${C}/{simple}`),
      ana('el título', 'GET', C),
      chat(ana, 'claude', 'anthropic', 'eco'),
      say(ana, 'anthropic: hola', 'claude', 'Hola'),
      say(ana, 'anthropic: la segunda', 'claude', 'Y ahora'),
      ana('con búsqueda en la web', 'PUT', `${C}/{claude}`, { webSearch: true }),
      say(ana, 'anthropic: buscar', 'claude', 'Buscá'),
      ana('y en el otro', 'PUT', `${C}/{simple}`, { webSearch: true }),
      say(ana, 'buscar', 'simple', 'Buscá'),
      live('en vivo', 'simple', 'En vivo'),

      // Las instrucciones: del proyecto, del agente y lo que recuerda.
      ana('un recuerdo', 'POST', '/api/chat/memory', { content: 'Prefiere respuestas cortas' }),
      ana('un proyecto', 'POST', '/api/chat/projects', { name: 'Obra', instructions: 'Hablá de la obra' }, { save: { obra: (r) => r.project.id } }),
      ana('un documento', 'POST', '/api/chat/projects/{obra}/documents', { name: 'plano.txt', content: 'Mide 3 metros' }),
      ana('un agente', 'POST', '/api/agents', { name: 'Contador', instructions: 'Sos contador', access: 'authenticated', toolIds: ['{eco}'] }, { save: { contador: (r) => r.agent.id } }),
      chat(ana, 'completo', 'abierto', 'eco', { projectId: '{obra}', agentId: '{contador}' }),
      say(ana, 'con todo', 'completo', 'Hola'),
      chat(ana, 'completoclaude', 'anthropic', 'eco', { projectId: '{obra}', agentId: '{contador}' }),
      say(ana, 'anthropic: con todo', 'completoclaude', 'Hola'),
      chat(beto, 'agente', 'abierto', 'usa', { agentId: '{contador}' }),
      say(beto, 'beto con el agente', 'agente', 'Hola'),
      say(beto, 'beto usa la del agente', 'agente', 'usar eco {"texto":"x"}'),

      // Las herramientas.
      ...['abierto', 'anthropic'].flatMap((p) => [
        chat(ana, `${p}usa`, p, 'usa', { vserverSlug: 'ventas' }),
        say(ana, `${p}: qué tiene`, `${p}usa`, 'Hola'),
        say(ana, `${p}: usar`, `${p}usa`, 'usar eco {"texto":"hola"}'),
        say(ana, `${p}: una que falla`, `${p}usa`, 'usar falla {}'),
        say(ana, `${p}: una que se rompe`, `${p}usa`, 'usar rota {}'),
        say(ana, `${p}: una que no existe`, `${p}usa`, 'usar nada {}'),
        live(`${p}: usar en vivo`, `${p}usa`, 'usar eco {"texto":"en vivo"}'),
        ana(`${p}: lo guardado`, 'GET', `${C}/{${p}usa}`),
        chat(ana, `${p}eco`, p, 'eco', { vserverSlug: 'ventas' }),
        say(ana, `${p}: cómo se le ofrecen`, `${p}eco`, 'Hola'),
      ]),
      say(ana, 'argumentos que no son JSON', 'abiertousa', 'usar eco {mal}'),
      ana('dos vueltas como mucho', 'PUT', '/api/settings', { governance: { chatMaxToolRounds: 2 } }),
      chat(ana, 'gira', 'abierto', 'bucle', { vserverSlug: 'ventas' }),
      say(ana, 'no para', 'gira', 'dale'),
      live('no para, en vivo', 'gira', 'dale'),
      chat(ana, 'cerrado', 'abierto', 'usa', { vserverSlug: 'cerrado' }),
      say(ana, 'un endpoint al que no llega', 'cerrado', 'Hola'),
      chat(ana, 'nada', 'abierto', 'usa', { vserverSlug: 'no-existe' }),
      say(ana, 'un endpoint que no existe', 'nada', 'Hola'),

      // Lo que no sale bien.
      chat(ana, 'corta', 'abierto', 'corto'),
      ...['uno', 'dos', 'tres', 'cuatro'].map((n) => say(ana, `larga: ${n}`, 'corta', n)),
      chat(ana, 'vacia', 'abierto', 'vacio'), say(ana, 'sin respuesta', 'vacia', 'Hola'),
      chat(ana, 'rota', 'abierto', 'roto'), say(ana, 'el proveedor falla', 'rota', 'Hola'), live('el proveedor falla, en vivo', 'rota', 'Hola'),
      chat(ana, 'rotaclaude', 'anthropic', 'roto'), say(ana, 'anthropic: el proveedor falla', 'rotaclaude', 'Hola'),
      ana('la pregunta queda', 'GET', `${C}/{rota}`),
      chat(ana, 'huerfana', 'nadie', 'eco'), say(ana, 'un proveedor que no existe', 'huerfana', 'Hola'),
      say(ana, 'sin texto', 'simple', ''),
      ana('sin nada', 'POST', `${C}/{simple}/messages`, undefined),
      say(ana, 'una que no existe', 'no-hay', 'Hola'),
      live('una que no existe, en vivo', 'no-hay', 'Hola'),
      ana('en vivo y sin texto', 'POST', `${C}/{simple}/messages/stream`, {}),
      say(beto, 'beto no escribe en la de ana', 'simple', 'Hola'),
      { name: 'sin sesión', method: 'POST', path: `${C}/{simple}/messages`, body: { content: 'x' } },
      ana('solo un modelo', 'PUT', '/api/settings', { security: { allowedModels: ['ec*'] } }),
      say(ana, 'uno permitido', 'simple', 'Hola'), say(ana, 'uno que no', 'corta', 'Hola'),
      ana('cualquiera', 'PUT', '/api/settings', { security: { allowedModels: [] } }),

      // Los controles.
      ana('un gancho', 'POST', '/api/plugins/import', { id: 'censor', source: HOOK }), ana('prenderlo', 'PATCH', '/api/plugins/censor', { enabled: true }), ana('ponerlo en la cadena', 'PUT', '/api/pipeline/global/onChatInput', { steps: [{ pluginId: 'censor', enabled: true }] }),
      chat(ana, 'cuidada', 'abierto', 'eco'),
      say(ana, 'lo tapado', 'cuidada', 'el secreto es 42'), say(ana, 'lo prohibido', 'cuidada', 'algo prohibido'), live('lo prohibido, en vivo', 'cuidada', 'algo prohibido'),
      ana('se guarda lo que escribió', 'GET', `${C}/{cuidada}`),
      ana('un tope de tokens', 'PUT', '/api/settings', { governance: { dailyTokenBudget: 1, budgetAction: 'block' } }),
      say(ana, 'pasado el tope', 'cuidada', 'Hola'),
      ana('uso', 'GET', '/api/usage'),
      ana('auditoría', 'GET', '/api/audit?limit=200'),
    ],
  };
};
