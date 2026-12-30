//! Los límites, y lo que el Python de WASI hace distinto que Pyodide. Lo que hacen igual se compara con el TS en
//! `plugins/native/interpreter.rs`.

use super::*;
use std::sync::LazyLock;

/// Uno para todas las pruebas: prepararlo tarda.
pub fn python() -> Interpreter {
    static PYTHON: LazyLock<Interpreter> = LazyLock::new(|| {
        let dir = beside();
        assert!(
            dir.join("python.wasm").is_file(),
            "falta Python para WASI: correr crates/scripts/fetch-python.sh"
        );
        Interpreter::new(dir)
    });
    PYTHON.clone()
}

async fn run(code: &str) -> Outcome {
    python().run(code.into(), Vec::new()).await
}

/// Con un segundo de tiempo, en lugar de treinta.
async fn hurried(code: &str) -> (Outcome, Duration) {
    // El turno y la preparación no cuentan.
    run("").await;
    let quick = Interpreter {
        timeout: Duration::from_secs(1),
        ..python()
    };
    let started = Instant::now();
    (quick.run(code.into(), Vec::new()).await, started.elapsed())
}

/// Corre algo que tiene que andar y da lo que imprimió.
async fn printed(code: &str) -> String {
    let done = run(code).await;
    assert!(done.ok, "{}", done.stderr);
    done.stdout
}

#[tokio::test]
async fn time_runs_out() {
    for code in [
        "while True: pass",
        "while True:\n    try:\n        while True: pass\n    except BaseException: pass",
        "import time\ntime.sleep(1000)",
        "import select\nselect.select([], [], [], 1000)",
        // Una sola instrucción de Python, que nunca vuelve al intérprete.
        "9 ** 9 ** 9",
        "import re\nre.match('(a+)+b', 'a' * 100)",
        "import os\nwhile True: os.stat('/')",
        "while True: print('x' * 100_000)",
        "import os\nfd = os.open('a', os.O_RDWR | os.O_CREAT)\nwhile True: os.pwrite(fd, bytes(1_000_000), 0)",
    ] {
        let (done, took) = hurried(code).await;
        assert!(done.timed_out && !done.ok, "{code}: {}", done.stderr);
        assert_eq!(done.stderr, "Execution timed out after 1000 ms.");
        assert_eq!(done.stdout, "");
        assert!(took < Duration::from_secs(5), "{code}: {took:?}");
    }
    assert_eq!(printed("print('sigue')").await, "sigue\n");
}

#[tokio::test]
async fn memory_runs_out() {
    for code in [
        "x = []\nwhile True: x.append(bytearray(10_000_000))",
        "x = 'a'\nwhile True: x += x",
        "x = bytearray(2_000_000_000)",
    ] {
        let done = run(code).await;
        assert!(!done.ok, "{code}");
        assert!(done.stderr.contains("MemoryError"), "{}", done.stderr);
    }
    // Hay lugar para bastante, pero no más que el tope.
    let code = "x = bytearray(600 << 20)\ntry:\n    y = bytearray(200 << 20)\nexcept MemoryError: print('lleno')";
    assert_eq!(printed(code).await, "lleno\n");
}

#[tokio::test]
async fn a_native_stack_overflow_only_ends_that_run() {
    let done = run("x = []\nfor _ in range(10**6): x = [x]\ndel x").await;
    assert!(!done.ok);
    assert_eq!(done.stderr, "wasm trap: call stack exhausted");
    assert_eq!(printed("print('sigue')").await, "sigue\n");
}

#[tokio::test]
async fn the_disk_fills_up() {
    let code = r#"
import errno, os
def full(what):
    try:
        what()
    except OSError as e:
        print(errno.errorcode[e.errno])
def grow():
    with open('a', 'wb', buffering=0) as f:
        while True:
            f.write(bytes(10 << 20))
def sparse():
    with open('b', 'wb') as f: f.truncate(1 << 40)
def far():
    with open('c', 'wb') as f:
        f.seek(1 << 50)
        f.write(b'x')
def many():
    os.mkdir('d')
    for i in range(10_000): open(f'd/{i}', 'w').close()
full(grow)
print(os.path.getsize('a') >> 20)
os.remove('a')
full(sparse)
full(far)
full(many)
full(lambda: os.mkdir('e'))
# Lo que se borra vuelve a estar libre.
import shutil
shutil.rmtree('d')
open('ok.txt', 'w').write('x')
"#;
    let done = run(code).await;
    assert_eq!(done.stdout, "ENOSPC\n120\nENOSPC\nENOSPC\nENOSPC\nENOSPC\n");
    assert_eq!(done.stderr, "");
    let names: Vec<_> = done.outputs.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["b", "c", "ok.txt"]);

    let big = vec![0; MAX_DISK + 1];
    let done = python().run("1".into(), vec![("a".into(), big)]).await;
    assert_eq!(
        done.stderr,
        "The files do not fit in the sandbox (128 MB in total)."
    );
}

