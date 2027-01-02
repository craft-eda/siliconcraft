#!/bin/sh
# Installer of siliconcraft: curl -LsSf https://craft-eda.org/install.sh | sh
#
# Environment:
#   SILICONCRAFT_VERSION  release tag to install, e.g. v0.1.0 (default: the latest release)
#   SILICONCRAFT_HOME     where releases are unpacked (default: ~/.local/share/siliconcraft)
#   SILICONCRAFT_BIN_DIR  where the `siliconcraft` link goes (default: ~/.local/bin)
#   SILICONCRAFT_ARCHIVE  a local <name>-<target>.tar.xz: skips the download and the checksum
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

# fetch URL FILE: 0 when the file is there, 44 when the server says it does not exist (404), 1 for
# any other failure. The text of the tool goes to "$tmp/err", shown only when the install fails.
if have curl; then
  fetch() {
    code=$(curl --proto '=https' --tlsv1.2 -sSL -o "$2" -w '%{http_code}' "$1" 2>"$tmp/err") || return 1
    case $code in
      2??) return 0 ;;
      404) rm -f "$2"; return 44 ;;
      *) echo "the server answered $code for $1" >"$tmp/err"; rm -f "$2"; return 1 ;;
    esac
  }
  # The Location header of a redirect, empty when there is none.
  redirect() { curl --proto '=https' --tlsv1.2 -fsSI "$1" | tr -d '\r' | sed -n 's/^[Ll]ocation: *//p' | tail -n 1; }
elif have wget; then
  fetch() {
    if wget -S -q -O "$2" "$1" 2>"$tmp/err"; then return 0; fi
    code=$(tr -d '\r' <"$tmp/err" | sed -n 's/^ *HTTP\/[0-9.]* \([0-9][0-9]*\).*/\1/p' | tail -n 1)
    rm -f "$2"
    [ "$code" = 404 ] && return 44
    return 1
  }
  # The header line that -S echoes starts with spaces; the line of wget itself ("Location: URL
  # [following]") does not, and is not the header.
  redirect() { wget -S --spider --max-redirect=0 "$1" 2>&1 | tr -d '\r' | sed -n 's/^  *[Ll]ocation: *//p' | tail -n 1; }
else die "curl or wget is needed"; fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM
# A release offers its archive as siliconcraft-<target>.tar.xz; the releases made before the
# package was renamed offer sc-cli-<target>.tar.xz. The release is asked which of the two it
# holds (its checksum file is the first thing needed), the new name first.
archive="siliconcraft-$target.tar.xz"

if [ -n "${SILICONCRAFT_ARCHIVE:-}" ]; then
  [ -f "$SILICONCRAFT_ARCHIVE" ] || die "no such archive: $SILICONCRAFT_ARCHIVE"
  cp "$SILICONCRAFT_ARCHIVE" "$tmp/$archive"
  version=${SILICONCRAFT_VERSION:-local}
else
  version=${SILICONCRAFT_VERSION:-}
  if [ -z "$version" ]; then
    # The latest full release redirects to .../releases/tag/<tag>. With none (only pre-releases,
    # or no release) it redirects to .../releases, and nothing is installed.
    location=$(redirect "https://github.com/$REPO/releases/latest")
    case $location in
      */releases/tag/?*) version=${location##*/releases/tag/} ;;
      *) version= ;;
    esac
    case $version in
      */* | *[[:space:]]*) version= ;;
    esac
    [ -n "$version" ] || die "no full release of $REPO found (there are only pre-releases, or none). Set SILICONCRAFT_VERSION to the tag to install, for example SILICONCRAFT_VERSION=v0.1.0 (see https://github.com/$REPO/releases)"
  fi
  base="https://github.com/$REPO/releases/download/$version"
  echo "downloading siliconcraft $version for $target"
  found=
  for stem in siliconcraft sc-cli; do
    if fetch "$base/$stem-$target.tar.xz.sha256" "$tmp/$stem-$target.tar.xz.sha256"; then
      rc=0
    else
      rc=$?
    fi
    case $rc in
      0) archive="$stem-$target.tar.xz"; found=1; break ;;
      44) ;; # this release does not have that name: try the next one
      *) die "cannot download $base/$stem-$target.tar.xz.sha256: $(cat "$tmp/err")" ;;
    esac
  done
  [ -n "$found" ] || die "the release $version offers neither siliconcraft-$target.tar.xz nor sc-cli-$target.tar.xz at $base/"
  fetch "$base/$archive" "$tmp/$archive" || die "cannot download $base/$archive: $(cat "$tmp/err")"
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
