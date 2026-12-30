#!/bin/sh
# Baja el Python que usa `kravn_run_python`: CPython compilado para WASI, más openpyxl. No se guarda en git.
#
#   crates/scripts/fetch-python.sh [carpeta]     (por defecto, crates/assets/python)
#
# Es una versión publicada (inmutable) de https://github.com/brettcannon/cpython-wasi-build, de uno de los
# mantenedores de CPython. Para cambiarla hay que cambiar también su SHA-256.
set -eu

version=3.14.11
name=python-$version-wasi_sdk-24.zip
sha256=b14b2a33a64ab8b48cc21ab0fcc87d6164de8b60edb174d75a031ccea5112a81
url=https://github.com/brettcannon/cpython-wasi-build/releases/download/v$version/$name

crates=$(cd "$(dirname "$0")/.." && pwd)
wheels=$crates/../apps/gateway/assets/pyodide-wheels
dir=${1:-$crates/assets/python}

if command -v sha256sum > /dev/null; then sum=sha256sum; else sum="shasum -a 256"; fi
check() {
  got=$($sum "$1" | cut -d' ' -f1)
  [ "$got" = "$2" ] || { echo "$1: SHA-256 $got, expected $2" >&2; exit 1; }
}

mkdir -p "$(dirname "$dir")"
new=$(mktemp -d "$dir.XXXXXX")
trap 'rm -rf "$new"' EXIT
mkdir "$new/python" "$new/python/wheels"

curl -fsSL --proto '=https' --proto-redir '=https' -o "$new/python.zip" "$url"
check "$new/python.zip" "$sha256"
unzip -q "$new/python.zip" -d "$new/python"

cp "$wheels"/*.whl "$new/python/wheels/"
check "$new/python/wheels/et_xmlfile-2.0.0-py3-none-any.whl" 7a91720bc756843502c3b7504c77b8fe44217c85c537d85037f0f536151b2caa
check "$new/python/wheels/openpyxl-3.1.5-py2.py3-none-any.whl" 5282c12b107bffeef825f4617dc029afaf41d0ea60823bbb665ef3079dc79de2

chmod -R u=rwX,go=rX "$new/python"
rm -rf "$dir"
mv "$new/python" "$dir"
echo "Python $version: $dir"
