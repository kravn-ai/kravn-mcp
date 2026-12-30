// La vuelta de una autorización con un servidor MCP. Empezarla necesita las rutas de servidores.
const back = (name, query) => ({ name, path: `/oauth/upstream/callback${query}` });

export default {
  env: { NODE_ENV: 'development' },
  steps: [
    back('sin nada', ''),
    back('sin código', '?state=x'),
    back('sin estado', '?code=x&state='),
    back('estado inventado', '?code=x&state=y'),
    back('estado repetido', '?code=x&state=y&state=z'),
    back('el proveedor dice que no', '?error=access_denied'),
    back('con detalle', `?error=x&error_description=${encodeURIComponent('<script>alert(\'1\')</script>"&')}`),
    back('detalle larguísimo', `?error=x&error_description=${'%3C'.repeat(3000)}`),
  ],
};
