const config = { baseUrl: 'https://Equipo.testmo.net/x?y=1', apiToken: ' ficha ' };
const writes = { ...config, allowWrites: true };
const call = (tool, args, ...replies) => ({ tool: `testmo_${tool}`, args, replies });
const write = (tool, args, ...replies) => ({ ...call(tool, args, ...replies), config: writes });
const page = (result, extra = {}) => ({ json: { page: 1, prev_page: null, next_page: 2, last_page: 4, per_page: 50, total: 41, result, ...extra } });
const row = { id: 5, name: 'Uno', key: 'K', milestone_id: 3, is_completed: false, created_at: '2026-01-01', closed_at: null, started_at: '', due_at: '2026-02-01', folder_id: 0, state_id: 4, status_id: 1, template_id: 2, has_automation: true,
  parent_id: 9, source_id: 8, email: 'a@b.c', is_active: true, is_admin: false };
const loose = [row, { id: 6, title: 't'.repeat(100), key: 'k'.repeat(70) }, { subject: 'Tema' }, {}];
const project = { projectId: ' 12 ' };
const lists = ['milestones', 'runs', 'cases', 'folders', 'automation_runs', 'automation_sources', 'sessions'];

export default {
  make: (m) => m.testmoPlugin(),
  config,
  optional: writes,
  cases: [
    { name: 'sin configurar', ...call('list_projects', {}), config: { baseUrl: 'https://a.com' } },
    ...['http://a.com', 'https://localhost', 'https://127.0.0.1', 'https://[::1]', 'nada'].map((baseUrl) => ({ name: `sitio ${baseUrl}`, ...call('list_projects', {}), config: { ...config, baseUrl } })),
    { name: 'herramienta desconocida', tool: 'nada' },

    { name: 'proyectos', ...call('list_projects', {}, page(loose)) },
    { name: 'proyectos, otra página', ...call('list_projects', { page: '3.7', perPage: 1000 }, page([row], { page: 3, last_page: null, total: null })) },
    { name: 'proyectos, página mal escrita', ...call('list_projects', { page: 0, perPage: 'x' }, { json: [row] }) },
    { name: 'proyectos, muchos', ...call('list_projects', {}, { json: { total: 250, result: Array.from({ length: 250 }, (_, i) => ({ id: i, name: `P${i}` })) } }) },
    { name: 'proyectos, ninguno', ...call('list_projects', {}, { json: {} }) },
    ...lists.flatMap((l) => [
      { name: `${l}`, ...call(`list_${l}`, project, page(loose)) }, { name: `${l}, ninguno`, ...call(`list_${l}`, project, { json: { result: [] } }) }, { name: `${l} sin proyecto`, ...call(`list_${l}`, { projectId: 'a/../1' }) },
    ]),
    { name: 'casos con filtros', ...call('list_cases', { ...project, folderId: 7, templateId: '2', createdAfter: '2026-01-01T00:00:00+03:00', createdBefore: ' b&c ', page: 2 }, page([row])) },
    { name: 'personas', ...call('list_users', {}, page(loose)) },
    { name: 'personas, ninguna', ...call('list_users', {}, { json: {} }) },
    { name: 'personas sin permiso', ...call('list_users', {}, { status: 403 }) },
    { name: 'proyecto', ...call('get_project', { projectId: 12 }, { json: { result: { id: 12, name: 'Ñ', vacío: {}, lista: [], n: [1.5, null] } } }) },
    { name: 'proyecto sin número', ...call('get_project', {}) },
    { name: 'corrida', ...call('get_run', { runId: '3' }, { json: { id: 3, notas: 'x'.repeat(7000) } }) },
    { name: 'corrida en una lista', ...call('get_run', { runId: '3' }, { json: { result: [{ id: 3 }] } }) },
    { name: 'corrida en una lista vacía', ...call('get_run', { runId: '3' }, { json: { result: [] } }) },
    { name: 'corrida sin número', ...call('get_run', { runId: '-3' }) },
    { name: 'corrida automática', ...call('get_automation_run', { runId: '3' }, { json: { result: { id: 3 } } }) },
    { name: 'corrida automática sin número', ...call('get_automation_run', {}) },
    { name: 'resultados', ...call('list_run_results', { runId: 3, statusId: 5, createdBy: 2, createdAfter: 'a', createdBefore: 'b', expands: 'issues,users' }, page([{ id: 1, test_id: 2, status_id: 5, elapsed: 30, created_at: 'd', note: 'n'.repeat(150) }, {}])) },
    { name: 'resultados, muchos', ...call('list_run_results', { runId: 3 }, { json: Array.from({ length: 201 }, (_, i) => ({ id: i })) }) },
    { name: 'resultados, ninguno', ...call('list_run_results', { runId: 3 }, { json: {} }) },
    { name: 'resultados sin corrida', ...call('list_run_results', {}) },

    ...['create_cases', 'update_cases', 'delete_cases', 'create_folders', 'update_folders', 'delete_folders'].map((t) => ({ name: `${t} sin permiso`, ...call(t, project), config: { ...config, allowWrites: 'true' } })),
    { name: 'crear casos', ...write('create_cases', { ...project, cases: [{ name: ' Uno ', folderId: '7', templateId: 2, stateId: 1, estimate: 60, tags: 'a, b,,', issues: ['4', 'x', 5], automationLinks: [6] }, { name: 'Dos', folderId: null, tags: [' c ', ''], issues: '7,8' }] },
      { json: { result: [{ id: 101 }, {}, { id: 102 }] } }) },
    { name: 'crear casos, respuesta vacía', ...write('create_cases', { ...project, cases: [{ name: 'x' }] }, { status: 204 }) },
    { name: 'crear casos sin lista', ...write('create_cases', { ...project, cases: 'x' }) },
    { name: 'crear casos de más', ...write('create_cases', { ...project, cases: Array(101).fill({ name: 'x' }) }) },
    { name: 'crear casos sin nombre', ...write('create_cases', { ...project, cases: [{ name: 'x' }, null] }) },
    { name: 'crear casos sin proyecto', ...write('create_cases', { cases: [{ name: 'x' }] }) },
    { name: 'cambiar casos', ...write('update_cases', { ...project, ids: ['1', 2, 'x', -3, 4.5], name: 'N', folderId: 3, stateId: 4, statusId: 5, estimate: '', tags: [], issues: [1], automationLinks: '2' }, { json: {} }) },
    { name: 'cambiar casos sin cambios', ...write('update_cases', { ...project, ids: 1 }) },
    { name: 'cambiar casos sin números', ...write('update_cases', { ...project, name: 'x' }) },
    { name: 'cambiar casos de más', ...write('update_cases', { ...project, name: 'x', ids: Array.from({ length: 101 }, (_, i) => i + 1) }) },
    { name: 'borrar casos', ...write('delete_cases', { ...project, ids: '1, 2' }, { status: 204 }) },
    { name: 'borrar casos sin números', ...write('delete_cases', { ...project, ids: 'todos' }) },
    { name: 'crear carpetas', ...write('create_folders', { ...project, folders: [{ name: 'A', parentId: 1, docs: 'd', displayOrder: '2' }, { name: 'B' }] }, { json: [{ id: 1 }, { id: 2 }] }) },
    { name: 'crear carpetas sin lista', ...write('create_folders', { ...project, folders: [] }) },
    { name: 'crear carpetas de más', ...write('create_folders', { ...project, folders: Array(101).fill({ name: 'x' }) }) },
    { name: 'crear carpetas sin nombre', ...write('create_folders', { ...project, folders: [{ name: ' ' }] }) },
    { name: 'cambiar carpetas', ...write('update_folders', { ...project, ids: [1], name: 'N', parentId: 2, docs: 'd' }, { json: {} }) },
    { name: 'cambiar carpetas sin cambios', ...write('update_folders', { ...project, ids: [1] }) },
    { name: 'borrar carpetas', ...write('delete_folders', { ...project, ids: [3] }, { status: 204 }) },
    ...[
      ['credencial rechazada', { status: 401 }], ['no existe', { status: 404 }], ['falla con campos', { status: 422, json: { message: 'x', errors: { name: ['uno', 'dos'], docs: 'tres' } } }], ['falla con una lista', { status: 422, json: { errors: ['uno', 'dos'] } }],
      ['falla con detalle', { status: 400, json: { errors: {}, error: { message: 'uno' } } }], ['falla con mensaje', { status: 500, json: { message: 'm'.repeat(600) } }], ['falla sin JSON', { status: 502, text: '<html>' }],
      ['redirección', { status: 302, headers: { location: 'https://otro.com' } }], ['sin conexión', { error: 'sin red' }], ['JSON roto', { text: '{"a":' }],
    ].map(([name, reply]) => ({ name, ...write('delete_cases', { ...project, ids: [1] }, reply) })),
  ],
};
