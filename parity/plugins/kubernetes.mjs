const config = { apiServer: ' https://k8s.example.com:6443/base/ ', token: ' ficha ' };
const own = { ...config, caCert: '\n-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n', namespace: 'equipo' };
// Dentro del cluster: lo que Kubernetes le da a cada pod.
const env = { KUBERNETES_SERVICE_HOST: '10.96.0.1', KUBERNETES_SERVICE_PORT: '443' };
const dir = '/var/run/secrets/kubernetes.io/serviceaccount';
const files = { [`${dir}/token`]: 'ficha-del-pod\n', [`${dir}/ca.crt`]: '-----BEGIN CERTIFICATE-----\nPOD\n-----END CERTIFICATE-----\n' };

const core = { json: { resources: [
  { name: 'pods', kind: 'Pod', namespaced: true }, { name: 'pods/log', kind: 'Pod', namespaced: true }, { name: 'secrets', kind: 'Secret', namespaced: true },
  { name: 'nodes', kind: 'Node', namespaced: false }, { kind: 'Roto' }, { name: 'x' }] } };
const apps = { json: { resources: [{ name: 'deployments', kind: 'Deployment', namespaced: true }, { name: 'deployments/scale', kind: 'Scale', namespaced: true }] } };
const pod = { apiVersion: 'v1', kind: 'Pod' };
const deploy = { apiVersion: 'apps/v1', kind: 'Deployment', name: 'web' };
const list = { tool: 'k8s_list', args: pod };
const events = { tool: 'k8s_events' };
const secret = { kind: 'Secret', metadata: { name: 's', namespace: 'default' }, type: 'kubernetes.io/tls', data: { clave: 'c2VjcmV0bw==', vacía: '', sinRelleno: 'aG9sYQ' } };
const usage = (cpu, memory) => ({ usage: { cpu, memory } });

