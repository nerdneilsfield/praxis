#!/bin/sh
set -eu

target="${1:-$(rustc -vV | sed -n 's/^host: //p')}"
arch="${target%%-*}"
case "$target" in
  *-linux-*) os=linux ;;
  *-apple-darwin) os=macos ;;
  *)
    echo "unsupported target: $target" >&2
    exit 1
    ;;
esac
binary="target/${1:+$1/}release/praxis"

version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n1)"
bundle="praxis-${version}-${os}-${arch}"
staging="dist/praxis-${version}"

mkdir -p "$staging"
cp "$binary" LICENSE README.md "$staging/"
tar -C dist -czf "${bundle}.tar.gz" \
  "praxis-${version}/praxis" \
  "praxis-${version}/LICENSE" \
  "praxis-${version}/README.md"
printf '%s\n' "${PWD}/${bundle}.tar.gz"
