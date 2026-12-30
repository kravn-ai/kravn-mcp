// Las direcciones las revisa el gateway al conectar: acá se dejan pasar, y eso se prueba en `native/http.rs`.
const guard = { assertPublicUrl: async () => {}, assertUrlAllowed: async () => {} };
const tool = 'http_request';
const open = { mode: 'open' };
const scoped = { mode: 'scoped', baseUrl: 'https://api.com/v1/equipo/', defaultHeaders: '{"Authorization":"Bearer x","X-Nivel":3,"Malo":{}}' };
const pinned = { mode: 'PINNED', baseUrl: 'https://api.com/orden', method: 'post', body: '{"a":1}', defaultHeaders: { Authorization: 'Bearer x' } };
const ok = { json: { ok: true } };
const asks = (config, name, args, replies = [ok]) => ({ name, tool, config, args, replies: [replies].flat() });
const shows = (name, reply, args) => asks(open, name, { url: 'https://a.com/x', ...args }, reply);
const type = (t) => ({ headers: { 'content-type': t } });
const nested = { nombre: 'Ñ "x"\n', vacío: null, n: 1.5, entero: 2.0, grande: 1e21, chico: 1e-7, si: true, lista: [1, 'a', null, [2]], mixta: [{ a: 1 }, 2, { 'b c': { d: null } }], nada: [], objeto: { x: { y: 1, z: {} } }, 10: 'b', 2: 'a',
  'con espacio': { 'a.b': 1 }, filas: [{ id: 1, sub: { q: 1 } }, { id: 2, subs: [{ r: 1 }, { r: 2 }] }], '': 0 };

