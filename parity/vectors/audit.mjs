// Genera un evento de auditoría escrito por `audit.service.ts`, para probar que Rust calcula el mismo hash.
//
// Uso, desde la raíz del repo y con el gateway compilado:
//   node parity/vectors/audit.mjs > crates/kravn-gateway/tests/fixtures/audit.json
import { AuditService } from '../../apps/gateway/dist/audit/audit.service.js';

let stored;
const log = { child: () => ({ info() {} }), warn: console.error, error: console.error };
const service = new AuditService({
  log,
  repos: { auditLog: { lastHash: async () => 'abc', append: async (r) => { stored = r; } } },
  settings: { get: () => ({ observability: {} }) },
});
await service.init();
await service.record({
  category: 'config', action: 'PUT /api/users/ñ', resourceType: 'users',
  actor: { id: 'u1', email: 'ana@example.com', role: 'admin' },
  details: { status: 200, body: { name: 'Ñandú 😀', password: 'x', n: 1 } }, ip: '1.2.3.4',
});
console.log(JSON.stringify(stored, null, 2));
