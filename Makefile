INNO_DIR := C:\Program Files (x86)\Inno Setup 6
ISCC := $(INNO_DIR)\ISCC.exe

# `cargo pkgid` ends in `#phoenix@<version>`.
VERSION := $(lastword $(subst @, ,$(shell cargo pkgid)))

.PHONY: build dist dev run

build:
	cargo build --release

dist: build
	"$(ISCC)" -DMyAppVersion=$(VERSION) setup.iss

dev:
	cargo run

run:
	cargo run --profile fast
