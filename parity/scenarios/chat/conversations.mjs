// Las conversaciones y sus archivos, las plantillas propias y la memoria.
import { readFileSync } from 'node:fs';
import { accessLast, accounts, ana, beto } from '../../chat.mjs';

const C = '/api/chat/conversations';
const FILES = JSON.parse(readFileSync(new URL('../../../crates/kravn-gateway/tests/fixtures/text/extract.json', import.meta.url)));

/** Un formulario con archivos. Cada parte es `[encabezados, contenido]`. */
const form = (...parts) => ({
  headers: { 'content-type': 'multipart/form-data; boundary=corte' },
  raw: Buffer.concat([
    ...parts.flatMap(([head, content]) => [Buffer.from(`--corte\r\n${head}\r\n\r\n`), Buffer.from(content), Buffer.from('\r\n')]),
    Buffer.from('--corte--\r\n'),
  ]),
});
const file = (name, mime, content) => [`Content-Disposition: form-data; name="file"; filename="${name}"\r\nContent-Type: ${mime}`, content];
const upload = (name, parts, extra) => ana(name, 'POST', `${C}/{id}/attachments`, undefined, { ...form(...parts), ...extra });
const saved = { save: { file: (r) => r.attachment.id } };
const one = (kind) => FILES.find((f) => f.kind === kind);

/** El texto de un documento no sale igual, letra por letra, que el de las bibliotecas de Node. */
const view = (answer) => ({ ...answer, body: accessLast(answer.body).replace(/("kind":"(?:pdf|document|spreadsheet)","textChars":)[1-9]\d*/g, '$1<n>') });

