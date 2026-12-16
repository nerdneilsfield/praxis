#!/bin/sh
set -eu

name="praxis"
if [ "${1:-}" = "--remote" ]; then
  name="praxis-remote"
  shift
fi

target="${1:-$(rustc -vV | sed -n 's/^host: //p')}"
arch="${target%%-*}"
ext=""
case "$target" in
  *-linux-*) os=linux ;;
  *-apple-darwin) os=macos ;;
  *-pc-windows-*) os=windows; ext=".exe" ;;
  *)
    echo "unsupported target: $target" >&2
    exit 1
    ;;
esac
binary="target/${1:+$1/}release/praxis${ext}"

version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n1)"
bundle="${name}-${version}-${os}-${arch}"
staging="dist/${name}-${version}"

rm -rf "$staging"
mkdir -p "$staging"
cp "$binary" "${staging}/${name}${ext}"
cp LICENSE README.md "$staging/"

if [ "$os" = "windows" ]; then
  out="${PWD}/${bundle}.zip"
  rm -f "$out"
  ps="powershell"
  if command -v pwsh >/dev/null 2>&1; then
    ps="pwsh"
  fi
  (cd "$staging" && "$ps" -NoProfile -Command "Compress-Archive -Path '${name}${ext}','LICENSE','README.md' -DestinationPath '../../${bundle}.zip' -Force")
  printf '%s\n' "$out"
else
  tar -C dist -czf "${bundle}.tar.gz" \
    "${name}-${version}/${name}" \
    "${name}-${version}/LICENSE" \
    "${name}-${version}/README.md"
  printf '%s\n' "${PWD}/${bundle}.tar.gz"
fi
