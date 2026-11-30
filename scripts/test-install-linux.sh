#!/bin/sh
# Instalación y desinstalación reales en Linux, sobre un prefijo temporal.
#
#   sh scripts/test-install-linux.sh [binario]
#
# Comprueba: rechazo de un paquete con glibc inalcanzable, instalación con
# install.sh, ldd, lanzador .desktop, humo de la copia instalada (si hay
# xvfb-run), `--uninstall` que TERMINA y limpia binario/lanzador/icono/autostart,
# y que una copia portátil no borra el autostart de otra instalación.
set -eu

repo=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
bin=${1:-${ORUS_BIN:-$repo/target/release/orus-shell}}
work=$(mktemp -d "${TMPDIR:-/tmp}/orus-install-XXXXXX")
trap 'rm -rf "$work"' EXIT HUP INT TERM

ok() { printf 'ok: %s\n' "$1"; }
fallo() {
  printf 'FALLO: %s\n' "$1" >&2
  exit 1
}

[ -x "$bin" ] || fallo "no existe el binario release: $bin"

pkg=$work/pkg
mkdir -p "$pkg"
cp "$bin" "$pkg/oruscribe-agente"
cp "$repo/frontend/dist/logo-512.png" "$pkg/icon.png"
cp "$repo/build/linux/install.sh" "$pkg/install.sh"
pide=$(objdump -T "$bin" |
  sed -n 's/.*GLIBC_\([0-9][0-9]*\.[0-9][0-9]*\).*/\1/p' |
  sort -u -t. -k1,1n -k2,2n | tail -n 1)
[ -n "$pide" ] || fallo "no pude leer la glibc mínima del binario"
printf '%s\n' "$pide" > "$pkg/GLIBC_BASELINE.txt"
printf '0.8.8\n' > "$pkg/VERSION.txt"

# 1) Un paquete que pide una glibc imposible se rechaza sin copiar nada.
vieja=$work/pkg-vieja
cp -r "$pkg" "$vieja"
printf '99.0\n' > "$vieja/GLIBC_BASELINE.txt"
if ORUSCRIBE_PREFIX=$work/prefijo-a sh "$vieja/install.sh" > "$work/rechazo.out" 2>&1; then
  fallo "install.sh aceptó un paquete que pide glibc 99.0"
fi
grep -q 'pide glibc 99.0' "$work/rechazo.out" ||
  { cat "$work/rechazo.out" >&2; fallo "el rechazo de glibc no explica la versión"; }
[ -e "$work/prefijo-a/bin/oruscribe-agente" ] && fallo "copió el binario a medias"
ok "paquete con glibc 99.0 rechazado sin copiar nada"

# 2) Instalación real en un prefijo temporal.
export HOME=$work/casa
export ORUSCRIBE_PREFIX=$work/prefijo
export ORUSCRIBE_DATA_DIR=$work/datos
mkdir -p "$HOME"
sh "$pkg/install.sh" > "$work/instalacion.out" 2>&1 ||
  { cat "$work/instalacion.out" >&2; fallo "install.sh falló"; }
instalado=$ORUSCRIBE_PREFIX/bin/oruscribe-agente
[ -x "$instalado" ] || fallo "el binario no quedó instalado y ejecutable"
[ -f "$ORUSCRIBE_PREFIX/share/applications/oruscribe-agente.desktop" ] || fallo "falta el lanzador"
[ -f "$ORUSCRIBE_PREFIX/share/icons/hicolor/512x512/apps/oruscribe-agente.png" ] || fallo "falta el icono"
[ "$("$instalado" --version)" = '0.8.8' ] || fallo "--version no responde 0.8.8"
ldd "$instalado" 2>&1 | grep -q 'not found' && fallo "bibliotecas sin resolver"
grep -q "Exec=\"$instalado\"" "$ORUSCRIBE_PREFIX/share/applications/oruscribe-agente.desktop" ||
  fallo "el lanzador no apunta al binario instalado"
ok "instalación completa (binario, lanzador, icono, version, ldd)"

# 3) Humo de la copia instalada, si hay servidor X virtual.
if command -v xvfb-run >/dev/null 2>&1; then
  WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1 \
    xvfb-run -a -s '-screen 0 1280x1024x24' sh "$repo/scripts/smoke-linux.sh" "$instalado" \
    > "$work/humo.out" 2>&1 || { tail -20 "$work/humo.out" >&2; fallo "humo de la copia instalada"; }
  grep -q '^ok: ventana' "$work/humo.out" || fallo "el humo no reportó la ventana"
  ok "humo de ventana de la copia instalada"
else
  printf 'nota: xvfb-run no está; se omite el humo de ventana\n'
fi

# 4) Autostart de esta copia y desinstalación: debe TERMINAR y limpiar.
export XDG_CONFIG_HOME=$work/config
mkdir -p "$XDG_CONFIG_HOME/autostart"
autostart=$XDG_CONFIG_HOME/autostart/oruscribe-agente.desktop
printf '[Desktop Entry]\nType=Application\nName=Oruscribe Agente\nExec="%s"\nX-GNOME-Autostart-enabled=true\nTerminal=false\n' \
  "$instalado" > "$autostart"
if ! timeout 60 "$instalado" --uninstall > "$work/desinstalacion.out" 2>&1; then
  cat "$work/desinstalacion.out" >&2
  fallo "--uninstall no terminó en 60 s o devolvió error"
fi
[ -e "$instalado" ] && fallo "--uninstall dejó el binario instalado"
[ -e "$ORUSCRIBE_PREFIX/share/applications/oruscribe-agente.desktop" ] && fallo "--uninstall dejó el lanzador"
[ -e "$ORUSCRIBE_PREFIX/share/icons/hicolor/512x512/apps/oruscribe-agente.png" ] && fallo "--uninstall dejó el icono"
[ -e "$autostart" ] && fallo "--uninstall dejó el autostart huérfano"
ok "desinstalación completa: termina, y limpia binario, lanzador, icono y autostart"

# 5) Una copia portátil no borra el autostart de otra instalación.
segundo=$work/prefijo-2
ORUSCRIBE_PREFIX=$segundo sh "$pkg/install.sh" > /dev/null 2>&1
printf '[Desktop Entry]\nType=Application\nName=Oruscribe Agente\nExec="%s"\nX-GNOME-Autostart-enabled=true\nTerminal=false\n' \
  "$segundo/bin/oruscribe-agente" > "$autostart"
cp "$pkg/oruscribe-agente" "$work/portatil"
chmod +x "$work/portatil"
timeout 60 "$work/portatil" --uninstall > "$work/portatil.out" 2>&1 || true
[ -e "$autostart" ] || fallo "una copia portátil borró el autostart de la instalación real"
ok "la copia portátil conserva el autostart de la instalación"
