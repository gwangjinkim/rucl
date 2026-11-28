# RUCL — Token-Efficient Development & Production Makefile
.PHONY: help check test test-ansi bench bench-vs-sbcl launch-gate build fmt status clean

help:
	@echo "RUCL Makefile Targets:"
	@echo "  make check         - Fast cargo check + clippy (zero warnings)"
	@echo "  make test          - Run Rust unit & TDD test suites (quiet)"
	@echo "  make test-ansi     - Run ANSI Common Lisp compliance test suite"
	@echo "  make bench         - Run core microbenchmarks (cons/car/cdr/GC/VM)"
	@echo "  make bench-vs-sbcl - Compare release RUCL vs SBCL across suites & cold start"
	@echo "  make launch-gate   - Run full v1.0 checks, tests, release build, and benchmarks"
	@echo "  make build         - Build optimized release binary"
	@echo "  make fmt           - Format Rust code"
	@echo "  make status        - Compact git branch + working tree status"

check:
	@cargo clippy --workspace --all-targets --quiet -- -D warnings

test:
	@cargo test --workspace --quiet

test-ansi:
	@cargo test --workspace --test ansi_compliance --quiet

bench:
	@cargo bench -p rucl-core --bench arena_bench && cargo bench -p rucl-vm --bench vm_bench

bench-vs-sbcl: build
	@./scripts/bench_vs_sbcl.sh

launch-gate: check test test-ansi build bench-vs-sbcl

build:
	@cargo build --workspace --release --quiet

fmt:
	@cargo fmt --all

status:
	@git status -sb
	@git log -n 3 --oneline 2>/dev/null || true

clean:
	@cargo clean
