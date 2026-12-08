.PHONY: build dist dev run

build:
	cargo build --release

# Builds the release binary and the installer with step-based output (scripts/dist.mjs).
dist:
	node scripts/dist.mjs

dev:
	cargo run

run:
	cargo run --profile fast
