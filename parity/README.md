# Comparación con el gateway en TypeScript

`compare.mjs` levanta los dos gateways vacíos, les manda los mismos pedidos y muestra en qué difieren: estado,
headers y cuerpo. Sale con error si hay alguna diferencia.

```sh
npx -y pnpm@9 --filter @kravn/gateway build        # el TS, una vez
cargo build --manifest-path crates/Cargo.toml
node parity/compare.mjs                            # todo
node parity/compare.mjs auth settings/             # solo esos grupos
```

- Necesita Node 22: `better-sqlite3` está compilado para esa versión.
- Con `KRAVN_TEST_POSTGRES=postgres://…` corre también en PostgreSQL. `cargo test` usa la misma variable. Tiene que
  ser un servidor de pruebas: cada corrida deja esquemas nuevos.
- Los pedidos están en `scenarios/<grupo>/*.mjs`. Lo que cambia en cada corrida (tokens, ids, fechas) se compara por
  su forma. Una diferencia aceptada va en `known`, con el motivo. Un escenario puede ser una función que levanta lo que
  necesita (`sso/` usa el proveedor de identidad de `idp.mjs`), y con `view` elegir qué parte de la respuesta comparar.

`infra.mjs` prueba que los dos conviven sobre la misma infraestructura opcional: cuentan los intentos en el mismo Redis
(`KRAVN_TEST_REDIS=redis://…`, que también usa `cargo test`) y cada uno lee lo que cifró el otro con la clave en un Vault.

`vectors/` genera respuestas de referencia de las piezas del TS que se prueban sin levantar nada: los contratos zod,
lo que escribe `crypto.ts` y las respuestas SAML, válidas y atacadas, con lo que contesta `node-saml`. Las usan las pruebas de Rust desde `crates/kravn-gateway/tests/fixtures`.
