use rucl_vm::Vm;

#[test]
fn compile_file_writes_real_fasl_and_loads_in_fresh_vm() {
    let dir = std::env::temp_dir().join("rucl_fasl_test_1");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lisp_path = dir.join("sample.lisp");
    let fasl_path = dir.join("sample.fasl");

    std::fs::write(
        &lisp_path,
        r#"
(defpackage :fasl-demo
  (:use :cl)
  (:export #:fib #:greet #:add-k #:*counter*))

(in-package :fasl-demo)

(defvar *counter* 10)

(defmacro with-bump ((var) &body body)
  `(let ((,var (1+ *counter*)))
     ,@body))

(defun fib (n)
  (if (< n 2) n (+ (fib (- n 1)) (fib (- n 2)))))

(defun greet (name &key (prefix "Hello"))
  (concatenate 'string prefix ", " name "!"))

(defun add-k (x)
  (with-bump (b) (+ x b)))

(eval-when (:compile-toplevel :load-toplevel :execute)
  (defun helper-ct (x) (* x 3)))
"#,
    )
    .unwrap();

    let mut vm1 = Vm::new();
    let lisp_str = lisp_path.to_string_lossy().replace('\\', "/");
    let res = vm1
        .eval_str(&format!(
            "(multiple-value-list (compile-file \"{lisp_str}\"))"
        ))
        .unwrap();
    let printed = vm1.heap.prin1(res);
    assert!(
        printed.contains("NIL NIL)"),
        "Expected (truename NIL NIL) from COMPILE-FILE, got {printed}"
    );
    assert!(fasl_path.exists(), "Expected .fasl file to be written");
    let bytes = std::fs::read(&fasl_path).unwrap();
    assert!(
        bytes.starts_with(b"RUCLFASL"),
        "Expected RUCLFASL magic header"
    );

    // Load the .fasl into a completely fresh VM (even after deleting the .lisp source!).
    std::fs::remove_file(&lisp_path).unwrap();
    let mut vm2 = Vm::new();
    let fasl_str = fasl_path.to_string_lossy().replace('\\', "/");
    vm2.eval_str(&format!("(load \"{fasl_str}\")")).unwrap();
    let out = vm2
        .eval_str(
            "(list (fasl-demo:fib 10)
                   (fasl-demo:greet \"World\" :prefix \"Hi\")
                   (fasl-demo:add-k 5)
                   (fasl-demo::helper-ct 7))",
        )
        .unwrap();
    assert_eq!(vm2.heap.prin1(out), "(55 \"Hi, World!\" 16 21)");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compile_file_pathname_and_warnings_and_compilation_unit() {
    let dir = std::env::temp_dir().join("rucl_fasl_test_2");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lisp_path = dir.join("warn.lisp");

    std::fs::write(
        &lisp_path,
        r#"
(defun uses-missing (x)
  (definitely-undefined-helper x))
"#,
    )
    .unwrap();

    let mut vm = Vm::new();
    let lisp_str = lisp_path.to_string_lossy().replace('\\', "/");
    let res = vm
        .eval_str(&format!(
            "(list (namestring (compile-file-pathname \"{lisp_str}\"))
                   (with-compilation-unit ()
                     (multiple-value-list (compile-file \"{lisp_str}\"))))"
        ))
        .unwrap();
    let vals = vm.heap.list_to_vec(res).unwrap();
    let cfp = vm.heap.get_str(vals[0]).unwrap();
    assert!(
        cfp.ends_with("warn.fasl"),
        "Expected warn.fasl from COMPILE-FILE-PATHNAME, got {cfp}"
    );
    let cf_mvs = vm.heap.list_to_vec(vals[1]).unwrap();
    assert_eq!(cf_mvs.len(), 3);
    assert_eq!(cf_mvs[1], rucl_core::Value::T, "Expected warnings-p = T");
    assert_eq!(cf_mvs[2], rucl_core::Value::NIL, "Expected failure-p = NIL");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compile_file_detects_static_arity_mismatch() {
    let dir = std::env::temp_dir().join("rucl_fasl_test_arity");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lisp_path = dir.join("arity.lisp");

    std::fs::write(
        &lisp_path,
        r#"
(defun takes-two (a b)
  (+ a b))

(defun bad-caller ()
  (takes-two 1))
"#,
    )
    .unwrap();

    let mut vm = Vm::new();
    let lisp_str = lisp_path.to_string_lossy().replace('\\', "/");
    let res = vm
        .eval_str(&format!(
            "(multiple-value-list (compile-file \"{lisp_str}\"))"
        ))
        .unwrap();
    let mvs = vm.heap.list_to_vec(res).unwrap();
    assert_eq!(mvs.len(), 3);
    assert_eq!(mvs[1], rucl_core::Value::T, "Expected warnings-p = T");
    assert_eq!(mvs[2], rucl_core::Value::T, "Expected failure-p = T for arity mismatch");
    let warns = vm.eval_str("(rucl::last-compile-warnings)").unwrap();
    let printed = vm.heap.prin1(warns);
    assert!(
        printed.contains("TAKES-TWO"),
        "Expected arity warning mentioning TAKES-TWO, got {printed}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn asdf_load_system_compiles_and_caches_fasl() {
    let dir = std::env::temp_dir().join("rucl_asdf_fasl_cache");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let asd_path = dir.join("demo-cache.asd");
    let pkg_lisp = dir.join("pkg.lisp");
    let main_lisp = dir.join("main.lisp");

    std::fs::write(
        &asd_path,
        r#"
(asdf:defsystem #:demo-cache
  :serial t
  :components ((:file "pkg")
               (:file "main")))
"#,
    )
    .unwrap();
    std::fs::write(
        &pkg_lisp,
        r#"
(defpackage #:demo-cache
  (:use #:cl)
  (:export #:run))
"#,
    )
    .unwrap();
    std::fs::write(
        &main_lisp,
        r#"
(in-package #:demo-cache)
(defun square (x) (* x x))
(defun run (n) (+ (square n) 1))
"#,
    )
    .unwrap();

    let dir_str = dir.to_string_lossy().replace('\\', "/");
    let mut vm1 = Vm::new();
    vm1.eval_str(&format!(
        "(progn
           (push \"{dir_str}/\" asdf:*central-registry*)
           (asdf:compile-system :demo-cache)
           (asdf:load-system :demo-cache :force t))"
    ))
    .unwrap();
    let r1 = vm1.eval_str("(demo-cache:run 6)").unwrap();
    assert_eq!(r1.as_fixnum(), Some(37));

    let pkg_fasl = dir.join("pkg.fasl");
    let main_fasl = dir.join("main.fasl");
    assert!(pkg_fasl.exists(), "Expected pkg.fasl to be cached");
    assert!(main_fasl.exists(), "Expected main.fasl to be cached");
    assert!(std::fs::read(&main_fasl).unwrap().starts_with(b"RUCLFASL"));

    // Remove .lisp sources; a fresh VM should load straight from the cached .fasl files.
    std::fs::remove_file(&pkg_lisp).unwrap();
    std::fs::remove_file(&main_lisp).unwrap();

    let mut vm2 = Vm::new();
    vm2.eval_str(&format!(
        "(progn
           (push \"{dir_str}/\" asdf:*central-registry*)
           (asdf:load-system :demo-cache))"
    ))
    .unwrap();
    let r2 = vm2.eval_str("(demo-cache:run 7)").unwrap();
    assert_eq!(r2.as_fixnum(), Some(50));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compile_file_constant_folds_and_eliminates_dead_branch() {
    let dir = std::env::temp_dir().join("rucl_fasl_test_const_fold");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lisp_path = dir.join("fold.lisp");

    std::fs::write(
        &lisp_path,
        r#"
(defun const-fold (x)
  (if (< (+ 1 2) 5)
      (+ x (* 3 4))
      (never-called-dead-fn x)))
"#,
    )
    .unwrap();

    let mut vm = Vm::new();
    let lisp_str = lisp_path.to_string_lossy().replace('\\', "/");
    let res = vm
        .eval_str(&format!(
            "(multiple-value-list (compile-file \"{lisp_str}\"))"
        ))
        .unwrap();
    let mvs = vm.heap.list_to_vec(res).unwrap();
    assert_eq!(mvs.len(), 3);
    assert_eq!(
        mvs[1],
        rucl_core::Value::NIL,
        "Expected dead branch call to be eliminated so warnings-p = NIL"
    );
    assert_eq!(mvs[2], rucl_core::Value::NIL);
    assert_eq!(
        vm.eval_str(&format!(
            "(progn (load (compile-file \"{lisp_str}\")) (const-fold 10))"
        ))
        .unwrap()
        .as_fixnum(),
        Some(22)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn with_compilation_unit_resolves_cross_file_forward_refs() {
    let dir = std::env::temp_dir().join("rucl_fasl_test_comp_unit");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file_a = dir.join("a.lisp");
    let file_b = dir.join("b.lisp");

    std::fs::write(
        &file_a,
        r#"
(defun call-later-fn (x)
  (defined-in-file-b x))
"#,
    )
    .unwrap();
    std::fs::write(
        &file_b,
        r#"
(defun defined-in-file-b (x)
  (* x 2))
"#,
    )
    .unwrap();

    let mut vm = Vm::new();
    let a_str = file_a.to_string_lossy().replace('\\', "/");
    let b_str = file_b.to_string_lossy().replace('\\', "/");
    let warns = vm
        .eval_str(&format!(
            "(progn
               (with-compilation-unit ()
                 (compile-file \"{a_str}\")
                 (compile-file \"{b_str}\"))
               (rucl::last-compile-warnings))"
        ))
        .unwrap();
    assert_eq!(
        warns,
        rucl_core::Value::NIL,
        "Expected forward reference resolved by end of WITH-COMPILATION-UNIT"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compile_file_detects_static_type_mismatch() {
    let dir = std::env::temp_dir().join("rucl_fasl_test_type_err");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lisp_path = dir.join("bad_types.lisp");

    std::fs::write(
        &lisp_path,
        r#"
(defun bad-the ()
  (the fixnum "not-a-fixnum"))

(defun bad-setq (x)
  (declare (type fixnum x))
  (setq x "still-not-a-fixnum")
  x)
"#,
    )
    .unwrap();

    let mut vm = Vm::new();
    let lisp_str = lisp_path.to_string_lossy().replace('\\', "/");
    let res = vm
        .eval_str(&format!(
            "(multiple-value-list (compile-file \"{lisp_str}\"))"
        ))
        .unwrap();
    let mvs = vm.heap.list_to_vec(res).unwrap();
    assert_eq!(mvs.len(), 3);
    assert_eq!(mvs[1], rucl_core::Value::T, "Expected warnings-p = T");
    assert_eq!(mvs[2], rucl_core::Value::T, "Expected failure-p = T");
    let warns = vm.eval_str("(rucl::last-compile-warnings)").unwrap();
    let printed = vm.heap.prin1(warns);
    assert!(
        printed.contains("FIXNUM") && printed.contains("STRING"),
        "Expected static type error mentioning FIXNUM and STRING, got {printed}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compile_file_accepts_valid_type_declarations() {
    let dir = std::env::temp_dir().join("rucl_fasl_test_type_ok");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lisp_path = dir.join("good_types.lisp");

    std::fs::write(
        &lisp_path,
        r#"
(defun good-typed (x)
  (declare (type fixnum x))
  (the fixnum (+ x 1)))
"#,
    )
    .unwrap();

    let mut vm = Vm::new();
    let lisp_str = lisp_path.to_string_lossy().replace('\\', "/");
    let res = vm
        .eval_str(&format!(
            "(multiple-value-list (compile-file \"{lisp_str}\"))"
        ))
        .unwrap();
    let mvs = vm.heap.list_to_vec(res).unwrap();
    assert_eq!(mvs[1], rucl_core::Value::NIL, "Expected warnings-p = NIL");
    assert_eq!(mvs[2], rucl_core::Value::NIL, "Expected failure-p = NIL");
    assert_eq!(
        vm.eval_str(&format!(
            "(progn (load (compile-file \"{lisp_str}\")) (good-typed 41))"
        ))
        .unwrap()
        .as_fixnum(),
        Some(42)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn asdf_multi_file_with_macros_structs_and_types_via_fasl() {
    let dir = std::env::temp_dir().join("rucl_asdf_alex_style");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    std::fs::write(
        dir.join("mini-alex.asd"),
        r#"
(asdf:defsystem #:mini-alex
  :serial t
  :components ((:file "package")
               (:file "macros")
               (:file "nums")))
"#,
    )
    .unwrap();

    std::fs::write(
        dir.join("package.lisp"),
        r#"
(defpackage #:mini-alex
  (:use #:cl)
  (:export #:with-gensyms #:clamp-fixnum #:make-pt #:pt-x #:pt-y))
"#,
    )
    .unwrap();

    std::fs::write(
        dir.join("macros.lisp"),
        r#"
(in-package #:mini-alex)

(defmacro with-gensyms (names &body body)
  `(let ,(mapcar (lambda (n) `(,n (gensym))) names)
     ,@body))

(defstruct pt
  (x 0)
  (y 0))
"#,
    )
    .unwrap();

    std::fs::write(
        dir.join("nums.lisp"),
        r#"
(in-package #:mini-alex)

(defun clamp-fixnum (x lo hi)
  (declare (type fixnum x lo hi))
  (the fixnum
       (if (< x lo)
           lo
           (if (> x hi) hi x))))

(defun sum-pt (p)
  (with-gensyms (a b)
    (let ((a (pt-x p))
          (b (pt-y p)))
      (+ a b))))
"#,
    )
    .unwrap();

    let dir_str = dir.to_string_lossy().replace('\\', "/");
    let mut vm1 = Vm::new();
    let warns = vm1
        .eval_str(&format!(
            "(progn
               (push \"{dir_str}/\" asdf:*central-registry*)
               (with-compilation-unit ()
                 (asdf:load-system :mini-alex))
               (rucl::last-compile-warnings))"
        ))
        .unwrap();
    assert_eq!(warns, rucl_core::Value::NIL, "Expected zero compile warnings");
    assert_eq!(
        vm1.eval_str("(mini-alex:clamp-fixnum 150 0 100)")
            .unwrap()
            .as_fixnum(),
        Some(100)
    );
    assert_eq!(
        vm1.eval_str("(mini-alex::sum-pt (mini-alex:make-pt :x 19 :y 23))")
            .unwrap()
            .as_fixnum(),
        Some(42)
    );

    // Delete all .lisp source files; reload in a fresh VM purely from .fasl!
    std::fs::remove_file(dir.join("package.lisp")).unwrap();
    std::fs::remove_file(dir.join("macros.lisp")).unwrap();
    std::fs::remove_file(dir.join("nums.lisp")).unwrap();

    let mut vm2 = Vm::new();
    vm2.eval_str(&format!(
        "(progn
           (push \"{dir_str}/\" asdf:*central-registry*)
           (asdf:load-system :mini-alex))"
    ))
    .unwrap();
    assert_eq!(
        vm2.eval_str("(mini-alex:clamp-fixnum -5 0 100)")
            .unwrap()
            .as_fixnum(),
        Some(0)
    );
    assert_eq!(
        vm2.eval_str("(mini-alex::sum-pt (mini-alex:make-pt :x 7 :y 8))")
            .unwrap()
            .as_fixnum(),
        Some(15)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_lisp_and_die_and_reload_core_image() {
    let dir = std::env::temp_dir().join("rucl_core_image_test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let core_path = dir.join("app.core");
    let core_str = core_path.to_string_lossy().replace('\\', "/");

    let mut vm1 = Vm::new();
    vm1.eval_str(
        r#"
(defpackage :core-app
  (:use :cl)
  (:export #:fib #:use-mac #:main-entry #:*app-val*))

(in-package :core-app)

(defvar *app-val* 99)

(defmacro dbl (x)
  `(* 2 ,x))

(defun fib (n)
  (if (< n 2) n (+ (fib (- n 1)) (fib (- n 2)))))

(defun use-mac (x)
  (dbl x))

(defun main-entry ()
  (+ (fib 10) *app-val*))
"#,
    )
    .unwrap();
    vm1.eval_str(&format!(
        "(sb-ext:save-lisp-and-die \"{core_str}\" :toplevel #'core-app:main-entry)"
    ))
    .unwrap();

    assert!(core_path.exists(), "Expected core file to be created");
    let bytes = std::fs::read(&core_path).unwrap();
    assert!(bytes.starts_with(b"RUCLCORE"), "Expected RUCLCORE header");

    let (mut vm2, toplevel) = Vm::load_core_file(&core_path).unwrap();
    assert!(toplevel.is_some(), "Expected saved :toplevel function");
    assert_eq!(
        vm2.eval_str("(core-app:fib 10)").unwrap().as_fixnum(),
        Some(55)
    );
    assert_eq!(
        vm2.eval_str("(core-app:use-mac 7)").unwrap().as_fixnum(),
        Some(14)
    );
    assert_eq!(
        vm2.eval_str("core-app:*app-val*").unwrap().as_fixnum(),
        Some(99)
    );
    let mut top_env = rucl_vm::LexicalEnv::new();
    let top_res = vm2
        .apply_function(toplevel.unwrap(), &[], &mut top_env)
        .unwrap();
    assert_eq!(top_res.as_fixnum(), Some(154));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn asdf_out_of_tree_fasl_cache_mirrors_paths() {
    let base = std::env::temp_dir().join("rucl_oot_cache_test");
    let src_dir = base.join("readonly_src");
    let cache_dir = base.join("fasl_cache");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::create_dir_all(&cache_dir).unwrap();

    std::fs::write(
        src_dir.join("oot-demo.asd"),
        r#"
(asdf:defsystem #:oot-demo
  :components ((:file "lib")))
"#,
    )
    .unwrap();
    std::fs::write(
        src_dir.join("lib.lisp"),
        r#"
(defpackage #:oot-demo (:use #:cl) (:export #:triple))
(in-package #:oot-demo)
(defun triple (x) (* x 3))
"#,
    )
    .unwrap();

    let mut vm = Vm::new();
    vm.asdf_fasl_cache_dir = Some(cache_dir.clone());
    let src_str = src_dir.to_string_lossy().replace('\\', "/");
    vm.eval_str(&format!(
        "(progn
           (push \"{src_str}/\" asdf:*central-registry*)
           (asdf:load-system :oot-demo))"
    ))
    .unwrap();
    assert_eq!(
        vm.eval_str("(oot-demo:triple 14)").unwrap().as_fixnum(),
        Some(42)
    );

    // Adjacent .fasl must NOT be created in src_dir; instead it lives under cache_dir!
    assert!(
        !src_dir.join("lib.fasl").exists(),
        "Expected source dir to stay clean when out-of-tree cache is configured"
    );
    let cached_path = vm.eval_str(&format!(
        "(uiop:compile-file-pathname* \"{src_str}/lib.lisp\")"
    )).unwrap();
    let cached_str = vm.heap.get_str(cached_path).unwrap();
    assert!(
        std::path::Path::new(&cached_str).starts_with(&cache_dir),
        "Expected cached .fasl under {cache_dir:?}, got {cached_str}"
    );
    assert!(
        std::path::Path::new(&cached_str).exists(),
        "Expected cached .fasl to exist at {cached_str}"
    );
    let _ = std::fs::remove_dir_all(&base);
}
