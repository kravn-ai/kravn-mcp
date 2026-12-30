# Escenarios: sistema (`/healthz`, `/readyz`, 404 de `/api`, headers comunes)

Referencia: gateway TS (`apps/gateway`). Port: `crates/kravn-gateway`.
Cómo se corre: levantar cada uno con un `KRAVN_DATA_DIR` temporal y un `PORT` distinto, y comparar.
El TS necesita Node 22 (`better-sqlite3` está compilado para esa versión).

| Pedido | TS | Rust | Estado |
|---|---|---|---|
| `GET /healthz` | 200 `{"status":"ok"}`, `application/json; charset=utf-8` | igual | idéntico |
| `GET /readyz` | 200 `{"status":"ok"}` | igual | idéntico |
| `GET /api/no-existe` | 404 `{"error":{"code":"not_found","message":"Not found."}}` | igual | idéntico |
| headers de `/healthz` (excepto `Date`, `Connection`, `Keep-Alive`) | `vary`, `x-content-type-options`, `x-frame-options`, `referrer-policy`, `permissions-policy`, `strict-transport-security`, `content-security-policy` | iguales | idéntico |
| `GET /no-existe` (fuera de `/api`) | 200 HTML de la SPA del operador | 404 vacío | **DIVERGE** (SPA no portada todavía) |

Divergencia conocida: la SPA del operador. Se porta en su propio slice; hasta entonces este escenario
no cuenta como cubierto.
