// Respuestas SAML válidas y atacadas, con lo que contesta @node-saml/node-saml con la misma configuración que usa
// el TS. La prueba de Rust exige lo mismo, o un rechazo más estricto donde `stricter` dice por qué.
//
// Pide `openssl`, `xmllint` y `xmlsec1`.
//
//   node parity/vectors/saml.mjs > crates/kravn-gateway/tests/fixtures/saml.json
import { execFileSync } from 'node:child_process';
import { createHmac } from 'node:crypto';
import { writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { mock } from 'node:test';
import { assertion, base64, ENVELOPED, EXC, identity, response, sign } from '../idp.mjs';

const require = createRequire(new URL('../../apps/gateway/package.json', import.meta.url));
const { SAML } = require('@node-saml/node-saml');
const now = Date.parse('2026-01-15T12:00:00.000Z');
mock.timers.enable({ apis: ['Date'], now });
const [idp, next, evil, weak] = [identity('idp'), identity('idp-nuevo'), identity('atacante'), identity('idp-debil', 1024)];
const C14N = 'http://www.w3.org/TR/2001/REC-xml-c14n-20010315';
const A = 'urn:oasis:names:tc:SAML:2.0:assertion';

const signed = (o, how) => sign(assertion({ now, ...o }), '_a1', o?.who ?? idp, how);
const valid = (o, how, envelope) => response(signed(o, how), { now, ...envelope });
const good = signed();
const evilOne = assertion({ now, id: '_mala', nameId: 'jefa@example.com' });
const signature = good.match(/<ds:Signature .*<\/ds:Signature>/s)[0];
const unsigned = good.replace(signature, '');
const cases = [];
const add = (name, xml, more = {}) => cases.push({ name, xml, ...more });

// ── Válidas ──
add('aserción firmada', valid());
add('aserción y respuesta firmadas', sign(valid(), '_r1', idp));
add('SHA-1', valid({}, { hash: 'sha1' }));
add('SHA-512', valid({}, { hash: 'sha512' }));
add('la segunda clave de dos', valid({ who: next }));
// La forma inclusiva abarca los espacios de nombres de afuera: se firma ya dentro de la respuesta.
const inside = (how) => sign(response(assertion({ now }), { now }), '_a1', idp, how);
add('Canonical XML 1.0', inside({ canonicalization: C14N, transforms: [ENVELOPED, C14N] }));
add('Canonical XML 1.0 firmada afuera', valid({}, { canonicalization: C14N, transforms: [ENVELOPED, C14N] }));
add('con prefijos inclusivos', valid({ attributes: { email: 'beto@example.com' } }, { prefixes: ['xs', 'xsi'] }));
add('texto con de todo', valid({ attributes: { email: 'beto@example.com', displayName: 'Ñandú &amp; <![CDATA[<b> & ]]>“hijos” 😀 &#10;\ty\n&gt; "q" \'s\'', 'raro&#9;&quot;': 'x' } }));
add('correo en otro atributo', valid({ attributes: { 'http://schemas/correo': 'Carla@Example.com', email: 'otra@example.com', cn: 'Carla' } }), { emailAttribute: 'http://schemas/correo' });
add('correo por OID', valid({ nameId: 'x1', attributes: { 'urn:oid:0.9.2342.19200300.100.1.3': 'dora@example.com', displayName: 'Dora' } }));
add('atributo repetido', response(sign(assertion({ now, attributes: { email: 'uno@example.com' } }).replace('</saml:AttributeStatement>', '<saml:Attribute Name="email"><saml:AttributeValue>dos@example.com</saml:AttributeValue></saml:Attribute></saml:AttributeStatement>'), '_a1', idp), { now }));
add('varias audiencias', valid({ audiences: '<saml:AudienceRestriction><saml:Audience>otra</saml:Audience><saml:Audience>kravn</saml:Audience></saml:AudienceRestriction>' }));
add('emisor configurado', valid(), { idpIssuer: 'https://idp.example/' });
add('un comentario en el nombre no lo corta', valid({ nameId: 'jefa@example.com<!-- -->.atacante.example' }));
add('un comentario agregado después de firmar tampoco', response(signed({ nameId: 'jefa@example.com.atacante.example' }).replace('jefa@example.com', 'jefa@example.com<!-- -->'), { now }));
add('sin destinatario', valid({ confirmation: `<saml:SubjectConfirmation Method="urn:oasis:names:tc:SAML:2.0:cm:bearer"><saml:SubjectConfirmationData NotOnOrAfter="2026-01-15T12:05:00Z"/></saml:SubjectConfirmation>` }));

// Firmadas con xmlsec1, para no comparar solo contra la biblioteca que se reemplaza.
{
  const old = 'http://www.w3.org/2000/09/xmldsig#';
  const dir = path.dirname(idp.certFile);
  const byXmlsec = (xml, transforms) => {
    const template = `<ds:Signature xmlns:ds="${old}"><ds:SignedInfo><ds:CanonicalizationMethod Algorithm="${EXC}"/><ds:SignatureMethod Algorithm="http://www.w3.org/2001/04/xmldsig-more#rsa-sha256"/>`
      + `<ds:Reference URI="#_a1"><ds:Transforms>${transforms.map((t) => `<ds:Transform Algorithm="${t}"/>`).join('')}</ds:Transforms>`
      + '<ds:DigestMethod Algorithm="http://www.w3.org/2001/04/xmlenc#sha256"/><ds:DigestValue/></ds:Reference></ds:SignedInfo><ds:SignatureValue/></ds:Signature>';
    const at = xml.lastIndexOf('</saml:Issuer>') + '</saml:Issuer>'.length;
    writeFileSync(`${dir}/in.xml`, xml.slice(0, at) + template + xml.slice(at));
    return execFileSync('xmlsec1', ['--sign', '--lax-key-search', '--privkey-pem', `${dir}/key.pem`, '--id-attr:ID', `${A}:Assertion`, `${dir}/in.xml`]).toString();
  };
  const odd = response(assertion({ now, attributes: { displayName: 'Ñandú &#13;&#10;&amp; <![CDATA[<b> & ]]>\ty “hijos” 😀', 'raro&#9;&quot;&#13;': 'x' } }), { now });
  add('xmlsec1', byXmlsec(odd, [ENVELOPED, EXC]));
  add('xmlsec1 sin transformación de forma canónica', byXmlsec(odd, [ENVELOPED]));
}

// ── Atacadas o que no corresponden ──
add('sin firma', response(unsigned, { now }));
add('solo la respuesta firmada', sign(response(assertion({ now }), { now }), '_r1', idp));
add('firmada por otro', valid({ who: evil }));
add('clave corta', valid({ who: weak }), { stricter: 'una clave de 1024 bits ya no protege', cert: weak.line });
add('nombre cambiado', valid().replace('>ana@example.com<', '>jefa@example.com<'));
add('atributo cambiado', valid({ attributes: { email: 'ana@example.com' } }).replace('string">ana@', 'string">jefa@'));
add('resumen cambiado', valid().replace(/<ds:DigestValue>./, '<ds:DigestValue>A'));
add('resumen con comentario', valid().replace(/<ds:DigestValue>/, '<ds:DigestValue>AAAA<!---->'));
add('la mala primero', response(evilOne + good, { now }));
add('la mala después', response(good + evilOne, { now }));
add('la buena escondida en la mala', response(evilOne.replace('</saml:Assertion>', `${good}</saml:Assertion>`), { now }));
add('la buena dentro de la firma de la mala', response(evilOne.replace('</saml:Issuer>', `</saml:Issuer>${signature.replace('</ds:Signature>', `<ds:Object>${unsigned}</ds:Object></ds:Signature>`)}`), { now }));
add('la mala con el mismo ID', response(evilOne.replace('_mala', '_a1').replace('</saml:Issuer>', `</saml:Issuer>${signature.replace('</ds:Signature>', `<ds:Object>${unsigned}</ds:Object></ds:Signature>`)}`), { now }));
add('la mala con la firma de la buena, que está afuera', response(evilOne.replace('</saml:Issuer>', `</saml:Issuer>${signature}`), { now }).replace('<samlp:Status>', `<samlp:Extensions>${unsigned}</samlp:Extensions><samlp:Status>`));
add('la buena en las extensiones', response(evilOne, { now }).replace('<samlp:Status>', `<samlp:Extensions>${good}</samlp:Extensions><samlp:Status>`));
add('la buena en otro espacio de nombres', response(good + evilOne.replaceAll(A, 'urn:otro'), { now }));
add('referencia al documento entero', valid().replace('URI="#_a1"', 'URI=""'));
add('referencia a otro elemento', valid().replace('URI="#_a1"', 'URI="#_r1"'));
add('ID repetido', valid().replace('<samlp:Status>', '<samlp:Extensions><x ID="_a1"/></samlp:Extensions><samlp:Status>'));
add('Id repetido', valid().replace('<samlp:Status>', '<samlp:Extensions><x Id="_a1"/></samlp:Extensions><samlp:Status>'));
add('dos firmas', valid().replace(signature, signature + signature));
add('dos SignedInfo', valid().replace(/<ds:SignedInfo>.*<\/ds:SignedInfo>/s, (m) => m + m));
add('dos referencias', valid().replace(/<ds:Reference .*<\/ds:Reference>/s, (m) => m + m));
add('transformación XPath', valid().replace(`<ds:Transform Algorithm="${EXC}"/>`, '<ds:Transform Algorithm="http://www.w3.org/TR/1999/REC-xpath-19991116"><ds:XPath>1</ds:XPath></ds:Transform>'));
add('tres transformaciones', valid().replace(`<ds:Transform Algorithm="${EXC}"/>`, (m) => m + m));
add('certificado del atacante en la firma', valid({ who: evil }).replace('</ds:Signature>', `<ds:KeyInfo><ds:X509Data><ds:X509Certificate>${evil.line}</ds:X509Certificate></ds:X509Data></ds:KeyInfo></ds:Signature>`));
{
  // El certificado es público: si se aceptara HMAC, cualquiera podría usarlo de clave compartida.
  const hmac = valid().replace('http://www.w3.org/2001/04/xmldsig-more#rsa-sha256', 'http://www.w3.org/2000/09/xmldsig#hmac-sha1');
  const info = hmac.match(/<ds:SignedInfo>.*<\/ds:SignedInfo>/s)[0].replace('<ds:SignedInfo>', '<ds:SignedInfo xmlns:ds="http://www.w3.org/2000/09/xmldsig#">')
    .replace(/<([\w:]+)([^>]*)\/>/g, '<$1$2></$1>');
  add('HMAC con el certificado', hmac.replace(/<ds:SignatureValue>[^<]*/, `<ds:SignatureValue>${createHmac('sha1', idp.cert).update(info).digest('base64')}`));
}
add('vencida', valid({ until: now }));
add('todavía no vale', valid({ from: now + 1 }));
add('para otra aplicación', valid({ audience: 'otra-app' }));
add('dos restricciones y una ajena', valid({ audiences: '<saml:AudienceRestriction><saml:Audience>kravn</saml:Audience></saml:AudienceRestriction><saml:AudienceRestriction><saml:Audience>otra</saml:Audience></saml:AudienceRestriction>' }));
add('sin audiencia', valid({ audiences: '' }));
add('sin condiciones', valid({ conditions: '' }));
add('sin vencimiento', valid({ conditions: '<saml:Conditions NotBefore="2026-01-01T00:00:00Z"><saml:AudienceRestriction><saml:Audience>kravn</saml:Audience></saml:AudienceRestriction></saml:Conditions>' }));
add('fecha ilegible', valid({ conditions: '<saml:Conditions NotOnOrAfter="mañana"><saml:AudienceRestriction><saml:Audience>kravn</saml:Audience></saml:AudienceRestriction></saml:Conditions>' }));
add('cifrada', response('<saml:EncryptedAssertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"><x/></saml:EncryptedAssertion>', { now }));
add('rechazo del proveedor', response('', { now, status: '<samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Responder"><samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:AuthnFailed"/></samlp:StatusCode>' }));
add('rechazo con mensaje', response('', { now, status: '<samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Requester"/><samlp:StatusMessage>No tiene acceso</samlp:StatusMessage>' }));
add('sin aserción', response('', { now }));
add('no es una respuesta', good);
add('no es XML', 'hola');
add('vacía', '');
add('dos correos', valid({ attributes: { email: ['ana@example.com', 'jefa@example.com'] } }));
add('entidad externa', `<!DOCTYPE x [<!ENTITY e SYSTEM "file:///etc/passwd">]>${valid({ nameId: 'ana@example.com' }).replace('>ana@example.com<', '>&e;<')}`);

// ── Lo que node-saml deja pasar y Rust no ──
add('con DTD', `<!DOCTYPE x>${valid()}`, { stricter: 'SAML no usa DTD, y habilita entidades' });
add('otro emisor', valid({ issuer: 'https://otro.example/' }), { idpIssuer: 'https://idp.example/', stricter: 'node-saml no mira el emisor configurado' });
add('para otro destinatario', valid({ recipient: 'https://otra.example/acs' }), { stricter: 'la confirmación es para otro servicio' });
add('dirigida a otro sitio', valid({}, {}, { destination: 'https://otra.example/acs' }), { stricter: 'la respuesta es para otro servicio' });
add('confirmación vencida', valid({ confirmedUntil: now }), { stricter: 'la confirmación tiene su propio vencimiento' });
add('confirmación con clave', valid({ method: 'urn:oasis:names:tc:SAML:2.0:cm:holder-of-key' }), { stricter: 'pide probar que se tiene una clave, y no se comprueba' });
add('sin confirmación', valid({ confirmation: '' }), { stricter: 'el perfil de ingreso web la exige' });
add('fallida pero con aserción', valid({}, {}, { status: '<samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Responder"/>' }), { stricter: 'el proveedor dijo que no ingresó' });
add('respuesta alterada con la aserción intacta', sign(valid(), '_r1', idp).replace('InResponseTo="_pedido"><saml:Issuer', 'InResponseTo="_otro"><saml:Issuer'), { stricter: 'una firma que está tiene que valer' });
add('instrucción de proceso', valid().replace('<samlp:Status>', '<?x y?><samlp:Status>'), { stricter: 'SAML no las usa' });

const certs = [idp.line, next.line];
for (const c of cases) {
  const saml = new SAML({
    entryPoint: 'https://idp.example/sso', issuer: 'kravn', idpCert: c.cert ?? certs, callbackUrl: 'https://kravn.example/api/auth/sso/saml/callback',
    wantAssertionsSigned: true, wantAuthnResponseSigned: false, ...(c.idpIssuer ? { idpIssuer: c.idpIssuer } : {}),
  });
  c.response = base64(c.xml);
  delete c.xml;
  try {
    const { profile } = await saml.validatePostResponseAsync({ SAMLResponse: c.response });
    // Lo que hace `samlCallback` con el perfil.
    const email = profile[c.emailAttribute ?? 'email'] || profile.email || profile.nameID;
    c.accepted = { email: email.trim(), name: (profile.displayName || profile.cn || email).trim() };
  } catch (error) {
    c.rejected = error.message;
  }
  if (c.stricter && !c.accepted) throw new Error(`${c.name}: node-saml también la rechaza (${c.rejected})`);
}

// La forma canónica, según libxml2, que deja los comentarios: las firmas de SAML van sin ellos.
const documents = [
  '<a/>', '<a b="1" a="2" xmlns:z="urn:z" z:c="3" xmlns:y="urn:a" y:c="4"/>',
  '<x:a xmlns:x="urn:x" xmlns="urn:d" xmlns:sin="urn:uso"><b><x:c xmlns:x="urn:x"/><c xmlns=""><d xmlns="urn:d"/></c></b></x:a>',
  '<a xmlns:p="urn:1"><p:b><p:c xmlns:p="urn:2" p:d=""><p:e/></p:c><p:f/></p:b></a>',
  '<a t="&#9;&#10;&#13;&lt;&gt;&amp;&quot;\'" u=" x\ty ">1 &lt; 2 &gt; 3 &amp; &#13;<![CDATA[<c>&]]><!-- no --> fin\r\nñ😀</a>',
  '<a xml:lang="es" xmlns:b="urn:b"><c xml:space="preserve" b:x="1" x="2"> </c></a>',
];
const canonical = documents.map((xml) => {
  const by = (how) => execFileSync('xmllint', [how, '-'], { input: xml }).toString().replace(/<!--.*?-->/g, '');
  return { xml, exclusive: by('--exc-c14n'), inclusive: by('--c14n') };
});

// Las que usan las pruebas de punta a punta, que corren con la hora real.
const live = {};
const forever = { from: Date.parse('2020-01-01T00:00:00Z'), until: Date.parse('2120-01-01T00:00:00Z') };
for (const [name, email] of Object.entries({ ana: 'Ana.SSO@example.com', jefa: 'jefa@example.com', beto: 'beto@example.com' })) {
  live[name] = base64(response(sign(assertion({ ...forever, id: `_${name}`, nameId: email, attributes: { displayName: name } }), `_${name}`, idp)));
}
process.stdout.write(`${JSON.stringify({ now: new Date(now).toISOString(), certs, cases, canonical, live }, null, 1)}\n`);
