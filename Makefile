.PHONY: build test fmt lint clean install-local

build:
	cargo build

test:
	cargo test

fmt:
	cargo fmt

lint:
	cargo clippy -- -D warnings

clean:
	cargo clean

# Install the extension into Zed as a dev extension.
# Requires the built .wasm to exist. In Zed, use "zed: install dev extension" and point to this directory.
install-local: build
	@echo "Built extension. Install it in Zed via: zed: install dev extension -> $(PWD)"
