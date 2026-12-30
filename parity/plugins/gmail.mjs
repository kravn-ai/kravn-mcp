const config = { clientId: ' cliente ', clientSecret: 'secreto', refreshToken: 'renovar/1+2 ñ' };
const token = { json: { access_token: 'ficha', expires_in: 3599 } };
const b64 = (s) => Buffer.from(s).toString('base64url');
const headers = [{ name: 'From', value: 'Ana <ana@a.com>' }, { name: 'SUBJECT', value: 'Hola "ñ"' }, { name: 'Date', value: 'Thu, 1 Jan 2026' }];
const meta = (id) => ({ json: { id, threadId: `h${id}`, snippet: 'un <b>resumen</b> 😀', payload: { headers } } });
const get = (name, payload, extra = {}) => ({ name, tool: 'gmail_get_message', args: { id: 'm1' }, replies: [token, { json: { id: 'm1', threadId: 'h1', payload, ...extra } }] });
const send = (name, args, more = {}) => ({ name, tool: 'gmail_send', args: { to: 'b@a.com', subject: 'Asunto', body: 'Hola', ...args }, replies: [token, { json: { id: 's1', threadId: 'h1' } }], ...more });
const refused = (name, args, call) => ({ name, tool: 'gmail_send', args: { to: 'b@a.com', subject: 'a', ...args }, call, replies: [] });
const files = [{ name: 'informe "ñ".pdf', b64: Buffer.from('x'.repeat(200)).toString('base64'), mime: 'application/pdf' }, { name: 'suelto', b64: 'AAAA' }];

