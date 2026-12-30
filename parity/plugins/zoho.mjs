const config = { region: ' eu ', clientId: 'cliente', clientSecret: 'secreto&=+ ñ', refreshToken: 'renovar' };
const token = (extra = {}) => ({ json: { access_token: 'corta', api_domain: 'https://www.zohoapis.eu', expires_in: 3600, ...extra } });
const call = (tool, args, ...replies) => ({ tool: `zoho_crm_${tool}`, args, replies: [token(), ...replies] });
const early = (tool, args) => ({ tool: `zoho_crm_${tool}`, args });
const leads = { module: 'Leads' };
const rows = { json: { data: [{ id: '1', Last_Name: 'Ñandú', Account_Name: { name: 'Acme', id: '2' }, Tag: [] }], info: { count: 1 } } };
const done = { json: { data: [{ code: 'SUCCESS', details: { id: '1' }, status: 'success' }] } };
const modules = { tool: 'zoho_crm_modules', args: {} };

export default {
  make: (m) => m.zohoPlugin(),
  config,
  cases: [
    { name: 'sin configurar', ...early('modules'), config: { ...config, refreshToken: ' ' } },
    { name: 'región que no existe', ...early('modules'), config: { ...config, region: 'XX' } },
    { name: 'herramienta desconocida', tool: 'nada' },

    { name: 'módulos', ...call('modules', {}, { json: { modules: [{ api_name: 'Leads', plural_label: 'Leads' }, { api_name: 'X', api_supported: false }, { api_name: 'Y', module_name: 'Ye' }, { api_name: 'Z' }] } }) },
    { name: 'módulos, ninguno', ...call('modules', {}, { json: {} }) },
    { name: 'módulos, muchos', ...call('modules', {}, { json: { modules: Array.from({ length: 300 }, (_, i) => ({ api_name: `Modulo${i}`, plural_label: 'x' })) } }) },
    { name: 'campos', ...call('fields', leads, { json: { fields: [{ api_name: 'Email', data_type: 'email', field_label: 'Correo' }, { api_name: 'X', data_type: 'text' }] } }) },
    { name: 'campos, ninguno', ...call('fields', leads, { json: {} }) },
    { name: 'campos sin módulo', ...early('fields', {}) },
    { name: 'registros', ...call('get_records', { ...leads, fields: 'Last_Name,Email', page: 2, perPage: 900 }, rows) },
    { name: 'registros sin campos', ...call('get_records', { ...leads, fields: '', perPage: -1 }, { status: 204 }) },
    { name: 'registros, montos enteros', ...call('get_records', leads, { text: '{"data":[{"Amount":1500.0,"Rate":0.5,"Big":[2.0]}]}' }) },
    { name: 'registros, muchos', ...call('get_records', leads, { json: { data: Array.from({ length: 100 }, (_, i) => ({ id: `${i}`, x: 'y'.repeat(50) })) } }) },
    { name: 'registros de un módulo inventado', ...early('get_records', { module: '../users' }) },
    { name: 'buscar por criterio', ...call('search', { ...leads, criteria: "((Last_Name:equals:O'Ñ a)and(City:starts_with:S&n))", email: 'a@b.c', fields: ['Email', 'Phone'] }, rows) },
    { name: 'buscar por palabra', ...call('search', { ...leads, criteria: '', word: 'a b*-_.~' }, { status: 204 }) },
    { name: 'buscar por correo', ...call('search', { ...leads, email: 'a+1@b.c', phone: '1' }, rows) },
    { name: 'buscar por teléfono', ...call('search', { ...leads, phone: 123 }, rows) },
    { name: 'buscar sin módulo', ...early('search', { word: 'x' }) },
    { name: 'registro', ...call('get_record', { ...leads, id: 1, fields: 'Email' }, rows) },
    { name: 'registro, respuesta sin datos', ...call('get_record', { ...leads, id: '1' }, { json: { info: 1 } }) },
    { name: 'registro, respuesta vacía', ...call('get_record', { ...leads, id: '1' }, { status: 204 }) },
    { name: 'borrar, respuesta vacía', ...call('delete', { ...leads, ids: ['1'] }, { status: 204 }) },
    { name: 'registro con un número inventado', ...early('get_record', { ...leads, id: '1/actions' }) },
    { name: 'consulta', ...call('coql', { query: " SELECT Stage, SUM(Amount) FROM Deals " }, { json: { data: [{ Stage: 'Won', 'SUM(Amount)': 10.5 }] } }) },
    { name: 'consulta vacía', ...early('coql', { query: ' ' }) },
    { name: 'consulta mal escrita', ...call('coql', { query: 'x' }, { status: 400, json: { code: 'SYNTAX_ERROR', message: '', status: 'error' } }) },
    { name: 'crear', ...call('create', { ...leads, records: '[{"Last_Name":"Ñ"}]' }, { ...done, status: 201 }) },
    { name: 'crear con una lista ya armada', ...call('create', { ...leads, records: [{ Last_Name: 'x' }] }, { json: { otra: 1 } }) },
    { name: 'crear sin lista', ...early('create', { ...leads, records: '{"a":1}' }) },
    { name: 'crear sin registros', ...early('create', leads) },
    { name: 'crear, JSON roto', ...early('create', { ...leads, records: '[{' }) },
    { name: 'cambiar', ...call('update', { ...leads, id: '1', record: '{"Email":"a@b.c"}' }, done) },
    { name: 'cambiar sin datos', ...early('update', { ...leads, id: '1', record: '' }) },
    { name: 'cambiar con un texto', ...early('update', { ...leads, id: '1', record: '"x"' }) },
    { name: 'cambiar, JSON roto', ...early('update', { ...leads, id: '1', record: 'x' }) },
    { name: 'cambiar sin número', ...early('update', { ...leads, record: '{}' }) },
    { name: 'borrar', ...call('delete', { ...leads, ids: '["1", 2]' }, done) },
    { name: 'borrar con un número inventado', ...early('delete', { ...leads, ids: ['1', 'x'] }) },
    { name: 'borrar sin números', ...early('delete', { ...leads, ids: '[]' }) },
    ...['leads', 'contacts', 'accounts', 'deals'].flatMap((t) => [{ name: `${t}`, ...call(t, { limit: 5 }, rows) }, { name: `${t} con texto`, ...call(t, { query: ' a b ' }, { status: 204 }) }]),

    { name: 'el token se guarda', steps: [modules, modules], replies: [token({ api_domain: 'https://www.zohoapis.eu/' }), { json: {} }, { json: {} }] },
    { name: 'un token por vencer no se usa', steps: [modules, modules], replies: [token({ expires_in: 60 }), { json: {} }, token({ access_token: 'otra' }), { json: {} }] },
    { name: 'un token sin duración vale una hora', steps: [modules, modules], replies: [token({ expires_in: undefined }), { json: {} }, { json: {} }] },
    { name: 'token rechazado, se renueva', steps: [modules, modules], replies: [token(), { status: 401, json: {} }, token({ access_token: 'otra' }), { json: {} }, { json: {} }] },
    { name: 'token rechazado dos veces', ...modules, replies: [token(), { status: 401, json: {} }, token({ access_token: 'otra' }), { status: 401, json: { code: 'INVALID_TOKEN' } }] },
    { name: 'token de otro sitio', ...modules, replies: [token({ api_domain: 'https://zohoapis.eu.malo.com' })] },
    { name: 'token de un sitio parecido', ...modules, replies: [token({ api_domain: 'https://malozohoapis.eu' })] },
    { name: 'token sin https', ...modules, replies: [token({ api_domain: 'http://www.zohoapis.eu' })] },
    { name: 'token sin sitio', ...modules, replies: [token({ api_domain: undefined })] },
    { name: 'token, falla', ...modules, replies: [{ json: { error: 'invalid_client' } }] },
    { name: 'token, falla sin motivo', ...modules, replies: [{ status: 500, json: {} }] },
    { name: 'token, falla sin JSON', ...modules, replies: [{ status: 502, text: '<html>' }] },
    { name: 'token sin conexión', ...modules, replies: [{ error: 'sin red' }] },
    ...[
      ['falla con mensaje', { status: 500, json: { message: 'm'.repeat(900) } }], ['falla con código', { status: 403, json: { code: 'NO_PERMISSION' } }], ['falla sin motivo', { status: 404, text: '' }], ['falla con estado 200', { json: { status: 'error', message: 'uno' } }],
      ['falla sin JSON', { status: 502, text: '<html>' }], ['respuesta vacía', { text: '' }], ['redirección', { status: 302, headers: { location: 'https://otro.com' } }], ['sin conexión', { error: 'sin red' }],
    ].map(([name, reply]) => ({ name, ...call('modules', {}, reply) })),
    ...['US', 'IN', 'AU', 'JP', 'CA', 'CN'].map((region) => ({ name: `región ${region}`, ...modules, config: { ...config, region }, replies: [token({ api_domain: 'https://www.zohoapis.com' }), { json: {} }] })),
  ],
};
