# Native macOS build. Requires Rust, Bun, Node.js and Xcode Command Line Tools.
.DEFAULT_GOAL := app

ARCH := $(subst x86_64,x64,$(shell uname -m))
APP := desktop/release/mac$(if $(filter arm64,$(ARCH)),-arm64)/Praxis Desktop.app
CARGO_TARGET_DIR ?= target
WEB_INPUTS := $(shell find web/src web/public -print) web/index.html web/package.json \
              web/bun.lock web/tsconfig.json web/vite.config.ts

.PHONY: app dmg macos check-macos desktop
macos: app

app: desktop
	cd desktop && bun run electron-builder --mac dir --$(ARCH) --publish never
	@test -x "$(APP)/Contents/Resources/bin/praxis"
	@echo "Built $(APP)"

dmg: desktop
	cd desktop && bun run electron-builder --mac dmg --$(ARCH) --publish never

check-macos:
	@test "$$(uname -s)" = Darwin || { echo "Build Praxis Desktop on macOS." >&2; exit 1; }

# Avoid rewriting Web assets (and relinking the release binary) for Desktop-only edits.
web/dist/index.html: $(WEB_INPUTS) | check-macos
	cd web && bun install --frozen-lockfile && bun run build

desktop: web/dist/index.html | check-macos
	./scripts/cargo-slot-macos.sh build --release --locked --bin praxis --target-dir "$(CARGO_TARGET_DIR)"
	cd desktop && bun install --frozen-lockfile
	cd desktop && bun run stage:bin -- --target darwin-$(ARCH) --from "$(abspath $(CARGO_TARGET_DIR))/release/praxis" --force
	cd desktop && bun run build
