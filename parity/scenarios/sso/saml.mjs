// Ingresos con SAML: el pedido, la respuesta firmada y las cuentas. Las variantes atacadas están en `vectors/saml.mjs`.
import { assertion, base64, identity, mustEnter, response, samlRequest, sign } from '../../idp.mjs';

export default async () => {
  const [own, evil] = [identity('idp'), identity('atacante')];
  let last = 0;
  const answer = (o, who = own) => {
    const id = `_a${++last}`;
    return base64(response(sign(assertion({ ...o, id }), id, who)));
  };
  const post = (name, SAMLResponse, relay) => ({
    name, method: 'POST', path: '/api/auth/sso/saml/callback', headers: { 'content-type': 'application/x-www-form-urlencoded' },
    raw: `${new URLSearchParams({ SAMLResponse, ...(relay && { RelayState: relay }) })}`,
    save: { codigo: (_, h) => new URL(h.get('location') ?? '/', 'http://x').searchParams.get('code') },
  });
  const exchange = (name) => ({ name: `${name}: canjear`, method: 'POST', path: '/api/auth/exchange', body: { code: '{codigo}' }, save: { _: mustEnter } });
  const save = (name, saml, more) => ({ name, method: 'PUT', path: '/api/auth/config', token: 'ana', body: { saml: { enabled: true, entryPoint: 'https://idp.example/sso?a=1', ...saml }, adminEmails: ['jefa@example.com'], ...more } });
  const attributes = { 'urn:correo': 'Beto@Example.com', displayName: 'Beto Díaz' };
  const beto = answer({ attributes });

  return {
    env: { KRAVN_PUBLIC_URL: 'https://kravn.example', KRAVN_CLIENT_URL: 'https://chat.example' },
    // El cuerpo de una redirección no lo ve nadie.
    view: ({ status, headers, body }) => (headers.location
      ? { status, headers: {}, body: headers.location.includes('SAMLRequest') ? samlRequest(headers.location) : headers.location.replace(/code=.+/, 'code=<x>') }
      : undefined),
    known: {
      'la misma respuesta otra vez': 'Rust acepta cada respuesta una sola vez',
      'no es XML': 'cambia el texto del error del analizador',
    },
    steps: [
      { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1' }, save: { ana: (r) => r.token } },
      { name: 'apagado: ir', path: '/api/auth/sso/saml/start' },
      post('apagado: volver', beto),
      save('configurar', { idpCert: `${own.cert}\n${identity('idp-nuevo').cert}`, emailAttribute: 'urn:correo', issuer: 'https://kravn.example/?a=1&b="2"' }),
      { name: 'ir', path: '/api/auth/sso/saml/start' },
      { name: 'ir desde el chat', path: '/api/auth/sso/saml/start?returnTo=client' },
      { name: 'ir con un regreso ajeno', path: '/api/auth/sso/saml/start?returnTo=https://malo.example' },
      post('para otra audiencia', beto),
      save('con la audiencia de siempre', { emailAttribute: 'urn:correo' }),
      post('alguien nuevo', beto), exchange('alguien nuevo'),
      post('la misma respuesta otra vez', beto),
      post('desde el chat', answer({ nameId: 'caro@example.com' }), 'client'), exchange('desde el chat'),
      post('la jefa', answer({ nameId: 'Jefa@example.com' }), 'operator'), exchange('la jefa'),
      post('firmada por otro', answer({}, evil)),
      post('vencida', answer({ until: Date.now() - 1000 })),
      post('sin firma', base64(response(assertion()))),
      post('no es XML', base64('hola')),
      save('sin cuentas nuevas', {}, { autoProvision: false }),
      post('alguien nuevo sin permiso', answer({ nameId: 'dora@example.com' })),
      { name: 'lista de cuentas', path: '/api/users', token: 'ana' },
      { name: 'auditoría', path: '/api/audit', token: 'ana' },
    ],
  };
};
