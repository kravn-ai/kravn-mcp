const config = { baseUrl: 'https://Equipo.atlassian.net/wiki/x?y=1', email: ' ana@example.com ', apiToken: 'ficha' };
const page = { id: 77, type: 'page', title: 'Plan', space: { key: 'DEV', name: 'Desarrollo' }, version: { number: 3 }, _links: { webui: '/spaces/DEV/77' },
  body: { storage: { value: '<h1>Uno &amp; dos</h1><p>a<br/>b</p><ul><li>x</li></ul><p></p><p></p><p></p>&lt;fin&gt;' } } };

export default {
  make: (m) => m.confluencePlugin(),
  config,
  cases: [
    { name: 'sin configurar', tool: 'confluence_search', args: { cql: 'x' }, config: { baseUrl: 'https://a.com' } },
    { name: 'sitio sin https', tool: 'confluence_search', args: { cql: 'x' }, config: { ...config, baseUrl: 'http://a.com' } },
    { name: 'sitio local', tool: 'confluence_search', args: { cql: 'x' }, config: { ...config, baseUrl: 'https://127.0.0.1' } },
    { name: 'herramienta desconocida', tool: 'nada' },
    { name: 'buscar', tool: 'confluence_search', args: { cql: ' text ~ "plan ñ" ', limit: '500' }, replies: [{ json: { results: [
      { content: page, url: '/x/1' }, { title: 'Suelto', entityType: 'user', resultGlobalContainer: { title: 'Gente' } }, { content: { id: '9' } }] } }] },
    { name: 'buscar sin resultados', tool: 'confluence_search', args: { cql: 'x'.repeat(300), limit: -4 }, replies: [{ json: {} }] },
    { name: 'buscar sin consulta', tool: 'confluence_search', args: { cql: '  ' } },
    { name: 'página', tool: 'confluence_get_page', args: { pageId: 77 }, replies: [{ json: page }] },
    { name: 'página vacía', tool: 'confluence_get_page', args: { pageId: 'a/b' }, replies: [{ json: { space: { key: 'K' } } }] },
    { name: 'página sin id', tool: 'confluence_get_page' },
    { name: 'espacios', tool: 'confluence_list_spaces', args: { query: 'DES' }, replies: [{ json: { results: [page.space, { key: 'RH', name: 'Personas' }] } }] },
    { name: 'espacios, ninguno', tool: 'confluence_list_spaces', args: { query: 'zz' }, replies: [{ json: { results: [page.space] } }] },
    { name: 'crear', tool: 'confluence_create_page', args: { spaceKey: 'DEV', title: 'Ñ', body: 'a <b> & "c"\nd\n\n\ne', parentId: 5 }, replies: [{ json: page }] },
    { name: 'crear sin cuerpo', tool: 'confluence_create_page', args: { spaceKey: 'DEV', title: 'x', body: ' ' } },
    { name: 'crear, respuesta vacía', tool: 'confluence_create_page', args: { spaceKey: 'DEV', title: 'T', body: 'x' }, replies: [{ status: 204 }] },
    { name: 'comentar', tool: 'confluence_add_comment', args: { pageId: '77', body: 'hola' }, replies: [{ json: {} }] },
    { name: 'comentar sin página', tool: 'confluence_add_comment', args: { body: 'hola' } },
    ...[
      ['credencial rechazada', { status: 401 }], ['no existe', { status: 404, text: 'x' }], ['falla con lista', { status: 400, json: { errorMessages: ['uno', 'dos'] } }],
      ['falla con campos', { status: 400, json: { errorMessages: [], errors: { a: 'uno', b: 'dos' } } }], ['falla con mensaje', { status: 500, json: { message: 'm'.repeat(600) } }],
      ['falla sin JSON', { status: 502, text: '<html>' }], ['redirección', { status: 302, headers: { location: 'https://otro.com' } }], ['sin conexión', { error: 'sin red' }],
    ].map(([name, reply]) => ({ name, tool: 'confluence_list_spaces', replies: [reply] })),
  ],
};
