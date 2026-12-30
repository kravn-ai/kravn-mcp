// El intérprete de código viene prendido y arranca de fondo: lo que se compare antes de que termine depende del
// momento. Estos pasos lo esperan y lo apagan.
export const withoutPython = [
  { name: 'el intérprete arranca', path: '/api/tools', token: 'ana', until: (body) => body.includes('kravn_run_python') },
  { name: 'sin el intérprete', method: 'PATCH', path: '/api/plugins/kravn-code-interpreter', body: { enabled: false }, token: 'ana' },
  { name: 'el intérprete se va', path: '/api/servers', token: 'ana', until: (body) => body === '{"servers":[]}' },
  { name: 'y sus herramientas', path: '/api/tools', token: 'ana', until: (body) => body === '{"tools":[]}' },
];

/** Saca lo que anota el registro al sincronizar de fondo, que puede coincidir o no con una sincronización pedida, y una
 *  frase del filtro de HTML que en Rust ya no es cierta. */
export const settled = (body) => body
  .replace(/\{"ts":[^{}]*"msg":"(Synced catalog from|Failed to connect to) [^{}]*"context":\{[^{}]*\}\},?/g, '')
  .replace(/\{"ts":[^{}]*"context":\{"id":"plg_kravn-code-interpreter"\}\},?/g, '')
  .replaceAll(' Content over 128 KB is passed through unprocessed.', '');
