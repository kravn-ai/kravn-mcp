// Los plugins, las cadenas en las que corren y los prompts propios.
import { remote } from '../../remote.mjs';
import { settled, withoutPython } from '../../python.mjs';

const HOOK = `export default {
  manifest: { id: 'mi-gancho', name: 'Mi gancho', version: '1.0.0', type: 'hook', description: 'Prueba', priority: 40, configSchema: { type: 'object', properties: { palabra: { type: 'string' }, clave: { type: 'string', secret: true } } } },
  hooks: {
    onListTools(ctx) { ctx.tools = ctx.tools.filter((t) => t.name !== 'rota'); },
    onToolCall(ctx) {
      if (ctx.arguments.texto === ctx.config.palabra) ctx.deny('Esa palabra no');
      if (ctx.arguments.texto === 'explota') throw new Error('pum');
      ctx.arguments.paso = ctx.server + '/' + ctx.tool + ' ' + (ctx.config.clave ?? 'sin clave');
    },
    onToolResult(ctx) { ctx.result.content.push({ type: 'text', text: 'visto' }); },
  },
};`;
const SERVER = `export default {
  manifest: { id: 'mi-servidor', name: 'Mi servidor', version: '2.0.0', type: 'mcp-server', description: 'Prueba' },
  server: {
    listTools: () => [{ name: 'sumar', description: 'Suma', inputSchema: { type: 'object', properties: { a: { type: 'number' } } } }],
    callTool: (name, args, config) => {
      if (args.a === 'mal') throw new Error('no es un número');
      return { content: [{ type: 'text', text: name + ' ' + (args.a + args.b) + ' ' + JSON.stringify(config) }] };
    },
    listResources: () => [{ uri: 'propio://1', name: 'Uno', mimeType: 'text/plain' }],
    readResource: (uri) => ({ contents: [{ uri, text: 'hola' }] }),
  },
};`;

let whole = 2;
/** De la lista de plugins, los que no vienen con Kravn, salvo la primera vez de cada lado. */
const installed = (body) => {
  if (!body.startsWith('{"plugins":[') || whole-- > 0) return body;
  return JSON.stringify(JSON.parse(body).plugins.filter((p) => p.source !== 'native'));
};

/** Hay esa cantidad de servidores, y todos conectados. */
const online = (n) => (body) => body.split('"status":"online"').length - 1 === n;

