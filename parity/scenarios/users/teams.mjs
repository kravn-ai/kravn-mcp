// Equipos y su gente. El acceso a endpoints se compara cuando se porte su alta.
const as = (token) => (name, method, path, body, extra) => ({ name, method, path, token, body, ...extra });
const ana = as('ana');
const P = '/api/teams/team_platform_admins';

export default {
  steps: [
    { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1', name: 'Ana' }, save: { ana: (r) => r.token, anaId: (r) => r.user.id } },
    ana('otra cuenta', 'POST', '/api/users', { email: 'beto@example.com', password: 'clave-larga-2', role: 'editor' }, { save: { betoId: (r) => r.user.id } }),
    { name: 'su ingreso', method: 'POST', path: '/api/auth/login', body: { email: 'beto@example.com', password: 'clave-larga-2' }, save: { beto: (r) => r.token } },
    { name: 'sin token', path: '/api/teams' },
    ana('lista inicial', 'GET', '/api/teams'),
    ana('sin nombre', 'POST', '/api/teams', { name: '' }),
    ana('crear', 'POST', '/api/teams', { name: 'Datos y Ñandúes' }, { save: { id: (r) => r.team.id } }),
    ana('mismo nombre', 'POST', '/api/teams', { name: 'Datos y Ñandúes', description: 'Otro' }, { save: { id2: (r) => r.team.id } }),
    ana('nombre sin letras', 'POST', '/api/teams', { name: '!!!' }),
    ana('cambiar la descripción', 'PATCH', '/api/teams/{id}', { description: 'Nueva' }),
    ana('cambiar el nombre', 'PATCH', '/api/teams/{id2}', { name: 'Ventas' }),
    ana('guardar el mismo nombre', 'PATCH', '/api/teams/{id2}', { name: 'Ventas' }),
    ana('cambiar nada', 'PATCH', '/api/teams/{id2}', {}),
    ana('cambiar uno que no existe', 'PATCH', '/api/teams/nada', { name: 'x' }),
    ana('sumar a alguien', 'POST', '/api/teams/{id}/members', { userId: '{betoId}' }),
    ana('sumar a quien no existe', 'POST', '/api/teams/{id}/members', { userId: 'nadie' }),
    ana('sumar a un equipo que no existe', 'POST', '/api/teams/nada/members', { userId: 'nadie' }),
    ana('rol desconocido', 'POST', '/api/teams/{id}/members', { userId: 'x', role: 'jefe' }),
    ana('gente', 'GET', '/api/teams/{id}/members'),
    ana('gente de uno que no existe', 'GET', '/api/teams/nada/members'),
    ana('lo suma a la consola', 'POST', `${P}/members`, { userId: '{betoId}', role: 'owner' }),
    as('beto')('ve la gente de su equipo', 'GET', '/api/teams/{id}/members'),
    as('beto')('no la de otro', 'GET', '/api/teams/{id2}/members'),
    as('beto')('no crea equipos', 'POST', '/api/teams', { name: 'x' }),
    as('beto')('no ve el acceso', 'GET', '/api/teams/{id}/servers'),
    ana('acceso', 'GET', '/api/teams/{id}/servers'),
    ana('acceso de uno que no existe', 'GET', '/api/teams/nada/servers'),
    ana('dar acceso a un endpoint que no existe', 'PUT', '/api/teams/{id}/servers/nada', { granted: true }),
    ana('dar acceso con datos inválidos', 'PUT', '/api/teams/{id}/servers/nada', {}),
    ana('salirse de la consola', 'DELETE', `${P}/members/{anaId}`),
    ana('sacar a otro de la consola', 'DELETE', `${P}/members/{betoId}`),
    ana('borrar el equipo de la consola', 'DELETE', P),
    ana('borrar', 'DELETE', '/api/teams/{id}'),
    ana('borrar de nuevo', 'DELETE', '/api/teams/{id}'),
    ana('lista final', 'GET', '/api/teams'),
  ],
};
