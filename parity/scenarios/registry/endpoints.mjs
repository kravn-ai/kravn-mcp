// Los endpoints MCP desde los dos lados: quien administra los arma, y un cliente los usa con lo que le toca.
import { remote } from '../../remote.mjs';
import { settled, withoutPython } from '../../python.mjs';

export default async () => {
  const mcp = await remote();
  const api = (name, method, path, body, more) => ({ name, method, path, body, token: 'ana', ...more });
  const get = (name, path, more) => api(name, 'GET', path, undefined, more);
  const rpc = (method, params, id = 1) => ({ jsonrpc: '2.0', id, method, params });
  const call = (name, who, path, body, more) => ({ name: `${who ?? 'nadie'}: ${name}`, method: 'POST', path, body, token: who, ...more });
  const tool = (name, args) => rpc('tools/call', { name, arguments: args });
  const ids = (list) => (r) => JSON.stringify(r[list].map((x) => x.id)).slice(2, -2);
  const all = (who, path) => ['initialize', 'ping', 'tools/list', 'resources/list', 'prompts/list', 'resources/templates/list'].map((m) => call(m, who, path, rpc(m, {})));
  const account = (name) => [
    api(`cuenta de ${name}`, 'POST', '/api/users', { email: `${name}@example.com`, password: 'clave-larga-1' }, { save: { [`id_${name}`]: (r) => r.user.id } }),
    { name: `entra ${name}`, method: 'POST', path: '/api/auth/login', body: { email: `${name}@example.com`, password: 'clave-larga-1' }, save: { [name]: (r) => r.token } },
  ];
  // El TS guarda un rato la lista que leyó, aunque sea la de antes de sincronizar.
  const full = (body) => !body.endsWith(':[]}');
  const at = '/endpoints/ventas-y-mas/mcp';
  const change = (name, body) => api(name, 'PATCH', '/api/mcp-endpoints/{endpoint}', body);

  return {
    stop: mcp.stop,
    view: ({ status, headers, body }) => ({
      status, body: settled(body).replaceAll(mcp.url, '<remoto>').replace(/_[0-9a-f]{32}/g, '_<id>').replace(/127\.0\.0\.1:\d+/g, '<gateway>'),
      headers: Object.fromEntries(Object.entries(headers).map(([k, v]) => [k, v.replace(/127\.0\.0\.1:\d+/g, '<gateway>')])),
    }),
    steps: [
      { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1' }, save: { ana: (r) => r.token } },
      ...withoutPython,
      api('permitir la red interna', 'PUT', '/api/settings', { security: { ssrfAllowPrivateNetworks: true } }),
      ...account('beto'), ...account('caro'),
      api('equipo', 'POST', '/api/teams', { name: 'Ventas' }, { save: { equipo: (r) => r.team.id } }), api('beto en el equipo', 'POST', '/api/teams/{equipo}/members', { userId: '{id_beto}' }),
      api('servidor', 'POST', '/api/servers', { name: 'Remoto', transport: 'streamable-http', url: mcp.url }, { save: { servidor: (r) => r.server.id } }), api('sincronizar', 'POST', '/api/servers/{servidor}/sync'),
      get('herramientas', '/api/tools', { until: full, save: { tools: ids('tools'), eco: (r) => r.tools.find((t) => t.name === 'eco')?.id } }), get('recursos', '/api/resources', { until: full, save: { resources: ids('resources') } }), get('prompts', '/api/prompts', { until: full, save: { prompts: ids('prompts') } }),
      api('prompt propio', 'POST', '/api/local-prompts', { name: 'propio', template: 'Hola {{ quien }}, {{ tono }}', arguments: [{ name: 'quien', required: true }] }, { save: { propio: (r) => r.localPrompt.id } }),
      api('endpoint sin nombre', 'POST', '/api/mcp-endpoints', {}),
      api('endpoint', 'POST', '/api/mcp-endpoints', { name: 'Ventas y más', toolIds: ['{tools}'], resourceIds: ['{resources}'], promptIds: ['{prompts}', '{propio}'], access: 'restricted', allowedTeams: ['{equipo}'] }, { save: { endpoint: (r) => r.mcpEndpoint.id } }),
      get('endpoints', '/api/mcp-endpoints'), get('accesos del equipo', '/api/teams/{equipo}/access'),
      ...all('ana', '/mcp'), call('todo el catálogo', 'beto', '/mcp', rpc('tools/list')), call('todo el catálogo', null, '/mcp', rpc('tools/list')), call('con un token cualquiera', 'nada', '/mcp', rpc('ping')),
      ...all('beto', at), call('sin estar en el equipo', 'caro', at, rpc('tools/list')), call('quien administra tampoco', 'ana', at, rpc('tools/list')), call('sin entrar', null, at, rpc('tools/list')), call('la dirección de antes', 'beto', '/servers/ventas-y-mas/mcp', rpc('tools/list')), call('uno que no existe', 'beto', '/endpoints/nada/mcp', rpc('ping')),
      get('nombres', '/api/tools', { save: Object.fromEntries(['eco', 'falla', 'rota', 'anotada'].map((n) => [`n_${n}`, (r) => r.tools.find((t) => t.name === n)?.name])) }),
      call('usar', 'beto', at, tool('{n_eco}', { texto: 'hola' })), call('usar sin argumentos', 'beto', at, rpc('tools/call', { name: '{n_eco}' })), call('una que falla', 'beto', at, tool('{n_falla}', {})), call('una que se rompe', 'beto', at, tool('{n_rota}', {})), call('con estructura', 'beto', at, tool('{n_anotada}', {})), call('que no existe', 'beto', at, tool('nada', {})),
      call('leer', 'beto', at, rpc('resources/read', { uri: 'nota://1' })), call('leer una rota', 'beto', at, rpc('resources/read', { uri: 'nota://rota' })), call('leer otra', 'beto', at, rpc('resources/read', { uri: 'file:///etc/passwd' })),
      call('prompt', 'beto', at, rpc('prompts/get', { name: 'saludo', arguments: { quien: 'Ana' } })), call('prompt propio', 'beto', at, rpc('prompts/get', { name: 'propio', arguments: { quien: 'Ana' } })), call('prompt propio incompleto', 'beto', at, rpc('prompts/get', { name: 'propio' })), call('prompt que no existe', 'beto', at, rpc('prompts/get', { name: 'nada' })),
      call('método que no existe', 'beto', at, rpc('nada')), call('aviso', 'beto', at, { jsonrpc: '2.0', method: 'notifications/initialized' }), call('varios', 'beto', at, [rpc('ping', {}, 'a'), { jsonrpc: '2.0', method: 'notifications/initialized' }, rpc('ping', {}, 2)]), call('versión propia', 'beto', at, rpc('initialize', { protocolVersion: '2024-11-05' })),
      api('una sola herramienta', 'PUT', '/api/teams/{equipo}/access/{endpoint}', { granted: true, toolIds: ['{eco}'] }), call('lista recortada', 'beto', at, rpc('tools/list')), call('usar la permitida', 'beto', at, tool('{n_eco}', {})), call('usar la que no', 'beto', at, tool('{n_falla}', {})),
      change('para cualquiera que entre', { access: 'authenticated' }), call('sin equipo', 'caro', at, rpc('ping')), call('recortado igual', 'beto', at, rpc('tools/list')),
      change('público', { access: 'public' }), call('sin entrar, público', null, at, rpc('tools/list')), call('usar sin entrar', null, at, tool('{n_eco}', { a: 1 })),
      api('copiar', 'POST', '/api/mcp-endpoints/{endpoint}/clone', undefined, { save: { copia: (r) => r.mcpEndpoint.id } }), call('la copia nace apagada', 'beto', '/endpoints/ventas-y-mas-copy/mcp', rpc('ping')), api('copiar uno que no existe', 'POST', '/api/mcp-endpoints/nada/clone'),
      api('prender la copia', 'PATCH', '/api/mcp-endpoints/{copia}', { enabled: true, name: 'Ventas y más' }), change('vaciar', { toolIds: [], promptIds: [], resourceIds: [] }), ...all(null, at),
      change('apagar', { enabled: false }), call('apagado', 'beto', at, rpc('ping')), change('mal', { access: 'todos' }), get('endpoints, al final', '/api/mcp-endpoints'),
      api('borrar', 'DELETE', '/api/mcp-endpoints/{endpoint}'), api('borrar otra vez', 'DELETE', '/api/mcp-endpoints/{endpoint}'), get('uso', '/api/usage'), get('auditoría', '/api/audit'), get('registro de accesos negados', '/api/logs?level=warn'),
    ],
  };
};
