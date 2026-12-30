const config = { url: 'http://Odoo.example.com:8069/web?debug=1', db: ' base ', username: 'ana', apiKey: 'clave' };
const result = (value) => ({ json: { jsonrpc: '2.0', id: null, result: value } });
const call = (tool, args, ...replies) => ({ tool: `odoo_${tool}`, args, replies: [result(7), ...replies] });
const early = (tool, args) => ({ tool: `odoo_${tool}`, args });
const lead = { model: 'crm.lead' };
const record = { id: 1, name: 'Ñandú', stage_id: [3, 'Nuevo'], user_id: false, expected_revenue: 0.5, tag_ids: [1, 2], email_from: null, is_company: true };
const count = { tool: 'odoo_search_count', args: { model: 'x' } };
const searches = ['crm_leads', 'contacts', 'sale_orders', 'invoices', 'products', 'project_tasks', 'employees'];

export default {
  make: (m) => m.odooPlugin(),
  config,
  cases: [
    { name: 'sin configurar', ...early('list_models'), config: { ...config, apiKey: ' ' } },
    ...['ftp://a.com', 'https://localhost', 'https://x.localhost', 'https://127.0.0.1', 'https://169.254.169.254', 'https://0.0.0.0', 'https://[::1]', 'nada'].map((url) => ({ name: `dirección ${url}`, ...early('list_models'), config: { ...config, url } })),
    { name: 'herramienta desconocida', tool: 'nada' },

    { name: 'modelos', ...call('list_models', {}, result([{ model: 'crm.lead', name: 'Lead' }, { model: 'res.partner', name: 'Contact' }])) },
    { name: 'modelos con filtro', ...call('list_models', { query: ' crm ', limit: 500 }, result([])) },
    { name: 'campos', ...call('fields', { model: ' crm.lead ' }, result({ name: { string: 'Nombre', type: 'char', required: true }, x: { type: 'many2one' } })) },
    { name: 'campos, muchos', ...call('fields', lead, result(Object.fromEntries(Array.from({ length: 300 }, (_, i) => [`campo_${i}`, { type: 'char', string: 'x' }])))) },
    { name: 'campos sin modelo', ...early('fields', {}) },
    { name: 'leer', ...call('search_read', { ...lead, domain: '[["name","ilike","ñ"]]', fields: '["name"]', limit: '5' }, result([record])) },
    { name: 'leer con todo armado', ...call('search_read', { ...lead, domain: [['a', '=', 1]], fields: ['name'], limit: -1 }, result([])) },
    { name: 'leer sin filtros', ...call('search_read', lead, result([])) },
    { name: 'leer, montos enteros', ...call('search_read', { ...lead, domain: '', fields: null }, { text: '{"result":[{"amount":1500.0,"rate":0.1,"lines":[{"qty":2.0}]}]}' }) },
    { name: 'leer, muchos', ...call('search_read', lead, result(Array.from({ length: 100 }, (_, i) => ({ id: i, x: 'y'.repeat(50) })))) },
    { name: 'leer, filtro roto', ...early('search_read', { ...lead, domain: '[(' }) },
    { name: 'leer, campos rotos', ...early('search_read', { ...lead, fields: 'name,email' }) },
    { name: 'leer sin modelo', ...early('search_read', {}) },
    { name: 'crear', ...call('create', { ...lead, values: '{"name":"Ñ"}' }, result(12)) },
    { name: 'crear con valores ya armados', ...call('create', { ...lead, values: { name: 'x' } }, result([12, 13])) },
    { name: 'crear sin valores', ...early('create', lead) },
    { name: 'crear, valores rotos', ...early('create', { ...lead, values: '{' }) },
    { name: 'cambiar', ...call('write', { ...lead, ids: '[12, 15]', values: '{"name":"x"}' }, result(true)) },
    { name: 'cambiar sin números', ...early('write', { ...lead, ids: '[]', values: '{"name":"x"}' }) },
    { name: 'cambiar sin valores', ...early('write', { ...lead, ids: [1] }) },
    { name: 'cambiar, números rotos', ...early('write', { ...lead, ids: '1,2', values: '{}' }) },
    { name: 'borrar', ...call('unlink', { ...lead, ids: [12] }, result(true)) },
    { name: 'borrar sin lista', ...early('unlink', { ...lead, ids: 12 }) },
    { name: 'borrar sin modelo', ...early('unlink', { ids: [12] }) },
    { name: 'sumar', ...call('read_group', { model: 'account.move', domain: '[["state","=","posted"]]', groupby: '["currency_id"]', aggregates: '["amount_total:sum"]' }, { text: '{"result":[{"currency_id":[1,"USD"],"amount_total":1200.0,"__count":3}]}' }) },
    { name: 'sumar todo', ...call('read_group', { model: 'account.move' }, result([])) },
    { name: 'sumar sin modelo', ...early('read_group', {}) },
    { name: 'contar', ...call('search_count', { model: 'res.partner', domain: [['customer_rank', '>', 0]] }, result(1234)) },
    { name: 'contar sin modelo', ...early('search_count', {}) },
    ...searches.flatMap((t) => [{ name: `${t}`, ...call(t, {}, result([{ ...record, id: 1 }, { id: 2, name: 'Dos' }])) }, { name: `${t} con texto`, ...call(t, { query: ' a b ', limit: 3 }, result([])) }]),
    { name: 'buscar, valores raros', ...call('invoices', {}, { text: '{"result":[{"id":1,"name":"","partner_id":[1,2],"state":["a","b","c"],"amount_total":99.0,"move_type":true}]}' }) },

    { name: 'la sesión se guarda', steps: [count, count], replies: [result(7), result(1), result(2)] },
    { name: 'credencial rechazada', ...count, replies: [result(false)] },
    { name: 'credencial rechazada, no se guarda', steps: [count, count], replies: [result(false), result(7), result(2)] },
    { name: 'usuario ilegible', ...count, replies: [result('7')] },
    ...[
      ['falla con detalle', { json: { error: { message: 'Odoo Server Error', data: { message: 'd'.repeat(900) } } } }], ['falla con mensaje', { json: { error: { message: 'uno', data: {} } } }], ['falla sin motivo', { status: 500, json: { error: { code: 200 } } }],
      ['falla sin JSON', { status: 502, text: '<html>' }], ['respuesta vacía', { text: '' }], ['redirección', { status: 302, headers: { location: 'https://otro.com' } }], ['sin conexión', { error: 'sin red' }],
    ].flatMap(([name, reply]) => [{ name, ...call('search_count', { model: 'x' }, reply) }, { name: `${name}, al entrar`, ...count, replies: [reply] }]),
  ],
};
