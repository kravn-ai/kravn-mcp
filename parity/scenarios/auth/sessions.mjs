// El camino de una instalación nueva: alta, ingreso, registro y sesiones, con sus guardas.
const post = (path, body, extra) => ({ method: 'POST', path, body, ...extra });
const token = (r) => r.token;
const ANA = { email: 'Ana@Example.com', password: 'clave-larga-1' };
const BETO = { email: 'beto@example.com', password: 'clave-larga-2', name: 'Beto' };

export default {
  steps: [
    { name: 'sin token', path: '/api/auth/me' },
    { name: 'token inválido', path: '/api/auth/me', token: 'basura' },
    { name: 'alta con datos inválidos', ...post('/api/setup', { email: 'x', password: '1', instanceName: '' }) },
    { name: 'alta', ...post('/api/setup', { ...ANA, name: 'Ana', instanceName: 'Mi Kravn' }, { save: { ana: token } }) },
    { name: 'segunda alta', ...post('/api/setup', ANA) },
    { name: 'bootstrap con cuentas', path: '/api/bootstrap' },
    { name: 'quién soy', path: '/api/auth/me', token: 'ana' },
    { name: 'ingreso', ...post('/api/auth/login', { ...ANA, email: 'ANA@example.com' }, { save: { ana2: token } }) },
    { name: 'contraseña equivocada', ...post('/api/auth/login', { ...ANA, password: 'otra' }) },
    { name: 'cuenta que no existe', ...post('/api/auth/login', { email: 'nadie@example.com', password: 'otra' }) },
    { name: 'registro cerrado', ...post('/api/auth/register', BETO) },
    { name: 'abrir el registro', path: '/api/settings', method: 'PUT', token: 'ana', body: { auth: { publicRegistrationEnabled: true } } },
    { name: 'registro', ...post('/api/auth/register', BETO, { save: { beto: token } }) },
    { name: 'correo repetido', ...post('/api/auth/register', BETO) },
    { name: 'registro con datos inválidos', ...post('/api/auth/register', { email: 'beto', password: 'x', name: 3 }) },
    { name: 'un consumidor no entra a la consola', path: '/api/settings', token: 'beto' },
    { name: 'mis sesiones', path: '/api/auth/sessions', token: 'ana2', save: { jti: (r) => r.sessions.find((s) => s.current).jti } },
    { name: 'cerrar la sesión de otro', path: '/api/auth/sessions/{jti}', method: 'DELETE', token: 'beto' },
    { name: 'cerrar una que no existe', path: '/api/auth/sessions/nada', method: 'DELETE', token: 'beto' },
    { name: 'cookie sin CSRF', path: '/api/auth/logout', method: 'POST', headers: { cookie: 'kravn_token={ana2}' } },
    { name: 'cookie para leer', path: '/api/auth/me', headers: { cookie: 'kravn_token={ana2}' } },
    { name: 'renovar', path: '/api/auth/refresh', method: 'POST', token: 'ana2', save: { ana3: token } },
    { name: 'el token viejo ya no sirve', path: '/api/auth/me', token: 'ana2' },
    { name: 'cerrar las otras', path: '/api/auth/sessions/revoke-others', method: 'POST', token: 'ana3' },
    { name: 'la otra quedó cerrada', path: '/api/auth/me', token: 'ana' },
    { name: 'salir', path: '/api/auth/logout', method: 'POST', token: 'ana3' },
    { name: 'después de salir', path: '/api/auth/me', token: 'ana3' },
    { name: 'canje sin código', ...post('/api/auth/exchange', {}) },
    { name: 'canje con código inválido', ...post('/api/auth/exchange', { code: 'basura' }) },
    { name: 'canje con un token de sesión', path: '/api/auth/exchange', method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded' }, raw: 'code=x' },
  ],
};
