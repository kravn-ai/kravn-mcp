import gc, os, sys, traceback  # El `exec` queda en la línea 7, que sale en los errores: la misma que en el TS.
with open('/run/cell.py', encoding='utf-8', newline='') as f:
    code = f.read()
os.chdir('/work'), sys.path.insert(0, '')
out, err, ok, cell = sys.stdout, sys.stderr, True, {'__name__': '__main__'}
try:
    exec(compile(code, '<cell>', 'exec'), cell)
except SystemExit:
    pass
except BaseException:
    ok = False
    traceback.print_exc(file=err)
# Un archivo que quedó sin cerrar también es un resultado: acá se cierra.
cell.clear()
gc.collect()
for stream in (out, err):
    try:
        stream.flush()
    except Exception:
        pass
# Sin el cierre ordenado del intérprete, que tarda y no deja nada.
os._exit(0 if ok else 1)
