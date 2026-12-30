const config = { baseUrl: 'https://Equipo.atlassian.net/jira/x?y=1', email: ' ana@example.com ', apiToken: 'ficha' };
const adf = { type: 'doc', content: [{ type: 'heading', content: [{ type: 'text', text: 'Título' }] }, { type: 'paragraph', content: [{ type: 'text', text: 'uno' }, { type: 'hardBreak' }, { type: 'text', text: 'dos' }] },
  { type: 'bulletList', content: [{ type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: 'x' }] }] }] }] };
const catalog = [
  { id: 'summary', name: 'Summary', schema: { type: 'string' } }, { id: 'description', name: 'Description', schema: { type: 'string' } }, { id: 'status', name: 'Status' }, { name: 'sin id' }, null,
  { id: 'labels', name: 'Labels', schema: { type: 'array', items: 'string' } }, { id: 'priority', name: 'Priority', schema: { type: 'priority' } }, { id: 'assignee', name: 'Assignee', schema: { type: 'user' } },
  { id: 'components', name: 'Components', schema: { type: 'array', items: 'component' } }, { id: 'project', name: 'Project', schema: { type: 'project' } }, { id: 'duedate', schema: { type: 'date' } },
  { id: 'customfield_1', name: 'Story Points Global', schema: { type: 'number', custom: 'x:float' } }, { id: 'customfield_2', name: 'Módulo', schema: { type: 'option', custom: 'x:select' } },
  { id: 'customfield_3', name: 'Notas', schema: { type: 'string', custom: 'x:textarea' } }, { id: 'customfield_4', name: 'Áreas', schema: { type: 'array', items: 'option' } }, { id: 'customfield_5', name: 'Cascada', schema: { type: 'option-with-child' } },
];
const issue = (n, fields = {}) => ({ id: `${n}`, key: `ABC-${n}`, fields });
const full = issue(1, { summary: 'Falla ñ', status: { name: 'Open' }, issuetype: { name: 'Bug' }, assignee: { displayName: 'Ana' }, priority: { name: 'High' }, reporter: { displayName: 'Beto' } });
const many = (from, n) => Array.from({ length: n }, (_, i) => issue(from + i, { summary: `s${from + i}` }));
const search = (args, ...replies) => ({ tool: 'jira_search', args: { jql: 'project = ABC', ...args }, replies });
const update = (args, ...replies) => ({ tool: 'jira_update_issue', args: { issueKey: 'ABC-1', ...args }, replies });
const created = { displayName: 'Ana' };
const desk = (n) => ({ id: `${n}`, projectKey: `P${n}`, projectName: `Mesa ${n}` });
const jsm = (tool, args, ...replies) => ({ tool: `jsm_${tool}`, args, replies });

