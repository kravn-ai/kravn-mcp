// La configuración del ingreso único: qué se guarda, qué se muestra y qué se rechaza.
const ana = (name, method, path, body, extra) => ({ name, method, path, token: 'ana', body, ...extra });
const save = (name, body) => ana(name, 'PUT', '/api/auth/config', body);
const metadata = (name, body) => ana(`metadata: ${name}`, 'POST', '/api/auth/sso/saml/import-metadata', body);
const oidc = { id: 'entra', label: 'Entra', discoveryUrl: 'https://idp.example/x', clientId: 'c' };
const saml = { enabled: true, entryPoint: 'https://idp.example/sso' };
const key = (cert, use = '') => `<KeyDescriptor${use && ` use="${use}"`}><KeyInfo><X509Data><X509Certificate>${cert}</X509Certificate></X509Data></KeyInfo></KeyDescriptor>`;
const idp = (inside) => `<EntityDescriptor entityID="https://idp.example/"><IDPSSODescriptor>${inside}</IDPSSODescriptor></EntityDescriptor>`;
const go = (binding, location) => `<SingleSignOnService Binding="urn:oasis:names:tc:SAML:2.0:bindings:${binding}" Location="${location}"/>`;

export default {
  // La dirección de cada gateway, que se usa cuando no hay una configurada.
  view: ({ body, ...rest }) => ({ ...rest, body: body.replace(/127\.0\.0\.1:\d+/g, '<gateway>') }),
  known: { 'metadata: no es XML': 'el analizador de Rust lo dice antes' },
  steps: [
    { name: 'alta', method: 'POST', path: '/api/setup', body: { email: 'ana@example.com', password: 'clave-larga-1' }, save: { ana: (r) => r.token } },
    ana('otra cuenta', 'POST', '/api/users', { email: 'beto@example.com', password: 'clave-larga-2' }),
    { name: 'ingreso de la otra', method: 'POST', path: '/api/auth/login', body: { email: 'beto@example.com', password: 'clave-larga-2' }, save: { beto: (r) => r.token } },
    ana('vacía', 'GET', '/api/auth/config'),
    { name: 'sin token', path: '/api/auth/config' },
    { name: 'sin permiso', path: '/api/auth/config', token: 'beto' },
    { name: 'cambiarla sin permiso', path: '/api/auth/config', method: 'PUT', token: 'beto', body: {} },
    { name: 'dirección según el proxy', path: '/api/auth/config', token: 'ana', headers: { 'x-forwarded-proto': 'https', 'x-forwarded-host': 'k.example' } },
    save('inválida', { oauthProviders: [{ id: 'Con Espacio', discoveryUrl: 'x' }], defaultRole: 'root', adminEmails: ['x'] }),
    save('sin cuerpo', undefined),
    save('completa', { oauthProviders: [{ ...oidc, clientSecret: 's' }, { ...oidc, id: 'okta', enabled: false }], saml: { ...saml, idpCert: '-----BEGIN CERTIFICATE-----\nQUJD\n-----END CERTIFICATE-----\n' }, defaultRole: 'editor', adminEmails: ['Ana@Example.com', 'ana@example.com', 'jefa@example.com'] }),
    save('sin repetir los secretos', { oauthProviders: [oidc], saml, adminEmails: ['jefa@example.com'] }),
    ana('leer', 'GET', '/api/auth/config'),
    { name: 'bootstrap con los métodos', path: '/api/bootstrap' },
    ana('apagar las contraseñas', 'PUT', '/api/settings', { auth: { passwordLoginEnabled: false } }),
    save('quedarse sin administradores', { oauthProviders: [oidc], saml, adminEmails: [] }),
    save('quedarse sin métodos', { oauthProviders: [], saml: {}, adminEmails: ['jefa@example.com'] }),
    save('vaciar los secretos', { oauthProviders: [{ ...oidc, clientSecret: '' }], saml: { ...saml, idpCert: '' }, adminEmails: ['jefa@example.com'] }),
    { name: 'proveedor que no existe', path: '/api/auth/sso/oauth/nada/start' },
    { name: 'estado inventado', path: '/api/auth/sso/oauth/entra/callback?code=x&state=y' },
    { name: 'al chat, sin configurar', path: '/api/auth/sso/oauth/nada/start?returnTo=client' },
    metadata('nada', {}),
    metadata('no es XML', { xml: 'hola' }),
    metadata('otro XML', { xml: '<a/>' }),
    metadata('de una aplicación', { xml: '<EntityDescriptor entityID="x"><SPSSODescriptor/></EntityDescriptor>' }),
    metadata('sin certificado', { xml: idp(go('HTTP-Redirect', 'https://idp.example/sso')) }),
    metadata('sin dirección', { xml: idp(key('QUJD')) }),
    metadata('completa', { xml: idp(key('Tk8=', 'encryption') + key('QU\n JD', 'signing') + key('REVG') + key('QUJD', 'signing') + go('HTTP-POST', 'https://idp.example/post') + go('HTTP-Redirect', 'https://idp.example/sso?a=1&amp;b=2')) }),
    metadata('solo POST, en una federación', { xml: `<EntitiesDescriptor>${idp(key('Tk8=', 'encryption') + go('HTTP-POST', 'https://idp.example/post'))}</EntitiesDescriptor>` }),
    metadata('de la red interna', { url: 'http://metadata.google.internal/x' }),
    metadata('dirección rota', { url: 'x' }),
    { name: 'metadata sin permiso', path: '/api/auth/sso/saml/import-metadata', method: 'POST', token: 'beto', body: { xml: '<a/>' } },
  ],
};
