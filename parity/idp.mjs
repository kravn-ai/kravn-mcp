// Un proveedor de identidad de mentira para probar el ingreso único: firma respuestas SAML y atiende OIDC.
// Lo usan `vectors/saml.mjs` y `scenarios/sso`. Las claves se crean en cada corrida, con el `openssl` del sistema.
import { execFileSync } from 'node:child_process';
import { createHash, createPrivateKey, createPublicKey, randomBytes, sign as signBytes } from 'node:crypto';
import { mkdtempSync, readFileSync } from 'node:fs';
import { createServer } from 'node:https';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { inflateRawSync } from 'node:zlib';

const require = createRequire(new URL('../apps/gateway/package.json', import.meta.url));
const { SignedXml } = require('xml-crypto');

/** Una clave RSA con su certificado autofirmado. `line` es como lo guarda Kravn: base64 en una línea. */
export function identity(name, bits = 2048) {
  const dir = mkdtempSync(path.join(tmpdir(), 'kravn-idp-'));
  const [keyFile, certFile] = ['key.pem', 'cert.pem'].map((f) => path.join(dir, f));
  execFileSync('openssl', ['req', '-x509', '-newkey', `rsa:${bits}`, '-nodes', '-keyout', keyFile, '-out', certFile,
    '-days', '36500', '-subj', `/CN=${name}`, '-addext', 'subjectAltName=DNS:localhost',
    // Rust no acepta el certificado de una autoridad como el de un servidor.
    '-addext', 'basicConstraints=critical,CA:FALSE'], { stdio: 'ignore' });
  const [key, cert] = [keyFile, certFile].map((f) => readFileSync(f, 'utf8'));
  return { key, cert, certFile, line: cert.replace(/-----[^-]+-----|\s/g, '') };
}

const PROTOCOL = 'urn:oasis:names:tc:SAML:2.0:protocol';
const ASSERTION = 'urn:oasis:names:tc:SAML:2.0:assertion';
export const EXC = 'http://www.w3.org/2001/10/xml-exc-c14n#';
export const ENVELOPED = 'http://www.w3.org/2000/09/xmldsig#enveloped-signature';
const at = (ms) => new Date(ms).toISOString();

export function assertion(o = {}) {
  const now = o.now ?? Date.now();
  const window = `NotBefore="${at(o.from ?? now - 60_000)}" NotOnOrAfter="${at(o.until ?? now + 300_000)}"`;
  const values = Object.entries(o.attributes ?? {}).map(([name, value]) => `<saml:Attribute Name="${name}">${[value].flat()
    .map((v) => `<saml:AttributeValue xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="xs:string">${v}</saml:AttributeValue>`).join('')}</saml:Attribute>`).join('');
  return `<saml:Assertion xmlns:saml="${ASSERTION}" ID="${o.id ?? '_a1'}" Version="2.0" IssueInstant="${at(now)}">`
    + `<saml:Issuer>${o.issuer ?? 'https://idp.example/'}</saml:Issuer>`
    + `<saml:Subject><saml:NameID Format="urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress">${o.nameId ?? 'ana@example.com'}</saml:NameID>`
    + (o.confirmation ?? `<saml:SubjectConfirmation Method="${o.method ?? 'urn:oasis:names:tc:SAML:2.0:cm:bearer'}"><saml:SubjectConfirmationData `
      + `InResponseTo="_pedido" NotOnOrAfter="${at(o.confirmedUntil ?? o.until ?? now + 300_000)}" Recipient="${o.recipient ?? 'https://kravn.example/api/auth/sso/saml/callback'}"/></saml:SubjectConfirmation>`)
    + '</saml:Subject>'
    + (o.conditions ?? `<saml:Conditions ${window}>${o.audiences ?? `<saml:AudienceRestriction><saml:Audience>${o.audience ?? 'kravn'}</saml:Audience></saml:AudienceRestriction>`}</saml:Conditions>`)
    + `<saml:AuthnStatement AuthnInstant="${at(now)}" SessionIndex="_s1"/>`
    + (values && `<saml:AttributeStatement>${values}</saml:AttributeStatement>`) + '</saml:Assertion>';
}

export function response(inner, o = {}) {
  const status = o.status ?? '<samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Success"/>';
  return `<samlp:Response xmlns:samlp="${PROTOCOL}" ID="_r1" Version="2.0" IssueInstant="${at(o.now ?? Date.now())}"`
    + ` Destination="${o.destination ?? 'https://kravn.example/api/auth/sso/saml/callback'}" InResponseTo="_pedido">`
    + `<saml:Issuer xmlns:saml="${ASSERTION}">https://idp.example/</saml:Issuer><samlp:Status>${status}</samlp:Status>${inner}</samlp:Response>`;
}

