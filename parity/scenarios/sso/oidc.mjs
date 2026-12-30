// Ingresos completos con OIDC contra el proveedor de mentira.
import { identity, mustEnter, oidc } from '../../idp.mjs';

const start = '/api/auth/sso/oauth/empresa/start';

export default async () => {
  const [own, evil] = [identity('localhost'), identity('atacante')];
  const idp = await oidc(own);
  const discoveryUrl = `${idp.base}/.well-known/openid-configuration`;
  const config = { oauthProviders: [{ id: 'empresa', label: 'Empresa', discoveryUrl, clientId: 'kravn-app', clientSecret: 'secreto:raro %' }], adminEmails: ['jefa@example.com'] };
  const save = (name, more) => ({ name, method: 'PUT', path: '/api/auth/config', token: 'ana', body: { ...config, ...more } });
  /** Un ingreso entero: ir al proveedor, volver y, si salió bien, canjear el código. */
  const login = (name, answer, works) => [
    { name: `${name}: ir`, path: start, save: { vuelta: (_, h) => idp.answer(h.get('location'), answer) } },
    { name: `${name}: volver`, path: '{vuelta}', save: { codigo: (_, h) => new URL(h.get('location'), 'http://x').searchParams.get('code') } },
    ...(works ? [{ name: `${name}: canjear`, method: 'POST', path: '/api/auth/exchange', body: { code: '{codigo}' }, save: { _: mustEnter } }] : []),
  ];
  const info = (email, more) => ({ info: { email, name: 'Quien Sea', ...more } });
  const beto = info('Beto@Example.com');

  return {
    env: { NODE_EXTRA_CA_CERTS: own.certFile, KRAVN_PUBLIC_URL: 'https://kravn.example' },
    stop: idp.stop,
    // Rust agrega `nonce`. El cuerpo de una redirección no lo ve nadie.
    view: ({ status, headers, body }) => (headers.location
      ? { status, headers: {}, body: decodeURIComponent(headers.location).replace(/([?&](state|code_challenge|code)=)[^&]+/g, '$1<x>').replace(/&nonce=[^&]+/, '').replaceAll(/\d{10}/g, '<ahora>') }
      : undefined),
    known: {
      'un cliente ajeno: volver': 'el mismo rechazo, sin repetir lo que trajo el token',
      'vencido: volver': 'ídem',
      'otra persona en userinfo: volver': 'ídem',
      'correo sin verificar, en texto: volver': 'el TS solo mira el valor `false`; Rust pide que diga que sí',
      'correo verificado a medias: volver': 'ídem',
    },
    steps: [
      { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1' }, save: { ana: (r) => r.token } },
      save('configurar', {}),
      ...login('alguien nuevo', beto, true),
      { name: 'el código, otra vez', method: 'POST', path: '/api/auth/exchange', body: { code: '{codigo}' } },
      { name: 'el estado, otra vez', path: '{vuelta}' },
      ...login('de nuevo', beto, true),
      ...login('la jefa', info('JEFA@example.com', { email_verified: true }), true),
      ...login('sin nombre', { info: { email: 'caro@example.com' } }, true),
      ...login('sin correo', { info: {} }),
      ...login('correo sin verificar', info('jefa@example.com', { email_verified: false })),
      ...login('correo sin verificar, en texto', info('jefa@example.com', { email_verified: 'false' })),
      ...login('correo verificado a medias', info('jefa@example.com', { email_verified: 0 })),
      ...login('un cliente ajeno', { ...beto, claims: { aud: 'otra-app' } }),
      ...login('vencido', { ...beto, claims: { exp: 1 } }),
      ...login('sin firma', { ...beto, header: { alg: 'none' }, token: (signed) => `${signed}.` }),
      ...login('firmado por otro', { ...beto, key: evil.key }),
      ...login('otra persona en userinfo', info('jefa@example.com', { sub: 'u2' })),
      { name: 'el proveedor dice que no: ir', path: start, save: { vuelta: (_, h) => idp.answer(h.get('location'), { answer: { error: 'access_denied', error_description: 'No podés', state: new URL(h.get('location')).searchParams.get('state') } }) } },
      { name: 'el proveedor dice que no: volver', path: '{vuelta}' },
      save('sin cuentas nuevas', { autoProvision: false }),
      ...login('alguien nuevo sin permiso', info('dora@example.com')),
      ...login('alguien que ya estaba', beto, true),
      { name: 'lista de cuentas', path: '/api/users', token: 'ana' },
      { name: 'auditoría', path: '/api/audit', token: 'ana' },
    ],
  };
};
