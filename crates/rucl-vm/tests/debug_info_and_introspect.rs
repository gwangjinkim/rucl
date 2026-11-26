use rucl_core::{Cons, SymbolId};
use rucl_vm::Vm;
use std::mem::size_of;

#[test]
fn cons_cell_remains_16_bytes() {
    assert_eq!(size_of::<Cons>(), 16);
}

#[test]
fn debug_info_tracks_source_spans_pc_map_and_locals() {
    let mut vm = Vm::new();
    let src = "\
(defun compute-sum (n step)
  (let ((acc 0))
    (dotimes (i n acc)
      (setq acc (+ acc (* i step))))))
(compute-sum 5 2)";
    let val = vm.eval_str_in_source("math_demo.lisp", src).unwrap();
    assert_eq!(vm.heap.prin1(val), "20");

    let sym = vm
        .heap
        .symbols
        .find_in(vm.heap.symbols.cl_user_pkg, "COMPUTE-SUM")
        .unwrap();
    let fn_val = vm.heap.symbols.get(sym).function;
    let bc_idx = match fn_val.as_function() {
        Some((2, idx)) => idx,
        Some((0, c_idx)) => vm.compile_closure_idx(c_idx as usize).unwrap().unwrap(),
        other => panic!("Unexpected function handle: {other:?}"),
    };
    let chunk = &vm.bytecode_chunks[bc_idx as usize];
    let info = chunk.debug_info.as_ref().expect("DebugInfo must be populated");

    let def_sp = info.source_span.expect("Function source_span must exist");
    assert_eq!(vm.source_table.file_name(def_sp.file_id), "math_demo.lisp");
    assert_eq!(def_sp.line, 1);
    assert_eq!(def_sp.col, 1);

    assert!(!info.pc_spans.is_empty(), "pc_spans must record form spans");
    let mid_pc = (chunk.code.len() / 2) as u32;
    let mid_sp = info.span_for_pc(mid_pc).expect("span_for_pc must resolve");
    assert_eq!(vm.source_table.file_name(mid_sp.file_id), "math_demo.lisp");
    assert!(mid_sp.line >= 1 && mid_sp.line <= 4);

    let local_names: Vec<&str> = info
        .local_vars
        .iter()
        .map(|lv| vm.heap.symbols.name(lv.name))
        .collect();
    assert!(local_names.contains(&"N"));
    assert!(local_names.contains(&"STEP"));
    assert!(local_names.contains(&"ACC"));
}

#[test]
fn macro_provenance_renders_rustc_style_diagnostic() {
    let mut vm = Vm::new();
    let src = "\
(defmacro my-check (cond-expr body-expr)
  `(if ,cond-expr ,body-expr nil))
(defun demo-macro (x)
  (my-check (> x 0) (+ x 1)))";
    vm.eval_str_in_source("macro_demo.lisp", src).unwrap();
    let sym = vm
        .heap
        .symbols
        .find_in(vm.heap.symbols.cl_user_pkg, "DEMO-MACRO")
        .unwrap();
    let fn_val = vm.heap.symbols.get(sym).function;
    let bc_idx = match fn_val.as_function() {
        Some((2, idx)) => idx,
        Some((0, c_idx)) => vm.compile_closure_idx(c_idx as usize).unwrap().unwrap(),
        other => panic!("Unexpected function handle: {other:?}"),
    };
    let chunk = &vm.bytecode_chunks[bc_idx as usize];
    let info = chunk.debug_info.as_ref().unwrap();
    let macro_span = info
        .pc_spans
        .iter()
        .map(|&(_, sp)| sp)
        .find(|sp| sp.origin_idx > 0)
        .expect("Expected at least one pc_span with macro origin");

    let diag = vm.source_table.format_diagnostic(
        macro_span,
        "error",
        "type mismatch in expanded branch",
        &vm.heap.symbols,
    );
    assert!(diag.contains("error: type mismatch in expanded branch"));
    assert!(diag.contains("macro_demo.lisp:4:"));
    assert!(diag.contains("note: in expansion of macro `MY-CHECK`"));
}

#[test]
fn sb_introspect_lambda_list_and_xref_and_redefinition() {
    let mut vm = Vm::new();
    let src = "\
(defvar *cfg-rate* 10)
(defmacro wrap-inc (x) `(+ ,x 1))
(defun helper-fn (a &optional (b 2 b-p) &rest r &key (k 3) &allow-other-keys)
  (declare (ignore a b b-p r k))
  *cfg-rate*)
