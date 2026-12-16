#!/bin/sh
# Print the Scoop manifest for praxis-remote from SHA256SUMS.
# Usage: scoop-manifest.sh VERSION SHA256SUMS
set -eu

version="$1"
sums="$2"
asset="praxis-remote-${version}-windows-x86_64.zip"

hash="$(awk -v file="$asset" '$2 == file { print $1 }' "$sums")"
test -n "$hash" || {
  echo "no checksum for $asset" >&2
  exit 1
}

cat <<EOF
{
  "version": "${version}",
  "description": "Thin SSH client for Praxis coding agents",
  "homepage": "https://github.com/nerdneilsfield/praxis",
  "license": "MIT",
  "architecture": {
    "64bit": {
      "url": "https://github.com/nerdneilsfield/praxis/releases/download/v${version}/${asset}",
      "hash": "${hash}"
    }
  },
  "bin": "praxis-remote.exe"
}
EOF
