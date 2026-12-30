import { setTimeout as realTimeout } from 'node:timers';
import { pathToFileURL } from 'node:url';
import path from 'node:path';

// Lo de estos casos es igual en Pyodide y en el Python de Rust. Lo que no (rutas de la biblioteca en los errores, módulos
// que uno trae y el otro no, los límites) se prueba en `interpreter/tests.rs`.
const gateway = path.resolve(import.meta.dirname, '../../apps/gateway/dist/interpreter/executor.js');
const { PyodideExecutor } = await import(pathToFileURL(gateway));
const executor = new PyodideExecutor(console);
// El grabador anula las esperas, y sin la suya el intérprete se corta apenas empieza.
const interpreter = {
  async run(code, files) {
    const fake = globalThis.setTimeout;
    globalThis.setTimeout = realTimeout;
    try { return await executor.run(code, files); } finally { globalThis.setTimeout = fake; }
  },
};

const b64 = (text) => Buffer.from(text).toString('base64');
const run = (name, code, files) => ({ name, tool: 'kravn_run_python', args: { code }, ...(files && { steps: [{ tool: 'kravn_run_python', args: { code }, call: { files } }] }) });

export default {
  module: 'native',
  make: (m) => m.nativePlugins({ interpreter }).find((p) => p.manifest.id === 'kravn-code-interpreter'),
  cases: [
    { name: 'sin código', steps: [{}, { code: '  \n' }, { code: 5 }, { code: null }].map((args) => ({ tool: 'kravn_run_python', args })) },
    { name: 'otra herramienta', tool: 'kravn_run_perl', args: { code: '1' } },
    run('impresión', 'print("hola", 1, 2.5, [1, "dos"], {"a": None})\nprint("ñandú 😀 日本", end="")'),
    run('la última expresión no se muestra', '1 + 1\n"texto"'),
    run('solo espacios', 'print("   \\n\\n")'),
    run('stdout y stderr', 'import sys\nprint("uno")\nprint("dos", file=sys.stderr)\nsys.stdout.write("tres")'),
    run('salida larga', 'print("x" * 5000)\nimport sys\nprint("é😀" * 3000, file=sys.stderr)'),
    run('salida muy larga', 'for i in range(20000): print(i)'),
    run('fines de línea', 'print("a\\r\\nb\\tc")\r\nprint("""x\r\ny""")\r\n'),
    run('excepción', 'def f(x):\n    return 1 / x\n\nprint("antes")\nf(0)'),
    run('excepción encadenada', 'try:\n    int("x")\nexcept ValueError as e:\n    raise RuntimeError("no se pudo") from e'),
    run('excepción propia', 'class Mia(Exception): pass\nraise Mia("ñ", 3)'),
    run('excepción con notas y grupo', 'e = ValueError("a")\ne.add_note("una nota")\nraise ExceptionGroup("varias", [e, TypeError("b")])'),
    run('error de sintaxis', 'print("a")\nif True\n    pass'),
    run('error de indentación', 'def f():\nreturn 1'),
    run('nombre parecido', 'valor = 1\nprint(valr)'),
    run('recursión', 'def f(n): return f(n + 1)\ntry:\n    f(0)\nexcept RecursionError as e:\n    print(e)'),
    run('salida normal', 'import sys\nprint("fin")\nsys.exit(3)'),
    run('salida con mensaje', 'raise SystemExit("chau")'),
    run('interrumpido', 'raise KeyboardInterrupt'),
    run('módulo que falta', 'import no_existe_este_modulo'),
    run('como programa principal', 'if __name__ == "__main__":\n    print(__name__, sorted(k for k in globals()))'),
    run('compresión de tipos', 'from dataclasses import dataclass\n@dataclass\nclass P:\n    x: int\nprint(P(3))'),
    run('avisos', 'import warnings\nwarnings.warn("cuidado")\nprint("sigue")'),
    run('entrada estándar vacía', 'try:\n    input()\nexcept (EOFError, OSError) as e:\n    print("sin entrada")'),
    run('lee un archivo', 'import csv\nwith open("datos.csv", encoding="utf-8") as f:\n    print(list(csv.reader(f)))', [{ name: 'datos.csv', b64: b64('a,b\n1,ñ\n') }]),
    run('ruta en el nombre', 'import os\nprint(sorted(os.listdir()), os.getcwd())', [{ name: '../../etc/passwd', b64: b64('x') }, { name: '/abs/con espacio.txt', b64: b64('') }]),
    run('dos archivos con el mismo nombre', 'print(open("a.txt").read())', [{ name: 'a.txt', b64: b64('primero') }, { name: 'x/a.txt', b64: b64('segundo') }]),
    run('archivos de salida', `import json, os
open("z.txt", "w").write("hola")
json.dump({"a": [1, 2]}, open("a.json", "w"))
open("b.CSV", "wb").write(bytes(range(256)))
for n in ("r.md", "p.pdf", "i.png", "h.html", "j.jpeg", "sin_extension", "x.XLSX"): open(n, "w").close()
os.mkdir("carpeta"); open("carpeta/adentro.txt", "w").write("no sale")`),
    run('más de diez archivos', 'for i in range(12): open(f"f{i}.txt", "w").write(str(i))'),
    run('demasiado grande', 'open("a.txt", "w").write("a")\nopen("grande.bin", "wb").write(bytes(15 * 1024 * 1024))\nopen("z.txt", "w").write("z")'),
    run('cambia un archivo de entrada', 'open("a.txt", "a").write("!")\nopen("b.txt", "w").write(open("a.txt").read())', [{ name: 'a.txt', b64: b64('hola') }]),
    run('archivos y error', 'open("parcial.txt", "w").write("algo")\nraise ValueError("a mitad de camino")'),
    run('sin permiso de red', 'import urllib.request\ntry:\n    urllib.request.urlopen("http://127.0.0.1:1/")\nexcept Exception as e:\n    print("sin red")'),
    run('excel, ida y vuelta', `import io, openpyxl
from openpyxl.styles import Font, PatternFill
from openpyxl.chart import BarChart, Reference
wb = openpyxl.Workbook()
ws = wb.active
ws.title = "Ventas"
ws.append(["mes", "total"])
for i in range(1, 200): ws.append([f"m{i}", i * 1.5])
ws["D1"] = "=SUM(B2:B200)"
ws["A1"].font = Font(bold=True)
ws["A1"].fill = PatternFill("solid", fgColor="FFCC00")
chart = BarChart(); chart.add_data(Reference(ws, min_col=2, min_row=1, max_row=20), titles_from_data=True); ws.add_chart(chart, "F2")
out = io.BytesIO(); wb.save(out)
again = openpyxl.load_workbook(io.BytesIO(out.getvalue()))
ws = again["Ventas"]
print(openpyxl.__version__, ws.dimensions, ws["B200"].value, ws["D1"].value, ws["A1"].font.b, ws["A1"].fill.fgColor.rgb, len(ws._charts))`),
    run('excel que no lo es', 'import openpyxl\ntry:\n    openpyxl.load_workbook("a.xlsx")\nexcept Exception as e:\n    print(repr(e))', [{ name: 'a.xlsx', b64: b64('no soy un excel') }]),
    run('importa un archivo adjunto', 'import mio\nprint(mio.doble(4))', [{ name: 'mio.py', b64: b64('def doble(x):\n    return x * 2\n') }]),
    run('sin memoria', 'x = bytearray(2_000_000_000)'),
    run('biblioteca estándar', `import base64, collections, datetime, decimal, fractions, hashlib, html, io, itertools, json, math, random, re, statistics, string, struct, textwrap, uuid, zipfile, gzip, zlib, xml.etree.ElementTree as ET, calendar, unicodedata, ipaddress, hmac, difflib, pickle, tempfile, urllib.parse, configparser, tomllib
print(statistics.mean([1, 2, 4]), statistics.stdev([1, 2, 4]), decimal.Decimal("1.10") * 3, fractions.Fraction(3, 9))
print(hashlib.sha256(b"a").hexdigest(), hashlib.md5(b"a").hexdigest(), hashlib.blake2b(b"a", digest_size=8).hexdigest(), hmac.new(b"k", b"m", "sha1").hexdigest())
print(datetime.date(2026, 1, 31) + datetime.timedelta(days=1), calendar.monthrange(2028, 2), datetime.datetime(2026, 1, 1).strftime("%A %d %B %Y"))
print(ET.fromstring("<a><b c='1'>x</b></a>")[0].attrib, re.findall(r"\\w+", "año nuevo"), unicodedata.name("ñ"))
random.seed(7); print(random.random(), random.sample(range(100), 5), math.gamma(5.5), 0.1 + 0.2, 2 ** 200)
print(zlib.crc32(b"hola"), zlib.adler32(b"hola" * 3000), gzip.decompress(gzip.compress(b"abc" * 1000)) == b"abc" * 1000)
print(textwrap.fill("uno dos tres cuatro", 8), urllib.parse.quote("a b/ñ"), tomllib.loads("a = 1"), struct.pack("<I", 7), pickle.loads(pickle.dumps({1, 2})))`),
  ],
};