export default {
  view,
  known: {
    'un pedido que no es un formulario': 'el TS contesta que es muy grande',
    'cambiar una plantilla que no existe': 'el TS contesta {} con un 200',
    'cambiar un recuerdo que no existe': 'el TS contesta {} con un 200',
  },
  steps: [
    ...accounts,
    { name: 'sin token', path: C },
    ana('lista vacía', 'GET', C),
    ana('sin modelo', 'POST', C, { title: 'x' }),
    ana('crear', 'POST', C, { providerId: 'p', model: 'm' }, { save: { id: (r) => r.conversation.id } }),
    ana('crear en un proyecto ajeno', 'POST', C, { providerId: 'p', model: 'm', projectId: 'nada' }),
    ana('crear con un agente que no existe', 'POST', C, { providerId: 'p', model: 'm', agentId: 'nada' }),
    ana('un proyecto', 'POST', '/api/chat/projects', { name: 'P' }, { save: { project: (r) => r.project.id } }),
    beto('beto no la abre en el de ana', 'POST', C, { providerId: 'p', model: 'm', projectId: '{project}' }),
    ana('un agente cerrado', 'POST', '/api/agents', { name: 'A', access: 'restricted' }, { save: { agent: (r) => r.agent.id } }),
    ana('ni quien lo creó lo usa', 'POST', C, { providerId: 'p', model: 'm', agentId: '{agent}' }),
    ana('ver', 'GET', `${C}/{id}`),
    ana('cambiar', 'PUT', `${C}/{id}`, { title: '  Otro  ', tags: [' a ', 'b'], projectId: '{project}', pinned: true, webSearch: true }),
    ana('cambiar nada', 'PUT', `${C}/{id}`, {}),
    ana('cambio inválido', 'PUT', `${C}/{id}`, { tags: [''], title: '' }),
    ana('a un proyecto que no existe', 'PUT', `${C}/{id}`, { projectId: 'nada' }),
    ana('sacarla del proyecto', 'PUT', `${C}/{id}`, { projectId: null }),
    ana('archivar', 'PUT', `${C}/{id}`, { archived: true }),
    ana('lista sin la archivada', 'GET', C),
    ana('lista de archivadas', 'GET', `${C}?archived=1`),
    ana('desarchivar', 'PUT', `${C}/{id}`, { archived: false }),
    beto('beto no la ve', 'GET', `${C}/{id}`),
    beto('beto no la cambia', 'PUT', `${C}/{id}`, { title: 'x' }),
    beto('beto no la borra', 'DELETE', `${C}/{id}`),
    beto('beto no sube nada', 'POST', `${C}/{id}/attachments`, undefined, form(file('a.txt', 'text/plain', 'hola'))),

    upload('subir un texto', [file('notas.txt', 'text/plain', 'hola ñandú')], saved),
    ana('bajarlo', 'GET', '/api/chat/attachments/{file}/download'),
    beto('beto no lo baja', 'GET', '/api/chat/attachments/{file}/download'),
    upload('un nombre difícil', [file('año “2026” (v1).txt', 'text/plain; charset=utf-8', 'x')], saved),
    ana('bajar el del nombre difícil', 'GET', '/api/chat/attachments/{file}/download'),
    upload('con la ruta entera', [file('C:\\\\datos\\\\lista.csv', 'text/csv', 'a,b')], saved),
    ana('bajar el de la ruta', 'GET', '/api/chat/attachments/{file}/download'),
    upload('sin tipo', [['Content-Disposition: form-data; name="file"; filename="a.bin"', Buffer.from([0, 1, 2])]], saved),
    ana('bajar el que no tiene tipo', 'GET', '/api/chat/attachments/{file}/download'),
    upload('un PDF', [file('a.pdf', 'application/pdf', Buffer.from(one('pdf').file, 'base64'))]),
    upload('una planilla', [file(one('spreadsheet').name, 'application/octet-stream', Buffer.from(one('spreadsheet').file, 'base64'))]),
    upload('un documento', [file(one('document').name, 'application/octet-stream', Buffer.from(one('document').file, 'base64'))]),
    upload('un PDF roto', [file('roto.pdf', 'application/pdf', '%PDF-1.7 nada')]),
    upload('el campo va antes que el archivo', [['Content-Disposition: form-data; name="nota"', 'x'], file('b.txt', 'text/plain', 'dos')]),
    upload('un archivo vacío', [file('vacio.txt', 'text/plain', '')]),
    upload('sin archivos', [['Content-Disposition: form-data; name="nota"', 'x']]),
    upload('el más grande que entra', [file('justo.bin', 'application/octet-stream', Buffer.alloc(10 * 1024 * 1024))]),
    upload('uno de más', [file('grande.bin', 'application/octet-stream', Buffer.alloc(10 * 1024 * 1024 + 1))]),
    upload('uno enorme', [file('enorme.bin', 'application/octet-stream', Buffer.alloc(30 * 1024 * 1024))]),
    ana('un pedido que no es un formulario', 'POST', `${C}/{id}/attachments`, { file: 'x' }),
    ana('a una conversación que no existe', 'POST', `${C}/nada/attachments`, undefined, form(file('a.txt', 'text/plain', 'x'))),
    ana('los que no se mandaron no se listan', 'GET', `${C}/{id}`),
    ana('bajar uno que no existe', 'GET', '/api/chat/attachments/nada/download'),
    ana('borrar', 'DELETE', `${C}/{id}`),
    ana('ya no está', 'GET', `${C}/{id}`),
    ana('el archivo tampoco', 'GET', '/api/chat/attachments/{file}/download'),

    { name: 'sin token: plantillas', path: '/api/chat/prompts' },
    ana('plantilla', 'POST', '/api/chat/prompts', { name: ' Resumen ', content: ' Resumí ' }, { save: { prompt: (r) => r.prompt.id } }),
    ana('plantilla vacía', 'POST', '/api/chat/prompts', { name: '' }),
    ana('cambiar la plantilla', 'PUT', '/api/chat/prompts/{prompt}', { name: 'Otra' }),
    ana('cambiar nada de la plantilla', 'PUT', '/api/chat/prompts/{prompt}', {}),
    ana('cambiar una plantilla que no existe', 'PUT', '/api/chat/prompts/nada', { name: 'x' }),
    beto('beto no borra la plantilla', 'DELETE', '/api/chat/prompts/{prompt}'),
    beto('beto no tiene plantillas', 'GET', '/api/chat/prompts'),
    ana('plantillas', 'GET', '/api/chat/prompts'),
    ana('borrar la plantilla', 'DELETE', '/api/chat/prompts/{prompt}'),
    ana('sin plantillas', 'GET', '/api/chat/prompts'),

    { name: 'sin token: memoria', path: '/api/chat/memory' },
    ana('recuerdo', 'POST', '/api/chat/memory', { content: ' Vive en Rosario ' }, { save: { memory: (r) => r.item.id } }),
    ana('recuerdo vacío', 'POST', '/api/chat/memory', { content: '' }),
    ana('cambiar el recuerdo', 'PUT', '/api/chat/memory/{memory}', { content: 'Vive en Córdoba ' }),
    ana('cambiar un recuerdo que no existe', 'PUT', '/api/chat/memory/nada', { content: 'x' }),
    beto('beto no borra el recuerdo', 'DELETE', '/api/chat/memory/{memory}'),
    beto('beto no tiene recuerdos', 'GET', '/api/chat/memory'),
    ana('memoria', 'GET', '/api/chat/memory'),
    ana('borrar el recuerdo', 'DELETE', '/api/chat/memory/{memory}'),
    ana('sin memoria', 'GET', '/api/chat/memory'),
  ],
};
