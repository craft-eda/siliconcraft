#!/bin/sh
# Installer of siliconcraft: curl -LsSf https://craft-eda.org/install.sh | sh
#
# Environment:
#   SILICONCRAFT_VERSION  release tag to install, e.g. v0.1.0 (default: the latest release)
#   SILICONCRAFT_HOME     where releases are unpacked (default: ~/.local/share/siliconcraft)
#   SILICONCRAFT_BIN_DIR  where the `siliconcraft` link goes (default: ~/.local/bin)
#   SILICONCRAFT_ARCHIVE  a local sc-cli-<target>.tar.xz: skips the download and the checksum
set -eu

REPO=craft-eda/siliconcraft
HOME_DIR=${SILICONCRAFT_HOME:-$HOME/.local/share/siliconcraft}
BIN_DIR=${SILICONCRAFT_BIN_DIR:-$HOME/.local/bin}

die() { printf 'install.sh: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) target=x86_64-unknown-linux-gnu ;;
  Linux-aarch64 | Linux-arm64) target=aarch64-unknown-linux-gnu ;;
  Darwin-arm64) target=aarch64-apple-darwin ;;
  *) die "unsupported platform $(uname -s) $(uname -m). Supported: Linux x86_64, Linux aarch64, macOS arm64. Build from source instead: https://docs.craft-eda.org/guide/install/" ;;
esac

have tar || die "tar is needed"
have xz || die "xz is needed to unpack the archive"
if have sha256sum; then sha256() { sha256sum "$1" | cut -d ' ' -f 1; }
elif have shasum; then sha256() { shasum -a 256 "$1" | cut -d ' ' -f 1; }
else die "sha256sum or shasum is needed"; fi

if have curl; then
  fetch() { curl --proto '=https' --tlsv1.2 -fsSL -o "$2" "$1"; }
  # The Location header of a redirect, empty when there is none.
  redirect() { curl --proto '=https' --tlsv1.2 -fsSI "$1" | tr -d '\r' | sed -n 's/^[Ll]ocation: *//p' | tail -n 1; }
elif have wget; then
  fetch() { wget -q -O "$2" "$1"; }
  redirect() { wget -S --spider --max-redirect=0 "$1" 2>&1 | tr -d '\r' | sed -n 's/^ *[Ll]ocation: *//p' | tail -n 1; }
else die "curl or wget is needed"; fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM
archive="sc-cli-$target.tar.xz"

if [ -n "${SILICONCRAFT_ARCHIVE:-}" ]; then
  [ -f "$SILICONCRAFT_ARCHIVE" ] || die "no such archive: $SILICONCRAFT_ARCHIVE"
  cp "$SILICONCRAFT_ARCHIVE" "$tmp/$archive"
  version=${SILICONCRAFT_VERSION:-local}
else
  version=${SILICONCRAFT_VERSION:-}
  if [ -z "$version" ]; then
    # The latest release redirects to .../releases/tag/<tag>.
    version=$(redirect "https://github.com/$REPO/releases/latest")
    version=${version##*/}
    [ -n "$version" ] || die "cannot find the latest release of $REPO"
  fi
  base="https://github.com/$REPO/releases/download/$version"
  echo "downloading siliconcraft $version for $target"
  fetch "$base/$archive" "$tmp/$archive" || die "cannot download $base/$archive"
  fetch "$base/$archive.sha256" "$tmp/$archive.sha256" || die "cannot download the checksum of $archive"
  want=$(cut -d ' ' -f 1 "$tmp/$archive.sha256")
  [ "$(sha256 "$tmp/$archive")" = "$want" ] || die "the checksum of $archive does not match"
fi

# Unpack in the temporary folder, then move, so a failed run leaves no half-written release.
dest="$HOME_DIR/$version"
mkdir -p "$HOME_DIR" "$BIN_DIR" "$tmp/unpack"
tar -xf "$tmp/$archive" -C "$tmp/unpack" --strip-components=1
[ -x "$tmp/unpack/siliconcraft" ] || die "the archive holds no siliconcraft"
rm -rf "$dest"
mv "$tmp/unpack" "$dest"

# The links are replaced in place. The binary finds its worker next to the real file.
ln -sfn "$dest" "$HOME_DIR/current"
ln -sf "$HOME_DIR/current/siliconcraft" "$BIN_DIR/siliconcraft"

echo "installed siliconcraft $version in $dest"
echo "linked $BIN_DIR/siliconcraft"
case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *) echo "add $BIN_DIR to your PATH, for example: export PATH=\"$BIN_DIR:\$PATH\"" ;;
esac
echo "to uninstall: rm -rf \"$HOME_DIR\" \"$BIN_DIR/siliconcraft\""
"$BIN_DIR/siliconcraft" --version
