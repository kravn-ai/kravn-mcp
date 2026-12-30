const config = { tenantId: ' t1/x ', clientId: 'cliente', clientSecret: 'secreto &ñ' };
const token = { json: { access_token: 'ficha', expires_in: 3599 } };
const GRAPH = 'https://graph.microsoft.com/v1.0';
const list = (value, next) => ({ json: { value, ...(next && { '@odata.nextLink': next }) } });
const user = (args) => ({ tool: 'teams_find_user', args });
const chat = (args) => ({ tool: 'teams_read_chat', args: { chatId: '19:a@thread.v2', ...args } });
const images = (args) => ({ tool: 'teams_get_message_images', args: { messageId: '1', chatId: 'c', ...args } });
const ana = { user: { displayName: 'Ana' } };
const said = (id, at, content, more = {}) => ({ id, createdDateTime: at, messageType: 'message', from: ana, body: { contentType: 'text', content }, attachments: [], ...more });
const quote = (id, content, more = {}) => ({ id, contentType: 'messageReference', content, ...more });
const hosted = (id) => `<img src="${GRAPH}/chats/c/messages/1/hostedContents/${id}/$value">`;
const html = (content, attachments) => ({ json: { id: '1', body: { contentType: 'html', content }, attachments } });
const png = { b64: 'iVBORw0KGgoAAAA=' };
const file = (name, url = `https://a.sharepoint.com/ñ/${name}`) => ({ id: 'x', contentType: 'reference', contentUrl: url, name });
const item = (more = {}) => ({ json: { size: 12, '@microsoft.graph.downloadUrl': 'https://a.sharepoint.com/baja?t=1', ...more } });
// Las citas se buscan todas a la vez: se contesta según qué se pide.
const byPath = (rules) => (request) => (request.url.includes('login.') ? token : rules.find(([end]) => request.url.endsWith(end))?.[1]);
const many = Array.from({ length: 60 }, (_, i) => ({ id: `e${i}`, displayName: `Equipo ${i}` }));

