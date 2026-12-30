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
  su forma. Una diferencia aceptada va en `known`, con el motivo.

`vectors/` genera respuestas de referencia de las piezas del TS que se prueban sin levantar nada: los contratos zod y
lo que escribe `crypto.ts`. Las usan las pruebas de Rust desde `crates/kravn-gateway/tests/fixtures`.
