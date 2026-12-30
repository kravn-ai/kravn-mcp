const config = { tenantId: ' t1/x ', clientId: 'cliente', clientSecret: 'secreto &ñ', region: ' eur ' };
const token = { json: { access_token: 'ficha', expires_in: 3599 } };
const search = { tool: 'sharepoint_search', args: { query: ' informe "final" ' } };
const sites = { tool: 'sharepoint_list_sites' };
const docs = { tool: 'sharepoint_list_documents', args: { siteId: 'a.com,1,2' } };
const read = { tool: 'sharepoint_read_document', args: { driveId: 'b!1/x', itemId: '01A' } };
const hits = (list) => ({ json: { value: [{ hitsContainers: [{ hits: list }] }] } });
const about = (more = {}) => ({ json: { name: 'nota.txt', size: 12, file: { mimeType: 'text/plain' }, webUrl: 'https://a.com/n', ...more } });
const csv = { name: 'tabla.csv', file: { mimeType: 'text/csv' } };

export default {
  make: (m) => m.sharepointPlugin(),
  config,
  cases: [
    { name: 'sin configurar', ...sites, config: { tenantId: 'a', clientId: ' ', clientSecret: 'c' } },
    { name: 'herramienta desconocida', tool: 'nada' },
    { name: 'buscar', ...search, replies: [token, hits([{ resource: { name: 'a.docx', webUrl: 'https://a.com/a', id: 'i1', parentReference: { driveId: 'd1' } } }, { resource: {} }, {}])] },
    { name: 'buscar con tope', tool: 'sharepoint_search', args: { query: 'x', size: 90 }, replies: [token, hits([])] },
    { name: 'buscar de a uno', tool: 'sharepoint_search', args: { query: 'x', size: -3 }, replies: [token, { json: {} }] },
    { name: 'buscar nada', tool: 'sharepoint_search', args: { query: '  ' } },
    { name: 'buscar sin región', ...search, config: { ...config, region: '' } },
    { name: 'buscar, respuesta rara', ...search, replies: [token, { text: 'hola' }] },
    { name: 'sitios', ...sites, replies: [token, { json: { value: [{ displayName: 'Ventas', name: 'v', webUrl: 'https://a.com/v', id: 's1' }, { displayName: '', name: 'n', id: 's2' }, {}, { id: null }] } }] },
    { name: 'sitios por nombre', ...sites, args: { search: 'ventas & ñ' }, replies: [token, { json: { value: [] } }] },
    { name: 'documentos', ...docs, replies: [token, { json: { value: [{ name: 'Carpeta', folder: { childCount: 1 }, size: 0, webUrl: 'https://a.com/c', id: 'i1', parentReference: { driveId: 'd1' } }, { name: 'a.pdf', size: 1234, id: 'i2' }, {}] } }] },
    { name: 'documentos de una carpeta', tool: 'sharepoint_list_documents', args: { siteId: 's/1', path: '//Informes 2026/ñ#?/' }, replies: [token, { json: { value: [{ name: 'x', id: 'i' }] } }] },
    { name: 'carpeta vacía', ...docs, replies: [token, { json: { value: [] } }] },
    { name: 'documentos sin sitio', tool: 'sharepoint_list_documents' },
    { name: 'leer', ...read, replies: [token, about(), { text: 'hola ñandú\n', headers: { 'content-type': 'text/plain' } }] },
    { name: 'leer por ruta', tool: 'sharepoint_read_document', args: { siteId: 's1', path: '/a b/t.csv' }, replies: [token, about(csv), { text: 'a;b\n1;"x,y"\n' }] },
    { name: 'leer sin datos', ...read, replies: [token, { text: '' }, { text: 'igual es texto' }] },
    { name: 'leer lo que no tiene texto', ...read, replies: [token, about({ name: 'foto.png', file: { mimeType: 'image/png' } }), { b64: 'iVBORwAA' }] },
    { name: 'leer vacío', ...read, replies: [token, about({ name: 'x', file: undefined, size: undefined }), { text: ' \n' }] },
    { name: 'leer uno enorme', ...read, replies: [token, about({ size: 26214401 })] },
    { name: 'leer sin decir cuál', tool: 'sharepoint_read_document', args: { driveId: 'a', path: 'b' } },
    { name: 'leer, no se baja', ...read, replies: [token, about(), { status: 403 }] },
    { name: 'leer, se corta', ...read, replies: [token, about(), { error: 'se cortó' }] },
    { name: 'leer, no está', ...read, replies: [token, { status: 404, json: { error: { message: 'itemNotFound' } } }] },
    { name: 'sin permiso', ...sites, replies: [token, { status: 403, json: { error: { code: 'x', message: 'Access denied' } } }] },
    { name: 'error 500 raro', ...sites, replies: [token, { status: 500, text: '<html>' }] },
    { name: 'sin conexión', ...sites, replies: [token, { error: 'fetch failed' }] },
    { name: 'credencial inválida', ...sites, replies: [{ status: 401, json: { error: 'invalid_client', error_description: 'AADSTS7000215: Invalid client secret' } }] },
    { name: 'entrada sin token', ...sites, replies: [{ text: 'nada' }] },
    { name: 'entrada sin conexión', ...sites, replies: [{ error: 'fetch failed' }] },
    { name: 'el token se guarda', steps: [{ ...sites }, { ...sites }], replies: [token, { json: {} }, { json: {} }] },
    { name: 'un token por vencer se renueva', steps: [{ ...sites }, { ...sites }], replies: [{ json: { access_token: 'corta', expires_in: 30 } }, { json: {} }, token, { json: {} }] },
  ],
};
