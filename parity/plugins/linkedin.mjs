const config = { clientId: 'cliente', clientSecret: 'secreto', refreshToken: 'renovar' };
const token = { json: { access_token: 'ficha', expires_in: 5184000 } };
const me = { json: { sub: 'abc123', name: 'Ana Ñ', email: 'ana@a.com', locale: { language: 'es', country: 'AR' }, picture: 'https://a.com/x.png' } };
const published = { status: 201, headers: { 'x-restli-id': 'urn:li:share:1' } };
const post = (name, args, last = published) => ({ name, tool: 'linkedin_create_post', args: { text: ' Hola ñ 😀 ', ...args }, replies: [token, me, last] });

export default {
  make: (m) => m.linkedinPlugin(),
  config,
  cases: [
    { name: 'sin configurar', tool: 'linkedin_me', config: { clientId: 'x', clientSecret: 'y' } },
    { name: 'herramienta desconocida', tool: 'nada' },
    { name: 'perfil', tool: 'linkedin_me', replies: [token, me] },
    { name: 'perfil con idioma en texto', tool: 'linkedin_me', replies: [token, { json: { sub: 7, locale: 'es_AR', name: '' } }] },
    { name: 'perfil con idioma a medias', tool: 'linkedin_me', replies: [token, { json: { locale: { language: 'es' } } }] },
    { name: 'perfil vacío', tool: 'linkedin_me', replies: [token, { json: {} }] },
    { name: 'perfil sin cuerpo', tool: 'linkedin_me', replies: [token, { text: '' }] },
    { name: 'perfil que no es JSON', tool: 'linkedin_me', replies: [token, { text: '<html>' }] },
    post('publicar', {}),
    { ...post('publicar con enlace y otra versión', { visibility: 'CONNECTIONS', linkUrl: ' https://a.com/x ', linkTitle: 'Título', linkDescription: 'Algo' }, { status: 201, headers: { 'x-linkedin-id': 'urn:li:ugcPost:2' } }), config: { ...config, apiVersion: ' 202601 ' } },
    post('publicar con enlace solo', { visibility: 'otra', linkUrl: 'https://a.com', linkTitle: ' ' }, { status: 201 }),
    { name: 'publicar sin texto', tool: 'linkedin_create_post', args: { text: ' ' } },
    { name: 'publicar sin autor', tool: 'linkedin_create_post', args: { text: 'x' }, replies: [token, { json: { name: 'x' } }] },
    post('publicar, rechazado', {}, { status: 422, json: { message: 'Content is a duplicate' } }),
    post('publicar, rechazado con descripción', {}, { status: 403, json: { error_description: 'Not enough permissions' } }),
    post('publicar, rechazado sin motivo', {}, { status: 500, text: 'x' }),
    post('publicar, motivo largo', {}, { status: 400, json: { message: 'm'.repeat(900) } }),
    { name: 'publicar, falla el perfil', tool: 'linkedin_create_post', args: { text: 'x' }, replies: [token, { status: 403, json: { message: 'Not enough permissions' } }] },
    { name: 'publicar, token revocado', tool: 'linkedin_create_post', args: { text: 'x' }, replies: [token, me, { status: 401 }, { json: { access_token: 'nueva' } }, published] },
    { name: 'el token se guarda', steps: [{ tool: 'linkedin_me' }, { tool: 'linkedin_me' }], replies: [token, me, me] },
    { name: 'el token por vencer no se usa', steps: [{ tool: 'linkedin_me' }, { tool: 'linkedin_me' }], replies: [{ json: { access_token: 'uno', expires_in: 10 } }, me, { json: { access_token: 'dos' } }, me] },
    { name: 'token revocado', tool: 'linkedin_me', replies: [token, { status: 401 }, { json: { access_token: 'nueva', expires_in: 'x' } }, me] },
    { name: 'token revocado dos veces', tool: 'linkedin_me', replies: [token, { status: 401 }, token, { status: 401, json: { message: 'Expired access token' } }] },
    ...[
      ['token rechazado', { status: 400, json: { error: 'invalid_request', error_description: 'The provided refresh token is invalid' } }], ['token rechazado, corto', { status: 400, json: { error: 'invalid_request' } }], ['token vacío', { json: {} }],
      ['token que no es JSON', { status: 502, text: 'x' }], ['token sin conexión', { error: 'connection reset' }],
    ].map(([name, reply]) => ({ name, tool: 'linkedin_me', replies: [reply] })),
    ...[
      ['error con código', { status: 400, json: { error: 'raro' } }], ['error sin motivo', { status: 500, json: {} }], ['error sin cuerpo', { status: 500 }], ['error que no es JSON', { status: 502, text: '<html>' }], ['no existe', { status: 404, json: { message: 'No route' } }],
      ['sin conexión', { error: 'the request timed out' }], ['redirección', { status: 301, headers: { location: 'https://otro.com' } }],
    ].map(([name, reply]) => ({ name, tool: 'linkedin_me', replies: [token, reply] })),
  ],
};
