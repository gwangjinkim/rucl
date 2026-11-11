# **cons-it** (`consit` Package Manager), **Scout** (Clippy-Grade Linter) & the SBCL Compatibility Layer (`docs/pm-linter-sbcl-compat.md`)

> **Why `cons-it` (`consit`) and `Scout`?**
> * **`cons-it` / `consit` (`consit.toml` / `consit.lock` / `consit build`):** Pure Lisp DNA (`CONS` + "cons it together!") — no shipping clichés needed.
> * **`Scout` (`consit scout` / `rucl scout --fix`):** Our Clippy-grade static analyzer, type-lattice checker, and S-expression auto-fixer that scouts ahead of execution to catch bugs, performance traps, and style issues in `< 5ms`.

---

## 1. Architectural Overview: How `consit`, `Scout`, and `SB-*` Fit Together

```mermaid
flowchart TD
    subgraph Dev["Developer / AI Agent Workflow"]
        Manifest["`consit.toml` OR existing `.asd` file"]
        Cmd["`consit add / check / scout / test / build`"]
    end

    subgraph Consit["cons-it (`crates/consit` — Package Manager & Build DAG)"]
        AsdParser["Tier-1 Zero-Eval `.asd` Parser (0.2ms) + Tier-2 Full ASDF Fallback"]
        Lock["PubGrub Resolver + `consit.lock` (Quicklisp / Ultralisp / Git / crates.io)"]
        ParallelDAG["Multi-Core Parallel Builder (`Heap::snapshot` per worker)"]
    end

    subgraph Scout["Scout (`crates/rucl-lint` — Clippy for Common Lisp)"]
        CSTPass["Pass 1: CST Idiom, `FORMAT`, `LOOP`, & `*earmuffs*` Checker"]
        SemanticPass["Pass 2: Macro-Expanded Arity, Keyword, & Type-Lattice Checker"]
        AutoFix["Deterministic S-Exp `--fix` + `rustc` Span Diagnostics + Agent JSON"]
    end

    subgraph SBCLCompat["SBCL Compatibility Engine (`crates/rucl-vm` + `crates/rucl-reader`)"]
        Features["`*features*` (`:RUCL :ANSI-CL :SBCL-COMPAT` + optional `:SBCL` shim)"]
        SBPackages["Native Rust-Backed `SB-EXT`, `SB-THREAD`, `SB-SYS`, `SB-MOP`, `SB-BSD-SOCKETS`, `SB-INTROSPECT`"]
    end

    Manifest --> Cmd
    Cmd --> Consit
    Consit --> Scout
    Consit --> SBCLCompat
```

---

## 2. **cons-it (`consit`)**: The Modern Package Manager for Common Lisp

### 2.1 100% Native Compatibility with Existing `.asd` & Quicklisp Packages
`consit` never forces library authors to rewrite `.asd` files:
1. **Reads Any `.asd` Directly:** Every one of the 4,500+ libraries in Quicklisp/Ultralisp has an ASDF `.asd` definition (`(defsystem "alexandria" :depends-on (...) :components (...))`).
2. **Tier-1 Declarative `.asd` Extractor (Written in Rust, `0.2 ms`):**
   - Uses `rucl-reader` (with `#+sbcl` / `#+unix` / `#+rucl` feature evaluation!) to extract `:name`, `:version`, `:depends-on`, `:serial`, and `:components` (`:file`, `:module`) into a Rust dependency DAG without executing arbitrary code.
3. **Tier-2 Self-Hosted ASDF 3.3 + UIOP Fallback:**
   - For the ~5% of `.asd` files that use custom procedural hooks (`cffi-grovel`, custom `asdf:perform` methods), `consit` automatically evaluates them inside the `rucl` VM.
4. **Modern `consit.toml` + `consit.lock`:**
   ```toml
   [package]
   name = "hyper-agent"
   version = "0.1.0"
   edition = "ansi-1994"
   license = "MIT OR Apache-2.0"
   entry = "hyper-agent:main"
   sbcl-compat = true

   [dependencies]
   alexandria = "1.4"
   cl-ppcre = { dist = "quicklisp" }
   serapeum = { git = "https://github.com/ruricolist/serapeum", tag = "v2026.05" }

   [rust-dependencies]
   rayon = "1.10"

   [scout]
   undef-symbol = "deny"
   format-arity = "deny"
   earmuffs = "warn"
   o-n2-append-in-loop = "warn"
   ```

---

