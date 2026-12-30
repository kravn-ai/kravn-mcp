import { readFileSync } from 'node:fs';

// Una clave de prueba, hecha para esto.
const key = readFileSync(new URL('./gcp-key.pem', import.meta.url), 'utf8');
const account = { type: 'service_account', project_id: 'proyecto-uno', client_email: 'kravn@proyecto-uno.iam.gserviceaccount.com', private_key: key, token_uri: 'https://oauth2.googleapis.com/token' };
const config = { serviceAccountJson: JSON.stringify(account) };
const table = { ...config, billingExportTable: ' proyecto-uno.facturas.gcp_billing_export_v1_AAA ' };
const token = { json: { access_token: 'ficha-1', expires_in: 3599, token_type: 'Bearer' } };
const list = { tool: 'gcp_list_projects', args: {} };
const projects = { json: { projects: [{ projectId: 'proyecto-uno', name: 'Uno', lifecycleState: 'ACTIVE' }, { projectId: 'dos' }, {}] } };
const cost = (extra) => ({ json: { jobComplete: true, schema: { fields: [{ name: 'group_key' }, { name: 'cost' }, { name: 'currency' }] }, rows: [{ f: [{ v: 'Cloud SQL' }, { v: '12.5' }, { v: 'USD' }] }, { f: [{ v: null }, { v: '0' }] }, {}], ...extra } });

