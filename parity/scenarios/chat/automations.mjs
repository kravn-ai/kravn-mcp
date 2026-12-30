// La configuración de las automatizaciones: cuándo corren, cómo se las llama desde afuera y qué queda guardado.
import { accounts, ana, beto } from '../../chat.mjs';

const A = '/api/chat/automations';
const base = { name: 'Diaria', prompt: 'Hacé el resumen', providerId: 'p', model: 'm' };
const cron = { ...base, kind: 'cron', cron: '0 9 * * 1' };

const view = (answer) => ({ ...answer, body: answer.body.replace(/("eventToken":")[\w-]{32}"/g, '$1<token>"') });

export default {
  view,
  known: {
    'una fecha que no es': 'el TS la guarda y no corre nunca',
    'pasarla a una sin expresión': 'el TS la deja corriendo cada minuto',
    'quedarse sin el secreto': 'el TS la deja, y después rechaza todos los avisos',
  },
  steps: [
    ...accounts,
    { name: 'sin token', path: A },
    ana('lista vacía', 'GET', A),
    ana('sin datos', 'POST', A, {}),
    ana('datos inválidos', 'POST', A, { ...base, kind: 'siempre', maxRunsPerHour: -1, historyLimit: 0 }),
    ana('sin expresión', 'POST', A, { ...base, kind: 'cron', cron: ' ' }),
    ana('expresión inválida', 'POST', A, { ...cron, cron: '99 * * * *' }),
    ana('zona inválida', 'POST', A, { ...cron, timezone: 'Marte/Olympus' }),
    ana('inválida pero apagada', 'POST', A, { ...cron, cron: '99 * * * *', enabled: false }, { save: { off: (r) => r.automation.id } }),
    ana('prenderla', 'PUT', `${A}/{off}`, { enabled: true }),
    ana('crear', 'POST', A, cron, { save: { id: (r) => r.automation.id, token: (r) => r.automation.eventToken } }),
    ana('crear completa', 'POST', A, { ...cron, vserverSlug: 'v', projectId: '', agentId: '', timezone: 'America/Argentina/Buenos_Aires', enabled: false, eventAuth: 'none', payloadTemplate: 't', eventFilter: 'f', maxRunsPerHour: 5, historyLimit: 3, memoryEnabled: true, toolIds: ['ajena'], rotateToken: true }),
    ana('en un proyecto que no existe', 'POST', A, { ...cron, projectId: 'nada' }),
    ana('con un agente que no existe', 'POST', A, { ...cron, agentId: 'nada' }),
    ana('una vez, sin fecha', 'POST', A, { ...base, kind: 'once' }),
    ana('una vez', 'POST', A, { ...base, kind: 'once', runAt: '2099-01-01T09:00:00Z' }),
    ana('una vez, sin zona', 'POST', A, { ...base, kind: 'once', runAt: '2099-01-01T09:00' }),
    ana('una vez, ya pasó', 'POST', A, { ...base, kind: 'once', runAt: '2020-01-01T09:00:00Z' }),
    ana('por aviso', 'POST', A, { ...base, kind: 'event' }),
    ana('por aviso, sin secreto', 'POST', A, { ...base, kind: 'event', eventAuth: 'hmac', eventSecret: ' ' }),
    ana('por aviso, con secreto', 'POST', A, { ...base, kind: 'event', eventAuth: 'hmac', eventSecret: 'muy-secreto' }, { save: { event: (r) => r.automation.id } }),
    ana('cambiarla sin el secreto', 'PUT', `${A}/{event}`, { name: 'Otra' }),
    ana('quedarse sin el secreto', 'PUT', `${A}/{event}`, { eventSecret: '' }),
    ana('cambiar', 'PUT', `${A}/{id}`, { cron: '*/5 * * * *', timezone: 'Asia/Tokyo', projectId: '', toolIds: ['ajena'] }),
    ana('cambio inválido', 'PUT', `${A}/{id}`, { cron: 'nunca' }),
    ana('cambio que no valida', 'PUT', `${A}/{id}`, { name: '' }),
    ana('a un proyecto que no existe', 'PUT', `${A}/{id}`, { projectId: 'nada' }),
    ana('a un agente que no existe', 'PUT', `${A}/{id}`, { agentId: 'nada' }),
    ana('otra dirección', 'PUT', `${A}/{id}`, { rotateToken: true }),
    ana('por aviso y sin secreto', 'PUT', `${A}/{id}`, { kind: 'event', eventAuth: 'secret' }),
    ana('por aviso y con secreto', 'PUT', `${A}/{id}`, { kind: 'event', eventAuth: 'secret', eventSecret: 's' }),
    ana('apagarla', 'PUT', `${A}/{id}`, { enabled: false }),
    ana('pasarla a una sin expresión', 'PUT', `${A}/{id}`, { kind: 'cron', cron: '', enabled: true }),
    ana('cambiar una que no existe', 'PUT', `${A}/nada`, { name: 'x' }),
    ana('avisos', 'GET', `${A}/{id}/deliveries`),
    ana('corridas', 'GET', `${A}/{id}/runs`),
    ana('avisos de una que no existe', 'GET', `${A}/nada/deliveries`),
    ana('corridas de una que no existe', 'GET', `${A}/nada/runs`),
    beto('beto no tiene ninguna', 'GET', A),
    beto('beto no la cambia', 'PUT', `${A}/{id}`, { name: 'x' }),
    beto('beto no la borra', 'DELETE', `${A}/{id}`),
    beto('beto no ve los avisos', 'GET', `${A}/{id}/deliveries`),
    beto('beto no ve las corridas', 'GET', `${A}/{id}/runs`),
    ana('borrar', 'DELETE', `${A}/{id}`),
    ana('borrar la del secreto', 'DELETE', `${A}/{event}`),
    ana('borrar de nuevo', 'DELETE', `${A}/{id}`),
    ana('lista final', 'GET', A),
    ana('una fecha que no es', 'POST', A, { ...base, kind: 'once', runAt: 'mañana' }),
  ],
};
