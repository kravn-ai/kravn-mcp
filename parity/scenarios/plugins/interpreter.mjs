// El intérprete de Python, por el mismo camino que cualquier herramienta: del panel al registro y al plugin.
const run = (name, args) => ({ name, method: 'POST', path: '/api/tools/{python}/invoke', token: 'ana', body: { arguments: args } });
const ID = 'kravn-code-interpreter';

export default {
  // En las listas, solo lo suyo: las demás integraciones se comparan aparte.
  view: ({ status, headers, body }) => {
    const json = JSON.parse(body);
    if (json.plugins) return { status, headers, body: JSON.stringify(json.plugins.filter((p) => JSON.stringify(p).includes(ID))) };
    if (json.tools) return { status, headers, body: JSON.stringify(json.tools.filter((t) => t.name === 'kravn_run_python')) };
    return { status, headers, body };
  },
  steps: [
    { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1' }, save: { ana: (r) => r.token } },
    { name: 'ficha', path: '/api/plugins', token: 'ana' },
    { name: 'herramienta', path: '/api/tools', token: 'ana', save: { python: (r) => r.tools.find((t) => t.name === 'kravn_run_python').id } },
    run('cuenta', { code: 'print(6 * 7)' }),
    run('error', { code: '1 / 0' }),
    run('archivo', { code: 'open("a.csv", "w").write("a,b")' }),
    run('sin código', {}),
    run('un tipo que no es', { code: 5 }),
    { name: 'apagarlo', method: 'PATCH', path: `/api/plugins/${ID}`, token: 'ana', body: { enabled: false } },
    run('apagado', { code: 'print(1)' }),
  ],
};
