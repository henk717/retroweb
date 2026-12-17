# Makefile for retroweb (native + Cosmopolitan rust-ape builds)

.PHONY: all build release test check ape ape-debug run clean

all: release

build:
	cargo build

release:
	cargo build --release
	@mkdir -p bin
	cp -f target/release/retroweb bin/retroweb

test:
	cargo test

check:
	cargo check
	cargo check --features ape

# Single-file polyglot Actually Portable Executable (Linux / macOS / Windows, x86_64 + arm64).
ape:
	bash ./build-ape.sh --release
	@mkdir -p dist bin
	cp -f target/ape/release/retroweb.com dist/retroweb.com
	cp -f target/ape/release/retroweb.com bin/retroweb.com
	@echo "==> APE ready: bin/retroweb.com (and dist/retroweb.com)"

ape-debug:
	bash ./build-ape.sh
	@mkdir -p dist bin
	cp -f target/ape/debug/retroweb.com dist/retroweb.com
	cp -f target/ape/debug/retroweb.com bin/retroweb.com

run:
	cargo run --release -- run -c config.toml

clean:
	cargo clean
	rm -rf dist ape-overrides
