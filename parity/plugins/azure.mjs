const id = (n) => `${String(n).repeat(8)}-0000-4000-8000-00000000000a`;
const config = { tenantId: id(1), clientId: id(2), clientSecret: 'se&cr=eto ñ', subscriptionId: id(3), workspaceId: id(4) };
const token = (name = 'ficha-1', expires_in = 3599) => ({ json: { access_token: name, expires_in, token_type: 'Bearer' } });
const list = { tool: 'azure_list_subscriptions', args: {} };
const subs = { json: { value: [{ subscriptionId: id(3), displayName: 'Producción', state: 'Enabled' }, { subscriptionId: 'x' }, {}] } };
const resourceId = `/subscriptions/${id(3)}/resourceGroups/rg/providers/Microsoft.Sql/servers/s1/databases/d_1`;
const columns = [{ name: 'Cost', type: 'Number' }, { name: 'ServiceName' }, { name: 'Currency' }];
const spent = { json: { properties: { columns, rows: [[12.5, 'SQL', 'USD'], [100, 'Storage'], [1234567.891, null, 'USD']] } } };
const cost = (args, reply = spent) => ({ tool: 'azure_cost_by_service', args, replies: [token(), reply] });
const metrics = { tool: 'azure_metrics_query', args: { resourceId, metricNames: 'cpu_percent, storage' } };
const logs = { json: { tables: [{ name: 'PrimaryResult', columns: [{ name: 'Time' }, { name: 'n' }, { name: 'extra' }], rows: [['2026-01-01', 1.5, null], ['x']] }] } };