export default async () => {
  const mcp = await remote();
  const api = (name, method, path, body, more) => ({ name, method, path, body, token: 'ana', ...more });
  const get = (name, path, more) => api(name, 'GET', path, undefined, more);
  const load = (name, id, source) => api(`instalar: ${name}`, 'POST', '/api/plugins/import', { id, source });
  const chain = (name, point, steps, scope = 'global') => api(`cadena: ${name}`, 'PUT', `/api/pipeline/${scope}/${point}`, { steps });
  const trace = (name, point, body, scope = 'global') => api(`ensayo: ${name}`, 'POST', `/api/pipeline/${scope}/${point}/trace`, body);
  const plugin = (name, id, body) => api(`plugin: ${name}`, 'PATCH', `/api/plugins/${id}`, body);
  const invoke = (name, args) => api(`usar: ${name}`, 'POST', '/api/tools/{eco}/invoke', { arguments: args });
  const prompt = (name, body, more) => api(`prompt: ${name}`, 'POST', '/api/local-prompts', body, more);
  const preview = (name, template, values) => api(`vista previa: ${name}`, 'POST', '/api/local-prompts/preview', { template, values });
  const on = (pluginId, enabled = true) => ({ pluginId, enabled });

  return {
    stop: mcp.stop,
    // Los incluidos se comparan una vez, en `plugins`. Después, solo los instalados.
    view: ({ status, headers, body }) => ({ status, headers, body: settled(installed(body)).replaceAll(mcp.url, '<remoto>').replace(/_[0-9a-f]{32}/g, '_<id>').replace(/"status":"(connecting|unknown)"/g, '"status":"<conectando>"') }),
    known: {
      cambiarla: 'Rust no manda la credencial guardada a otra dirección: pide escribirla de nuevo',
      'su configuración, después': 'ídem',
      'ensayo: no pasa': 'después de un rechazo, el TS muestra lo que el gancho cambió igual',
      auditoría: 'Rust anota también la llamada que un gancho rechazó',
      'ensayo: sin nada': 'Rust muestra `null` donde el TS saca el campo',
    },
    steps: [
      { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1' }, save: { ana: (r) => r.token } },
      get('plugins', '/api/plugins'), ...withoutPython, get('cadenas', '/api/pipeline'), get('cadenas de otro lado', '/api/pipeline?scope=nada'),
      api('permitir la red interna', 'PUT', '/api/settings', { security: { ssrfAllowPrivateNetworks: true } }),
      api('servidor', 'POST', '/api/servers', { name: 'Remoto', transport: 'streamable-http', url: mcp.url }, { save: { servidor: (r) => r.server.id } }), api('sincronizar', 'POST', '/api/servers/{servidor}/sync'),
      get('elegir', '/api/tools', { save: { eco: (r) => r.tools.find((t) => t.name === 'eco')?.id } }),
      load('gancho', 'mi-gancho', HOOK), load('de nuevo', 'mi-gancho', HOOK), load('otro nombre', 'otro', HOOK), load('id inválido', 'No Vale', HOOK), load('vacío', 'vacio', ''),
      get('recién instalado', '/api/plugins'), invoke('recién instalado', { texto: 'x' }), plugin('prender', 'mi-gancho', { enabled: true }), invoke('prendido, pero fuera de las cadenas', { texto: 'x' }), ...['onListTools', 'onToolCall', 'onToolResult'].map((point) => chain(`sumarlo a ${point}`, point, [on('mi-gancho')])), invoke('sin configurar', { texto: 'x' }),
      plugin('configurar', 'mi-gancho', { config: { palabra: 'mala', clave: 'secreta' } }), plugin('sin tocar la clave', 'mi-gancho', { config: { palabra: 'mala', clave: '' } }), plugin('uno que no existe', 'nada', { enabled: true }),
      get('cadenas con el gancho', '/api/pipeline'), invoke('pasa', { texto: 'buena' }), invoke('no pasa', { texto: 'mala' }), invoke('el gancho falla', { texto: 'explota' }),
      trace('pasa', 'onToolCall', { payload: { texto: 'buena' }, server: 's', tool: 't' }), trace('no pasa', 'onToolCall', { payload: { texto: 'mala' } }), trace('la respuesta', 'onToolResult', { payload: { content: [] } }), trace('un punto que no existe', 'nada', { payload: 1 }), trace('sin nada', 'onListTools', {}),
      chain('apagado en la cadena', 'onToolCall', [on('mi-gancho', false)]), invoke('no pasa, pero está apagado', { texto: 'mala' }), chain('uno que no existe', 'onToolCall', [on('nada')]), chain('un punto que no existe', 'nada', []), chain('repetido', 'onToolCall', [on('mi-gancho'), on('mi-gancho')]), chain('vacía', 'onToolCall', []),
      plugin('apagar', 'mi-gancho', { enabled: false }), invoke('apagado', { texto: 'mala' }),
      load('servidor', 'mi-servidor', SERVER), plugin('prender el servidor', 'mi-servidor', { enabled: true, config: { x: 2 } }), get('servidores', '/api/servers', { until: online(2), save: { propio: (r) => r.servers.find((s) => s.name === 'Mi servidor')?.id } }), api('sincronizar el del plugin', 'POST', '/api/servers/{propio}/sync'),
      get('sus herramientas', '/api/tools', { save: { sumar: (r) => r.tools.find((t) => t.name === 'sumar')?.id } }), api('usar la suya', 'POST', '/api/tools/{sumar}/invoke', { arguments: { a: 1, b: 2 } }), api('usar la suya, mal', 'POST', '/api/tools/{sumar}/invoke', { arguments: { a: 'mal' } }), get('sus recursos', '/api/resources'),
      api('otra instancia', 'POST', '/api/servers/plugin-instance', { typeId: 'mi-servidor', name: 'Segunda', config: { x: 1 } }, { save: { segunda: (r) => r.server?.id } }), api('sincronizar la segunda', 'POST', '/api/servers/{segunda}/sync'), get('las de las dos', '/api/tools', { save: { sumar2: (r) => r.tools.find((t) => t.name === 'sumar' && t.id !== undefined && !t.serverId.startsWith('plg_'))?.id } }), api('usar la segunda', 'POST', '/api/tools/{sumar2}/invoke', { arguments: { a: 1, b: 2 } }), plugin('apagar el servidor', 'mi-servidor', { enabled: false }), get('servidores con el plugin apagado', '/api/servers', { until: (body) => !body.includes('plg_') }), api('usar con el plugin apagado', 'POST', '/api/tools/{sumar2}/invoke', { arguments: { a: 1, b: 2 } }), plugin('prenderlo de nuevo', 'mi-servidor', { enabled: true }), api('instancia sin tipo', 'POST', '/api/servers/plugin-instance', { name: 'x' }), api('instancia de algo que no existe', 'POST', '/api/servers/plugin-instance', { typeId: 'nada', name: 'x' }),
      api('una de Jira', 'POST', '/api/servers/plugin-instance', { typeId: 'kravn-jira', name: 'Jira de ventas', config: { baseUrl: 'https://x.atlassian.net', email: 'a@b.co', apiToken: 'secreto' } }, { save: { jira: (r) => r.server?.id } }), get('que se asiente', '/api/servers/{jira}', { until: online(1) }), get('su configuración', '/api/servers/{jira}/plugin-config'), api('cambiarla', 'PATCH', '/api/servers/{jira}/plugin-config', { config: { baseUrl: 'https://y.atlassian.net', apiToken: '' } }), get('su configuración, después', '/api/servers/{jira}/plugin-config'), get('la de un servidor común', '/api/servers/{servidor}/plugin-config'),
      api('sacar el del servidor', 'DELETE', '/api/plugins/mi-servidor'), get('servidores después', '/api/servers', { until: (body) => !body.includes('plg_mi-servidor') }), api('sacar el gancho', 'DELETE', '/api/plugins/mi-gancho'), api('sacar uno que no existe', 'DELETE', '/api/plugins/nada'), api('releer', 'POST', '/api/plugins/rescan'),
      prompt('nuevo', { name: 'saludo', description: 'd', template: 'Hola {{ quien | upper }}{% if tono %}, {{ tono }}{% endif %}', arguments: [{ name: 'quien', required: true }, { name: 'tono' }] }, { save: { saludo: (r) => r.localPrompt.id } }),
      prompt('repetido', { name: 'saludo', template: 'x' }), prompt('mal escrito', { name: 'otro', template: '{% if %}' }), prompt('vacío', { name: '', template: '' }), get('prompts', '/api/local-prompts'),
      api('prompt: cambiar', 'PATCH', '/api/local-prompts/{saludo}', { template: 'Chau {{ quien }}', role: 'assistant', enabled: false }), api('prompt: uno que no existe', 'PATCH', '/api/local-prompts/nada', { description: 'x' }),
      preview('variables', 'a {{ x }} b {{ falta }}', { x: 1.5 }), preview('listas', '{% for i in xs %}{{ loop.index }}:{{ i }} {% endfor %}{{ xs | join("-") }} {{ xs | length }}', { xs: ['a', 'b'] }), preview('objetos', '{{ o.a }} {{ o["b"] }} {{ o | dump }}', { o: { a: 1, b: 'ñ' } }), preview('filtros', '{{ s | trim | capitalize }}|{{ s | replace("o", "0") }}|{{ n | default("nada") }}', { s: ' hola mundo ' }), preview('html', '{{ h }}', { h: '<b>&' }), preview('mal escrita', '{{ x', {}),
      api('prompt: borrar', 'DELETE', '/api/local-prompts/{saludo}'), get('prompts, al final', '/api/local-prompts'), get('auditoría', '/api/audit'),
    ],
  };
};