export default {
  make: (m) => m.kubernetesPlugin(),
  config,
  cases: [
    { name: 'sin configurar', ...list, config: {} },
    { name: 'sin ficha', ...list, config: { apiServer: 'https://a.com' } },
    { name: 'sin https', ...list, config: { ...config, apiServer: 'http://a.com' } },
    { name: 'herramienta desconocida', tool: 'nada' },

    { name: 'dentro del cluster', ...list, config: {}, env, files, replies: [core, { json: { items: [] } }] },
    { name: 'dentro del cluster, otro puerto', ...events, config: { namespace: 'n' }, env: { ...env, KUBERNETES_SERVICE_PORT_HTTPS: '6443' }, files, replies: [{ json: {} }] },
    { name: 'dentro del cluster, con ficha y CA propias', ...events, config: { token: 'otra', caCert: 'PROPIA' }, env, files, replies: [{ json: {} }] },
    { name: 'dentro del cluster, sin puerto ni CA', ...events, config: {}, env: { KUBERNETES_SERVICE_HOST: 'kubernetes.local' }, files: { [`${dir}/token`]: 'x' }, replies: [{ json: {} }] },
    { name: 'dentro del cluster, sin cuenta de servicio', ...events, config: {}, env, files: {} },
    { name: 'la ficha del pod no sale a otro cluster', ...events, config: { apiServer: 'https://a.com' }, env, files },

    { name: 'tipos', tool: 'k8s_api_resources', replies: [core] },
    { name: 'tipos de un grupo', tool: 'k8s_api_resources', args: { apiVersion: ' apps/v1 ' }, config: own, replies: [apps] },
    { name: 'tipos, ninguno', tool: 'k8s_api_resources', args: { apiVersion: 'batch/v1beta1' }, replies: [{ json: { resources: 'x' } }] },

    { name: 'listar', ...list, args: { ...pod, labelSelector: 'app=web,x in (a, b)', limit: '900' }, replies: [core, { json: { items: [
      { metadata: { name: 'a', namespace: 'default' }, status: { phase: 'Running' } }, { metadata: { name: 'b' }, status: { conditions: [{ type: 'Uno' }, { type: 'Ready' }] } },
      { metadata: { name: 'c' }, spec: { replicas: 3 }, status: { readyReplicas: 2 } }, { metadata: { name: 'd' }, status: { readyReplicas: null } }, { status: { conditions: [] } }] } }] },
    { name: 'listar en todos', ...list, args: { ...pod, allNamespaces: true, namespace: 'x', limit: 0.5 }, replies: [core, { json: { items: [{ metadata: { name: 'a', namespace: 'n' } }] } }] },
    { name: 'listar en todos, ninguno', ...list, args: { ...pod, allNamespaces: true }, replies: [core, { json: {} }] },
    { name: 'listar algo del cluster', ...list, args: { apiVersion: 'v1', kind: 'Node' }, config: own, replies: [core, { json: { items: [{ metadata: { name: 'n1' } }] } }] },
    { name: 'listar en otro espacio', ...list, args: { ...pod, namespace: 'prod' }, replies: [core, { json: { items: [] } }] },
    { name: 'listar un tipo que no existe', ...list, args: { apiVersion: 'v1', kind: 'pods' }, replies: [core] },
    { name: 'listar un subrecurso', ...list, args: { apiVersion: 'apps/v1', kind: 'Scale' }, replies: [apps] },
    { name: 'listar sin tipo', ...list, args: { apiVersion: 'v1' } },

    { name: 'ver', tool: 'k8s_get', args: { ...pod, name: 'a b' }, replies: [core, { json: { kind: 'Pod', metadata: { name: 'a' }, spec: { cpu: 1.0, x: 0.5 } } }] },
    { name: 'ver un secreto no muestra sus valores', tool: 'k8s_get', args: { apiVersion: 'v1', kind: 'Secret', name: 's' }, replies: [core, { json: secret }] },
    { name: 'ver un secreto vacío', tool: 'k8s_get', args: { apiVersion: 'v1', kind: 'Secret', name: 's' }, replies: [core, { json: { kind: 'Secret' } }] },
    { name: 'ver algo largo', tool: 'k8s_get', args: { ...pod, name: 'a' }, replies: [core, { json: { a: 'z'.repeat(30000) } }] },
    { name: 'ver sin nombre', tool: 'k8s_get', args: pod },

    { name: 'secreto', tool: 'k8s_get_secret', args: { name: 's' }, replies: [{ json: secret }] },
    { name: 'secreto vacío', tool: 'k8s_get_secret', args: { name: 's', namespace: 'n' }, replies: [{ json: {} }] },
    { name: 'secreto sin nombre', tool: 'k8s_get_secret' },

    { name: 'aplicar', tool: 'k8s_apply', args: { manifest: { apiVersion: 'apps/v1', kind: 'Deployment', metadata: { name: 'web', namespace: 'prod' }, spec: { replicas: 2.0 } } }, replies: [apps, { json: { metadata: { resourceVersion: '77' } } }] },
    { name: 'aplicar desde texto', tool: 'k8s_apply', args: { manifest: '{"apiVersion":"v1","kind":"Node","metadata":{"name":"n"}}' }, replies: [core, { json: {} }] },
    { name: 'aplicar en el espacio por defecto', tool: 'k8s_apply', args: { manifest: { ...pod, metadata: { name: 'p' } } }, config: own, replies: [core, { json: {} }] },
    { name: 'aplicar JSON roto', tool: 'k8s_apply', args: { manifest: 'kind: Pod' } },
    { name: 'aplicar algo incompleto', tool: 'k8s_apply', args: { manifest: pod } },
    { name: 'aplicar nada', tool: 'k8s_apply' },

    { name: 'borrar', tool: 'k8s_delete', args: { ...pod, name: 'a', namespace: 'n' }, replies: [core, { json: { status: 'Success' } }] },
    { name: 'borrar algo del cluster', tool: 'k8s_delete', args: { apiVersion: 'v1', kind: 'Node', name: 'n1' }, replies: [core, {}] },
    { name: 'borrar sin nombre', tool: 'k8s_delete', args: pod },

    { name: 'cambiar', tool: 'k8s_patch', args: { ...deploy, patch: { spec: { replicas: 3 } } }, replies: [apps, { json: {} }] },
    { name: 'cambiar, estratégico', tool: 'k8s_patch', args: { ...deploy, patch: {}, patchType: 'strategic' }, replies: [apps, { json: {} }] },
    { name: 'cambiar, lista', tool: 'k8s_patch', args: { ...deploy, patch: [{ op: 'remove', path: '/a' }], patchType: 'json' }, replies: [apps, { json: {} }] },
    { name: 'cambiar, forma inválida', tool: 'k8s_patch', args: { ...deploy, patch: {}, patchType: 'yaml' } },
    { name: 'cambiar sin cambio', tool: 'k8s_patch', args: deploy },

    { name: 'escalar', tool: 'k8s_scale', args: { kind: 'Deployment', name: 'web', replicas: '3.7' }, replies: [apps, { json: {} }] },
    { name: 'escalar a menos que cero', tool: 'k8s_scale', args: { kind: 'Deployment', name: 'web', replicas: -2 }, replies: [apps, { json: {} }] },
    { name: 'escalar sin cantidad', tool: 'k8s_scale', args: { kind: 'Deployment', name: 'web' } },
    { name: 'escalar sin nombre', tool: 'k8s_scale', args: { kind: 'Deployment', replicas: 1 } },
    { name: 'reiniciar', tool: 'k8s_rollout_restart', args: { kind: 'Deployment', name: 'web' }, replies: [apps, { json: { metadata: { resourceVersion: '55' } } }, { json: {} }] },
    { name: 'reiniciar sin tipo', tool: 'k8s_rollout_restart', args: { name: 'web' } },

    { name: 'log', tool: 'k8s_logs', args: { name: 'a', container: 'c d', tailLines: 99999, previous: true }, config: own, replies: [{ text: '\nuno\ndos ñ\n\n' }] },
    { name: 'log vacío', tool: 'k8s_logs', args: { name: 'a' }, replies: [{ text: ' \n' }] },
    { name: 'log que no se puede leer', tool: 'k8s_logs', args: { name: 'a' }, replies: [{ status: 404, text: 'n'.repeat(400) }] },
    { name: 'log sin pod', tool: 'k8s_logs' },
    { name: 'log sin conexión', tool: 'k8s_logs', args: { name: 'a' }, replies: [{ error: 'sin red' }] },

    { name: 'eventos', ...events, args: { name: 'web-1', limit: 3 }, replies: [{ json: { items: [
      { type: 'Warning', reason: 'BackOff', message: `una\n  línea ${'y'.repeat(200)}`, involvedObject: { kind: 'Pod', name: 'web-1' }, lastTimestamp: 'ayer' }, { eventTime: 'hoy' }] } }] },
    { name: 'eventos, ninguno', ...events, args: { name: 'web-1', namespace: 'n' }, replies: [{ json: { items: [] } }] },

    { name: 'uso', tool: 'k8s_top_pods', replies: [{ json: { items: [
      { metadata: { name: 'a', namespace: 'n' }, containers: [usage('1500000n', '2048Ki'), usage('2500u', '10Mi'), usage('250m', '1Gi'), usage('1.5', '3145728'), {}] }, {}] } }] },
    { name: 'uso en todos', tool: 'k8s_top_pods', args: { allNamespaces: true }, replies: [{ json: {} }] },

    { name: 'los tipos se piden una sola vez por versión', replies: [core, { json: {} }, { json: {} }, apps, { json: {} }], steps: [list, list, { tool: 'k8s_list', args: deploy }] },
    { name: 'una falla al pedir los tipos no se guarda', replies: [{ status: 500 }, core, { json: {} }], steps: [list, list] },

    ...[
      ['credencial rechazada', { status: 401, json: { kind: 'Status', message: 'Unauthorized' } }], ['sin permiso', { status: 403, json: { message: 'p'.repeat(300) } }], ['sin permiso ni JSON', { status: 403, text: 'no' }],
      ['no existe', { status: 404, json: { message: 'the server could not find the requested resource' } }], ['falla larga', { status: 500, json: { message: 'm'.repeat(900) } }], ['falla vacía', { status: 503 }],
      ['falla sin JSON', { status: 502, text: '<html>' }], ['respuesta sin JSON', { text: '<html>' }], ['respuesta vacía', {}], ['sin conexión', { error: 'sin red' }],
    ].map(([name, reply]) => ({ name, ...events, replies: [reply] })),
  ],
};
