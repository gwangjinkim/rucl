# RUCL Public Launch Kit (`docs/launch-kit.md`)

Everything you need to cut a clean release, introduce **RUCL** to developers, and earn credibility (and stars) on GitHub.

---

## 1. Pre-Publish Checklist

- [ ] **Commit the current WIP** on a clean branch after `make check && make test && make test-ansi` pass.
- [ ] **Verify GitHub Actions** (`ci.yml` across `macos-14`, `ubuntu-latest`, `ubuntu-24.04-arm`).
- [ ] **Tag & publish release** (e.g., `git tag v0.1.1 && git push origin v0.1.1`) and confirm `.github/workflows/release.yml` attaches tarballs for all 4 targets.
- [ ] **Test a clean install** from a fresh directory (release tarball or `cargo install --path crates/rucl-cli`).
- [ ] **Set GitHub repo metadata:**
  - Description: `ANSI Common Lisp in safe Rust — custom ARM64/x86-64 JIT, time-travel MCP debugging for AI agents, and 20–45× faster cold ASDF loads than SBCL.`
  - Topics: `common-lisp`, `rust`, `jit`, `compiler`, `mcp`, `ai-agents`, `ansi-lisp`, `arm64`, `x86-64`, `time-travel-debugging`
  - Upload a crisp **social preview image** (1280×640).
- [ ] **Add 3 `"good first issue"` tickets** so visitors can immediately contribute:
  1. Profile & speed up `cl-ppcre` regex loops (`PPCRE-LOGS-10K` vs SBCL).
  2. Add nursery GC safepoints for long-running loops/functions.
  3. Expand `x86_64` JIT loop optimizations and Quicklisp upstream test suites.

---

## 2. Hacker News (`Show HN`) Draft

**Title:** `Show HN: RUCL – ANSI Common Lisp in safe Rust with ARM64/x86-64 JIT and time-travel MCP`

**Top comment (post immediately after submitting):**
> Hi HN — I built RUCL (Rust Unified Common Lisp), an ANSI X3.226-1994 Common Lisp implementation in Rust (`MIT OR Apache-2.0`, `#![forbid(unsafe_code)]` across 8 of 9 crates; executable JIT page mapping is isolated in `rucl-jit`).
>
> What makes it different:
> - **3-tier engine:** AST/closure evaluator → bytecode VM with flow-sensitive type inference → custom ARM64 & System V x86-64 native JIT (no LLVM/Cranelift dependency).
> - **Time-travel debugging + MCP server (`rucl mcp`):** Copy-on-write heap snapshots let both humans and AI coding agents step backward, reverse-watch globals, fork the heap, patch live S-expressions, and replay before committing.
> - **Compatibility:** 21,933 / 21,934 passing in Paul Dietz's upstream `ansi-test` (the 1 failure is an upstream typo calling undefined `s1-w`, which also signals `UNDEFINED-FUNCTION` on SBCL), 10/10 unmodified Quicklisp libraries loading via `asdf:load-system` + passing smoke checks, Emacs Slynk TCP support, and `ruclo`/`rucll` project tooling.
>
> **Honest numbers vs SBCL 2.6.9 (Apple Silicon ARM64, reproducible via scripts in repo):**
> - Cold ASDF compile+load (fresh FASL cache): 19–46× faster across `split-sequence`, `alexandria`, `trivial-gray-streams`, `flexi-streams`, `cl-ppcre`.
> - Pure steady-state microbenchmarks (8 kernels): ~3.0× geomean faster (8/8 wins; e.g. `DFLOAT-LOOP-20M` 0.97 ms vs 13.69 ms, `FIB-35` 40.6 ms vs 61.8 ms).
> - Real-world Quicklisp workloads (steady-state): `FLEXI-UTF8-5K` is ~12× faster, while `ALEXANDRIA-CSV-5K` (1.4×), `JSON-PARSE-2K` (1.75×), and `PPCRE-LOGS-10K` (5.96×) are currently **slower** than SBCL.
> - Known boundaries: long-running allocation loops don't yet trigger automatic in-loop GC safepoints, CFFI excludes varargs/by-value structs, and threading uses isolated-heap actor workers rather than SBCL's shared-heap model.
>
> I'd love feedback on the JIT design, ANSI edge cases, or real Quicklisp libraries you want tested next.
>
> Repo: https://github.com/gwangjinkim/rucl

---

## 3. Targeted Community Follow-Ups (Stagger Over 2–3 Days)

| Community | Angle to Emphasize |
| :--- | :--- |
| **r/common_lisp** | Paul Dietz `ansi-test` (21,933/21,934), unmodified Quicklisp matrix, live Emacs Slynk TCP debugger, honest SBCL comparison. |
| **r/rust** | `#![forbid(unsafe_code)]` across 8/9 crates, custom zero-dependency ARM64/x86-64 JIT, 64-bit tagged `Value` + L2 nursery, `ruclo`/`rucll`. |
| **r/ProgrammingLanguages** | 3-tier execution model, CoW heap snapshots for time-travel debugging, `(optimize (safety 0))` tag elision + `rustc`-style `--explain-opt` notes. |
| **AI / MCP communities** | Plug-in `rucl mcp` config, homoiconic live patching (`patch_sexp`), reverse-watching, and `fork_world` / `diff_worlds` / `commit_world`. |

---

## 4. Launch-Day Playbook

1. Post Tuesday–Thursday morning (US Eastern).
2. Stay active in comments for the first 6–12 hours.
3. Thank every bug report, reproduce it fast, and note fixes as commits/releases — transparent engineering converts skeptics into stars.
