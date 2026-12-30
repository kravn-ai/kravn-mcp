// La auditoría que dejan los cambios, sus filtros y su verificación, y la pantalla de registros.
const as = (token) => (name, method, path, body, extra) => ({ name, method, path, token, body, ...extra });
const ana = as('ana');
const find = (query) => ana(`buscar ${query}`, 'GET', `/api/audit?${query}`);

export default {
  env: { KRAVN_TRUST_PROXY: '1' },
  known: {
    registros: 'el TS anota la carga de sus integraciones, que falta portar',
    'registros con límite': 'ídem',
  },
  steps: [
    { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1', name: 'Ana' }, save: { ana: (r) => r.token } },
    ana('un cambio con secreto', 'POST', '/api/users', { email: 'beto@example.com', password: 'clave-larga-2' }, { save: { betoId: (r) => r.user.id }, headers: { 'x-forwarded-for': '203.0.113.7' } }),
    ana('un cambio rechazado', 'POST', '/api/users', { email: 'beto@example.com', password: 'clave-larga-2', nombre_ñ: '😀 "x" \\ \u2028' }),
    ana('un cambio sin cuerpo', 'DELETE', '/api/users/{betoId}?x=1'),
    ana('la configuración', 'PUT', '/api/settings', { general: { instanceName: 'A%b_c' } }),
    ana('una ruta que no existe', 'POST', '/api/nada', { a: 1 }),
    ana('un cuerpo ilegible', 'POST', '/api/teams', undefined, { raw: '{', headers: { 'content-type': 'application/json' } }),
    { name: 'un cambio sin sesión', method: 'POST', path: '/api/users', body: { email: 'z@b.co' } },
    ana('cerrar una sesión', 'DELETE', '/api/auth/sessions/nada'),
    { name: 'sin token', path: '/api/audit' },
    ana('todo', 'GET', '/api/audit'),
    ...['category=config', 'category=otra', 'action=POST', 'action=%25', 'action=api_users', 'actor=ANA@', 'actor=nadie', 'actorMode=user',
      'actorMode=system', 'actorMode=x', 'resourceType=users', 'resource=nada', 'outcome=failure', 'outcome=x', 'from=2020-01-01',
      'from=2999-01-01', 'to=2020-01-01', 'to=2999-12-31', 'from=ayer', 'to=2026-13-45', 'limit=2', 'limit=2&offset=1', 'limit=0', 'limit=-3',
      'limit=9999', 'limit=x&offset=x', 'offset=-1', 'category=%20%20',
      'from=2020-01-01T00:00', 'from=2020-01-01T00:00:00Z', 'to=2999-01-01T00:00:00.5-03:00'].map(find),
    ana('valores para filtrar', 'GET', '/api/audit/facets'),
    ana('verificar', 'POST', '/api/audit/verify'),
    ana('verificar dos', 'POST', '/api/audit/verify', { limit: 2 }),
    ana('verificar con un límite raro', 'POST', '/api/audit/verify', { limit: -5 }),
    ana('verificar con texto', 'POST', '/api/audit/verify', { limit: 'x' }),
    ana('registros', 'GET', '/api/logs'),
    ana('registros con límite', 'GET', '/api/logs?limit=5'),
    ana('pase', 'POST', '/api/logs/stream-ticket'),
    { name: 'registros sin token', path: '/api/logs' },
    { name: 'pase sin token', method: 'POST', path: '/api/logs/stream-ticket' },
    { name: 'en vivo sin pase', path: '/api/logs/stream' },
    { name: 'en vivo con cualquier cosa', path: '/api/logs/stream?ticket=x' },
    ana('en vivo con la sesión', 'GET', '/api/logs/stream?ticket={ana}'),
  ],
};
