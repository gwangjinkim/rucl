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
