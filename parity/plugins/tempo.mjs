const range = { from: '2026-01-01', to: '2026-01-31' };
const plan = { id: 7, planItem: { type: 'ISSUE', id: 1001 }, assignee: { id: 'acc-1', type: 'USER' }, startDate: '2026-01-05', endDate: '2026-01-09', plannedSecondsPerDay: 27000, description: 'Migración ñ '.repeat(10), includeNonWorkingDays: true };
const old = { id: 8, planItem: { type: 'PROJECT', id: 5 }, assignee: { id: 'acc-2' }, startDate: '2026-01-05', secondsPerDay: 900 };
const call = (tool, args, ...replies) => ({ tool: `tempo_${tool}`, args, replies });
const day = (date, requiredSeconds, type) => ({ date, requiredSeconds, type });
const worklog = (n) => ({ startDate: `d${n}`, timeSpentSeconds: 600 * n, issue: { id: n }, author: { accountId: 'acc-1' }, description: n % 2 ? 'x'.repeat(70) : '' });
const create = { assigneeId: ' acc-1 ', planItemId: 1001, planItemType: 'issue', startDate: '2026-01-05', endDate: '2026-01-09', hoursPerDay: '7.5' };

export default {
  make: (m) => m.tempoPlugin(),
  config: { apiToken: ' ficha ' },
  cases: [
    { name: 'sin configurar', ...call('list_teams', {}), config: { apiToken: ' ' } },
    { name: 'herramienta desconocida', tool: 'nada' },

    { name: 'planes', ...call('get_plans', range, { json: { results: [plan, old, {}] } }) },
    { name: 'planes de una persona', ...call('get_plans', { ...range, assigneeId: 'a:b/c' }, { json: [plan] }) },
    { name: 'planes, ninguno', ...call('get_plans', range, { json: {} }) },
    { name: 'planes de una persona, ninguno', ...call('get_plans', { ...range, assigneeId: 'acc-1' }, { json: { results: [] } }) },
    { name: 'planes con una fecha mal escrita', ...call('get_plans', { from: '1/1/2026', to: '2026-01-31' }) },
    { name: 'planes sin fecha final', ...call('get_plans', { from: '2026-01-01' }) },
    { name: 'plan', ...call('get_plan', { id: 7 }, { json: plan }) },
    { name: 'plan casi vacío', ...call('get_plan', { id: 'a/b' }, { json: {} }) },
    { name: 'plan sin número', ...call('get_plan', {}) },
    { name: 'asignaciones', ...call('get_allocations', { ...range, planItemId: 1001, planItemType: ' issue ' }, { json: { results: [plan] } }) },
    { name: 'asignaciones, ninguna', ...call('get_allocations', { ...range, planItemId: '5', planItemType: 'PROJECT' }, { json: { results: [] } }) },
    { name: 'asignaciones de otro tipo', ...call('get_allocations', { ...range, planItemId: '5', planItemType: 'EPIC' }) },

    { name: 'crear', ...call('create_plan', { ...create, description: 'nota', includeNonWorkingDays: true }, { json: { id: 9 } }) },
    { name: 'crear para un recurso genérico', ...call('create_plan', { ...create, assigneeType: 'generic', hoursPerDay: 0.0001 }, { status: 204 }) },
    ...['assigneeId', 'planItemId', 'planItemType', 'startDate', 'endDate', 'hoursPerDay'].map((k) => ({ name: `crear sin ${k}`, ...call('create_plan', { ...create, [k]: undefined }) })),
    { name: 'crear con una persona vacía', ...call('create_plan', { ...create, assigneeId: ' ' }) },
    { name: 'crear con una fecha mal escrita', ...call('create_plan', { ...create, endDate: 'mañana' }) },
    { name: 'cambiar', ...call('update_plan', { id: 7, hoursPerDay: 4, endDate: '2026-01-12' }, { json: plan }, { json: { id: 7 } }) },
    { name: 'cambiar todo', ...call('update_plan', { id: '8', ...create, assigneeType: 'user', description: '', includeNonWorkingDays: false }, { json: old }, { status: 204 }) },
    { name: 'cambiar sin número', ...call('update_plan', { hoursPerDay: 4 }) },
    { name: 'cambiar uno que no existe', ...call('update_plan', { id: '8' }, { status: 404 }) },
    { name: 'borrar', ...call('delete_plan', { id: 7 }, { status: 204 }) },
    { name: 'borrar sin número', ...call('delete_plan', {}) },

    { name: 'capacidad', ...call('get_user_capacity', { ...range, accountId: 'acc-1' }, { json: { results: [day('2026-01-05', 28800, 'WORKING_DAY'), day('2026-01-06', 900), day('2026-01-07', 0, 'HOLIDAY'), {}] } }) },
    { name: 'capacidad sin días', ...call('get_user_capacity', { ...range, accountId: 'acc-1' }, { json: {} }) },
    { name: 'capacidad sin persona', ...call('get_user_capacity', range) },
    { name: 'capacidad del equipo', ...call('get_team_capacity', { ...range, teamId: 3 }, { json: { results: [{ member: { accountId: 'a' } }, { accountId: 'b' }, { member: { id: 'c' } }, { id: 'd' }, { id: 4 }, {}] } },
      { json: { results: [day('x', 3600)] } }, { json: { results: [day('x', 5400)] } }, { status: 403 }, { error: 'sin red' }) },
    { name: 'capacidad de un equipo grande', ...call('get_team_capacity', { ...range, teamId: 3 }, { json: { results: Array.from({ length: 45 }, (_, i) => ({ id: `p${i}` })) } }, ...Array.from({ length: 40 }, () => ({ json: { results: [day('x', 3600)] } }))) },
    { name: 'capacidad de un equipo vacío', ...call('get_team_capacity', { ...range, teamId: 3 }, { json: { results: [] } }) },
    { name: 'capacidad sin equipo', ...call('get_team_capacity', range) },

    { name: 'equipos', ...call('list_teams', {}, { json: { results: [{ id: 1, name: 'Pagos' }, {}] } }) },
    { name: 'equipos con filtro', ...call('list_teams', { query: ' PAG ' }, { json: { results: [{ id: 1, name: 'Pagos' }, { id: 2 }] } }) },
    { name: 'equipos, ninguno', ...call('list_teams', { query: 'zz' }, { json: { results: [{ id: 1, name: 'Pagos' }] } }) },
    { name: 'gente del equipo', ...call('get_team_members', { teamId: '3' }, { json: { results: [{ member: { accountId: 'a' } }, { member: { accountId: 'b' } }] } }) },
    { name: 'gente del equipo, nadie', ...call('get_team_members', { teamId: '3' }, { json: {} }) },
    { name: 'gente sin equipo', ...call('get_team_members', {}) },
    { name: 'cuentas', ...call('list_accounts', {}, { json: { results: [{ id: 1, key: 'K', name: 'Interna', status: 'OPEN' }, { id: 2 }, {}] } }) },
    { name: 'cuentas con filtro', ...call('list_accounts', { query: 'k int' }, { json: { results: [{ id: 1, key: 'K', name: 'Interna' }, { id: 2 }] } }) },
    { name: 'cuentas, ninguna', ...call('list_accounts', {}, { json: { results: [] } }) },
    { name: 'horas', ...call('get_worklogs', range, { json: { results: [worklog(1), worklog(2), {}] } }) },
    { name: 'horas de una persona', ...call('get_worklogs', { ...range, accountId: 'acc-1' }, { json: { results: Array.from({ length: 103 }, (_, i) => worklog(i)) } }) },
    { name: 'horas, ninguna', ...call('get_worklogs', range, { json: {} }) },
    { name: 'horas de una persona, ninguna', ...call('get_worklogs', { ...range, accountId: 'x' }, { json: {} }) },
    { name: 'esquemas', ...call('list_workload_schemes', {}, { json: { results: [{ id: 1, name: 'Común', defaultScheme: true }, {}] } }) },
    { name: 'esquemas, ninguno', ...call('list_workload_schemes', {}, { json: {} }) },
    ...[
      ['credencial rechazada', { status: 401 }], ['no existe', { status: 404 }], ['falla con lista', { status: 400, json: { errors: [{ message: 'uno' }, {}, null, { message: 'dos' }] } }], ['falla con mensaje', { status: 500, json: { errors: [], message: 'm'.repeat(600) } }],
      ['falla sin JSON', { status: 502, text: '<html>' }], ['redirección', { status: 302, headers: { location: 'https://otro.com' } }], ['sin conexión', { error: 'sin red' }], ['JSON roto', { text: '{"a":' }],
    ].map(([name, reply]) => ({ name, ...call('list_teams', {}, reply) })),
  ],
};
