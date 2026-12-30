# En qué se aparta del TypeScript

Hasta la 0.1.95 el gateway era TypeScript (`apps/gateway`, en el historial de git). El de Rust hace lo mismo, salvo lo
que está acá. Casi todo es seguridad, o un dato que el TS perdía sin avisar. Antes de borrarlo se compararon los dos con
2.668 pedidos, sobre SQLite y PostgreSQL, sin otras diferencias.

## Base, ingreso y auditoría

- El esquema se crea de una vez, en su estado final. No repite las migraciones Knex, pero abre una base que dejó el TS.
- Dos altas iniciales a la vez crean un solo dueño. En el TS podían crear dos.
- Si la base falla al anotar o cerrar una sesión, el pedido falla. El TS seguía como si hubiera salido bien.
- Las contraseñas se calculan de a una por núcleo, y el límite de intentos se vuelve a mirar al llegar el turno.
- Una configuración de SSO guardada que no se entiende es un error. El TS seguía con una vacía, y perdía la lista de
  correos reservados para los administradores.
- Un administrador deshabilitado no cuenta como "otro administrador": no se puede degradar ni borrar al último que puede
  entrar. El TS lo permitía.
- Si las herramientas elegidas para un equipo no son del endpoint, es un error. El TS le daba acceso a todas.
- Borrar una cuenta también la saca de sus equipos, y una cuenta deshabilitada no abre los registros en vivo.
- Una contraseña nueva cierra las sesiones abiertas y los permisos dados por OAuth. En el TS seguían valiendo.
- El acceso de un equipo a un endpoint y su límite de herramientas cambian juntos o no cambian, y dos cambios a la vez
  no se pisan. En el TS una falla o una carrera podían devolverle acceso a quien se lo quitaban.
- La auditoría no guarda el cuerpo de un pedido que no sea un objeto JSON (podía llevar contraseñas en claro) ni el de
  uno sin permiso. Si el detalle no entra, saca los campos más grandes y lo marca con `truncated`, en vez de cortar los
  últimos. Las direcciones se anotan decodificadas.
- Quien mira los registros en vivo los pierde a los 30 segundos de perder el permiso.
- Al conectar se prueban todas las direcciones permitidas de un nombre, no solo la primera, y cada redirección se
  revisa también si apunta a una IP escrita.
- Al apagar, los registros en vivo se cortan enseguida.
- Cada pedido deja una línea de log, no dos, y las sondas ninguna.
- `favicon.ico` sale como `image/x-icon`, y los archivos del panel no llevan `ETag` (sí `Last-Modified`).

- Entrar bien borra los intentos fallados de ese correo, no los de la IP. Con el correo bloqueado, la contraseña solo se
  mira si llega de una IP sin fallos: así nadie deja afuera a otro.
- La auditoría reconoce un secreto también por su contenido, no solo por el nombre del campo.

## SSO y SCIM

- SAML exige emisor, audiencia y una confirmación vigente, y mira el destinatario si viene. Cada respuesta sirve una
  vez. Rechaza DTD, instrucciones de procesamiento, claves RSA de menos de 2048 bits y un correo con varios valores.
- OIDC usa `nonce` y exige HTTPS. Si viene `email_verified` tiene que ser verdadero, y en un Entra de varias
  organizaciones tiene que venir.
- Pasar a ser administrador cierra las sesiones y los permisos dados por OAuth. Una cuenta deshabilitada se rechaza
  antes de darle el código.
- SCIM no cambia el correo de un administrador. Un filtro desconocido o un correo sin `@` da 400, y uno repetido 409.
- `kravn_http_requests_total` cuenta de verdad. Las métricas del proceso salen solo en Linux, y `/metrics` no se anota.
- Si `NODE_EXTRA_CA_CERTS` no se puede leer, no arranca.

## Registro, endpoints MCP y pipeline

- Apagar una herramienta sobrevive a la próxima sincronización.
- Instalar del catálogo, clonar y guardar una cadena se hacen enteros o no se hacen.
- Las conexiones stdio y SSE que se cortan se vuelven a abrir.
- Borrar un servidor borra sus datos de OAuth. Deshabilitarlo o renombrarlo devuelve su estado nuevo.
- `allow_stdio=false` también apaga los servidores stdio que ya estaban.
- No se puede pasar un servidor a `plugin`, ni sacarlo, cambiando su transporte o su dirección.
- Una credencial vacía es lo mismo que ninguna.
- Un plugin importado no puede usar el nombre de uno incluido. Las instancias no heredan las credenciales del tipo, y se
  conservan aunque el plugin no cargue.
- Las llamadas denegadas, y las que no llegan al servidor, también se auditan.
- Los resultados de un servidor no se validan contra su `outputSchema`.
- Un mensaje mal formado da -32600, un lote lleva hasta 100 mensajes, y las respuestas de un cliente se ignoran. GET y
  DELETE en las rutas MCP dan 405.