export default {
  make: (m) => m.gcpPlugin(),
  config,
  cases: [
    { name: 'sin configurar', ...list, config: {} },
    { name: 'cuenta que no es JSON', ...list, config: { serviceAccountJson: '{nada' } },
    { name: 'cuenta de otro tipo', ...list, config: { serviceAccountJson: { ...account, type: 'authorized_user' } } },
    { name: 'cuenta sin clave', ...list, config: { serviceAccountJson: { ...account, private_key: '' } } },
    { name: 'herramienta desconocida', tool: 'nada' },

    { name: 'proyectos', ...list, replies: [token, projects] },
    { name: 'proyectos, ninguno, sin token_uri', ...list, config: { serviceAccountJson: { ...account, token_uri: undefined } }, replies: [token, { json: {} }] },

    { name: 'buscar recursos', tool: 'gcp_asset_search', args: { query: 'state:RUNNING ñ&b', assetTypes: '["compute.googleapis.com/Instance","b c"]' }, replies: [token, { json: { results: [
      { name: '//compute/vm', assetType: 'compute.googleapis.com/Instance', location: 'us-central1', state: 'RUNNING', labels: { env: 'prod' }, project: 'x' }, { name: 'sola', labels: {} }] } }] },
    { name: 'buscar en otro proyecto', tool: 'gcp_asset_search', args: { project: 'proyecto-dos', assetTypes: '"x"' }, replies: [token, { json: {} }] },
    { name: 'buscar, tipos inválidos', tool: 'gcp_asset_search', args: { assetTypes: 'compute' } },
    { name: 'proyecto que cambia la ruta', tool: 'gcp_asset_search', args: { project: 'a/../../b' } },
    { name: 'sin proyecto', tool: 'gcp_asset_search', config: { serviceAccountJson: { ...account, project_id: undefined } } },

    { name: 'logs', tool: 'gcp_logging_query', args: { filter: ' severity>=ERROR ', limit: 900 }, config: { ...config, projectId: 'proyecto-tres' }, replies: [token, { json: { entries: [
      { timestamp: '2026-01-01T00:00:00Z', severity: 'ERROR', resource: { type: 'k8s' }, logName: 'projects/x/logs/stderr', textPayload: 'falló' },
      { logName: 'suelto', jsonPayload: { a: 1, b: 2.0, c: 0.5, d: 1e-7, e: [], f: {} } }, { protoPayload: { '@type': 'x' } }, {}] } }] },
    { name: 'logs sin resultados', tool: 'gcp_logging_query', args: { filter: 'x', limit: -1 }, replies: [token, { json: {} }] },
    { name: 'logs largos', tool: 'gcp_logging_query', args: { filter: 'x' }, replies: [token, { json: { entries: [{ textPayload: 'ñ'.repeat(9000) }] } }] },
    { name: 'logs con números raros', tool: 'gcp_logging_query', args: { filter: 'x' }, replies: [token, { text: '{"entries":[{"jsonPayload":{"a":1.0,"b":1e-7,"c":2.5e21,"d":-0.0,"e":123456.789}}]}' }] },
    { name: 'logs sin filtro', tool: 'gcp_logging_query' },

    { name: 'métricas', tool: 'gcp_monitoring_query', args: { filter: 'metric.type="a/b"', hours: 1.5 }, replies: [token, { json: { timeSeries: [
      { metric: { type: 'a/b', labels: { x: 'y' } }, resource: { labels: { db: 'uno' } }, points: Array.from({ length: 120 }, (_, i) => ({ interval: { endTime: `t${i}` }, value: { doubleValue: i / 4 } })) }, {}] } }] },
    { name: 'métricas, ninguna', tool: 'gcp_monitoring_query', args: { filter: 'x', hours: 1e9 }, replies: [token, { json: { timeSeries: [] } }] },
    { name: 'métricas sin filtro', tool: 'gcp_monitoring_query', args: { filter: '' } },

    { name: 'costo', tool: 'gcp_cost', config: table, replies: [token, cost()] },
    { name: 'costo agrupado', tool: 'gcp_cost', args: { days: 7, groupBy: 'project.id' }, config: table, replies: [token, { json: { jobComplete: true } }] },
    { name: 'costo que no termina', tool: 'gcp_cost', args: { days: 9999 }, config: table, replies: [token, { json: { jobComplete: false } }] },
    { name: 'costo sin tabla', tool: 'gcp_cost' },
    { name: 'costo, tabla incompleta', tool: 'gcp_cost', config: { ...config, billingExportTable: 'a.b' } },
    { name: 'costo, tabla con comillas', tool: 'gcp_cost', config: { ...config, billingExportTable: 'a.b.c` UNION SELECT' } },
    { name: 'costo, columna con SQL', tool: 'gcp_cost', args: { groupBy: 'a, (SELECT 1)' }, config: table },

    { name: 'la ficha se reusa por permiso', config: table, replies: [token, projects, projects, token, cost(), cost()],
      steps: [list, list, { tool: 'gcp_cost' }, { tool: 'gcp_cost' }] },
    { name: 'una ficha por vencer no se reusa', replies: [{ json: { access_token: 'corta', expires_in: 60 } }, projects, token, projects, projects], steps: [list, list, list] },

    ...[
      ['ingreso rechazado', { status: 400, json: { error: 'invalid_grant', error_description: 'Invalid JWT Signature.' } }], ['ingreso rechazado sin detalle', { status: 401, json: { error: 'invalid_client' } }],
      ['ingreso sin ficha', { status: 500, json: {} }], ['ingreso sin JSON', { status: 502, text: '<html>' }], ['ingreso con redirección', { status: 302 }], ['ingreso sin conexión', { error: 'sin red' }],
    ].map(([name, reply]) => ({ name, ...list, replies: [reply] })),
    ...[
      ['credencial rechazada', { status: 401, json: { error: { code: 401, message: 'Request had invalid authentication credentials.', status: 'UNAUTHENTICATED' } } }],
      ['no existe', { status: 404, json: { error: { code: 404, status: 'NOT_FOUND' } } }], ['error como texto', { json: { error: 'algo' } }], ['falla larga', { status: 400, json: { error: { message: 'm'.repeat(1200) } } }],
      ['falla vacía', { status: 503 }], ['falla sin JSON', { status: 502, text: '<html>' }], ['redirección', { status: 302, headers: { location: 'https://otro.com' } }], ['sin conexión', { error: 'sin red' }],
    ].map(([name, reply]) => ({ name, ...list, replies: [token, reply] })),
  ],
};
