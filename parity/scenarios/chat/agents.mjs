// Los agentes de la organización: su administración.
const P = '/api/agents';
const as = (token) => (name, method, path, body, extra) => ({ name, method, path, token, body, ...extra });
const [ana, beto] = [as('ana'), as('beto')];

export default {
  steps: [
    { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1' }, save: { ana: (r) => r.token } },
    ana('otra cuenta', 'POST', '/api/users', { email: 'beto@example.com', password: 'clave-larga-2', role: 'viewer' }, { save: { betoId: (r) => r.user.id } }),
    { name: 'su ingreso', method: 'POST', path: '/api/auth/login', body: { email: 'beto@example.com', password: 'clave-larga-2' }, save: { beto: (r) => r.token } },
    { name: 'sin token', path: P },
    ana('lista vacía', 'GET', P),
    ana('sin nombre', 'POST', P, {}),
    ana('crear con lo mínimo', 'POST', P, { name: 'Zeta' }, { save: { id: (r) => r.agent.id } }),
    ana('crear completo', 'POST', P, { name: 'Alfa', description: 'd', instructions: 'i', providerId: 'p', model: 'm', toolIds: ['t'], access: 'authenticated', allowedTeams: ['x'], allowedUsers: ['{betoId}'], enabled: false }, { save: { id2: (r) => r.agent.id } }),
    ana('ver', 'GET', `${P}/{id2}`),
    ana('ver uno que no existe', 'GET', `${P}/nada`),
    ana('cambiar', 'PUT', `${P}/{id}`, { access: 'restricted', allowedTeams: ['a', 'b'], enabled: true, description: 'Nueva' }),
    ana('cambiar nada', 'PUT', `${P}/{id}`, {}),
    ana('cambio inválido', 'PUT', `${P}/{id}`, { name: '', access: 'public' }),
    ana('cambiar uno que no existe', 'PUT', `${P}/nada`, { name: 'x' }),
    beto('beto ve', 'GET', P),
    beto('beto ve uno', 'GET', `${P}/{id}`),
    beto('beto no crea', 'POST', P, { name: 'x' }),
    beto('beto no cambia', 'PUT', `${P}/{id}`, { name: 'x' }),
    beto('beto no borra', 'DELETE', `${P}/{id}`),
    ana('lista', 'GET', P),
    ana('borrar', 'DELETE', `${P}/{id}`),
    ana('borrar de nuevo', 'DELETE', `${P}/{id}`),
    ana('lista final', 'GET', P),
  ],
};
