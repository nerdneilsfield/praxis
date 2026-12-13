#!/bin/sh
set -eu

case "$(uname -s)" in
  Linux) os=linux ;;
  Darwin) os=macos ;;
  *)
    echo "unsupported operating system: $(uname -s)" >&2
    exit 1
    ;;
esac

case "$(uname -m)" in
  x86_64 | amd64) arch=x86_64 ;;
  arm64 | aarch64) arch=aarch64 ;;
  *)
    echo "unsupported architecture: $(uname -m)" >&2
    exit 1
    ;;
esac

version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n1)"
bundle="praxis-${version}-${os}-${arch}"
staging="dist/praxis-${version}"

mkdir -p "$staging"
cp target/release/praxis LICENSE README.md "$staging/"
tar -C dist -czf "${bundle}.tar.gz" \
  "praxis-${version}/praxis" \
  "praxis-${version}/LICENSE" \
  "praxis-${version}/README.md"
printf '%s\n' "${PWD}/${bundle}.tar.gz"
