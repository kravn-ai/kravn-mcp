const config = { accessKeyId: ' AKIDPRUEBA ', secretAccessKey: 'wJalrXUtnFEMI/K7MDENG+bPxRfiCYPRUEBA' };
const temporary = { ...config, sessionToken: 'IQoJb3Jp//Z2lu+X2Vj==', region: 'eu-west-2' };
const cost = (groups, extra) => ({ TimePeriod: { Start: '2025-12-01', End: '2026-01-01' }, Groups: groups, ...extra });
const group = (key, Amount, Unit = 'USD') => ({ Keys: key, Metrics: { UnblendedCost: { Amount, Unit } } });
const query = { logGroupNames: '["/aws/lambda/ñ","b"]', query: ' fields @message | limit 5 ' };
const row = (...fields) => fields.map(([field, value]) => ({ field, value }));

export default {
  make: (m) => m.awsPlugin(),
  config,
  cases: [
    { name: 'sin configurar', tool: 'aws_cost_by_service', config: {} },
    { name: 'sin clave secreta', tool: 'aws_cost_by_service', config: { accessKeyId: 'a', secretAccessKey: '  ' } },
    { name: 'región que cambia el servidor', tool: 'aws_list_log_groups', config: { ...config, region: 'us-east-1.otro.com/' } },
    { name: 'región vacía', tool: 'aws_list_log_groups', config: { ...config, region: ' ' }, replies: [{ json: { logGroups: [] } }] },
    { name: 'herramienta desconocida', tool: 'nada' },

    { name: 'costo del mes', tool: 'aws_cost_by_service', replies: [{ json: { ResultsByTime: [
      cost([group(['Amazon S3'], '0.125'), group(['AWS Lambda'], '1234.5678901'), group(['Crédito'], '-3.005'), group(['A', 'B'], '7', null), { Keys: ['Sin monto'] }, { Metrics: {} }]),
      cost([], { Total: { UnblendedCost: { Amount: '12.5', Unit: 'USD' } } }), cost([]), {}] } }] },
    { name: 'costo con todo elegido', tool: 'aws_cost_by_service', args: { start: '2025-11-01', end: '2025-11-03', granularity: 'daily', groupBy: 'region', metric: 'AmortizedCost' }, config: temporary,
      replies: [{ json: { ResultsByTime: [cost([{ Keys: ['us-east-1'], Metrics: { AmortizedCost: { Amount: '2.675', Unit: 'USD' } } }])] } }] },
    { name: 'costo sin datos', tool: 'aws_cost_by_service', replies: [{ json: {} }] },
    { name: 'costo largo', tool: 'aws_cost_by_service', replies: [{ json: { ResultsByTime: [cost(Array.from({ length: 300 }, (_, i) => group([`Servicio número ${i}`], String(i))))] } }] },
    { name: 'costo, granularidad inválida', tool: 'aws_cost_by_service', args: { granularity: 'HOURLY' } },
    { name: 'costo, grupo inválido', tool: 'aws_cost_by_service', args: { groupBy: 'NADA' } },
    { name: 'costo, métrica inválida', tool: 'aws_cost_by_service', args: { metric: 'unblendedcost' } },

    { name: 'grupos de logs', tool: 'aws_list_log_groups', args: { prefix: '/aws/' }, config: temporary,
      replies: [{ json: { logGroups: [{ logGroupName: '/aws/a', storedBytes: 1048576 }, { logGroupName: '/aws/b' }, {}] } }] },

    { name: 'consulta de logs', tool: 'aws_logs_query', args: { ...query, hours: '24', limit: 5 }, replies: [
      { json: { queryId: 'q-1' } }, { json: { status: 'Scheduled' } }, { json: { status: 'Running', results: [] } },
      { json: { status: 'Complete', results: [row(['@timestamp', '2026-01-01'], ['@message', 'falló "ñ"\n'], ['@ptr', 'x']), row(['n', undefined]), []] } }] },
    { name: 'consulta con límites pasados', tool: 'aws_logs_query', args: { ...query, logGroupNames: ['a', 5], hours: 9999, limit: 99999 }, replies: [{ json: { queryId: 'q' } }, { json: { status: 'Complete' } }] },
    { name: 'consulta que falla', tool: 'aws_logs_query', args: query, replies: [{ json: { queryId: 'q' } }, { json: { status: 'Failed' } }] },
    { name: 'consulta cancelada', tool: 'aws_logs_query', args: query, replies: [{ json: { queryId: 'q' } }, { json: { status: 'Cancelled' } }] },
    { name: 'consulta que no termina', tool: 'aws_logs_query', args: query, replies: [{ json: { queryId: 'q' } }, ...Array(20).fill({ json: { status: 'Running' } })] },
    { name: 'consulta sin identificador', tool: 'aws_logs_query', args: query, replies: [{ json: {} }] },
    { name: 'consulta vacía', tool: 'aws_logs_query', args: { ...query, query: ' ' } },
    { name: 'consulta sin grupos', tool: 'aws_logs_query', args: { query: 'x' } },
    { name: 'consulta con grupos vacíos', tool: 'aws_logs_query', args: { ...query, logGroupNames: '[]' } },
    { name: 'consulta con grupos que no son JSON', tool: 'aws_logs_query', args: { ...query, logGroupNames: '/aws/a' } },

    { name: 'recursos', tool: 'aws_list_resources', args: { resourceTypes: '["ec2:instance","s3"]', tagKey: 'env', tagValues: ['prod', 1] }, config: temporary, replies: [{ json: {
      PaginationToken: 'sigue', ResourceTagMappingList: [{ ResourceARN: 'arn:aws:s3:::uno', Tags: [{ Key: 'env', Value: 'prod' }, { Key: 'vacío', Value: '' }] }, { ResourceARN: 'arn:2' }] } }] },
    { name: 'recursos por etiqueta', tool: 'aws_list_resources', args: { tagKey: 'env' }, replies: [{ json: { ResourceTagMappingList: [], PaginationToken: '' } }] },
    { name: 'recursos, tipos inválidos', tool: 'aws_list_resources', args: { resourceTypes: '{"a":1}' } },
    { name: 'recursos, valores inválidos', tool: 'aws_list_resources', args: { tagKey: 'a', tagValues: 'prod' } },

    ...[
      ['credencial rechazada', { status: 400, json: { __type: 'UnrecognizedClientException', message: 'The security token included in the request is invalid.' } }],
      ['firma vencida', { status: 403, json: { Message: 'Signature expired' } }], ['falla con tipo', { status: 400, json: { __type: 'ThrottlingException' } }],
      ['falla larga', { status: 400, json: { message: 'm'.repeat(1200) } }], ['no existe', { status: 404, json: {} }], ['falla vacía', { status: 503 }],
      ['falla sin JSON', { status: 502, text: '<html>' }], ['respuesta sin JSON', { text: 'hola' }], ['respuesta vacía', {}],
      ['redirección', { status: 302, headers: { location: 'https://otro.com' } }], ['sin conexión', { error: 'sin red' }],
    ].map(([name, reply]) => ({ name, tool: 'aws_list_log_groups', replies: [reply] })),
  ],
};
