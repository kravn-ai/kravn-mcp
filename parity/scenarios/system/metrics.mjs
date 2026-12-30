// Las métricas propias, con los mismos nombres y etiquetas. Las del proceso son de cada lenguaje.
export default {
  known: { 'con cuenta': 'el TS ya tiene conectada una integración propia, que falta portar' },
  view: ({ status, headers, body }) => ({
    status, headers,
    // El TS declara los pedidos HTTP pero nunca los cuenta.
    body: body.startsWith('{') ? body : body.split('\n').filter((l) => /kravn_/.test(l) && !l.startsWith('kravn_http_requests_total')).join('\n'),
  }),
  steps: [
    { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1' }, save: { ana: (r) => r.token } },
    { name: 'sin token', path: '/metrics' },
    { name: 'con cualquier cosa', path: '/metrics', token: 'x' },
    { name: 'con cuenta', path: '/metrics', token: 'ana' },
    { name: 'apagarlas', method: 'PUT', path: '/api/settings', token: 'ana', body: { observability: { metricsEnabled: false } } },
    { name: 'apagadas', path: '/metrics', token: 'ana' },
  ],
};
