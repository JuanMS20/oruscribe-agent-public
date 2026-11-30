#!/usr/bin/env python3

import re
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

RAIZ = Path(__file__).resolve().parent.parent
# El paquete publicable de Linux sale solo de Release Linux (ver BUG glibc 0.8.7).
WORKFLOWS = (".github/workflows/release-linux.yml",)
EXTRACCION = re.compile(r"^\s*version=\$\(sed[^\n]*Cargo\.toml[^\n]*\)\s*$", re.MULTILINE)


def main():
    bash_git = Path("C:/Program Files/Git/bin/bash.exe")
    bash = str(bash_git) if bash_git.is_file() else shutil.which("bash")
    if not bash:
        print("Falta bash para probar la extracción de versión de Linux")
        return 1

    fallos = []
    for relativo in WORKFLOWS:
        texto = (RAIZ / relativo).read_text(encoding="utf-8")
        coincidencias = EXTRACCION.findall(texto)
        if len(coincidencias) != 1:
            fallos.append(f"{relativo}: se esperaba una extracción de versión ejecutable")
            continue

        comando = coincidencias[0].strip()
        for nombre, salto in (("CRLF", b"\r\n"), ("LF", b"\n")):
            with tempfile.TemporaryDirectory(prefix="orus-workflow-") as carpeta:
                manifiesto = Path(carpeta) / "Cargo.toml"
                manifiesto.write_bytes(
                    b"[workspace.package]" + salto + b'version = "9.9.9"' + salto
                )
                ruta = shlex.quote(manifiesto.as_posix())
                prueba = comando.replace("Cargo.toml", ruta) + '\nprintf "%s" "$version"'
                resultado = subprocess.run(
                    [bash, "-c", prueba],
                    capture_output=True,
                    text=True,
                    encoding="utf-8",
                )
                if resultado.returncode != 0 or resultado.stdout != "9.9.9":
                    fallos.append(
                        f"{relativo}: {nombre} produjo {resultado.stdout!r} "
                        f"(código {resultado.returncode}): {resultado.stderr.strip()}"
                    )

    if fallos:
        print("La versión del paquete Linux no es válida:")
        for fallo in fallos:
            print(f"  {fallo}")
        return 1

    print("OK: Release Linux extrae la versión con CRLF y LF")
    return 0


if __name__ == "__main__":
    sys.exit(main())