export default {
  make: (m) => m.httpPlugin(guard),
  config: open,
  cases: [
    { name: 'herramienta desconocida', tool: 'nada' },
    asks({}, 'sin configurar', {}, []), asks({ mode: 'raro', baseUrl: ' / ' }, 'modo desconocido', {}, []),
    asks({ allowAnyHost: true }, 'de antes de los modos, abierto', { url: 'https://a.com' }), asks({ baseUrl: 'https://a.com/' }, 'de antes de los modos, con dirección', { url: 'x' }),
    // Fijo.
    asks(pinned, 'fijo', { url: 'https://otro.com', method: 'DELETE', body: 'z', headers: { a: 'b' } }), asks({ ...pinned, method: 'HEAD' }, 'fijo sin cuerpo', {}, { headers: { 'x-a': '1' } }),
    asks({ mode: 'pinned' }, 'fijo sin dirección', {}, []), asks({ ...pinned, baseUrl: 'nada' }, 'fijo inválido', {}, []), asks({ ...pinned, baseUrl: 'ftp://a.com' }, 'fijo, otro protocolo', {}, []),
    asks({ ...pinned, method: 'raro', body: ' ', defaultHeaders: '{roto' }, 'fijo mal escrito', {}), asks({ ...pinned, body: 5, defaultHeaders: '{"content-type":"text/x","ACCEPT":"*/*"}' }, 'fijo con sus tipos', {}), asks({ ...pinned, method: 'PUT', defaultHeaders: '[]' }, 'fijo sin encabezados', {}),
    // Con dirección base.
    asks(scoped, 'sin ruta', {}), asks(scoped, 'barra sola', { url: '/' }), asks(scoped, 'ruta', { url: 'usuarios/1?x=ñ&y=a b' }), asks(scoped, 'barras de más', { url: '///usuarios//1' }),
    asks(scoped, 'otro servidor, se ignora', { url: 'https://malo.com/usuarios?a=1#z' }), asks(scoped, 'otro servidor sin ruta', { url: 'HTTPS://malo.com' }), asks(scoped, 'consulta sola', { url: '?a=1?b' }), asks(scoped, 'dirección rota', { url: 'https://' }),
    asks(scoped, 'numeral en la ruta', { url: '/a#b' }), asks(scoped, 'protocolo en la ruta', { url: 'ftp://x/y' }),
    ...['../otro', '/../../x', '/%2e%2e/otro', '/.%2E/otro', '/a/..%2f../x', '\\..\\otro', '/../equipo2', '/..?a=1'].map((url) => ({ name: `escaparse con ${url}`, tool, config: scoped, args: { url }, replies: () => ok })),
    asks(scoped, 'volver adentro', { url: '/a/../b/./c' }), asks({ ...scoped, baseUrl: 'https://api.com' }, 'raíz, puntos', { url: '/../../x' }),
    asks({ ...scoped, baseUrl: 'https://api.com/v1?clave=1' }, 'base con consulta', { url: 'a?b=2' }), asks({ ...scoped, baseUrl: 'https://api.com/v1?clave=1' }, 'base con consulta, sin ruta', {}), asks({ ...scoped, baseUrl: 'https://api.com?clave=1' }, 'base con consulta en la raíz', { url: '/a' }),
    asks({ mode: 'scoped' }, 'base vacía', {}, []), asks({ ...scoped, baseUrl: 'nada' }, 'base inválida', {}, []), asks({ ...scoped, baseUrl: 'nada' }, 'base inválida con ruta', { url: '/a' }, []), asks({ ...scoped, baseUrl: 'ftp://a.com' }, 'base, otro protocolo', {}, []),
    asks(scoped, 'escribir', { url: '/a', method: ' patch ', body: '{"ñ":1}', headers: { 'X-Otro': 1, Authorization: 'propia', nada: null } }), asks(scoped, 'cuerpo que es un objeto', { method: 'POST', body: { a: [1] } }), asks(scoped, 'cuerpo nulo', { method: 'PUT', body: null }),
    asks(scoped, 'cuerpo en un GET', { body: 'x' }), asks(scoped, 'cuerpo con su tipo', { method: 'POST', body: 'a=1', headers: { 'CONTENT-TYPE': 'text/plain', accept: 'x/y' } }), asks(scoped, 'encabezados que no son', { headers: ['a'] }),
    asks({ ...scoped, readOnly: true }, 'solo lectura', { method: 'DELETE' }, []), asks({ ...scoped, readOnly: true }, 'solo lectura, leer', { method: 'head' }), asks(scoped, 'método inválido', { method: 'TRACE' }, []), asks(scoped, 'método nulo', { method: null }),
    // Abierto.
    asks({ ...open, defaultHeaders: scoped.defaultHeaders }, 'abierto, sin la credencial guardada', { url: ' https://a.com/x?y ', headers: { b: 'c' } }), asks(open, 'abierto, sin dirección', { url: '/x' }, []), asks(open, 'abierto, otro protocolo', { url: 'file:///etc/passwd' }, []), asks(open, 'abierto, dirección rota', { url: 'http://a b' }, []),
    // Redirecciones.
    asks(open, 'redirección', { url: 'https://a.com/x/y', method: 'POST', body: 'z' }, [{ status: 302, headers: { location: '../b?c' } }, ok]), asks(open, 'redirección que conserva', { url: 'https://a.com', method: 'PUT', body: 'z' }, [{ status: 308, headers: { location: 'https://b.com/' } }, ok]),
    asks(open, 'redirección de un HEAD', { url: 'https://a.com', method: 'HEAD' }, [{ status: 301, headers: { location: '/b' } }, ok]), asks(open, 'redirección sin destino', { url: 'https://a.com' }, { status: 302, text: 'x' }), asks(open, 'redirección rota', { url: 'https://a.com' }, { status: 302, headers: { location: 'http://a b' } }),
    asks(open, 'demasiadas redirecciones', { url: 'https://a.com' }, Array(4).fill({ status: 307, headers: { location: '/' } })), asks(open, 'tres redirecciones', { url: 'https://a.com' }, [...Array(3).fill({ status: 303, headers: { location: '/' } }), ok]),
    asks(scoped, 'redirección al mismo servidor', { url: '/a' }, [{ status: 301, headers: { location: 'https://API.com/z' } }, ok]), asks(scoped, 'redirección a otro servidor', { url: '/a' }, { status: 301, headers: { location: 'https://malo.com/' } }), asks(pinned, 'fijo, redirección a otro puerto', {}, { status: 307, headers: { location: 'https://api.com:444/' } }),
    asks({ ...scoped, baseUrl: 'http://api.com' }, 'redirección a https', {}, [{ status: 308, headers: { location: 'https://api.com/' } }, ok]),
    // Lo que contestan.
    shows('json', { json: nested }), shows('json, lista', { json: [{ a: 1 }, { a: 2 }] }), shows('json, lista suelta', { json: [1, [], {}] }), shows('json, texto', { json: 'hola' }), shows('json, nulo', { json: null }), shows('json vacío', { json: {} }),
    shows('json sin tipo', { text: ' \n {"a":1}' }), shows('json con otro tipo', { text: '{"a":1}', ...type('application/problem+JSON; charset=utf-8') }), shows('json roto', { text: ' {"a":', ...type('application/json') }), shows('json con marca', { text: '\ufeff{"a":1}', ...type('application/json') }), shows('json largo', { json: { a: 'x'.repeat(20000) } }),
    shows('html', { text: '<html><h1>Título</h1><p>a &amp; b</p></html>', ...type('text/html') }), shows('html sin tipo', { text: '<p>hola</p>' }), shows('html largo', { text: '<p>a</p>'.repeat(20000), ...type('text/html') }), shows('xml', { text: '<?xml version="1.0"?><a><b>1</b></a>', ...type('text/xml') }),
    shows('texto', { text: '  hola\nñ  ', ...type('text/plain') }), shows('texto vacío', { text: '' }), shows('texto largo', { text: 'y'.repeat(14001), ...type('text/plain') }), shows('texto justo', { text: 'y'.repeat(14000), ...type('text/plain') }),
    shows('binario', { b64: '/9j/AAE=', ...type('image/jpeg') }), shows('sin cuerpo', { status: 204 }), shows('no cambió', { status: 304 }), shows('no existe', { status: 404, json: { error: 'no' } }), shows('no autorizado', { status: 401, text: '' }), shows('falla', { status: 503, text: '<h1>Caído</h1>', ...type('text/html') }), shows('estado raro', { status: 599, text: 'x' }),
    shows('sin conexión', { error: 'connection refused' }), asks(scoped, 'sin conexión, con base', { url: '/a' }, { error: 'the request timed out' }),
  ],
};