/** Firma el elemento con ese ID y pone la firma después de su emisor, donde la pide SAML. */
export function sign(xml, id, { key, cert }, o = {}) {
  const hash = o.hash ?? 'sha256';
  const old = 'http://www.w3.org/2000/09/xmldsig#';
  const signer = new SignedXml({ privateKey: key, publicCert: cert });
  signer.signatureAlgorithm = hash === 'sha1' ? `${old}rsa-sha1` : `http://www.w3.org/2001/04/xmldsig-more#rsa-${hash}`;
  signer.canonicalizationAlgorithm = o.canonicalization ?? EXC;
  const xpath = `//*[@ID='${id}']`;
  signer.addReference({
    xpath, transforms: o.transforms ?? [ENVELOPED, EXC],
    digestAlgorithm: hash === 'sha1' ? `${old}sha1` : `http://www.w3.org/2001/04/xmlenc#${hash}`,
    inclusiveNamespacesPrefixList: o.prefixes,
  });
  signer.computeSignature(xml, { prefix: 'ds', location: { reference: `${xpath}/*[local-name()='Issuer']`, action: 'after' } });
  return signer.getSignedXml();
}

/** Para `save`: corta la corrida si no se abrió una sesión. Dos rechazos iguales no prueban nada. */
export function mustEnter(answer) {
  if (!answer?.token) throw new Error(`se esperaba una sesión: ${JSON.stringify(answer)}`);
}

export const base64 = (xml) => Buffer.from(xml).toString('base64');

/** El pedido que lleva la dirección a la que Kravn manda el navegador, sin lo que cambia en cada uno. */
export function samlRequest(location) {
  const url = new URL(location);
  const xml = inflateRawSync(Buffer.from(url.searchParams.get('SAMLRequest'), 'base64')).toString();
  url.searchParams.delete('SAMLRequest');
  return `${url} ${xml.replace(/ID="_[0-9a-f]{40}"/, 'ID="<id>"').replace(/IssueInstant="[^"]+"/, 'IssueInstant="<fecha>"')}`;
}

/** Un proveedor OIDC en `https://localhost.:puerto/<nombre>`. */
export async function oidc({ key, cert }) {
  const jwk = { ...createPublicKey(cert).export({ format: 'jwk' }), kid: 'k1', use: 'sig', alg: 'RS256' };
  const part = (value) => Buffer.from(JSON.stringify(value)).toString('base64url');
  const issued = new Map();
  let base;
  const server = createServer({ key, cert }, async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const json = (value, status = 200) => { res.writeHead(status, { 'content-type': 'application/json' }); res.end(JSON.stringify(value)); };
    switch (req.url) {
      case '/.well-known/openid-configuration':
        return json({
          issuer: base, authorization_endpoint: `${base}/authorize?propio=1`, token_endpoint: `${base}/token`,
          userinfo_endpoint: `${base}/userinfo`, jwks_uri: `${base}/jwks`, token_endpoint_auth_methods_supported: ['client_secret_basic', 'client_secret_post'],
        });
      case '/jwks': return json({ keys: [{ kty: 'oct', k: 'AAAA' }, jwk] });
      case '/token': {
        const form = new URLSearchParams(Buffer.concat(chunks).toString());
        const login = issued.get(form.get('code'));
        const [id, secret] = Buffer.from((req.headers.authorization ?? '').slice(6), 'base64').toString().split(':').map((v) => decodeURIComponent(v.replaceAll('+', ' ')));
        const proof = createHash('sha256').update(form.get('code_verifier') ?? '').digest('base64url');
        if (id !== 'kravn-app' || secret !== 'secreto:raro %') return json({ error: 'invalid_client' }, 401);
        if (!login || proof !== login.asked.code_challenge || form.get('redirect_uri') !== login.asked.redirect_uri) {
          return json({ error: 'invalid_grant', error_description: 'El código no sirve' }, 400);
        }
        const now = Math.floor(Date.now() / 1000);
        const claims = { iss: base, sub: 'u1', aud: id, iat: now, exp: now + 300, nonce: login.asked.nonce, ...login.claims };
        const signed = `${part({ alg: 'RS256', kid: 'k1', ...login.header })}.${part(claims)}`;
        const signature = signBytes('sha256', signed, createPrivateKey(login.key ?? key)).toString('base64url');
        return json({ token_type: 'Bearer', access_token: form.get('code'), id_token: login.token?.(signed, signature) ?? `${signed}.${signature}` });
      }
      case '/userinfo': return json({ sub: 'u1', ...issued.get((req.headers.authorization ?? '').slice(7))?.info });
      default: return json({}, 404);
    }
  });
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  base = `https://localhost.:${server.address().port}`;
  return {
    base,
    /** Alguien ingresa en el proveedor: la ruta con la que su navegador vuelve a Kravn. */
    answer(location, login = {}) {
      const asked = Object.fromEntries(new URL(location).searchParams);
      const code = randomBytes(12).toString('hex');
      issued.set(code, { asked, ...login });
      const back = new URL(asked.redirect_uri);
      return `${back.pathname}?${new URLSearchParams(login.answer ?? { code, state: asked.state })}`;
    },
    stop: () => server.close(),
  };
}