export default {
  make: (m) => m.jiraPlugin(),
  config,
  cases: [
    { name: 'sin configurar', tool: 'jira_search', args: { jql: 'x' }, config: { baseUrl: 'https://a.com', email: 'a' } },
    { name: 'sitio sin https', tool: 'jira_search', args: { jql: 'x' }, config: { ...config, baseUrl: 'http://a.com' } },
    { name: 'sitio de metadatos', tool: 'jsm_list_queues', args: {}, config: { ...config, baseUrl: 'https://169.254.169.254' } },
    { name: 'sitio ilegible', tool: 'jira_search', args: { jql: 'x' }, config: { ...config, baseUrl: 'nada' } },
    { name: 'herramienta desconocida', tool: 'nada' },
    { name: 'herramienta de servicio desconocida', tool: 'jsm_nada' },

    { name: 'buscar', ...search({}, { json: { issues: [full, issue(2), { key: 'ABC-3' }], isLast: true } }) },
    { name: 'buscar sin consulta', tool: 'jira_search', args: { jql: ' ' } },
    { name: 'buscar sin resultados', ...search({}, { json: {} }) },
    { name: 'buscar más allá del final', ...search({ startAt: 50 }, { json: { issues: many(1, 3) } }) },
    { name: 'buscar en varias páginas', ...search({ maxResults: 999, startAt: '10' }, { json: { issues: many(1, 100), nextPageToken: 'p2' } }, { json: { issues: many(101, 100), nextPageToken: 'p3' } }, { json: { issues: many(201, 10), nextPageToken: 'p4' } }) },
    { name: 'buscar, la última página trae marca', ...search({ maxResults: 150 }, { json: { issues: many(1, 100), nextPageToken: 'p2', isLast: true } }) },
    { name: 'buscar, página vacía', ...search({ maxResults: 150 }, { json: { issues: many(1, 100), nextPageToken: 'p2' } }, { json: { issues: [], nextPageToken: 'p3' } }) },
    { name: 'buscar en una instalación propia', ...search({ maxResults: 150 }, { status: 404 }, { json: { issues: many(1, 100), total: 120 } }, { json: { issues: many(101, 20), total: 120 } }) },
    { name: 'buscar en una instalación propia, 400 y sin total', ...search({ maxResults: 2 }, { status: 400, text: 'x' }, { json: { issues: many(1, 2) } }) },
    { name: 'buscar en una instalación propia, total justo', ...search({ maxResults: 150 }, { status: 404 }, { json: { issues: many(1, 100), total: 100 } }) },
    { name: 'buscar, consulta mal escrita', ...search({}, { status: 400, json: { errorMessages: ['Error in the JQL Query'] } }) },
    { name: 'buscar, falla en la segunda página', ...search({ maxResults: 150 }, { json: { issues: many(1, 100), nextPageToken: 'p2' } }, { status: 404 }) },
    { name: 'buscar con columnas', ...search({ fields: ['Status', ' story points global ', 'customfield_2', 'Inventado', '', 'status'] }, { json: catalog }, { json: { issues: [issue(1, { status: { name: 'Open' }, customfield_1: 5, customfield_2: { value: 'Pagos' } }), issue(2, { customfield_1: 0, status: null })] } }) },
    { name: 'buscar con columnas en un texto', ...search({ fields: 'Status, Assignee' }, { json: catalog }, { json: { issues: [full] } }) },
    { name: 'buscar con columnas que no existen', ...search({ fields: ['Nada'], startAt: 1 }, { json: {} }, { json: { issues: [full, full] } }) },

    { name: 'detalle', tool: 'jira_get_issue', args: { issueKey: ' ABC-1 ' }, replies: [{ json: { ...full, names: { customfield_1: 'Story Points Global', customfield_2: 'módulo', customfield_3: 'Área', customfield_4: 'zeta', customfield_5: 'Zeta', customfield_6: 'area', customfield_7: '_x', customfield_8: '1 número', customfield_9: '(p)' },
      fields: { ...full.fields, description: adf, labels: ['a', 'b'], updated: '2026-01-01T10:00:00.000+0000', created: 'x', comment: { total: 3 }, customfield_1: 3.5, customfield_2: [{ value: 'Pagos' }, null, { name: 'Sprint 1' }], customfield_3: adf,
        customfield_4: { displayName: 'Ana' }, customfield_5: { emailAddress: 'a@b.c' }, customfield_6: { raro: 'x'.repeat(300) }, customfield_7: { content: [] }, customfield_8: false, customfield_9: 'p', customfield_10: [], customfield_11: '', customfield_12: null, customfield_13: { type: 'doc' } } } }] },
    { name: 'detalle casi vacío', tool: 'jira_get_issue', args: { issueKey: 'a/b' }, replies: [{ json: { key: 'ABC-9' } }] },
    { name: 'detalle, texto de instalación propia', tool: 'jira_get_issue', args: { issueKey: 'ABC-9' }, replies: [{ json: issue(9, { description: ' texto\ncomún ', labels: [], comment: { total: 0 } }) }] },
    { name: 'detalle sin clave', tool: 'jira_get_issue' },

    { name: 'comentarios', tool: 'jira_get_comments', args: { issueKey: 'ABC-1', maxResults: 2.9, startAt: '4' }, replies: [{ json: { total: 9, comments: [
      { author: created, created: 'd1', updated: 'd2', body: adf }, { author: { emailAddress: 'b@c.d' }, created: 'd1', updated: 'd1', body: 'texto' }, { body: null }] } }] },
    { name: 'comentarios, todos', tool: 'jira_get_comments', args: { issueKey: 'ABC-1', maxResults: 500, startAt: -3 }, replies: [{ json: { comments: [{ created: 'd', body: 'x' }] } }] },
    { name: 'comentarios, ninguno', tool: 'jira_get_comments', args: { issueKey: 'ABC-1', maxResults: 0 }, replies: [{ json: {} }] },
    { name: 'comentarios, más allá del final', tool: 'jira_get_comments', args: { issueKey: 'ABC-1', startAt: 7, maxResults: null }, replies: [{ json: { comments: [], total: 2 } }] },
    { name: 'comentarios sin clave', tool: 'jira_get_comments' },

    { name: 'proyectos', tool: 'jira_list_projects', args: { query: ' a b ' }, replies: [{ json: { values: [{ key: 'AB', name: 'A B' }] } }] },
    { name: 'proyectos, ninguno', tool: 'jira_list_projects', replies: [{ json: {} }] },
    { name: 'proyectos, JSON roto', tool: 'jira_list_projects', replies: [{ text: '{"values":' }] },
    { name: 'proyectos en una instalación propia', tool: 'jira_list_projects', args: { query: 'VEN' }, replies: [{ status: 404 }, { json: [{ key: 'V', name: 'Ventas' }, { key: 'X', name: 'Otro' }] }] },
    { name: 'proyectos, falla dos veces', tool: 'jira_list_projects', replies: [{ status: 401 }, { status: 401 }] },

    { name: 'crear', tool: 'jira_create_issue', args: { projectKey: 'ABC', issueType: 'Task', summary: ' Título ', description: 'uno\n\ndos' }, replies: [{ status: 201, json: { key: 'ABC-7' } }] },
    { name: 'crear sin descripción', tool: 'jira_create_issue', args: { projectKey: 'ABC', issueType: 'Task', summary: 'x', description: ' ' }, replies: [{ status: 201, text: '' }] },
    { name: 'crear sin tipo', tool: 'jira_create_issue', args: { projectKey: 'ABC', summary: 'x' } },
    { name: 'crear, falta un campo', tool: 'jira_create_issue', args: { projectKey: 'ABC', issueType: 'Task', summary: 'x' }, replies: [{ status: 400, json: { errorMessages: [], errors: { priority: 'Priority is required.' } } }] },

    { name: 'editar', ...update({ summary: 'Nuevo', description: 'a\nb', fields: { 'Story Points Global': '5', labels: ['x', 7], Priority: 'High', assignee: 'acc-1', components: 'Web', Project: 'ABC', duedate: '2026-01-02', ' módulo ': 'Pagos',
      Notas: 'n', 'Áreas': ['a', { id: '3' }, null], Cascada: 'c' } }, { json: catalog }, { status: 204 }) },
    { name: 'editar con valores ya armados', ...update({ fields: { 'Story Points Global': 'mucho', labels: 'uno', priority: { id: '2' }, 'Módulo': ['a'], Status: true, Notas: null } }, { json: catalog }, { status: 204 }) },
    { name: 'editar un campo que no existe', ...update({ fields: { Nada: 1, 'Otro más': 2, summary: 'x' } }, { json: catalog }) },
    { name: 'editar sin cambios', ...update({}) },
    { name: 'editar sin clave', tool: 'jira_update_issue', args: { summary: 'x' } },
    { name: 'editar, no está en la pantalla', ...update({ summary: 'x' }, { json: catalog }, { status: 400, json: { errors: { summary: "Field 'summary' cannot be set. It is not on the appropriate screen, or unknown." } } }) },
    { name: 'editar, otra falla', ...update({ summary: 'x' }, { json: catalog }, { status: 500 }) },

    { name: 'comentar', tool: 'jira_add_comment', args: { issueKey: 'ABC-1', body: 'hola\nñ' }, replies: [{ status: 201, json: { id: '1' } }] },
    { name: 'comentar sin texto', tool: 'jira_add_comment', args: { issueKey: 'ABC-1', body: ' ' } },

    { name: 'mover', tool: 'jira_transition_issue', args: { issueKey: 'ABC-1', transition: 'DONE' }, replies: [{ json: { transitions: [{ id: '1', name: 'Start' }, { id: '2', name: 'Finish', to: { name: 'Done' } }] } }, { status: 204 }] },
    { name: 'mover a un estado que no hay', tool: 'jira_transition_issue', args: { issueKey: 'ABC-1', transition: 'x' }, replies: [{ json: { transitions: [{ id: '1', name: 'Start' }, { id: '2' }, { id: '3', name: 'End' }] } }] },
    { name: 'mover sin opciones', tool: 'jira_transition_issue', args: { issueKey: 'ABC-1', transition: 'x' }, replies: [{ json: {} }] },
    { name: 'mover sin destino', tool: 'jira_transition_issue', args: { issueKey: 'ABC-1' } },

    { name: 'mesas', ...jsm('list_service_desks', {}, { json: { values: [desk(1), { id: '2' }], isLastPage: true } }) },
    { name: 'mesas en varias páginas', ...jsm('list_service_desks', { maxResults: '70' }, { json: { values: Array.from({ length: 50 }, (_, i) => desk(i)) } }, { json: { values: Array.from({ length: 30 }, (_, i) => desk(50 + i)) } }) },
    { name: 'mesas, ninguna', ...jsm('list_service_desks', { maxResults: -1 }, { json: {} }) },
    { name: 'mesas sin permiso', ...jsm('list_service_desks', {}, { status: 403 }) },
    { name: 'mesas sin conexión', ...jsm('list_service_desks', {}, { error: 'sin red' }) },
    { name: 'tipos de pedido', ...jsm('list_request_types', { serviceDeskId: 1 }, { json: { values: [{ id: '5', name: 'Acceso', description: 'Pedir acceso' }, { id: '6' }], isLastPage: true } }) },
    { name: 'tipos de pedido, ninguno', ...jsm('list_request_types', { serviceDeskId: 'a/b' }, { json: { values: [] } }) },
    { name: 'tipos de pedido sin mesa', ...jsm('list_request_types', {}) },
    { name: 'pedidos', ...jsm('list_requests', { serviceDeskId: 1, requestTypeId: '5', searchTerm: 'a b&ñ', requestStatus: 'OPEN_REQUESTS', requestOwnership: 'OWNED_REQUESTS', maxResults: 0.5 }, { json: { isLastPage: true, values: [
      { issueKey: 'S-1', currentStatus: { status: 'Open' }, reporter: { displayName: 'Ana' }, createdDate: { friendly: 'Hoy' }, requestFieldValues: [{ fieldId: 'x' }, { fieldId: 'summary', value: 'No anda' }] },
      { issueKey: 'S-2', reporter: { emailAddress: 'b@c.d' }, createdDate: { jira: '2026' } }, { issueKey: 'S-3', requestFieldValues: [{ fieldId: 'summary' }] }] } }) },
    { name: 'pedidos, ninguno', ...jsm('list_requests', { maxResults: 900 }, { json: { values: [] } }) },
    { name: 'pedido', ...jsm('get_request', { issueKey: 'S-1' }, { json: { issueKey: 'S-1', currentStatus: { status: 'Open' }, requestType: { name: 'Acceso' }, serviceDesk: { projectName: 'Mesa' }, reporter: { displayName: 'Ana' }, createdDate: { friendly: 'Hoy' }, _links: { web: 'https://w/1' },
      requestFieldValues: [{ fieldId: 'summary', value: 'No anda' }, { fieldId: 'a', label: 'Área', value: 'TI' }, { fieldId: 'b', value: [{ id: 1.5 }] }, { fieldId: 'c', label: 'Vacío', value: '' }] } }) },
    { name: 'pedido casi vacío', ...jsm('get_request', { issueKey: 'S 1' }, { json: { serviceDesk: { projectKey: 'K' }, reporter: { emailAddress: 'a@b.c' }, createdDate: { jira: '2026' } } }) },
    { name: 'pedido sin clave', ...jsm('get_request', {}) },
    { name: 'plazos', ...jsm('get_request_sla', { issueKey: 'S-1' }, { json: { values: [
      { name: 'Respuesta', ongoingCycle: { breached: true, remainingTime: { friendly: '-1h' }, goalDuration: { friendly: '4h' } } }, { name: 'Cierre', completedCycles: [{ breached: true }, { breached: false, goalDuration: { friendly: '8h' } }] }, {}, { completedCycles: [] }] } }) },
    { name: 'plazos, ninguno', ...jsm('get_request_sla', { issueKey: 'S-1' }, { json: {} }) },
    { name: 'plazos sin clave', ...jsm('get_request_sla', {}) },
    { name: 'colas', ...jsm('list_queues', { serviceDeskId: '1' }, { json: { values: [{ id: '3', name: 'Abiertos', issueCount: 4 }, { id: '4' }], isLastPage: true } }) },
    { name: 'colas, ninguna', ...jsm('list_queues', { serviceDeskId: '1' }, { json: {} }) },
    { name: 'colas sin permiso', ...jsm('list_queues', { serviceDeskId: '1' }, { status: 401 }) },
    { name: 'colas sin mesa', ...jsm('list_queues', {}) },
    { name: 'pedidos de una cola', ...jsm('get_queue_issues', { serviceDeskId: '1', queueId: '3' }, { json: { values: [issue(1, { summary: 'x', status: { name: 'Open' } }), { key: 'S-2' }], isLastPage: true } }) },
    { name: 'cola vacía', ...jsm('get_queue_issues', { serviceDeskId: '1', queueId: '3' }, { json: {} }) },
    { name: 'cola que no existe', ...jsm('get_queue_issues', { serviceDeskId: '1', queueId: '3' }, { status: 404 }) },
    { name: 'cola sin número', ...jsm('get_queue_issues', { serviceDeskId: '1' }) },
    { name: 'organizaciones', ...jsm('list_organizations', {}, { json: { values: [{ id: '1', name: 'Acme' }, { id: '2' }], isLastPage: true } }) },
    { name: 'organizaciones de una mesa', ...jsm('list_organizations', { serviceDeskId: '1' }, { json: { values: [{ id: '1', name: 'Acme' }], isLastPage: true } }) },
    { name: 'organizaciones, ninguna', ...jsm('list_organizations', {}, { json: {} }) },
    { name: 'crear pedido', ...jsm('create_request', { serviceDeskId: 1, requestTypeId: 5, summary: 'x', description: ' d ', raiseOnBehalfOf: 'a@b.c' }, { status: 201, json: { issueKey: 'S-9', _links: { web: 'https://w/9' } } }) },
    { name: 'crear pedido, respuesta vacía', ...jsm('create_request', { serviceDeskId: 1, requestTypeId: 5, summary: 'x' }, { status: 201, json: {} }) },
    { name: 'crear pedido sin tipo', ...jsm('create_request', { serviceDeskId: 1, summary: 'x' }) },
    { name: 'comentar pedido', ...jsm('add_request_comment', { issueKey: 'S-1', body: 'hola' }, { status: 201, json: {} }) },
    { name: 'comentar pedido por dentro', ...jsm('add_request_comment', { issueKey: 'S-1', body: 'hola', public: false }, { status: 201, json: {} }) },
    { name: 'comentar pedido sin texto', ...jsm('add_request_comment', { issueKey: 'S-1' }) },
    ...[
      ['credencial rechazada', { status: 401 }], ['falla con mensaje', { status: 500, json: { message: 'm'.repeat(600) } }], ['falla sin JSON', { status: 502, text: '<html>' }],
      ['redirección', { status: 302, headers: { location: 'https://otro.com' } }], ['sin conexión', { error: 'sin red' }],
    ].map(([name, reply]) => ({ name, tool: 'jira_get_issue', args: { issueKey: 'ABC-1' }, replies: [reply] })),
  ],
};
