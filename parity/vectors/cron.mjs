// Lo que contesta el `cron-parser` del TypeScript, con la misma llamada de `computeNextRun`.
//   node parity/vectors/cron.mjs > crates/kravn-gateway/tests/fixtures/cron.json
import { createRequire } from 'node:module';

const require = createRequire(new URL('../../apps/gateway/node_modules/', import.meta.url));
const parser = require('cron-parser');

const EXPRESSIONS = [
  // Las de todos los días.
  '* * * * *', '*/5 * * * *', '0 9 * * 1', '30 2 * * *', '0 0 * * *', '15 1 * * *', '0 */2 * * *', '0 0 1 * *',
  '0 9-17 * * 1-5', '0,30 8,20 * * *', '5-59/20 3 * * *', '7/15 * * * *', '0 0 1 1 *', '59 23 31 12 *', '0 1-3 * * *',
  // Con segundos, y con menos campos.
  '*/10 * * * * *', '30 0 12 * * *', '5', '3 *', '0 12 *', '1 * *', '1 1 1 1',
  // Nombres, días de la semana, último día y tercer lunes.
  '0 0 * JAN Mon', '0 0 * jan-mar sun-tue', '0 0 * * 7', '0 0 * * 5-7', '0 0 * * 0-6', '0 0 * * */2', '0 0 * * 0/3',
  '0 0 L * *', '0 0 L 2 *', '0 0 L,15 * *', '0 0 L,15 2 *', '0 0 15L * *', '0 0 * * 5L', '0 0 * * 1,5L', '0 0 * * 7L', '0 0 * * 1#3', '0 0 * * MON#1',
  '0 0 * * 0#5', '0 0 13 * 5', '0 0 1-7 * 1', '0 0 ? * 1', '0 0 1 * ?', '0 0 */2 * 1', '0 0 */2 * *', '0 0 1-31 * 1',
  '0 0 1-30 * 1', '0 0 29 2 *', '0 0 31 * *', '0 0 29-31 2 *', '0 0 1,1 * *', '0 1,1,2 * * *',
  '@yearly', '@monthly', '@weekly', '@daily', '@hourly', ' 0  9 * * 1 ',
  // Lo que se acepta aunque no parezca.
  '5* * * * *', '1-5-9 * * * *', '0 0 * * 0-', '05 08 * * *', '0 0 * * *#2', '*/99 * * * *', '0 0 LW * *',
  // Lo que no vale.
  '60 * * * *', '* 24 * * *', '* * 0 * *', '* * 32 * *', '* * * 13 *', '* * * * 8', '* * * * L', '* * * * L5', '0 0 30 2 *', '0 0 31 4 *',
  '0 0 31 4,6 *', 'a * * * *', '0 0 * foo *', '0 0 * * lunes', '* * * * * * *', '*/0 * * * *', '*/ * * * *', '/5 * * * *', '5-1 * * * *',
  '-5 * * * *', '- * * * *', '5- * * * *', '1,,2 * * * *', ', * * * *', '1/2/3 * * * *', '* * * * 1#6', '* * * * 1#0', '* * * * 1#', '* * * * #2',
  '* * * * 1,2#1', '* * * * 1-2#1', '* * * * 1#1#1', '*? * * * *', '? * * * *', '0 0 *? * *', '1.5 * * * *', '+1 * * * *', '@reboot', '@Daily',
  '99999999999999999999 * * * *', '*/99999999999999999999 * * * *', 'ene * * * *', '0 0 * january *',
];

// Un día cualquiera, un fin de febrero, los cambios de hora de cada zona, y en medio de la hora repetida.
const TIMES = {
  UTC: ['2026-01-15T10:20:30.500Z', '2026-02-28T23:59:59.999Z', '2027-12-31T00:00:00.000Z'],
  'America/New_York': ['2026-03-08T05:10:00.000Z', '2026-11-01T04:10:00.000Z', '2026-11-01T06:10:05.000Z'],
  'Europe/Madrid': ['2026-03-29T00:59:59.000Z', '2026-10-24T22:30:00.000Z'],
  'America/Argentina/Buenos_Aires': ['2026-06-30T02:59:00.000Z'],
  // Cambia de a media hora; dos a la medianoche; y una que no está a horas enteras. La Habana, en años viejos: el Node
  // que graba no conoce lo que cambió en 2026.
  'Australia/Lord_Howe': ['2026-04-04T13:10:00.000Z', '2026-10-03T14:10:00.000Z'],
  'America/Havana': ['2019-03-10T03:10:00.000Z', '2019-11-03T03:10:00.000Z', '2019-11-03T05:10:00.000Z'],
  'America/Santiago': ['2026-04-05T02:10:00.000Z', '2026-09-06T02:10:00.000Z'],
  'Asia/Kathmandu': ['2026-01-31T18:10:00.000Z'],
  'america/new_york': ['2026-07-01T00:00:00.000Z'],
};

const cases = [];
const record = (cron, timezone, from) => {
  const next = [];
  try {
    let at = new Date(from);
    for (let i = 0; i < 4; i++) {
      at = parser.parseExpression(cron, { currentDate: at, tz: timezone }).next().toDate();
      next.push(at.toISOString());
    }
  } catch {}
  cases.push({ cron, timezone, from, next });
};
for (const [timezone, times] of Object.entries(TIMES)) {
  for (const from of times) for (const cron of EXPRESSIONS) record(cron, timezone, from);
}
record('0 0 * * *', 'Marte/Olympus', '2026-01-01T00:00:00.000Z');
console.log(`[\n${cases.map((c) => JSON.stringify(c)).join(',\n')}\n]`);
