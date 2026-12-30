// Lo que contesta Nunjucks con cada filtro y cada forma de la sintaxis, para probar que en Rust dan igual.
//   node parity/vectors/templates.mjs > crates/kravn-gateway/tests/fixtures/templates.json
import { renderTemplate } from '../../apps/gateway/dist/prompts/render.js';

const values = {
  s: ' hola mundo ', t: 'Ñandú & <b>co</b>', n: 3, f: 2.5, neg: -7.25, z: 0, si: true, no: false, nada: null, vacio: '',
  xs: ['b', 'a', 'C'], ns: [3, 1, 2], o: { b: 1, a: 'ñ' }, os: [{ n: 'x', g: 1, ok: true }, { n: 'y', g: 2 }, { n: 'z', g: 1, ok: false }],
  largo: 'uno dos tres cuatro cinco seis siete', lineas: 'a\nb\n\nc',
};
const templates = [
  // Cómo se muestra cada valor.
  ...Object.keys(values).map((k) => `{{ ${k} }}`), '{{ falta }}', '{{ falta.algo.mas }}', '{{ o.a }}{{ o["b"] }}{{ xs[0] }}{{ xs[9] }}', '{{ os[1].n }}', '{{ [1, "a", none, true] }}', '{{ {"a": 1} }}', '{{ none }}', '{{ 1.0 }} {{ 1e3 }}',
  // Filtros.
  '{{ neg | abs }}', '{{ s | capitalize }}', '{{ s | trim | capitalize }}', '{{ "ab" | center(6) }}|', '{{ falta | default("x") }}', '{{ vacio | default("x") }}', '{{ vacio | default("x", true) }}', '{{ nada | default("x") }}', '{{ falta | d("x") }}',
  '{% for k, v in o | dictsort %}{{ k }}={{ v }};{% endfor %}', '{{ o | dump }}', '{{ xs | dump }}', '{{ o | dump(2) }}', '{{ s | dump }}', '{{ nada | dump }}', '{{ t | escape }}', '{{ t | e }}', '{{ t | safe }}', '{{ t | forceescape }}',
  '{{ xs | first }}{{ xs | last }}', '{{ s | first }}|', '{% for g, items in os | groupby("g") %}{{ g }}:{{ items | length }};{% endfor %}', '{{ lineas | indent }}', '{{ lineas | indent(2) }}', '{{ lineas | indent(2, true) }}',
  '{{ "12px" | int }}', '{{ "x" | int }}', '{{ "x" | int(5) }}', '{{ f | int }}', '{{ "2.5" | float }}', '{{ "x" | float }}', '{{ n | float }}', '{{ xs | join }}', '{{ xs | join(", ") }}', '{{ os | join("-", "n") }}', '{{ ns | join("+") }}',
  '{{ xs | length }}{{ s | length }}{{ o | length }}{{ falta | length }}{{ nada | length }}', '{{ "abc" | list }}', '{{ o | list | length }}', '{{ t | lower }}', '{{ t | upper }}', '{{ lineas | nl2br }}', '{{ xs | reverse }}', '{{ "abc" | reverse }}', '{{ s | replace("o", "0") }}', '{{ s | replace("o", "0", 1) }}', '{{ n | replace("3", "4") }}',
  '{{ f | round }}', '{{ neg | round }}', '{{ 2.345 | round(2) }}', '{{ 2.341 | round(2, "ceil") }}', '{{ 2.349 | round(1, "floor") }}', '{{ n | round }}',
  '{% for i in os | selectattr("ok") %}{{ i.n }}{% endfor %}', '{% for i in os | rejectattr("ok") %}{{ i.n }}{% endfor %}', '{% for c in ns | slice(2) %}[{{ c | join(",") }}]{% endfor %}', '{% for c in ns | batch(2) %}[{{ c | join(",") }}]{% endfor %}', '{% for c in ns | batch(2, 0) %}[{{ c | join(",") }}]{% endfor %}',
  '{{ xs | sort }}', '{{ ns | sort }}', '{{ ns | sort(true) }}', '{{ xs | sort(false, true) }}', '{% for i in os | sort(true, false, "n") %}{{ i.n }}{% endfor %}', '{{ n | string }}', '{{ t | striptags }}', '{{ ns | sum }}', '{{ os | sum("g") }}', '{{ ns | sum(none, 10) }}', '{{ s | title }}', '{{ "HOLA mundo" | title }}', '{{ s | trim }}|',
  '{{ largo | truncate(12) }}', '{{ largo | truncate(12, true) }}', '{{ largo | truncate(12, true, "?") }}', '{{ largo | truncate }}', '{{ t | urlencode }}', '{{ o | urlencode }}', '{{ largo | wordcount }}', '{{ os | map("n") }}', '{{ ns | select("odd") | join }}', '{{ ns | reject("odd") | join }}', '{{ xs | unique }}', '{{ ns | max }}',
  // Bloques.
  '{% if si and not no %}a{% elif z %}b{% else %}c{% endif %}', '{% if xs %}a{% endif %}{% if o %}b{% endif %}{% if vacio %}c{% endif %}{% if "0" %}d{% endif %}', '{{ "a" if si else "b" }}{{ "a" if no }}', '{% for x in xs %}{{ loop.index }}{{ loop.index0 }}{{ loop.revindex }}{{ loop.first }}{{ loop.last }}{{ loop.length }}{{ x }} {% endfor %}', '{% for x in [] %}{% else %}vacío{% endfor %}', '{% for x in falta %}x{% endfor %}', '{% for k, v in o %}{{ k }}={{ v }};{% endfor %}', '{% for i in range(3) %}{{ i }}{% endfor %}{% for i in range(1, 6, 2) %}{{ i }}{% endfor %}',
  '{% set x = 5 %}{{ x + 1 }}', '{% set x %}bloque{% endset %}{{ x }}', '{% macro m(a, b="d") %}{{ a }}-{{ b }}{% endmacro %}{{ m(1) }} {{ m(1, b=2) }}', '{# nada #}x', '{% raw %}{{ x }}{% endraw %}', '{% filter upper %}abc{% endfilter %}', 'a\n  {% if si %}\n  b\n  {% endif %}\nc', '{%- if si -%} x {%- endif %} y', '{% for x in xs %}\n- {{ x }}\n{% endfor %}\nfin',
  // Operaciones.
  '{{ n + 1 }} {{ n + "1" }} {{ "1" + n }} {{ n - 1 }} {{ n * 2 }} {{ n / 2 }} {{ 4 / 2 }} {{ n // 2 }} {{ n % 2 }} {{ n ** 2 }} {{ -n }}', '{{ "a" ~ 1 ~ falta }}', '{{ n == 3 }} {{ n == "3" }} {{ n === "3" }} {{ n != 3 }} {{ n > 2 }} {{ n <= 3 }}', '{{ "a" in xs }} {{ "z" in xs }} {{ "ol" in s }} {{ "a" in o }} {{ "z" not in xs }}', '{{ n is odd }} {{ n is even }} {{ falta is defined }} {{ n is number }} {{ s is string }} {{ nada is none }} {{ n is divisibleby(3) }}', '{{ si or no }} {{ vacio or "x" }} {{ s and n }}', '{{ xs[0:2] }} {{ xs[1:] }} {{ xs[::-1] }}', '{{ xs.length }} {{ s.length }} {{ s.toUpperCase() }} {{ xs.join("-") }} {{ s.trim() }} {{ s.split("o") }}', '{{ cycler("a", "b").next() }}', '{{ joiner(",")() }}',
  // Errores.
  '{{ x | nofilter }}', '{% if %}', '{% if si %}', '{{ falta() }}', '{% include "x" %}', '{{ "a" - 1 }}', '{{ x', '{% nada %}',
];
const out = templates.map((template) => {
  try { return { template, text: renderTemplate(template, values) }; } catch (e) { return { template, error: e.message }; }
});
process.stdout.write(`{ "values": ${JSON.stringify(values)}, "cases": [\n${out.map((x) => JSON.stringify(x)).join(',\n')}\n] }\n`);
