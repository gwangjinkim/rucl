# RUCL — Token-Efficient Development & Production Makefile
.PHONY: help check test test-ansi bench build fmt status clean

help:
	@echo "RUCL Makefile Targets:"
	@echo "  make check      - Fast cargo check + clippy (zero warnings)"
	@echo "  make test       - Run Rust unit & TDD test suites (quiet)"
	@echo "  make test-ansi  - Run ANSI Common Lisp compliance test suite"
	@echo "  make bench      - Run core microbenchmarks (cons/car/cdr/GC/VM)"
	@echo "  make build      - Build optimized release binary"
	@echo "  make fmt        - Format Rust code"
	@echo "  make status     - Compact git branch + working tree status"

check:
	@cargo clippy --workspace --all-targets --quiet -- -D warnings

test:
	@cargo test --workspace --quiet

test-ansi:
	@cargo test --workspace --test ansi_compliance --quiet

bench:
	@cargo test --workspace --release -- --ignored --nocapture bench_

build:
	@cargo build --workspace --release --quiet

fmt:
	@cargo fmt --all

status:
	@git status -sb
	@git log -n 3 --oneline 2>/dev/null || true

clean:
	@cargo clean