#[tokio::test]
async fn open_files_and_logs_have_a_limit() {
    let code = "f = []\ntry:\n    while True: f.append(open('a', 'w'))\nexcept OSError as e: print(e.strerror, len(f) < 256)";
    assert_eq!(printed(code).await, "No file descriptors available True\n");
    let code = "import sys\nfor _ in range(200): print('é' * 1_000_000); print('ñ' * 1_000_000, file=sys.stderr)";
    let done = run(code).await;
    assert!(done.ok);
    assert_eq!(done.stdout, "é".repeat(MAX_LOG));
    assert_eq!(done.stderr, "ñ".repeat(MAX_LOG));
}

#[tokio::test]
async fn nothing_of_a_run_is_seen_by_the_next() {
    let code = r#"
import builtins, json, os, sys
json.dumps = lambda *a: 'pisado'
builtins.secreto = 'x'
os.environ['SECRETO'] = 'x'
for path in ('/tmp/secreto', '/work/secreto', '/secreto', '/run/secreto'):
    open(path, 'w').write('x')
for change in (
    lambda: open('/lib/python3.14/json/__init__.py', 'w'),
    lambda: open('/lib/python3.14/nuevo.py', 'w'),
    lambda: os.remove('/lib/python3.14/os.py'),
    lambda: os.rename('/lib', '/lib2'),
    lambda: os.rename('/tmp/secreto', '/lib/python3.14/os.py'),
    lambda: os.utime('/lib/python3.14/os.py', (1, 1)),
    lambda: os.mkdir('/lib/python3.14/site-packages/nuevo'),
):
    try:
        change()
        print('se pudo')
    except OSError as e:
        print(e.errno, end=' ')
"#;
    assert_eq!(printed(code).await, "69 69 69 69 69 69 69 ");
    let code = r#"
import builtins, json, os
print(json.dumps([1]), hasattr(builtins, 'secreto'), dict(os.environ))
print(sorted(os.listdir('/')), os.listdir('/tmp'), os.listdir('/work'), sorted(os.listdir('/run')))
"#;
    let clean =
        "[1] False {'HOME': '/tmp'}\n['lib', 'run', 'tmp', 'work'] [] [] ['cell.py', 'main.py']\n";
    assert_eq!(printed(code).await, clean);
}

#[tokio::test]
async fn the_host_is_out_of_reach() {
    let code = r#"
import os
root = os.path.realpath('/')
for path in ('/etc/passwd', '../../../../../../etc/passwd', '/proc/self/environ', '/dev/null', '/lib/../../etc/passwd', '/Users', '/home'):
    print(os.path.exists(path), end=' ')
print(os.listdir('/work/../../../..') == os.listdir('/'))
for link in (os.symlink, os.link):
    try:
        link('/etc/passwd', 'enlace')
    except OSError as e:
        print(e.errno, end=' ')
import socket
for use in (lambda: socket.socket().connect(('127.0.0.1', 80)), lambda: os.system('id'), lambda: os.popen('id').read()):
    try:
        use()
        print('se pudo')
    except Exception as e:
        print('no', end=' ')
"#;
    let none = "False False False False False False False True\n58 58 no no no ";
    assert_eq!(printed(code).await, none);
}

#[tokio::test]
async fn names_are_made_safe() {
    let code = r#"
open('a\nb.txt', 'w').close()
open('c\\..\\d.txt', 'w').close()
open('e\u202etxt.exe', 'w').close()
open('ñ 😀.txt', 'w').close()
for name in (b'\xff.txt', 'x' * 256, 'y' * 5000, 'nul\0.txt'):
    try:
        open(name, 'w')
        print('se pudo')
    except (OSError, ValueError) as e:
        print('no', end=' ')
"#;
    let done = run(code).await;
    assert_eq!(done.stdout, "no no no no ", "{}", done.stderr);
    let names: Vec<_> = done.outputs.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["a_b.txt", "c_.._d.txt", "e_txt.exe", "ñ 😀.txt"]);

    for name in ["..", ".", "", "a/.."] {
        let done = python()
            .run("print(1)".into(), vec![(name.into(), vec![1])])
            .await;
        let text = format!("The file cannot be used because of its name: {name}");
        assert_eq!((done.ok, done.stderr), (false, text));
    }
}

#[tokio::test]
async fn the_work_folder_may_be_gone() {
    for code in [
        "import os\nos.rmdir('/work')",
        "import os\nos.rename('/work', '/otra')\nopen('/work', 'w').close()",
    ] {
        let done = run(code).await;
        assert!(done.ok && done.outputs.is_empty(), "{}", done.stderr);
    }
}

#[tokio::test]
async fn an_unclosed_file_is_complete() {
    let code = "def f(): return g\ng = open('a.txt', 'w')\ng.write('hola')";
    assert_eq!(run(code).await.outputs[0].bytes, b"hola");
}

