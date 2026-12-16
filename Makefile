# Netglance build helpers. Paths are worked out from this file's location,
# so the Makefile keeps working after the project folder moves.

ROOT := $(patsubst %/,%,$(dir $(abspath $(lastword $(MAKEFILE_LIST)))))

.PHONY: build gate

build:
	cd "$(ROOT)" && cargo build --workspace

# Run after every task: format check, clippy with warnings as errors, tests.
gate:
	cd "$(ROOT)" && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
