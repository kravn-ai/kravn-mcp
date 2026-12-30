// La configuración de la aplicación, con los rechazos que ve el panel.
const put = (name, body) => ({ name, path: '/api/settings', method: 'PUT', token: 'ana', body });

export default {
  steps: [
    { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1' }, save: { ana: (r) => r.token } },
    { name: 'leer', path: '/api/settings', token: 'ana' },
    { name: 'leer sin sesión', path: '/api/settings' },
    put('cambio parcial', { general: { instanceName: 'Otra', locale: 'es-AR' }, mcp: { requestTimeoutMs: 5000 } }),
    put('marca propia', { branding: { brandName: 'Acme', primaryColor: '#325ea8' } }),
    put('una lista se reemplaza', { security: { ssrfBlockedHosts: ['uno.example'] } }),
    put('nulo no borra', { general: { instanceName: null } }),
    put('valores inválidos', { general: { instanceName: '', publicUrl: 'x' }, mcp: { requestTimeoutMs: 'x' }, branding: { primaryColor: 'rojo' } }),
    put('dominios contradictorios', { federation: { allowAllDomains: true, allowedDomains: ['a.com'] } }),
    put('dejar a todos afuera', { auth: { passwordLoginEnabled: false } }),
    put('un texto en vez de un objeto', 'x'),
    { name: 'sin cuerpo', path: '/api/settings', method: 'PUT', token: 'ana' },
    { name: 'leer después de los cambios', path: '/api/settings', token: 'ana' },
    { name: 'bootstrap con la marca', path: '/api/bootstrap' },
  ],
};
