use std::process::Command;

#[test]
fn cli_evaluator_mode_flags() {
    let bin = env!("CARGO_BIN_EXE_rucl");

    let out_interp = Command::new(bin)
        .args([
            "--interpret",
            "--eval",
            "(progn (defun f (x) (+ x 1)) (dotimes (i 10) (f i)) (sb-ext:function-tier #'f))",
        ])
        .output()
        .expect("run rucl --interpret");
    assert!(out_interp.status.success());
    assert_eq!(String::from_utf8_lossy(&out_interp.stdout).trim(), "0");

    let out_compile = Command::new(bin)
        .args([
            "--compile",
            "--eval",
            "(progn (defun f (x) (+ x 1)) (sb-ext:function-tier #'f))",
        ])
        .output()
        .expect("run rucl --compile");
    assert!(out_compile.status.success());
    assert_eq!(String::from_utf8_lossy(&out_compile.stdout).trim(), "1");

    let out_auto = Command::new(bin)
        .args([
            "--auto",
            "--eval",
            "(progn (defun f (x) (+ x 1)) (list (sb-ext:function-tier #'f) (progn (f 1) (sb-ext:function-tier #'f))))",
        ])
        .output()
        .expect("run rucl --auto");
    assert!(out_auto.status.success());
    assert_eq!(String::from_utf8_lossy(&out_auto.stdout).trim(), "(0 1)");

    let tmp_path = std::env::temp_dir().join("rucl_cli_mode_test.lisp");
    std::fs::write(
        &tmp_path,
        "(defun f (x) (+ x 2))\n(dotimes (i 5) (f i))\n(princ (sb-ext:function-tier #'f))\n",
    )
    .expect("write temp lisp test");
    let path_str = tmp_path.to_str().unwrap();

    let out_file_interp = Command::new(bin)
        .args(["--interpret", "--load", path_str])
        .output()
        .expect("run rucl --interpret --load");
    let out_file_compile = Command::new(bin)
        .args(["--compile", path_str])
        .output()
        .expect("run rucl --compile <file>");
    let _ = std::fs::remove_file(&tmp_path);

    assert!(out_file_interp.status.success());
    assert_eq!(String::from_utf8_lossy(&out_file_interp.stdout).trim(), "0");
    assert!(out_file_compile.status.success());
    let expected_compile_tier = if cfg!(target_arch = "aarch64") {
        "2"
    } else {
        "1"
    };
    assert_eq!(
        String::from_utf8_lossy(&out_file_compile.stdout).trim(),
        expected_compile_tier
    );
}

#[test]
fn cli_e_flag_and_safety_checks() {
    let bin = env!("CARGO_BIN_EXE_rucl");

    // -e works identically to --eval
    let out_e = Command::new(bin)
        .args(["-e", "(+ 40 2)"])
        .output()
        .expect("run rucl -e");
    assert!(out_e.status.success());
    assert_eq!(String::from_utf8_lossy(&out_e.stdout).trim(), "42");

    // -h / --help work
    let out_h = Command::new(bin)
        .args(["-h"])
        .output()
        .expect("run rucl -h");
    assert!(out_h.status.success());
    assert!(String::from_utf8_lossy(&out_h.stdout).contains("-e, --eval"));

    // -v / --version work
    let out_v = Command::new(bin)
        .args(["-v"])
        .output()
        .expect("run rucl -v");
    assert!(out_v.status.success());
    assert!(String::from_utf8_lossy(&out_v.stdout).contains("rucl"));

    // Unrecognized argument exits with non-zero code and does not hang
    let out_bad = Command::new(bin)
        .args(["--bogus-flag-does-not-exist"])
        .output()
        .expect("run rucl bad arg");
    assert!(!out_bad.status.success());
    assert!(String::from_utf8_lossy(&out_bad.stderr).contains("unrecognized argument"));

    // Incomplete -e option exits with non-zero code and does not hang
    let out_missing_arg = Command::new(bin)
        .args(["-e"])
        .output()
        .expect("run rucl -e without arg");
    assert!(!out_missing_arg.status.success());
    assert!(String::from_utf8_lossy(&out_missing_arg.stderr).contains("requires an argument"));
}
