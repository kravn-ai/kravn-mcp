# Corre una sola vez, antes de cualquier código ajeno: instala los paquetes y compila la biblioteca, que después
# es de solo lectura. Sin esto, cada ejecución compilaría otra vez lo que importa.
import compileall
import glob
import shutil
import zipfile

for wheel in sorted(glob.glob('/wheels/*.whl')):
    with zipfile.ZipFile(wheel) as z:
        z.extractall('/lib/python3.14/site-packages')
shutil.rmtree('/wheels')
compileall.compile_dir('/lib/python3.14', quiet=2)