export default {
  make: (m) => m.azurePlugin(),
  config,
  cases: [
    { name: 'sin configurar', ...list, config: {} },
    { name: 'inquilino que cambia la ruta', ...list, config: { ...config, tenantId: '../otro' } },
    { name: 'sin clave', ...list, config: { ...config, clientSecret: ' ' } },
    { name: 'nube desconocida', ...list, config: { ...config, cloud: 'https://otra.com' } },
    { name: 'herramienta desconocida', tool: 'nada' },

    { name: 'suscripciones', ...list, replies: [token(), subs] },
    { name: 'suscripciones, ninguna', ...list, config: { ...config, cloud: '' }, replies: [token(), { json: {} }] },
    ...['AzureUSGovernment', 'AzureChinaCloud'].map((cloud) => ({ name: `nube ${cloud}`, config: { ...config, cloud }, replies: [token(), subs, token('ficha-2'), logs], steps: [list, { tool: 'azure_logs_query', args: { query: 'x' } }] })),

    { name: 'inventario', tool: 'azure_resource_graph_query', args: { query: ' Resources | take 2 ' }, replies: [token(), { json: { count: 7, data: [{ name: 'a', sku: null, n: 2.0, tags: {}, zones: [] }] } }] },
    { name: 'inventario de otras suscripciones', tool: 'azure_resource_graph_query', args: { query: 'R', subscriptions: `["${id(5)}"," ${id(6)} "]` }, replies: [token(), { json: { data: [] } }] },
    { name: 'inventario sin consulta', tool: 'azure_resource_graph_query' },
    { name: 'inventario sin suscripción', tool: 'azure_resource_graph_query', args: { query: 'R' }, config: { ...config, subscriptionId: '' } },
    { name: 'inventario, suscripciones que no son JSON', tool: 'azure_resource_graph_query', args: { query: 'R', subscriptions: id(5) } },
    { name: 'inventario, suscripciones vacías', tool: 'azure_resource_graph_query', args: { query: 'R', subscriptions: '[]' } },
    { name: 'inventario, suscripción inválida', tool: 'azure_resource_graph_query', args: { query: 'R', subscriptions: '["../x"]' } },

    { name: 'espacios de logs', tool: 'azure_list_log_analytics_workspaces', replies: [token(), { json: { data: [{ name: 'w', resourceGroup: 'rg', location: 'eastus', workspaceId: id(4) }, {}] } }] },
    { name: 'espacios de logs, ninguno', tool: 'azure_list_log_analytics_workspaces', args: { subscriptions: `["${id(5)}"]` }, replies: [token(), { json: {} }] },

    { name: 'logs', tool: 'azure_logs_query', args: { query: ' AzureDiagnostics | take 5 ' }, replies: [token(), logs] },
    { name: 'logs de otro espacio', tool: 'azure_logs_query', args: { query: 'x', workspaceId: id(7), timespan: 'P1D' }, replies: [token(), { json: { tables: [] } }] },
    { name: 'logs, tabla vacía', tool: 'azure_logs_query', args: { query: 'x' }, replies: [token(), { json: { tables: [{}] } }] },
    { name: 'logs sin consulta', tool: 'azure_logs_query', args: { query: '' } },
    { name: 'logs, espacio inválido', tool: 'azure_logs_query', args: { query: 'x', workspaceId: 'a/../b' } },

    { name: 'costo', ...cost() },
    { name: 'costo del mes pasado', ...cost({ timeframe: 'TheLastMonth', groupBy: 'ResourceGroupName', subscriptionId: id(5) }) },
    { name: 'costo entre fechas', ...cost({ timeframe: 'Custom', from: '2025-12-01', to: '2025-12-31' }) },
    { name: 'costo entre horas', ...cost({ timeframe: 'Custom', from: '2025-12-01T10:30:00-03:00', to: '2025-12-02T01:02:03.456Z' }) },
    { name: 'costo entre horas sin zona', ...cost({ timeframe: 'Custom', from: '2025-12', to: '2025-12-02 10:15' }) },
    { name: 'costo sin datos', ...cost({ timeframe: 'WeekToDate' }, { json: {} }) },
    { name: 'costo sin fechas', tool: 'azure_cost_by_service', args: { timeframe: 'Custom', from: '2025-12-01' } },
    { name: 'costo, fecha inválida', tool: 'azure_cost_by_service', args: { timeframe: 'Custom', from: 'ayer', to: 'hoy' } },
    { name: 'costo, fechas al revés', tool: 'azure_cost_by_service', args: { timeframe: 'Custom', from: '2025-12-02', to: '2025-12-01' } },
    { name: 'costo, período inválido', tool: 'azure_cost_by_service', args: { timeframe: 'Ayer' } },
    { name: 'costo, grupo inválido', tool: 'azure_cost_by_service', args: { groupBy: 'Nada' } },
    { name: 'costo, suscripción inválida', tool: 'azure_cost_by_service', args: { subscriptionId: 'x' } },

    { name: 'métricas que hay', tool: 'azure_metric_definitions', args: { resourceId: ` ${resourceId} ` }, replies: [token(), { json: { value: [
      { name: { value: 'cpu_percent', localizedValue: 'CPU' }, unit: 'Percent', supportedAggregationTypes: ['Average', 'Maximum'], displayDescription: 'Uso' }, { name: { value: 'b', localizedValue: 'Be' }, supportedAggregationTypes: ['Total'] }, { name: 'c' }, {}] } }] },
    { name: 'métricas que hay, ninguna', tool: 'azure_metric_definitions', args: { resourceId }, replies: [token(), { json: { value: [] } }] },
    ...['', 'https://otro.com/x', `/subscriptions/${id(3)}/../../x`, `/subscriptions/${id(3)}//x`, `/subscriptions/${id(3)}/a?b=1`].map((rid) => ({ name: `recurso inválido «${rid}»`, tool: 'azure_metric_definitions', args: { resourceId: rid } })),

    { name: 'métricas', ...metrics, replies: [token(), { json: { value: [
      { name: { value: 'cpu_percent' }, unit: 'Percent', timeseries: [{ data: Array.from({ length: 205 }, (_, i) => ({ timeStamp: `t${i}`, average: i / 2 })) }] }, { name: 'suelta', timeseries: [] }, {}] } }] },
    { name: 'métricas con todo elegido', ...metrics, args: { ...metrics.args, timespan: 'PT6H', interval: 'PT5M', aggregation: 'Maximum' }, replies: [token(), { json: {} }] },
    { name: 'métricas sin nombres', ...metrics, args: { resourceId } },
    { name: 'métricas, función inválida', ...metrics, args: { ...metrics.args, aggregation: 'average' } },
    { name: 'métricas de un recurso inválido', ...metrics, args: { metricNames: 'x' } },

    { name: 'la ficha se reusa por servicio', replies: [token(), subs, subs, token('ficha-2'), logs, logs], steps: [list, list, { tool: 'azure_logs_query', args: { query: 'x' } }, { tool: 'azure_logs_query', args: { query: 'x' } }] },
    { name: 'una ficha revocada se renueva una vez', replies: [token(), { status: 401, json: {} }, token('ficha-2'), subs, subs], steps: [list, list] },
    { name: 'una ficha revocada para logs se renueva', tool: 'azure_logs_query', args: { query: 'x' }, replies: [token(), { status: 401 }, token('ficha-2'), logs] },
    { name: 'credencial rechazada', ...list, replies: [token(), { status: 401 }, token('ficha-2'), { status: 401, json: { error: { code: 'InvalidAuthenticationToken' } } }] },

    ...[
      ['ingreso rechazado', { status: 401, json: { error: 'invalid_client', error_description: `AADSTS7000215: ${'x'.repeat(500)}` } }], ['ingreso rechazado sin detalle', { status: 400, json: { error: 'invalid_request' } }],
      ['ingreso sin ficha', { status: 500, json: {} }], ['ingreso sin JSON', { status: 502, text: '<html>' }], ['ingreso con redirección', { status: 302 }], ['ingreso sin conexión', { error: 'sin red' }],
    ].map(([name, reply]) => ({ name, ...list, replies: [reply] })),
    ...[
      ['sin permiso', { status: 403, json: { error: { code: 'AuthorizationFailed', message: 'The client does not have authorization.' } } }], ['no existe', { status: 404, json: { error: { code: 'NotFound' } } }],
      ['error con 200', { json: { error: { message: 'parcial' } } }], ['error como texto', { status: 400, json: { error: 'algo' } }], ['falla larga', { status: 400, json: { error: { message: 'm'.repeat(1200) } } }],
      ['falla vacía', { status: 503 }], ['falla sin JSON', { status: 502, text: '<html>' }], ['redirección', { status: 302, headers: { location: 'https://otro.com' } }], ['sin conexión', { error: 'sin red' }],
    ].map(([name, reply]) => ({ name, ...list, replies: [token(), reply] })),
  ],
};
