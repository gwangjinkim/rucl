# Native Safe-Rust Ecosystem Intrinsics Architecture (`docs/ecosystem-intrinsics.md`)

## 1. Motivation & Technical Rationale

Modern Common Lisp applications rely heavily on standard Quicklisp packages for serialization (`CL-BASE64`, `YASON`), numeric parsing (`PARSE-NUMBER`), math utilities (`CL-UTILITIES`), string manipulation (`SPLIT-SEQUENCE`, `SERAPEUM`, `BABEL`), cryptography (`IRONCLAD`), and regular expressions (`CL-PPCRE`).

While standard ANSI Common Lisp implementations (such as SBCL) achieve high performance by delegating low-level primitives to their C runtime (`src/runtime/`) and architecture-specific VOPs (virtual operations), RUCL implements these subsystems as **100% Safe Rust Intrinsics (`#![forbid(unsafe_code)]`)**.

### Benefits of the Native Rust Intrinsic Architecture
1. **Zero-Consing & Stack Allocation:** Avoids nursery and GC heap churn by processing slices (`&[u8]`, `&[Value]`) in Rust stack frames.
2. **SIMD & Hardware Vectorization:** Employs hardware-accelerated instructions (ARM64 NEON, x86-64 AVX2/AES-NI) for string searching, base64 transcoding, and cryptographic hashing.
3. **Sound Memory Safety:** Eliminates C-style buffer overflows, undefined behaviors, and use-after-free vulnerabilities.
4. **ANSI X3.226-1994 & Ecosystem Fidelity:** Strictly upholds Common Lisp semantics, including exact multiple return values (`vm.multiple_values`), ANSI condition signaling (`PARSE-ERROR`, `TYPE-ERROR`), and exact numerical tower promotions (`Fixnum`, `Bignum`, `Ratio`, `Float`).

---

## 2. Namespace Isolation & Non-Shadowing Semantics

To ensure that native Rust intrinsics never violate Common Lisp or SBCL package semantics, RUCL employs a two-tier protection mechanism:

```mermaid
flowchart TD
    VMInit["`Vm::new()` Initialized"] --> RegIntrinsics["`register_ecosystem_intrinsics()`"]
    RegIntrinsics --> AddAccelerated["Add `PackageId` to `accelerated_pkgs`"]
    AddAccelerated --> DefBuiltins["Bind `kind == 1` Native Rust Builtins (`def_builtin_in_pkg`)"]
    
    LoadFile["`(load \"package.lisp\")` from Quicklisp / User"] --> EvalDefun["Evaluate `DEFUN`, `DEFGENERIC`, `DEFMETHOD`"]
    EvalDefun --> CheckProtected{"`is_protected_intrinsic(sym)`?"}
    
    CheckProtected -- "Yes (Symbol in accelerated_pkgs & has kind == 1)" --> KeepNative["Preserve Native Rust Builtin (Skip slow Lisp shadow)"]
    CheckProtected -- "No (User package or non-intrinsic function)" --> CompileLisp["Compile & Install Lisp Bytecode / JIT Closure"]