- Una falla de la base al revisar las huellas de las herramientas frena la sincronización.
- Aprobaciones: si la base falla o un patrón no se entiende, la llamada se frena.
- Los errores de la base se muestran con un texto genérico. Los de un servidor incluyen el estado HTTP.
- `/api/events` revisa la sesión cada 30 segundos.
- En la traza de una cadena, lo que no se guardó sale como `null`; tras un rechazo se ve la entrada original.
- Las plantillas de prompts corren aisladas, con límites de tiempo y tamaño. En el TS una plantilla podía ejecutar
  código en el proceso del gateway.

- Cambiar la dirección de un servidor o de una integración pide escribir de nuevo su credencial.
- Los encabezados y variables que parecen secretos se ven como `[hidden]`. No se acepta un valor que empiece con
  `enc:v1:` o `enc:v2:`, ni `command`, `args`, `env` o `url` en el servidor de un plugin.
- La huella va por herramienta, y cambiarle el nombre también pide aprobación. `tool-changes` muestra qué cambió del
  esquema, y aprobar falla si la definición cambió después de verla.
- Kravn no sigue la redirección de un servidor MCP a otro origen, tampoco de http a https.
- Las reglas de aprobación siguen valiendo cuando se renombra el servidor. La vista previa avisa si está cortada.

## Plugins

- Un control que no puede revisar algo no lo deja pasar. Una expresión mal escrita frena todo hasta corregirla; el TS la
  ignoraba.
- El texto de reemplazo es literal, las entradas vacías se ignoran, y una acción desconocida oculta el contenido.
- El HTML seguro revisa también lo que pasa de 128 KB y neutraliza las etiquetas sin cerrar.
- La protección contra inyección cubre recursos y prompts, texto oculto en los esquemas y nombres repetidos con
  caracteres invisibles. Su marca no se puede cerrar antes de tiempo.
- Los datos personales incluyen tarjetas pegadas a otros números, y las claves PEM de cualquier largo.
- La vista previa de la auditoría no lleva los secretos conocidos.
- Los plugins propios corren en un motor aislado, sin Node.js: `import`, `require` y `process` fallan con un mensaje
  claro. No hay `Intl`, `crypto.subtle`, `setInterval`, `FormData` ni streaming. Límites: 128 MB, 2 segundos de cálculo
  y 30 por llamada. Pasarse reinicia el motor, pierde lo que tuviera en memoria y, si era un
  control, frena la llamada o retiene el resultado.
- `ctx.deny()` vale aunque el plugin falle después.

## Integraciones

- Una ruta con `..`, también codificada, se rechaza en todas. Kubernetes no acepta `/` ni `%` en un nombre y tapa los
  Secrets también dentro de una lista.
- Jira: `public:"false"` queda interno, y si falta una clave se dice cuál.
- Tempo: un argumento nulo es como no mandarlo, `"false"` es no, y avisa cuando hay más resultados.
- Testmo: un número mal escrito es un error. Zoho: `record` tiene que ser un objeto.
- Odoo: un error HTTP sin detalle es una falla, y el usuario se recuerda una hora.
- Kubernetes y Argo CD: rechazan `.` y `..` en los nombres, no siguen redirecciones, respetan
  `ssrfAllowPrivateNetworks` y rechazan un certificado que solo tenga CN. `k8s_get` oculta la última configuración
  aplicada.
- Google Cloud: `token_uri` tiene que ser de Google y por HTTPS. Azure: un reintento, y fechas solo en formato ISO.
- AWS: el mes empieza en UTC. En AWS y Google Cloud los decimales de más se cortan.
- Outlook, SharePoint y Teams rechazan `..` en las rutas. Teams: fechas solo en formato ISO, y sin zona son UTC.
- Gmail: quita los saltos de línea de los destinatarios, y un adjunto `.txt` ya no tapa el cuerpo.
- HTTP: en los modos restringidos no pasa de https a http; las credenciales no siguen a otro servidor; el agente no
  define `host` ni `content-length`; una dirección con usuario y clave se rechaza, y los errores no muestran la consulta.
- Una respuesta de más de 10 MB es un error.
- Documentos: los límites cuentan caracteres, se leen CSV en UTF-16 y Windows-1252, y una tabla HTML de más de 50.000
  celdas no se completa. No se leen SYLK, DBF, Lotus ni RTF. El JPEG que sale de un HEIC no es idéntico.

## OAuth

- Los tokens de un servidor MCP valen solo para quien los emitió y para la dirección con la que se pidieron. El secreto
  del operador no se manda si cambió su destino.
- Las direcciones que publica un servidor nunca llegan a la red interna, aunque esté permitida.
- Un cliente registrado se reutiliza solo con la misma redirección y un secreto vigente. El registro no sigue
  redirecciones, y la respuesta del proveedor no se repite en los errores.
- Las renovaciones van de a una por servidor, y terminan aunque quien las pidió se vaya.
- Un `code_challenge` que no es SHA-256 se rechaza al autorizar. El permiso muestra a qué aplicación vuelve y se
  contesta una sola vez.

