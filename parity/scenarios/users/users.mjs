// Cuentas: alta, edición, baja y los controles que evitan quedarse sin administradores.
const ANA = { email: 'ana@example.com', password: 'clave-larga-1' };
const as = (token) => (name, method, path, body, extra) => ({ name, method, path, token, body, ...extra });
const ana = as('ana');
const user = (r) => r.user.id;

export default {
  steps: [
    { name: 'alta', method: 'POST', path: '/api/setup', body: { ...ANA, name: 'Ana' }, save: { ana: (r) => r.token, anaId: user } },
    { name: 'sin token', path: '/api/users' },
    ana('lista', 'GET', '/api/users'),
    ana('datos inválidos', 'POST', '/api/users', { email: 'x', password: '1', role: 'root' }),
    ana('sin cuerpo', 'POST', '/api/users'),
    ana('crear un lector', 'POST', '/api/users', { email: 'Beto@Example.com', password: 'clave-larga-2' }, { save: { betoId: user } }),
    ana('correo repetido', 'POST', '/api/users', { email: 'BETO@example.com', password: 'clave-larga-2' }),
    { name: 'ingreso del lector', method: 'POST', path: '/api/auth/login', body: { email: 'beto@example.com', password: 'clave-larga-2' }, save: { beto: (r) => r.token } },
    as('beto')('un lector no crea cuentas', 'POST', '/api/users', { email: 'z@b.co', password: '12345678' }),
    as('beto')('un lector pide la lista', 'GET', '/api/users'),
    ana('degradar al último administrador', 'PATCH', '/api/users/{anaId}', { role: 'viewer' }),
    ana('deshabilitar al último administrador', 'PATCH', '/api/users/{anaId}', { disabled: true }),
    ana('borrarse a uno mismo', 'DELETE', '/api/users/{anaId}'),
    ana('editar sin campos', 'PATCH', '/api/users/{betoId}', {}),
    ana('editar una que no existe', 'PATCH', '/api/users/nada', { name: 'x' }),
    ana('tomar el correo de otro', 'PATCH', '/api/users/{betoId}', { email: 'ANA@example.com' }),
    ana('repetir el correo propio', 'PATCH', '/api/users/{betoId}', { email: 'BETO@example.com', name: 'Beto' }),
    ana('ascender', 'PATCH', '/api/users/{betoId}', { role: 'admin' }),
    as('beto')('el ascendido entra a la consola', 'GET', '/api/settings'),
    ana('ya con otro, deshabilitarse', 'PATCH', '/api/users/{anaId}', { disabled: true }),
    ana('bajar de administrador', 'PATCH', '/api/users/{betoId}', { role: 'editor' }),
    as('beto')('el degradado ya no entra', 'GET', '/api/settings'),
    ana('deshabilitar', 'PATCH', '/api/users/{betoId}', { disabled: true }),
    as('beto')('la sesión del deshabilitado', 'GET', '/api/auth/me'),
    { name: 'el deshabilitado no ingresa', method: 'POST', path: '/api/auth/login', body: { email: 'beto@example.com', password: 'clave-larga-2' } },
    ana('cambiar la contraseña', 'PATCH', '/api/users/{betoId}', { disabled: false, password: 'clave-larga-3' }),
    { name: 'ingreso con la nueva', method: 'POST', path: '/api/auth/login', body: { email: 'beto@example.com', password: 'clave-larga-3' } },
    { name: 'ingreso con la anterior', method: 'POST', path: '/api/auth/login', body: { email: 'beto@example.com', password: 'clave-larga-2' } },
    ana('borrar', 'DELETE', '/api/users/{betoId}'),
    ana('borrar de nuevo', 'DELETE', '/api/users/{betoId}'),
    ana('lista final', 'GET', '/api/users'),
  ],
};
