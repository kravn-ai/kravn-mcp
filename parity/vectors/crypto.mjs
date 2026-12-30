// Genera valores escritos por `crypto.ts`, para probar que Rust los lee. Los datos son inventados.
//
// Uso, desde la raíz del repo y con el gateway compilado:
//   node parity/vectors/crypto.mjs > crates/kravn-gateway/tests/fixtures/crypto.json
import { ENC_PREFIX_V2, Encryptor, bootstrapKeySet, hashPassword, shortHash, slugify } from '../../apps/gateway/dist/crypto.js';

const secret = 'un-secreto-de-prueba-largo';
const plain = 'credencial de prueba ñ 😀';
const password = 'contraseña de prueba';
const kmsKey = Buffer.alloc(32, 7);
const kms = { active: { prefix: ENC_PREFIX_V2, key: kmsKey }, readers: [bootstrapKeySet(secret).active] };
const names = ['Mi Servidor', '  --Hola--  ', 'Ñandú & Cía.', '日本', '', 'a'.repeat(70), `${'a'.repeat(59)} b c`, 'ﬁn ½', 'İstanbul'];
console.log(JSON.stringify({
  secret, plain, password,
  passwordHash: hashPassword(password),
  encrypted: new Encryptor(bootstrapKeySet(secret)).encrypt(plain),
  kmsKey: kmsKey.toString('base64'),
  encryptedWithKms: new Encryptor(kms).encrypt(plain),
  shortHash: shortHash(plain),
  slugs: names.map((n) => [n, slugify(n)]),
}, null, 2));