## Chat, automatizaciones y A2A

- Un proveedor de modelos deshabilitado no se usa. El TS lo seguía usando en las conversaciones que ya lo tenían.
- El límite de tiempo cubre la respuesta entera del modelo, que puede medir hasta 10 MB. Los errores no muestran la
  clave, y si no se pudo conectar dicen por qué. El nombre de un modelo no puede cambiar la dirección a la que se llama.
- Un mensaje viejo que hoy frenaría una política le llega al modelo como `[Message withheld by policy.]`. El TS lo
  mandaba entero.
- Los controles de entrada del chat miran también los archivos adjuntos, los recuerdos y las instrucciones y documentos
  del proyecto, uno por vez. Lo que frenan llega como `[Withheld by policy.]`. Las imágenes no se miran.
- Los archivos de una conversación suman hasta 50 MB y los documentos de un proyecto hasta 5 millones de caracteres.
- Los tokens que Anthropic leyó o guardó en su caché también cuentan para el límite de uso.
- Los archivos del chat van solo a las herramientas que son plugins de Kravn. Con dos del mismo nombre vale el último.
- El turno termina aunque quien pregunta se vaya, también sin transmisión en vivo.
- Un archivo muy grande contesta 413, y un pedido que no es un formulario, 400. Los tamaños de texto son en caracteres.
- Cambiar una plantilla o un recuerdo que no existe da 404. Dejar de compartir un proyecto también lo saca de las
  automatizaciones de esa persona.
- Automatizaciones: una fecha sin zona usa la de la automatización, y una que no se entiende da 400. No se aceptan una
  expresión vacía ni un aviso firmado sin secreto. Borrar una borra sus conversaciones, menos las que alguien contestó.
- El reloj corre hasta 8 a la vez; el TS, de a una. La dirección de un aviso no se escribe en los logs.
- El reloj se reparte entre réplicas por la base, así que cada vez corre una sola aunque Redis esté caído.
- A2A: una tarea cancelada queda cancelada aunque el modelo conteste después, y no usa más herramientas. Sin un destino de aviso válido, el
  encargo queda `rejected` y no se hace. Un destino no puede usar el identificador de otra tarea.
- A2A: los datos mal se explican con `path` y `message`, y la auditoría anota de dónde vino también al terminar.

## Intérprete de Python

- Es CPython 3.14 sobre WASI, no Pyodide. No están `sqlite3`, `ssl`, `bz2`, `lzma`, `ctypes`, `mmap`,
  `multiprocessing`, `fcntl`, `termios`, `tty`, `pty` ni `_zstd`.
- Cada corrida empieza de cero: no queda nada de la anterior. Pasarse de memoria o de pila corta solo esa.
- Los 30 segundos no cuentan el arranque. Además hay topes de 128 MB de disco, 4096 archivos y 256 abiertos.
- La biblioteca es de solo lectura y no hay enlaces. En los nombres de los archivos que devuelve, los caracteres
  invisibles y las barras pasan a `_`; los de más de 255 bytes se rechazan.
- Ocupa entre 300 y 400 MB después de la primera corrida, más hasta 768 MB por cada una en curso.
- Apagar una integración saca sus herramientas antes de contestar.

## Redis, claves y trazas

- Una `KRAVN_REDIS_URL` mal escrita no deja arrancar. Lo que se guardó en memoria durante una caída sigue valiendo.
- Las trazas no llevan la dirección pedida ni el texto de los errores, que pueden tener secretos. Las rutas se escriben
  `{id}`, y un pedido que no coincide con ninguna es `unmatched`. El tramo termina cuando salen los encabezados.

## Riesgos que tiene igual que el TS

- El ingreso por SSO no queda atado al navegador que lo empezó, `InResponseTo` no se valida y se acepta SHA-1.
- Una cuenta local creada antes se une a la del SSO con el mismo correo.
- Quien puede cambiar el comando de un servidor stdio puede leer las variables guardadas de ese servidor. Sus argumentos
  se ven en claro.
- Con `KRAVN_TRUST_PROXY` en 1, que es el valor por defecto, y sin un proxy adelante, quien llama puede inventar su IP.
- Un plugin que atrapa el error de un límite del motor y sigue, o lanza otro, no frena la llamada.
- El turno de las renovaciones de OAuth es por proceso, y los clientes registrados que nadie usa no se borran (hasta
  50.000).
- Cambiar la dirección de un proveedor de modelos conserva la clave guardada.
- Un aviso firmado se puede repetir cambiándole el encabezado que lo identifica: la firma cubre solo el cuerpo.
- Las herramientas elegidas en un proyecto, un agente o una automatización no pasan por los controles propios de un
  endpoint, como pedir aprobación. Los globales valen siempre.

## Volver atrás

El TS no abre una base SQLite creada de cero por Rust. Al revés, sí.
