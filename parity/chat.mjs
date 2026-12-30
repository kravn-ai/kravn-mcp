// Lo que repiten los escenarios del chat: dos cuentas, y los pedidos de cada una.
const as = (token) => (name, method, path, body, extra) => ({ name, method, path, token, body, ...extra });
export const [ana, beto] = [as('ana'), as('beto')];

export const accounts = [
  { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1' }, save: { ana: (r) => r.token, anaId: (r) => r.user.id } },
  ana('otra cuenta', 'POST', '/api/users', { email: 'beto@example.com', name: 'Beto', password: 'clave-larga-2', role: 'viewer' }, { save: { betoId: (r) => r.user.id } }),
  { name: 'su ingreso', method: 'POST', path: '/api/auth/login', body: { email: 'beto@example.com', password: 'clave-larga-2' }, save: { beto: (r) => r.token } },
];

/** Al crear un proyecto, el TS arma la respuesta a mano y pone `access` antes de las fechas. */
export const accessLast = (body) => body.replace(/("access":"owner"),("createdAt":"<fecha>","updatedAt":"<fecha>")/, '$2,$1');
