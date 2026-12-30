// El freno a los intentos. La IP sale de X-Forwarded-For, con un salto de confianza.
const attempt = (ip, password, email = 'ana@example.com') => ({
  method: 'POST', path: '/api/auth/login', headers: { 'x-forwarded-for': ip }, body: { email, password },
});

export default {
  steps: [
    { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1' }, save: { ana: (r) => r.token } },
    { name: 'bajar el límite', path: '/api/settings', method: 'PUT', token: 'ana', body: { auth: { loginRateLimit: { maxAttempts: 3 } } } },
    { name: 'primer fallo', ...attempt('6.6.6.6', 'x') },
    { name: 'segundo fallo', ...attempt('6.6.6.6', 'x') },
    { name: 'tercer fallo: bloqueo', ...attempt('6.6.6.6', 'x') },
    { name: 'bloqueada con la clave correcta', ...attempt('6.6.6.6', 'clave-larga-1') },
    { name: 'inventar otra IP delante no ayuda', ...attempt('9.9.9.9, 6.6.6.6', 'clave-larga-1') },
    { name: 'la dueña entra desde otra IP', ...attempt('7.7.7.7', 'clave-larga-1') },
    { name: 'la otra IP sigue bloqueada', ...attempt('6.6.6.6', 'x') },
  ],
};
