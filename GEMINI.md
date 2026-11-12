# RUCL — Agent & Developer Operating Manual (`GEMINI.md`)

**RUCL** (Rust Unified Common Lisp) is a high-performance, ANSI X3.226-1994 compliant, AI-agent-native Common Lisp implementation in safe Rust (`MIT OR Apache-2.0`).

---

## 1. Token-Efficient `make` Commands (ALWAYS Use These First)

Run `make` targets instead of verbose cargo/script chains to save tokens and keep output compact:

| Command | Purpose |
| :--- | :--- |
| `make check` | Fast typecheck + clippy lints (`cargo check --workspace --quiet`) |
| `make test` | Run unit & TDD test suites (`cargo test --workspace --quiet`) |
| `make test-ansi` | Run ANSI Common Lisp compliance test suite (`ansi-test` subset) |
| `make bench` | Run microbenchmarks (`cons`, `car`, `cdr`, nursery GC, VM dispatch) |
| `make build` | Build release binaries (`cargo build --release --quiet`) |
| `make fmt` | Format Rust & Lisp code (`cargo fmt --all`) |
| `make status` | Compact git + test status summary |

---

## 2. Test-Driven Development (TDD) First — Mandatory Rule

1. **Red -> Green -> Refactor:** Never write VM, compiler, or bootstrap Lisp code without first writing a failing Rust unit test or ANSI Lisp compliance test.
2. **ANSI Compliance Oracle:** Every Common Lisp special operator, macro, and standard function must be tested against specifications derived from **Paul Dietz's `ansi-test`** and the **ANSI X3.226-1994 (`dpANS3`)** specification.
3. **Permissive Reference Comparison:** Before implementing or bootstrapping a subsystem (`reader`, `loop`, `format`, `clos`, `conditions`), consult [docs/reference-matrix.md](file:///Users/josephus/projects/antigravity/rucl/docs/reference-matrix.md) to compare **CMUCL/SBCL (Public Domain)** and **SICL/Eclector/Cleavir (BSD/MIT)** and pick the cleanest algorithm. **Never** look at or copy GPL/LGPL sources (`CLISP`, `ECL`, `GCL`, `ABCL`).

---

## 3. Git & Branching Workflow

We build `rucl` incrementally using short-lived, focused branches:

1. **Branch Naming:**
   - `feat/<phase>-<subsystem>` (e.g., `feat/p1-tagged-value`, `feat/p1-cons-arena`, `feat/p2-bytecode-vm`)
   - `fix/<issue-or-test>` (e.g., `fix/ansi-tagbody-unwind`)
   - `bench/<subsystem>` (for isolated performance experiments)
   - `docs/<topic>` (for architectural specs)
2. **Workflow Rules:**
   - Always branch off `main` (or the current phase integration branch) before starting a non-trivial feature.
   - Commit small, self-contained logical units with conventional commit messages: `feat(vm): ...`, `test(ansi): ...`, `perf(arena): ...`, `docs: ...`.
   - Never merge a branch into `main` unless `make check && make test` pass with zero warnings.

---

## 4. Definition of DONE (DoD)

A feature, primitive, or subsystem is **DONE** if and only if:
1. **Tests First & Passing:** Unit tests + corresponding ANSI Common Lisp compliance tests (`make test` & `make test-ansi`) pass 100%.
2. **Zero Warnings & Safe Rust:** `make check` (`cargo clippy`) passes with zero warnings and `#![forbid(unsafe_code)]` (except inside isolated, explicitly audited FFI/JIT crates).
3. **Performance Verified:** Core paths (`cons`, `car`, `cdr`, function call, nursery GC) show zero regressions in `make bench`.
4. **License Audit Clean:** Any adapted Common Lisp bootstrap source has its Public Domain / BSD / MIT provenance recorded in [docs/reference-matrix.md](file:///Users/josephus/projects/antigravity/rucl/docs/reference-matrix.md).
5. **Agent-Introspectable:** New runtime constructs expose structured metadata/conditions for `rucl`'s agent interface.

---

## 5. Modular Documentation Index (`docs/`)

Keep `GEMINI.md` small. Load only the specific doc you need for your current task:

- [docs/architecture.md](file:///Users/josephus/projects/antigravity/rucl/docs/architecture.md) — 64-bit `Value` layout, L2-cache Nursery + `Vec<Cons>` arena, 3-tier VM/Cranelift/LLVM compiler, and zero-copy C/C++/Fortran/Rust FFI.
- [docs/reference-matrix.md](file:///Users/josephus/projects/antigravity/rucl/docs/reference-matrix.md) — Side-by-side comparison of permissive/Public-Domain Common Lisp implementations (CMUCL, SBCL, SICL, Eclector, Closette) and which module to pick for each subsystem.
- [docs/tdd-and-ansi-tests.md](file:///Users/josephus/projects/antigravity/rucl/docs/tdd-and-ansi-tests.md) — TDD harness design, Paul Dietz `ansi-test` integration, and benchmark gates.
- [docs/agentic-vision.md](file:///Users/josephus/projects/antigravity/rucl/docs/agentic-vision.md) — How RUCL surpasses SBCL and even Rust for the era of AI-Agentic Programming (Time-Travel Heap Branching, Resumable JSON Conditions, Homoiconic Proof/Type Contracts, Live Actor Swarms).
- [docs/pm-linter-sbcl-compat.md](file:///Users/josephus/projects/antigravity/rucl/docs/pm-linter-sbcl-compat.md) — `ruclo` Cargo-grade Package Manager (`ruclo.toml` + 100% Quicklisp/`.asd` compatibility), `rucll` Clippy-grade dual CST/HIR Linter (`rucll --fix`), and the `SB-*` SBCL Compatibility Layer.
- [docs/roadmap.md](file:///Users/josephus/projects/antigravity/rucl/docs/roadmap.md) — Incremental branch-by-branch implementation milestones.
- [docs/ecosystem-intrinsics.md](file:///Users/josephus/projects/antigravity/rucl/docs/ecosystem-intrinsics.md) — Native Safe-Rust Ecosystem Intrinsics Architecture, package isolation, non-shadowing semantics, and comprehensive functions catalog.
