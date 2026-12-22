#!/bin/sh
# Print the Scoop manifest for praxis-remote or praxis-desktop from SHA256SUMS.
# Usage: scoop-manifest.sh [--desktop] VERSION SHA256SUMS
set -eu

mode="remote"
if [ "${1:-}" = "--desktop" ]; then
  mode="desktop"
  shift
fi

version="$1"
sums="$2"

if [ "$mode" = "desktop" ]; then
  asset="praxis-desktop-${version}-windows-x64.exe"
  hash="$(awk -v file="$asset" '$2 == file { print $1 }' "$sums")"
  test -n "$hash" || {
    echo "no checksum for $asset" >&2
    exit 1
  }

  cat <<EOF
{
  "version": "${version}",
  "description": "Desktop workbench for Praxis coding agents",
  "homepage": "https://github.com/nerdneilsfield/praxis",
  "license": "MIT",
  "architecture": {
    "64bit": {
      "url": "https://github.com/nerdneilsfield/praxis/releases/download/v${version}/${asset}#/dl.7z",
      "hash": "${hash}",
      "pre_install": [
        "Expand-7zipArchive \"\$dir\\\\\`\$PLUGINSDIR\\\\app-64.7z\" \"\$dir\"",
        "Remove-Item \"\$dir\\\\\`\$*\", \"\$dir\\\\Uninstall*\" -Force -Recurse -ErrorAction SilentlyContinue"
      ]
    }
  },
  "bin": [
    [
      "Praxis Desktop.exe",
      "praxis-desktop"
    ]
  ],
  "shortcuts": [
    [
      "Praxis Desktop.exe",
      "Praxis Desktop"
    ]
  ]
}
EOF
  exit 0
fi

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
