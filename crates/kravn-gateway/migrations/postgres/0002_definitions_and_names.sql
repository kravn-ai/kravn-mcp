-- Las definiciones aprobadas van por el identificador de la herramienta, y no por su nombre: un servidor podía
-- cambiarle el nombre y conservar el identificador. Se guarda también el esquema, para mostrar qué cambió.
-- Las filas de antes no tienen estos datos: el identificador lo completa `db::fingerprints` al abrir la base, y el
-- esquema la sincronización siguiente.
ALTER TABLE tool_fingerprints ADD COLUMN tool_id varchar(64);
ALTER TABLE tool_fingerprints ADD COLUMN approved_schema text;
ALTER TABLE tool_fingerprints ADD COLUMN pending_schema text;
ALTER TABLE tool_fingerprints ADD COLUMN pending_name varchar(191);

-- Los nombres que tuvo un servidor: las reglas de aprobación escritas con uno de ellos siguen valiendo.
ALTER TABLE servers ADD COLUMN former_names text;
