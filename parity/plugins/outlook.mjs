const config = { tenantId: 'empresa.com/x', clientId: 'cliente', clientSecret: 'secreto &+ñ', mailbox: ' ana@empresa.com ' };
const token = { json: { access_token: 'ficha', expires_in: 3599 } };
const list = { tool: 'outlook_list_messages' };
const person = (address) => ({ emailAddress: { name: 'x', address } });
const message = { id: 'AAk/=', conversationId: 'c1', subject: 'Hola "ñ"', from: person('b@a.com'), receivedDateTime: '2026-01-01T10:00:00Z', isRead: false, bodyPreview: 'un\nresumen',
  toRecipients: [person('ana@empresa.com'), {}], ccRecipients: [person('c@a.com')], body: { contentType: 'html', content: '<p>ñ</p>' } };
const send = (name, args, more = {}) => ({ name, tool: 'outlook_send_mail', args: { to: 'b@a.com', subject: 'Asunto', body: 'Hola', ...args }, replies: [token, { status: 202 }], ...more });
const refused = (name, args, more = {}) => ({ ...send(name, args), replies: [], ...more });
const files = [{ name: 'a.pdf', b64: 'QQ==', mime: 'application/pdf' }, { name: 'suelto', b64: 'AAAA' }];

export default {
  make: (m) => m.outlookPlugin(),
  config,
  cases: [
    { name: 'sin configurar', ...list, config: { tenantId: 'a', clientId: 'b' } },
    { name: 'herramienta desconocida', tool: 'nada' },
    { name: 'sin buzón', ...list, config: { ...config, mailbox: '' } },
    { name: 'buzón inválido', ...list, args: { mailbox: 'a/../b' } },
    { name: 'buzón demasiado largo', ...list, args: { mailbox: 'a'.repeat(321) } },
    { name: 'listar', ...list, args: { top: '5' }, replies: [token, { json: { value: [message, { id: 'b', from: null, subject: null }, {}] } }] },
    { name: 'buscar en una carpeta de otro', ...list, args: { query: 'informe "final" ñ', folder: ' sent items ', top: 1000, mailbox: 'otro+x@empresa.com' }, replies: [token, { json: { value: [] } }] },
    { name: 'listar, respuesta rara', ...list, args: { top: -1 }, replies: [token, { text: 'nada' }] },
    { name: 'listar largo', ...list, replies: [token, { json: { value: [{ ...message, bodyPreview: 'z'.repeat(9000) }] } }] },
    { name: 'leer', tool: 'outlook_get_message', args: { id: ' AAk/= ' }, replies: [token, { json: message }] },
    { name: 'leer vacío', tool: 'outlook_get_message', args: { id: 'x' }, replies: [token, { json: {} }] },
    { name: 'leer largo', tool: 'outlook_get_message', args: { id: 'x' }, replies: [token, { json: { ...message, body: { content: 'y'.repeat(13000) } } }] },
    { name: 'leer sin id', tool: 'outlook_get_message' },
    send('mandar', {}),
    send('mandar con todo', { to: ' b@a.com ; c@a.com,, ', cc: 'd@a.com', bcc: 'e@a.com;f@a.com', html: true, body: '<b>ñ</b>', mailbox: 'x@y.com', attachFiles: ['a.pdf', 'suelto'], attachments: '[{"name":"n","mimeType":"text/plain","data":"Q Q\\n=="}]' }, { call: { files } }),
    send('mandar sin asunto ni cuerpo', { subject: undefined, body: undefined, html: 1 }),
    refused('mandar a nadie', { to: ' ; , ' }), refused('adjuntos rotos', { attachments: '[' }), refused('archivos rotos', { attachFiles: 'x' }), refused('archivo que no está', { attachFiles: '["b.pdf"]' }, { call: { files } }),
    { name: 'responder', tool: 'outlook_reply', args: { id: 'a b', comment: 'Dale' }, replies: [token, { status: 202 }] },
    { name: 'responder a todos', tool: 'outlook_reply', args: { id: 'a', replyAll: true }, replies: [token, { status: 202 }] },
    { name: 'responder sin id', tool: 'outlook_reply', args: { comment: 'x' } },
    { name: 'carpetas', tool: 'outlook_list_folders', replies: [token, { json: { value: [{ displayName: 'Entrada', unreadItemCount: 2, totalItemCount: 10, id: 'f1' }, { id: null }] } }] },
    { name: 'sin carpetas', tool: 'outlook_list_folders', replies: [token, { json: {} }] },
    { name: 'el token se guarda', steps: [{ tool: 'outlook_list_folders' }, { tool: 'outlook_list_folders' }], replies: [token, { json: {} }, { json: {} }] },
    { name: 'el token por vencer no se usa', steps: [{ tool: 'outlook_list_folders' }, { tool: 'outlook_list_folders' }], replies: [{ json: { access_token: 'uno', expires_in: 30 } }, { json: {} }, { json: { access_token: 'dos' } }, { json: {} }] },
    ...[
      ['credencial rechazada', { status: 401, json: { error: 'invalid_client', error_description: 'AADSTS7000215: Invalid client secret.' } }], ['credencial rechazada, sin motivo', { status: 400, text: 'x' }],
      ['token vacío', { json: {} }], ['token sin conexión', { error: 'the request timed out' }],
    ].map(([name, reply]) => ({ name, tool: 'outlook_list_folders', replies: [reply] })),
    ...[
      ['no existe', { status: 404, json: { error: { message: 'x' } } }], ['sin permiso', { status: 403, json: { error: { code: 'ErrorAccessDenied', message: 'Access is denied.' } } }], ['error sin motivo', { status: 503, text: '<html>' }],
      ['motivo largo', { status: 400, json: { error: { message: 'm'.repeat(900) } } }], ['sin conexión', { error: 'connection refused' }], ['redirección', { status: 302, headers: { location: 'https://otro.com' } }],
    ].map(([name, reply]) => ({ name, tool: 'outlook_list_folders', replies: [token, reply] })),
  ],
};
