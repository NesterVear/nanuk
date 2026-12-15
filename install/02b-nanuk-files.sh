#!/usr/bin/env bash
# ─────────────────────────────────────────────────────────────────────
# Paso 02b — nanuk-files (gestor de archivos de Nanuk OS).
#
# Compila packages/nanuk-files con cargo e instala:
#   /usr/bin/nanuk-files
#   /usr/share/applications/org.nanuk.Files.desktop
#   /usr/share/polkit-1/actions/org.nanuk.files.policy
#
# Idempotente: si el binario existe y las fuentes no cambiaron desde la
# última compilación, no hace nada.
# ─────────────────────────────────────────────────────────────────────
set -euo pipefail

NANUK_ROOT="${NANUK_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
SRC="$NANUK_ROOT/packages/nanuk-files"
STAMP="$HOME/.local/state/nanuk/nanuk-files-build"

if [[ ! -d "$SRC" ]]; then
  echo "⏭  packages/nanuk-files no existe; se omite"
  exit 0
fi

current_hash() {
  ( cd "$SRC" && find src Cargo.toml Cargo.lock PKGBUILD nanuk-files.desktop org.nanuk.files.policy \
      -type f -exec sha256sum {} + 2>/dev/null | sha256sum | cut -d' ' -f1 )
}

if [[ -x /usr/bin/nanuk-files && -f "$STAMP" && "$(cat "$STAMP")" == "$(current_hash)" ]]; then
  echo "✔ nanuk-files ya está instalado y actualizado"
  exit 0
fi

# Deps de compilación (repos oficiales, rápidos).
sudo pacman -S --noconfirm --needed cargo gtk4 libadwaita pkgconf polkit

echo "→ compilando nanuk-files (release)..."
( cd "$SRC" && cargo build --release --locked )

echo "→ instalando nanuk-files..."
sudo install -Dm755 "$SRC/target/release/nanuk-files" /usr/bin/nanuk-files
sudo install -Dm644 "$SRC/nanuk-files.desktop" /usr/share/applications/org.nanuk.Files.desktop
sudo install -Dm644 "$SRC/org.nanuk.files.policy" /usr/share/polkit-1/actions/org.nanuk.files.policy
sudo update-desktop-database /usr/share/applications &>/dev/null || true

mkdir -p "$(dirname "$STAMP")"
current_hash > "$STAMP"

echo "✔ nanuk-files instalado"