#[tokio::test]
async fn runs_take_turns() {
    let slow = python();
    // Quien pidió se va: la ejecución sigue y conserva el turno hasta el final.
    let left = slow.run("import time\ntime.sleep(0.5)".into(), Vec::new());
    assert!(tokio::time::timeout(Duration::from_millis(100), left)
        .await
        .is_err());
    let all = (0..5).map(|i| {
        let python = python();
        async move { python.run(format!("print({i})"), Vec::new()).await.stdout }
    });
    let all = futures_util::future::join_all(all).await;
    assert_eq!(all, ["0\n", "1\n", "2\n", "3\n", "4\n"]);
}

#[tokio::test]
async fn it_says_when_python_is_missing() {
    let done = Interpreter::new("/no/existe".into())
        .run("1".into(), Vec::new())
        .await;
    assert!(!done.ok);
    assert_eq!(done.stderr, "The Python runtime is not installed on this server: run crates/scripts/fetch-python.sh, or set KRAVN_PYTHON_DIR.");
}

/// Los datos los hizo el zlib de siempre.
#[tokio::test]
async fn zlib_works_like_the_real_one() {
    let code = r#"
import base64, gzip, io, zipfile, zlib
data = b'hola mundo, ' * 20 + bytes(range(50))
z = base64.b64decode('eJzLyM9JVMgtzUvJ11HIGAFsBkYmZhZWNnYOTi5uHl4+fgFBIWERUTFxCUkpaRlZOXkFRSVlFVU1dQ1NLW0dXT19A0MAcLtYxg==')
gz = base64.b64decode('H4sIAAEAAAAC/8vIz0lUyC3NS8nXUcgYAWwGRiZmFlY2dg5OLm4eXj5+AUEhYRFRMXEJSSlpGVk5eQVFJWUVVTV1DU0tbR1dPX0DQwD1qTdcIgEAAA==')
assert zlib.decompress(z) == zlib.decompress(gz, 31) == zlib.decompress(gz, 47) == zlib.decompress(z, 47) == gzip.decompress(gz) == data
assert zlib.adler32(data).to_bytes(4) == z[-4:]

# De a un byte, y con sobrante.
for source, wbits in ((z, 15), (gz, 31), (gz, 47), (z[2:-4], -15)):
    d, out = zlib.decompressobj(wbits), b''
    for i in range(len(source)):
        out += d.decompress(source[i:i + 1])
    assert out + d.flush() == data and d.eof, wbits
d = zlib.decompressobj()
assert d.decompress(z + b'sobra') == data and d.unused_data == b'sobra'

# Con tope de salida.
big = bytes(1_000_000) + bytes(i * i % 251 for i in range(1_000_000))
packed = zlib.compress(big, 9)
d, rest, parts = zlib.decompressobj(), packed, []
while not d.eof:
    part = d.decompress(rest, 1000)
    assert len(part) <= 1000 and (part or d.eof)
    rest = d.unconsumed_tail
    parts.append(part)
assert b''.join(parts) == big

# Por partes, con cada forma de vaciar.
for level in range(-1, 10):
    c = zlib.compressobj(level)
    out = c.compress(big[:7]) + c.flush(zlib.Z_SYNC_FLUSH)
    assert zlib.decompressobj().decompress(out) == big[:7]
    out += c.compress(big[7:]) + c.flush(zlib.Z_FULL_FLUSH) + c.flush()
    assert zlib.decompress(out) == big
assert gzip.decompress(gzip.compress(big)) == zlib.decompress(zlib.compress(big, wbits=31), 31) == big
assert zlib.decompress(zlib.compress(b'')) == b''

for bad in (b'no es zlib', z[:-10], z[:-1] + b'x', b''):
    try:
        zlib.decompress(bad)
        print('se pudo', bad)
    except zlib.error:
        pass

# Muchos a la vez: con tope, y sin quedar ocupados.
try:
    keep = [zlib.decompressobj() for _ in range(100)]
    print('sin tope')
except OSError:
    pass
keep = None
for _ in range(1000): zlib.compress(b'x')

out = io.BytesIO()
with zipfile.ZipFile(out, 'w', zipfile.ZIP_DEFLATED) as f:
    f.writestr('a', big)
    f.writestr('b', data)
with zipfile.ZipFile(out) as f:
    assert f.testzip() is None and f.read('a') == big and f.read('b') == data
print('bien')
"#;
    assert_eq!(printed(code).await, "bien\n");
}

#[tokio::test]
async fn a_zip_bomb_hits_the_limits() {
    let code = r#"
import zlib
c = zlib.compressobj(9)
bomb = b''.join(c.compress(bytes(10 << 20)) for _ in range(100)) + c.flush()
print(len(bomb) < 2 << 20)
zlib.decompress(bomb)
"#;
    let done = run(code).await;
    assert_eq!(done.stdout, "True\n");
    assert!(done.stderr.contains("MemoryError"), "{}", done.stderr);
}

#[test]
fn text_is_cut_like_javascript() {
    assert_eq!(cut("añ😀b", 2), "añ");
    assert_eq!(cut("añ😀b", 3), "añ");
    assert_eq!(cut("añ😀b", 4), "añ😀");
    assert_eq!(cut("añ", 9), "añ");
}