export default {
  make: (m) => m.gmailPlugin(),
  config,
  cases: [
    { name: 'sin configurar', tool: 'gmail_search', config: { clientId: 'x', clientSecret: 'y', refreshToken: '  ' } },
    { name: 'herramienta desconocida', tool: 'nada' },
    { name: 'buscar', tool: 'gmail_search', args: { query: 'from:ana is:unread "ñ"', max: '2' }, replies: [token, { json: { messages: [{ id: 'a/1' }, { id: 'b' }] } }, meta('a/1'), { json: { payload: { headers: [{ name: 'X', value: 'y' }] } } }] },
    { name: 'buscar, tope y sin consulta', tool: 'gmail_search', args: { query: '', max: 900 }, replies: [token, { json: {} }] },
    { name: 'buscar, mínimo', tool: 'gmail_search', args: { max: -3.5 }, replies: [token, { json: { messages: [] } }] },
    { name: 'buscar, decimales', tool: 'gmail_search', args: { max: 2.5, query: 7 }, replies: [token, { json: { resultSizeEstimate: 0 } }] },
    { name: 'buscar, respuesta larga', tool: 'gmail_search', replies: [token, { json: { messages: [{ id: 'a' }] } }, { json: { snippet: 'z'.repeat(9000), payload: null } }] },
    { name: 'buscar, falla un mensaje', tool: 'gmail_search', replies: [token, { json: { messages: [{ id: 'a' }] } }, { status: 500, json: { error: { message: 'backend' } } }] },
    { name: 'leer sin id', tool: 'gmail_get_message', args: { id: ' ' } },
    get('leer texto', { headers: [...headers, { name: 'To', value: 'yo' }, { name: 'Cc', value: 'otro' }], mimeType: 'text/plain', body: { data: b64('Hola ñ\n😀') } }),
    get('leer html', { mimeType: 'text/html', body: { data: b64('<p>x</p>') } }),
    get('leer con alternativas', { mimeType: 'multipart/alternative', parts: [{ mimeType: 'text/html', body: { data: b64('<p>h</p>') } }, { mimeType: 'text/plain', body: { data: b64('texto') } }] }),
    get('leer anidado', { mimeType: 'multipart/mixed', parts: [{ mimeType: 'multipart/related', parts: [{ mimeType: 'image/png', body: {} }, { mimeType: 'text/html', body: { data: b64('adentro') } }] }, { mimeType: 'application/pdf' }] }),
    get('leer sin cuerpo', { mimeType: 'multipart/mixed' }),
    get('leer sin nada', undefined, { id: undefined, threadId: null }),
    get('leer largo', { mimeType: 'text/plain', body: { data: b64('y'.repeat(13000)) } }),
    send('mandar', {}),
    send('mandar con todo', { to: ' b@a.com, c@a.com ', cc: 'd@a.com', bcc: 'e@a.com', subject: ' Reunión 😀 ', body: '<p>ñ</p>', html: true, threadId: 'h1' }),
    send('mandar sin asunto', { subject: '', body: 'x'.repeat(57 * 3) }),
    send('html que no es booleano', { html: 'true', body: 5 }),
    send('mandar archivos de la conversación', { attachFiles: '["informe \\"ñ\\".pdf","suelto"]' }, { call: { files } }),
    send('mandar adjuntos escritos', { attachments: [{ name: 'a\r\n"b".txt', data: 'QU\nJD', mimeType: 'text/plain\r\nX: 1' }, { name: 'sin datos' }, { name: 'c', data: 'RA==' }, null] }),
    send('mandar de las dos formas', { attachments: '[{"name":"a","data":"QQ=="}]', attachFiles: ['suelto'] }, { call: { files } }),
    send('adjuntos que no son lista', { attachments: '{"name":"a"}', attachFiles: '"suelto"' }),
    { name: 'mandar, respuesta sin ids', tool: 'gmail_send', args: { to: 'a', body: 'b' }, replies: [token, { status: 200, text: '' }] },
    refused('mandar sin destinatario', { to: '' }), refused('mandar vacío', { subject: ' ' }),
    refused('adjuntos rotos', { attachments: '[{' }), refused('archivos rotos', { attachFiles: 'a.pdf' }), refused('archivo que no está', { attachFiles: ['otro.pdf'] }, { files }),
    { name: 'etiquetas', tool: 'gmail_list_labels', replies: [token, { json: { labels: [{ id: 'INBOX', name: 'INBOX', type: 'system' }, { id: 'L1', name: 'Ñ' }] } }] },
    { name: 'sin etiquetas', tool: 'gmail_list_labels', replies: [token, { json: {} }] },
    { name: 'el token se guarda', steps: [{ tool: 'gmail_list_labels' }, { tool: 'gmail_list_labels' }], replies: [token, { json: {} }, { json: {} }] },
    { name: 'el token por vencer no se usa', steps: [{ tool: 'gmail_list_labels' }, { tool: 'gmail_list_labels' }], replies: [{ json: { access_token: 'uno', expires_in: 60 } }, { json: {} }, { json: { access_token: 'dos' } }, { json: {} }] },
    { name: 'token revocado', tool: 'gmail_list_labels', replies: [token, { status: 401, json: {} }, { json: { access_token: 'nuevo' } }, { json: { labels: [{ id: 1, name: 2, type: 3 }] } }] },
    { name: 'token revocado dos veces', tool: 'gmail_list_labels', replies: [token, { status: 401 }, token, { status: 401, json: { error: { message: 'Invalid Credentials' } } }] },
    ...[
      ['token rechazado', { status: 400, json: { error: 'invalid_grant', error_description: 'Token has been expired or revoked.' } }], ['token rechazado, corto', { status: 400, json: { error: 'invalid_grant' } }],
      ['token rechazado, sin motivo', { status: 500, json: {} }], ['token, motivo largo', { status: 400, json: { error: 'e'.repeat(500) } }], ['token que no es JSON', { status: 502, text: '<html>' }], ['token sin conexión', { error: 'getaddrinfo ENOTFOUND' }],
      ['token con redirección', { status: 302, headers: { location: 'https://otro.com' } }],
    ].map(([name, reply]) => ({ name, tool: 'gmail_list_labels', replies: [reply] })),
    ...[
      ['no existe', { status: 404, json: { error: { code: 404, message: 'Requested entity was not found.' } } }], ['error sin motivo', { status: 503, json: {} }], ['error dentro de un 200', { json: { error: { message: 'raro' } } }],
      ['no es JSON', { status: 502, text: 'Bad Gateway' }], ['motivo largo', { status: 400, json: { error: { message: 'm'.repeat(900) } } }], ['sin conexión', { error: 'the request timed out' }], ['redirección', { status: 307, headers: { location: 'https://otro.com' } }],
    ].map(([name, reply]) => ({ name, tool: 'gmail_list_labels', replies: [token, reply] })),
  ],
};