(defun caller-one (x)
  (let ((v (wrap-inc x)))
    (setf *cfg-rate* v)
    (helper-fn v :k 9)))
(defun caller-two (x)
  (helper-fn x))";
    vm.eval_str_in_source("xref_demo.lisp", src).unwrap();

    // 1. Full lambda-list on interpreted closure AND compiled bytecode function
    let ll_interp = vm
        .eval_str("(sb-introspect:function-lambda-list #'helper-fn)")
        .unwrap();
    let ll_interp_str = vm.heap.prin1(ll_interp);
    assert!(ll_interp_str.contains('A'));
    assert!(ll_interp_str.contains("&OPTIONAL"));
    assert!(ll_interp_str.contains("(B 2 B-P)"));
    assert!(ll_interp_str.contains("&REST"));
    assert!(ll_interp_str.contains("&KEY"));
    assert!(ll_interp_str.contains("(K 3)"));
    assert!(ll_interp_str.contains("&ALLOW-OTHER-KEYS"));

    vm.eval_str("(compile 'helper-fn)").unwrap();
    let ll_compiled = vm
        .eval_str("(sb-introspect:function-lambda-list #'helper-fn)")
        .unwrap();
    assert_eq!(vm.heap.prin1(ll_compiled), ll_interp_str);

    // 2. Xref queries (compile caller-one / caller-two or query directly)
    let callers = vm.eval_str("(sb-introspect:who-calls 'helper-fn)").unwrap();
    let callers_str = vm.heap.prin1(callers);
    assert!(callers_str.contains("CALLER-ONE"));
    assert!(callers_str.contains("CALLER-TWO"));

    let readers = vm
        .eval_str("(sb-introspect:who-references '*cfg-rate*)")
        .unwrap();
    assert!(vm.heap.prin1(readers).contains("HELPER-FN"));

    let writers = vm
        .eval_str("(sb-introspect:who-sets '*cfg-rate*)")
        .unwrap();
    assert!(vm.heap.prin1(writers).contains("CALLER-ONE"));

    let macro_users = vm
        .eval_str("(sb-introspect:who-macroexpands 'wrap-inc)")
        .unwrap();
    assert!(vm.heap.prin1(macro_users).contains("CALLER-ONE"));

    // 3. Definition sources
    let ds = vm
        .eval_str(
            "(let ((sources (sb-introspect:find-definition-sources-by-name 'caller-one :function)))
               (list (length sources)
                     (pathname-name (sb-introspect:definition-source-pathname (first sources)))
                     (integerp (sb-introspect:definition-source-character-offset (first sources)))
                     (rucl::source-location 'caller-one :function)))",
        )
        .unwrap();
    let ds_str = vm.heap.prin1(ds);
    assert!(ds_str.starts_with("(1 \"xref_demo\" T (\"xref_demo.lisp\" "));

    // 4. Redefining caller-two removes stale edge to helper-fn
    vm.eval_str("(defun caller-two (x) (+ x 1)) (compile 'caller-two)")
        .unwrap();
    let callers_after = vm.eval_str("(sb-introspect:who-calls 'helper-fn)").unwrap();
    let after_str = vm.heap.prin1(callers_after);
    assert!(after_str.contains("CALLER-ONE"));
    assert!(!after_str.contains("CALLER-TWO"));

    // 5. Verify file-based COMPILE-FILE also records definition sources
    let tmp = std::env::temp_dir().join("rucl_dbg_src_test.lisp");
    let fasl = std::env::temp_dir().join("rucl_dbg_src_test.fasl");
    std::fs::write(&tmp, "(defun file-def-fn (x) (+ x 1))\n").unwrap();
    let mut vm2 = Vm::new();
    let compile_expr = format!("(compile-file {:?} :output-file {:?})", tmp, fasl);
    vm2.eval_str(&compile_expr).unwrap();
    let file_loc = vm2
        .eval_str("(rucl::source-location 'file-def-fn :function)")
        .unwrap();
    let file_loc_sym = vm2
        .heap
        .symbols
        .find_in(vm2.heap.symbols.cl_user_pkg, "FILE-DEF-FN")
        .map(|s| SymbolId(s.0));
    assert!(file_loc_sym.is_some());
    assert!(vm2.heap.prin1(file_loc).contains("rucl_dbg_src_test.lisp"));
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&fasl);
}