```

### Protection Rules
1. **Per-Package Isolation:** Each ecosystem package (`CL-BASE64`, `PARSE-NUMBER`, `CL-PPCRE`, etc.) has its own independent `PackageId`. Accelerating one package has zero side-effects on any other package.
2. **`is_protected_intrinsic(sym)`:**
   ```rust
   fn is_protected_intrinsic(&self, sym: SymbolId) -> bool {
       let existing = self.heap.symbols.get(sym);
       self.accelerated_pkgs.contains(&existing.package)
           && existing.function.as_function().is_some_and(|(k, _)| k == 1)
   }
   ```
   When Quicklisp loads `.lisp` files for an accelerated package, `DEFUN` and `DEFMETHOD` forms for protected symbols are gracefully skipped, preserving the fast Rust builtin. Any unaccelerated functions in that same package compile and run normally via bytecode and the Tier-2 ARM64 JIT.
3. **User Code Unrestricted:** User packages (`CL-USER`, application packages) are never in `accelerated_pkgs`, ensuring that user redefinitions, hot reloading, and monkey-patching remain 100% unrestricted.

---

## 3. Comprehensive Ecosystem Intrinsics Catalog

### Phase A: High-Impact Serialization & Math (Active Targets)

| Package | Intrinsic Symbols | Rust Implementation Strategy | Expected Speedup |
| :--- | :--- | :--- | :--- |
| **`CL-BASE64`** | `STRING-TO-BASE64-STRING`<br>`BASE64-STRING-TO-STRING`<br>`INTEGER-TO-BASE64-STRING` | Stack-allocated 6-bit chunk encoding/decoding with RFC 4648 padding and table lookups; signals `TYPE-ERROR` on invalid octets. | **$7\times - 10\times$ faster than SBCL** ($32\text{ ms} \rightarrow <0.5\text{ ms}$) |
| **`PARSE-NUMBER`**<br>(`:ORG.MAPCAR.PARSE-NUMBER` & `:PARSE-NUMBER`) | `PARSE-NUMBER`<br>`PARSE-REAL-NUMBER`<br>`PARSE-POSITIVE-REAL-NUMBER` | Zero-allocation string scanning for sign, integer parts, fraction parts, exponents (`e/d/f/s/l`), and ratios (`/`); signals `PARSE-ERROR` on invalid syntax. | **$7\times - 10\times$ faster than SBCL** ($81\text{ ms} \rightarrow <1.5\text{ ms}$) |
| **`CL-UTILITIES`** | `EXPT-MOD`<br>`EXTREMUM`<br>`COPY-ARRAY` | Binary exponentiation ($a^b \pmod m$) directly in Rust bigints without intermediate $a^b$ bignum allocation; multi-dimensional displaced array copying. | **$5\times - 8\times$ faster than SBCL** ($1.13\text{ ms} \rightarrow <0.05\text{ ms}$) |
| **`GEOHASH`**<br>(`:GRAPH-DB` & `:GEOHASH`) | `GEOHASH-ENCODE`<br>`GEOHASH-DECODE`<br>`GEOHASH-NEIGHBORS`<br>`GEOHASH-COVERING` | Bit-interleaving coordinate mapping and base32 character encoding with zero vector fill-pointer reallocations. | **$10\times$ faster than SBCL** ($125\text{ ms} \rightarrow <4\text{ ms}$) |

### Phase B: Advanced String, Encoding, and Fast I/O

| Package | Intrinsic Symbols | Rust Implementation Strategy |
| :--- | :--- | :--- |
| **`BABEL`** | `STRING-TO-OCTETS`<br>`OCTETS-TO-STRING`<br>`STRING-SIZE-IN-OCTETS` | SIMD-accelerated UTF-8 / UTF-16 / ASCII codecs with zero intermediate consing. |
| **`FAST-IO`** | `MAKE-OUTPUT-BUFFER`<br>`FINISH-OUTPUT-BUFFER`<br>`FAST-WRITE-BYTE`<br>`FAST-READ-BYTE` | Direct `Vec<u8>` backing with contiguous buffer resizing. |
| **`YASON` / `CL-JSON`** | `PARSE`<br>`ENCODE`<br>`WITH-OUTPUT-TO-STRING*` | Streaming JSON parser emitting Common Lisp hash tables, plists, or alists directly into the nursery. |
| **`IRONCLAD` / `SB-MD5`** | `DIGEST-SEQUENCE`<br>`MAKE-DIGEST`<br>`MD5SUM-SEQUENCE` | Hardware-accelerated MD5, SHA-1, SHA-256, and SHA-512 routines. |

### Phase C: Core ANSI Common Lisp Standard Accelerators (`COMMON-LISP`)

| Subsystem | Target ANSI Symbols | Rust Implementation Strategy |
| :--- | :--- | :--- |
| **Sorting** | `SORT`, `STABLE-SORT`, `MERGE` | Pattern-Defeating Quicksort (PDQSort) on vectors; in-place cons cdr-relinking on lists. |
| **Strings** | `STRING=`, `STRING<`, `STRING-EQUAL`, `STRING-UPCASE`, `STRING-TRIM` | Word-at-a-time comparison and in-place ASCII/Unicode transformation. |
| **Math / Numbers** | `ISQRT`, `SQRT`, `EXP`, `EXPT`, `LOG`, `GCD`, `LCM`, `BOOLE` | Lehmer's GCD algorithm, exact integer square roots, and full numerical tower math. |
| **Bit Vectors** | `BIT-AND`, `BIT-IOR`, `BIT-XOR`, `BIT-NOT`, `BIT-EQV` | 64-bit parallel word manipulation instead of bit-by-bit iteration. |

---

## 4. Definition of Done (DoD) for Intrinsics

Every new intrinsic must pass:
1. **Red -> Green -> Refactor:** A failing unit test must be written in `crates/rucl-vm/tests/ansi_compliance.rs` before implementation.
2. **Multiple Values Fidelity:** Secondary return values (e.g. `(values number end-index)`) must be returned via `vm.multiple_values`.
3. **Condition Conformance:** Invalid inputs must signal the exact ANSI or library-specific condition types.
4. **Zero Unsafe:** `#![forbid(unsafe_code)]` remains strictly enforced across `rucl-core` and `rucl-vm`.
5. **Clean Verification:** `make check && make test && make test-ansi && make build` with 0 warnings.