## 3. **Scout**: Clippy + Rustc Diagnostics for Common Lisp (`crates/rucl-lint`)

### 3.1 Dual-Pass Architecture (Why `Scout` Catches What Other CL Linters Miss)
1. **Pass 1 — Surface S-Expression / CST Pass (Before Macro Expansion):**
   Inspects the exact forms written by the human or AI agent:
   - **`scout::redundant-progn` (`Warn`):** `(if test (progn a b) nil)` $\rightarrow$ auto-fix: `(when test a b)`.
   - **`scout::redundant-if-not` (`Warn`):** `(if test nil (progn a b))` $\rightarrow$ auto-fix: `(unless test a b)`.
   - **`scout::eq-on-number` (`Warn`):** `(eq x 42)` $\rightarrow$ auto-fix: `(eql x 42)` or `(= x 42)` (since `eq` on numbers is undefined behavior in portable ANSI CL).
   - **`scout::missing-earmuffs` (`Warn`):** `(defvar counter 0)` $\rightarrow$ warns that special (dynamic) variables without `*counter*` earmuffs silently turn inner lexical bindings into dynamic bindings!
   - **`scout::car-cdr-chain` (`Hint`):** `(car (cdr x))` $\rightarrow$ suggests `(second x)` or `(cadr x)`.
   - **`scout::format-directive-arity` (`Deny`):** Parses `(format nil "Hello ~A, count=~D" name)` statically and catches missing or extra format arguments at compile time (just like Rust's `println!` checker!).
   - **`scout::o-n2-append-in-loop` (`Warn`):** Detects `(setq acc (append acc (list x)))` inside `dolist`/`dotimes`/`loop` and suggests $O(N)$ `(push x acc)` + `(nreverse acc)`.
2. **Pass 2 — Semantic & Arity Pass (Across the Workspace Symbol Table):**
   - **`scout::wrong-arg-count` (`Deny`):** Verifies argument counts against every known builtin and user `defun` lambda-list (`required`, `&optional`, `&rest`, `&key`).
   - **`scout::unknown-keyword-arg` (`Deny`):** Catches misspelled `:initial-valu` keyword arguments at call sites.

---

## 4. The SBCL Compatibility Layer (`#+sbcl` & `SB-*` Packages)

### 4.1 Reader Conditional Engine (`#+` and `#-`)
In `crates/rucl-reader`, `#+(...)` and `#-(...)` evaluate feature expressions against the active feature set (`:RUCL`, `:ANSI-CL`, `:COMMON-LISP`, `:IEEE-FLOATING-POINT`, `:UNIX`, `:SBCL-COMPAT`, and `:SBCL` when compatibility mode is active):
* Supports symbols (`#+sbcl`), `(and ...)`, `(or ...)`, and `(not ...)` recursively.
* When a feature expression is false, the reader cleanly skips the guarded S-expression without interning its symbols!

### 4.2 Built-In `SB-*` Packages (`crates/rucl-vm`)
Every `Vm` instance initializes the standard `SB-*` packages out of the box so legacy libraries and portability wrappers (`bordeaux-threads`, `usocket`, `cffi`, `closer-mop`, `trivial-garbage`, `uiop`) work immediately:

| Package | Exported Symbols Implemented in Rust |
| :--- | :--- |
| **`SB-EXT`** | `EXIT`, `QUIT`, `GC`, `POSIX-ENVIRON`, `POSIX-GETENV`, `RUN-PROGRAM` |
| **`SB-THREAD`** | `*CURRENT-THREAD*`, `MAKE-THREAD`, `JOIN-THREAD`, `THREAD-NAME`, `MAKE-MUTEX`, `WITH-MUTEX` |
| **`SB-SYS`** | `INT-SAP`, `SAP-INT`, `VECTOR-SAP`, `WITH-PINNED-OBJECTS` |
| **`SB-INTROSPECT`** | `FUNCTION-LAMBDA-LIST`, `FUNCTION-ARGLIST` |
| **`SB-MOP`** | `CLASS-SLOTS`, `GENERIC-FUNCTION-METHODS`, `SLOT-DEFINITION-NAME` |
| **`SB-BSD-SOCKETS`** | `INET-SOCKET`, `SOCKET-CONNECT`, `SOCKET-BIND`, `SOCKET-CLOSE` |
| **`ASDF`** / **`UIOP`** | `DEFSYSTEM`, `LOAD-SYSTEM`, ` TEST-SYSTEM`, `GETENV`, `COMMAND-LINE-ARGUMENTS` |