export default {
  make: (m) => m.teamsPlugin(),
  config,
  cases: [
    { name: 'sin configurar', ...user({ query: 'x' }), config: { tenantId: 'a', clientSecret: 'c' } },
    { name: 'herramienta desconocida', tool: 'nada' },
    { name: 'buscar persona', ...user({ query: ' ana "la \\ jefa" ñ ' }), replies: [token, list([{ id: 'u1', displayName: 'Ana', jobTitle: 'Jefa', mail: 'ana@a.com', userPrincipalName: 'x' }, { id: 'u2', displayName: '', userPrincipalName: 'b@a.com' }, {}, null])] },
    { name: 'buscar persona, en dos páginas', ...user({ query: 'x', limit: 3 }), replies: [token, list([{ id: '1' }, { id: '2' }], `${GRAPH}/users?$search=x&$skiptoken=a`), list([{ id: '3' }, { id: '4' }], `${GRAPH}/users?$skiptoken=b`)] },
    { name: 'buscar a nadie', ...user({ query: ' "" ' }) },
    { name: 'no hay nadie', ...user({ query: 'x', limit: 999 }), replies: [token, list([])] },
    { name: 'buscar chat', tool: 'teams_find_chat', args: { userA: 'ana@a.com', userB: 'BETO@a.com' }, replies: [token, list([{ id: 'c1', chatType: 'oneOnOne', members: [{ displayName: 'Ana', email: 'ana@a.com' }, { displayName: 'Beto', email: 'beto@A.com' }] }, { id: 'c2', topic: 'Otro', members: [{ displayName: 'Caro' }] }, { id: 'c3', topic: 'Proyecto', chatType: 'group', members: [{ userId: 'beto@a.com' }] }, {}])] },
    { name: 'buscar chat por nombre', tool: 'teams_find_chat', args: { userA: 'a', userB: 'bet', limit: 1 }, replies: [token, list([{ id: 'c1', members: [{ displayName: 'Beto' }, { displayName: '' }] }, { id: 'c2', members: [{ displayName: 'Alberto Bet' }] }])] },
    { name: 'buscar chat con dos letras', tool: 'teams_find_chat', args: { userA: 'a', userB: 'be' }, replies: [token, list([{ id: 'c1', members: [{ displayName: 'Beto' }] }])] },
    { name: 'buscar chat sin el otro', tool: 'teams_find_chat', args: { userA: 'a' } },
    { name: 'chats', tool: 'teams_list_chats', args: { user: 'ana@a.com', limit: 2 }, replies: [token, list([{ id: 'c1', topic: 'Tema', chatType: 'group', lastUpdatedDateTime: '2026-01-01T00:00:00Z' }, { members: [] }, { id: 'c3' }])] },
    { name: 'sin chats', tool: 'teams_list_chats', args: { user: 'a', limit: 0 }, replies: [token, list([])] },
    { name: 'chats de nadie', tool: 'teams_list_chats' },
    { name: 'leer chat', ...chat(), replies: [token, list([
      said('3', '2026-01-03T10:00:00Z', '<p>Hola <b>ñ</b></p>', { body: { contentType: 'html', content: `<p>Hola <b>ñ</b></p>${hosted('aW1n')}${hosted('aW1n')}${hosted('b2')}` }, attachments: [file('plan.docx'), { contentType: 'card' }, {}] }),
      said('2', '2026-01-02T10:00:00Z', ' texto\nsuelto ', { deletedDateTime: '2026-01-02T11:00:00Z', from: { application: { displayName: 'Bot' } } }),
      { id: '1', createdDateTime: '2026-01-01T10:00:00Z', messageType: 'systemEventMessage' }, { messageType: 'unknownFutureValue' }, {}, said('4', 'cualquiera', '', { from: null, attachments: null })])] },
    { name: 'leer con citas', ...chat(), replies: byPath([
      ['messages?$top=50', list([
        said('9', '2026-01-09T10:00:00Z', 'sí', { attachments: [quote('q1', JSON.stringify({ messageId: 'q1', messagePreview: 'corto', messageSender: { user: { displayName: 'Beto' } } }))] }),
        said('8', '2026-01-08T10:00:00Z', 'dos', { attachments: [quote('q2', JSON.stringify({ messageId: 'q2', messagePreview: '<b>vista</b>\n previa', messageSender: { application: { displayName: 'App' } } })), quote('q3', '{roto')] }),
        said('7', '2026-01-07T10:00:00Z', 'tres', { attachments: [quote('q4', { messageId: 'q4' }), quote(undefined, '{}'), quote('q1', undefined)] })])],
      ['/q1', { json: said('q1', '2026-01-01T00:00:00Z', '', { body: { contentType: 'html', content: `<p>el   original</p><p>${'x'.repeat(700)}</p>` } }) }],
      ['/q2', { status: 404 }], ['/q3', { json: said('q3', 'x', 'de otro', { from: null }) }], ['/q4', { error: 'se cortó' }]]) },
    { name: 'leer un período', ...chat({ since: '2026-01-02', until: '2026-01-03T12:00:00Z' }), replies: [token, list([said('5', '2026-01-04T00:00:00Z', 'después'), said('4', '2026-01-03T12:00:00Z', 'justo')], `${GRAPH}/chats/x?p=2`), list([said('3', '2026-01-02T00:00:00.000Z', 'al principio'), said('2', '2026-01-01T23:59:59Z', 'antes'), said('x', 'rara', 'sin fecha')], `${GRAPH}/chats/x?p=3`)] },
    { name: 'leer con tope', ...chat({ limit: '2.9' }), replies: [token, list([said('3', '2026-01-03T00:00:00Z', 'c'), said('2', '2026-01-02T00:00:00Z', 'b'), said('1', '2026-01-01T00:00:00Z', 'a')], `${GRAPH}/chats/x?p=2`)] },
    { name: 'leer un período vacío', ...chat({ since: '2026-01-02T10:20-03:00' }), replies: [token, list([])] },
    { name: 'la página que sigue es de otro lado', ...chat(), replies: [token, list([said('1', '2026-01-01T00:00:00Z', 'a')], 'https://graph.microsoft.com.malo.com/v1.0/x')] },
    { name: 'leer muy largo', ...chat(), replies: [token, list([said('1', '2026-01-01T00:00:00Z', 'a'.repeat(61000))])] },
    { name: 'fecha inválida', ...chat({ since: 'ayer' }) }, { name: 'otra fecha inválida', ...chat({ until: '2026-13-01' }) },
    { name: 'leer sin chat', tool: 'teams_read_chat' },
    { name: 'respuesta rara', ...chat(), replies: [token, { text: 'hola' }] },
    { name: 'equipos', tool: 'teams_list_teams', replies: [token, list([{ id: 'e1', displayName: 'Ventas', description: 'Los de ventas' }, {}])] },
    { name: 'equipos de alguien', tool: 'teams_list_teams', args: { user: 'ana@a.com', search: ' VEN ' }, replies: [token, list([{ id: 'e1', displayName: 'Ventas' }, { id: 'e2', displayName: 'Compras' }])] },
    { name: 'muchos equipos', tool: 'teams_list_teams', args: { limit: 5 }, replies: [token, list(many)] },
    { name: 'ningún equipo con ese nombre', tool: 'teams_list_teams', args: { search: 'Zzz' }, replies: [token, list(many)] },
    { name: 'sin equipos', tool: 'teams_list_teams', replies: [token, list([])] },
    { name: 'canales', tool: 'teams_list_channels', args: { teamId: 'e/1', search: 'gen' }, replies: [token, list([{ id: '19:x', displayName: 'General', description: 'De todos' }, { id: 'y', displayName: 'Otro' }])] },
    { name: 'sin canales', tool: 'teams_list_channels', args: { teamId: 'e' }, replies: [token, list([])] },
    { name: 'canales de nada', tool: 'teams_list_channels' },
    { name: 'leer canal', tool: 'teams_read_channel_messages', args: { teamId: 'e1', channelId: '19:x@t', until: '2027-01-01' }, replies: [token, list([said('1', '2026-01-01T00:00:00Z', 'hola')])] },
    { name: 'canal vacío', tool: 'teams_read_channel_messages', args: { teamId: 'e1', channelId: 'c' }, replies: [token, list([])] },
    { name: 'leer canal sin canal', tool: 'teams_read_channel_messages', args: { teamId: 'e1' } },
    { name: 'imágenes pegadas', ...images(), replies: [token, html(hosted('a%2B') + hosted('b') + hosted('c') + hosted('d') + hosted('e')), png, { b64: '/9j/4AA=' }, { b64: 'R0lGODlhAQ==' }, { b64: 'UklGRgAAAABXRUJQVlA4' }, { status: 404 }] },
    { name: 'imágenes que no se pueden ver', ...images({ limit: 10 }), replies: [token, html('abcdefgh'.split('').map(hosted).join('')), { text: '' }, { b64: 'SUkqAA==' }, { text: 'BM123' }, { text: '\n <!DOCTYPE html>' }, { text: 'xxxxftypmp42....' }, { text: 'hola' }, { status: 500 }, { error: 'se cortó' }] },
    { name: 'imágenes de un canal, con tope', ...images({ chatId: '', teamId: 'e', channelId: 'k', limit: 1 }), replies: [token, html(hosted('a') + hosted('b'), [file('x.png')]), png] },
    { name: 'imágenes adjuntas', ...images(), replies: [token, html('', [file('a.PNG'), file('b.docx'), file('sin.jpg', ''), file('c.jpeg'), file('d.tif'), file('e.gif'), file('f.webp')]), item(), png, item({ '@microsoft.graph.downloadUrl': undefined }), item({ size: 5000001 }), item(), { status: 403 }, { status: 403, json: { error: { message: 'Access denied' } } }] },
    { name: 'adjuntas sin permiso', ...images(), replies: [token, html('', [file('a.png')]), { status: 403, json: {} }] },
    { name: 'sin imágenes', ...images(), replies: [token, html('nada', null)] },
    { name: 'imágenes de nada', tool: 'teams_get_message_images' }, { name: 'imágenes sin decir de dónde', ...images({ chatId: undefined, teamId: 'e' }) },
    { name: 'mensaje que no está', ...images(), replies: [token, { status: 404 }] },
    { name: 'sin permiso', ...chat(), replies: [token, { status: 403, json: { error: { message: 'Missing role' } } }] },
    { name: 'error 500 raro', ...chat(), replies: [token, { status: 500, text: '<html>' }] },
    { name: 'sin conexión', ...chat(), replies: [token, { error: 'fetch failed' }] },
    { name: 'credencial inválida', ...chat(), replies: [{ status: 401, json: { error_description: 'AADSTS7000215: Invalid client secret' } }] },
    { name: 'entrada sin conexión', ...chat(), replies: [{ error: 'fetch failed' }] },
    { name: 'el token se guarda', steps: [{ ...chat() }, { tool: 'teams_list_teams' }], replies: [token, list([]), list([])] },
  ],
};
