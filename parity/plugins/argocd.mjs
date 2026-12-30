const config = { serverUrl: ' https://argo.example.com/base// ', token: ' ficha ' };
const own = { ...config, caCert: '\n-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n' };
const app = {
  metadata: { name: 'web', namespace: 'argocd', labels: { equipo: 'uno' }, uid: 'u', resourceVersion: '9' },
  spec: { project: 'base', source: { repoURL: 'https://git/x', targetRevision: 'main', path: 'k8s', helm: { values: 'a: 1' } }, destination: { server: 'https://k', namespace: 'web' }, syncPolicy: {} },
  status: { sync: { status: 'Synced', revision: 'abc' }, health: { status: 'Healthy' }, history: [{ id: 1, revision: '0123456789abcdef', deployedAt: 'ayer' }, { id: 2, revision: 'corta' }, {}] },
};
const many = { metadata: { name: 'multi' }, spec: { sources: [{ repoURL: 'https://charts', chart: 'redis', targetRevision: '1.2' }, { repoURL: 'https://git/y', path: 'v' }], destination: { name: 'prod' } } };
const clone = (targets, more) => ({ tool: 'argocd_clone_app', args: { source: 'web', targets, ...more } });

export default {
  make: (m) => m.argocdPlugin(),
  config,
  cases: [
    { name: 'sin configurar', tool: 'argocd_list_apps', config: { serverUrl: 'https://a.com' } },
    { name: 'sin dirección', tool: 'argocd_list_apps', config: { token: 'x' } },
    { name: 'dirección sin https', tool: 'argocd_list_apps', config: { ...config, serverUrl: 'http://a.com' } },
    { name: 'herramienta desconocida', tool: 'nada' },

    { name: 'aplicaciones', tool: 'argocd_list_apps', replies: [{ json: { items: [app, many, {}] } }] },
    { name: 'aplicaciones con filtros y CA propia', tool: 'argocd_list_apps', args: { project: 'a b', selector: 'env=prod,x!=ñ' }, config: own, replies: [{ json: { items: null } }] },

    { name: 'aplicación', tool: 'argocd_get_app', args: { name: ' web ', appNamespace: 'otro/ñ' }, replies: [{ json: app }] },
    { name: 'aplicación con varias fuentes', tool: 'argocd_get_app', args: { name: 'a/b' }, replies: [{ json: many }] },
    { name: 'aplicación vacía', tool: 'argocd_get_app', args: { name: 'x' }, replies: [{ json: {} }] },
    { name: 'aplicación larga', tool: 'argocd_get_app', args: { name: 'x' }, replies: [{ json: { spec: { a: 'z'.repeat(30000) } } }] },
    { name: 'aplicación sin nombre', tool: 'argocd_get_app' },

    { name: 'clonar', ...clone([
      { name: 'web-dev', destinationNamespace: 'dev', destinationServer: 'https://dev', targetRevision: 'dev', project: 'p', path: 'dev' }, { name: 'web-qa', destinationName: 'qa' }, {}, null, { name: 7 }], { upsert: true }),
      replies: [{ json: app }, { json: {} }, { status: 409, json: { error: 'ya existe' } }, { json: {} }] },
    { name: 'clonar varias fuentes', tool: 'argocd_clone_app', args: { source: 'multi', targets: [{ name: 'm2', destinationServer: 'https://x', targetRevision: 'v2', path: 'z' }] }, replies: [{ json: many }, { json: {} }] },
    { name: 'clonar algo vacío', ...clone([{ name: 'n' }]), replies: [{ json: {} }, { json: {} }] },
    { name: 'clonar, fallan todas', ...clone([{ name: 'n' }, { name: 'm' }]), replies: [{ json: app }, { status: 500 }, { error: 'sin red' }] },
    { name: 'clonar algo que no existe', ...clone([{ name: 'n' }]), replies: [{ status: 404, json: { message: 'no está' } }] },
    { name: 'clonar sin destinos', ...clone([]) },
    { name: 'clonar, destinos como texto', ...clone('[{"name":"n"}]') },

    { name: 'crear', tool: 'argocd_create_app', args: { application: app, upsert: true }, replies: [{ json: app }] },
    { name: 'crear desde texto', tool: 'argocd_create_app', args: { application: JSON.stringify(many) }, replies: [{ json: {} }] },
    { name: 'crear sin nombre', tool: 'argocd_create_app', args: { application: { metadata: {} } } },
    { name: 'crear con JSON roto', tool: 'argocd_create_app', args: { application: '{' } },
    { name: 'crear sin nada', tool: 'argocd_create_app' },
    { name: 'actualizar', tool: 'argocd_update_app', args: { application: app }, config: own, replies: [{ json: app }] },
    { name: 'actualizar sin nombre', tool: 'argocd_update_app', args: { application: {} } },
    { name: 'actualizar con JSON roto', tool: 'argocd_update_app', args: { application: 'x' } },

    { name: 'sincronizar', tool: 'argocd_sync_app', args: { name: 'web', prune: true, dryRun: true }, replies: [{ json: app }] },
    { name: 'sincronizar sin opciones', tool: 'argocd_sync_app', args: { name: 'web' }, replies: [{ json: {} }] },
    { name: 'sincronizar sin nombre', tool: 'argocd_sync_app' },
    { name: 'borrar', tool: 'argocd_delete_app', args: { name: 'web' }, replies: [{ json: {} }] },
    { name: 'borrar sin sus recursos', tool: 'argocd_delete_app', args: { name: 'web', cascade: false }, replies: [{}] },
    { name: 'borrar sin nombre', tool: 'argocd_delete_app' },

    { name: 'manifiestos', tool: 'argocd_get_manifests', args: { name: 'web', revision: 'rama/ñ' }, replies: [{ json: { manifests: ['{"kind":"A"}', '{"kind":"B"}'] } }] },
    { name: 'manifiestos, ninguno', tool: 'argocd_get_manifests', args: { name: 'web' }, replies: [{ json: {} }] },
    { name: 'manifiestos largos', tool: 'argocd_get_manifests', args: { name: 'web' }, replies: [{ json: { manifests: ['m'.repeat(30000)] } }] },
    { name: 'manifiestos sin nombre', tool: 'argocd_get_manifests' },
    { name: 'historia', tool: 'argocd_app_history', args: { name: 'web' }, replies: [{ json: app }] },
    { name: 'historia vacía', tool: 'argocd_app_history', args: { name: 'web' }, replies: [{ json: many }] },
    { name: 'historia sin nombre', tool: 'argocd_app_history' },
    { name: 'volver atrás', tool: 'argocd_rollback_app', args: { name: 'web', id: '2.9' }, replies: [{ json: {} }] },
    { name: 'volver atrás sin id', tool: 'argocd_rollback_app', args: { name: 'web' } },
    { name: 'volver atrás, id inválido', tool: 'argocd_rollback_app', args: { name: 'web', id: 'dos' } },

    { name: 'proyectos', tool: 'argocd_list_projects', replies: [{ json: { items: [{ metadata: { name: 'a' }, spec: { description: 'Uno' } }, { metadata: { name: 'b' } }, {}] } }] },
    { name: 'proyectos, ninguno', tool: 'argocd_list_projects', replies: [{ json: { items: [] } }] },
    { name: 'clusters', tool: 'argocd_list_clusters', replies: [{ json: { items: [{ name: 'in', server: 'https://k' }, { name: '', server: 'https://z' }, {}] } }] },
    { name: 'clusters, ninguno', tool: 'argocd_list_clusters', replies: [{ json: {} }] },
    { name: 'crear conjunto', tool: 'argocd_create_appset', args: { applicationSet: { metadata: { name: 's' }, spec: { generators: [{ list: { elements: [] } }] } } }, replies: [{ json: { metadata: { name: 's' } } }] },
    { name: 'crear conjunto sin nombre', tool: 'argocd_create_appset', args: { applicationSet: {} } },
    { name: 'crear conjunto con JSON roto', tool: 'argocd_create_appset', args: { applicationSet: '[' } },

    ...[
      ['credencial rechazada', { status: 401, json: { message: 'invalid session' } }], ['sin permiso', { status: 403, json: { error: 'x', message: 'p'.repeat(300) } }], ['credencial rechazada sin JSON', { status: 401, text: 'no' }],
      ['no existe', { status: 404, json: { error: 'no está', message: 'otro' } }], ['falla larga', { status: 500, json: { message: 'm'.repeat(900) } }], ['falla vacía', { status: 503 }], ['falla sin JSON', { status: 502, text: '<html>' }],
      ['respuesta sin JSON', { text: '<html>' }], ['respuesta vacía', {}], ['sin conexión', { error: 'sin red' }],
    ].map(([name, reply]) => ({ name, tool: 'argocd_list_clusters', replies: [reply] })),
  ],
};
