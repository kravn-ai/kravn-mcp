// Las automatizaciones corriendo: la prueba, los avisos de otros sistemas y lo que queda en el historial.
import { createHmac } from 'node:crypto';
import { accounts, ana, beto } from '../../chat.mjs';
import { settled, withoutPython } from '../../python.mjs';
import { talker } from '../../talk.mjs';

const A = '/api/chat/automations';
const SECRET = 'muy-secreto';
const sign = (raw) => createHmac('sha256', SECRET).update(raw).digest('hex');

export default async () => {
  const llm = await talker();
  const make = (name, body) => ana(`crear ${name}`, 'POST', A, { name, prompt: `Mirá esto`, providerId: '{abierto}', model: 'eco', kind: 'event', ...body }, { save: { [name]: (r) => r.automation.id, [`t_${name}`]: (r) => r.automation.eventToken } });
  const test = (name, id, body) => ana(name, 'POST', `${A}/{${id}}/test`, body);
  const hook = (name, id, body, headers = {}) => ({ name, method: 'POST', path: `/api/hooks/{t_${id}}`, ...(typeof body === 'string' ? { raw: body } : { body }), headers: { 'content-type': 'application/json', ...headers } });
  // Las corridas van de fondo: se espera a que terminen todas las que tiene que haber.
  const runs = (name, id, n) => ana(name, 'GET', `${A}/{${id}}/runs`, undefined, { until: (body) => { const { runs } = JSON.parse(body); return runs.length === n && runs.every((r) => r.status !== 'running'); } });
  const deliveries = (name, id) => ana(name, 'GET', `${A}/{${id}}/deliveries`);
  const raw = '{"accion": "alta",  "n": 1}';

  return {
    stop: llm.stop,
    view: ({ status, headers, body }) => ({ status, headers, body: settled(body).replaceAll(llm.base, '<modelo>').replace(/("eventToken":")[\w-]{32}"/g, '$1<token>"').replace(/\d{4}-\d\d-\d\d \d\d:\d\d/g, '<hora>').replace(/"durationMs":\d+/g, '"durationMs":<n>') }),
    steps: [
      ...accounts, ...withoutPython,
      ana('proveedor', 'POST', '/api/llm/providers', { name: 'P', type: 'openai-compatible', baseUrl: `${llm.base}/v1`, models: ['eco', 'memo', 'roto'] }, { save: { abierto: (r) => r.provider.id } }),

      make('simple', {}),
      test('prueba en seco, sin nada', 'simple'), test('prueba en seco', 'simple', { payload: { a: 1, b: ['x'] } }), test('prueba en seco con un texto', 'simple', { payload: 'hola' }), test('prueba en seco con null', 'simple', { payload: null }),
      test('prueba inválida', 'simple', { dryRun: 'no' }), beto('beto no la prueba', 'POST', `${A}/{simple}/test`, {}), ana('probar una que no existe', 'POST', `${A}/nada/test`, {}),
      test('prueba de verdad', 'simple', { dryRun: false, payload: { a: 1 } }), runs('corrió', 'simple', 1),

      make('plantilla', { payloadTemplate: 'Ticket {{ issue.key }}: {{issue.title}} de {{ issue.falta }} con {{ issue.tags }} y {{ payload }}', eventFilter: '# solo abiertos\nissue.status = Abierto | nuevo\nissue.n != 2' }),
      ...[{ issue: { key: 'K-1', title: 'Se rompió', tags: ['a', 'b'], status: 'abierto', n: 5 } }, { issue: { key: 'K-2', status: 'cerrado', n: 5 } }, { issue: { status: 'abierto', n: 2 } }, {}, [1, 2]]
        .flatMap((payload, i) => [test(`plantilla ${i}, en seco`, 'plantilla', { payload }), hook(`plantilla ${i}, aviso`, 'plantilla', payload)]),
      test('de verdad, y no pasa el filtro', 'plantilla', { dryRun: false, payload: {} }),
      deliveries('avisos de la plantilla', 'plantilla'), runs('corridas de la plantilla', 'plantilla', 1),

      make('rara', { eventFilter: 'n > 3' }), hook('un filtro que no se entiende', 'rara', { n: 5 }), make('incompleta', { eventFilter: 'n =' }), hook('un filtro sin valor', 'incompleta', { n: 5 }),

      hook('un aviso', 'simple', { n: 1 }), hook('el mismo cuerpo', 'simple', { n: 1 }), hook('otro cuerpo', 'simple', { n: 2 }),
      hook('con identificador', 'simple', { n: 1 }, { 'x-github-delivery': 'uno' }), hook('el mismo identificador', 'simple', { n: 3 }, { 'x-github-delivery': 'uno' }),
      hook('sin cuerpo', 'simple', undefined, { 'x-request-id': 'dos', 'content-type': 'text/plain' }), hook('que no es JSON', 'simple', '{mal', { 'x-request-id': 'tres' }),
      hook('un formulario', 'simple', 'a=1&b=2', { 'x-request-id': 'cuatro', 'content-type': 'application/x-www-form-urlencoded' }),
      { name: 'a una dirección que no existe', method: 'POST', path: '/api/hooks/nada', body: {} }, { name: 'con otro método', path: '/api/hooks/nada' },
      deliveries('avisos', 'simple'),

      make('clave', { eventAuth: 'secret', eventSecret: SECRET }),
      hook('sin la clave', 'clave', { n: 1 }), hook('con otra clave', 'clave', { n: 1 }, { 'x-kravn-secret': 'otra' }), hook('con la clave', 'clave', { n: 1 }, { 'x-webhook-secret': SECRET }),
      make('firma', { eventAuth: 'hmac', eventSecret: SECRET }),
      hook('sin firma', 'firma', raw), hook('mal firmado', 'firma', raw, { 'x-hub-signature-256': `sha256=${sign('otra cosa')}` }), hook('firmado', 'firma', raw, { 'x-hub-signature-256': `sha256=${sign(raw)}` }),
      hook('firmado sin prefijo', 'firma', `${raw} `, { 'x-kravn-signature': sign(`${raw} `) }), hook('una firma rara', 'firma', raw, { 'x-signature-256': 'ñ' }),
      deliveries('avisos de la firmada', 'firma'), runs('corridas de la firmada', 'firma', 2),

      make('pausada', { enabled: false }), hook('a una apagada', 'pausada', { n: 1 }), deliveries('avisos de la apagada', 'pausada'),
      make('tope', { maxRunsPerHour: 1 }), hook('entra', 'tope', { n: 1 }), hook('no entra', 'tope', { n: 2 }), deliveries('avisos de la del tope', 'tope'),
      make('reloj', { kind: 'cron', cron: '0 0 1 1 *' }), hook('a una de reloj', 'reloj', {}), test('en seco, de reloj', 'reloj', {}), test('de verdad, de reloj', 'reloj', { dryRun: false }), runs('corrida de reloj', 'reloj', 1),

      make('memoria', { model: 'memo', memoryEnabled: true, historyLimit: 2 }), ...[1, 2, 3].flatMap((n) => [hook(`con memoria ${n}`, 'memoria', { n }), runs(`corridas con memoria ${n}`, 'memoria', Math.min(n, 2))]),
      test('lo que recuerda', 'memoria', {}),
      make('rota', { model: 'roto' }), hook('el proveedor falla', 'rota', {}), runs('corrida fallida', 'rota', 1),
      make('huerfana', { providerId: 'nadie' }), hook('sin proveedor', 'huerfana', {}), runs('corrida sin proveedor', 'huerfana', 1),

      ana('las corridas no están entre los chats', 'GET', '/api/chat/conversations'),
      ana('la automatización, después', 'GET', A),
      ana('la conversación de una', 'GET', `${A}/{reloj}/runs`, undefined, { save: { conv: (r) => r.conversations[0].id } }),
      ana('contestarle', 'POST', '/api/chat/conversations/{conv}/messages', { content: 'Seguí' }), ana('ahora sí está', 'GET', '/api/chat/conversations'),
    ],
  };
};
