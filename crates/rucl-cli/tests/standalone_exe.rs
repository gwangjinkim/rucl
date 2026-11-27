//! Milestone 5.3 TDD Tests: Standalone Native Executables (`SAVE-LISP-AND-DIE :executable t`),
//! `rucl ruclo` Project Workflow (`new`, `check`, `test`, `run`, `build`), and `--explain-opt`.

use std::fs;
use std::process::Command;

#[test]
fn save_lisp_and_die_executable_runs_standalone() {
    let rucl = env!("CARGO_BIN_EXE_rucl");
    let tmp = std::env::temp_dir().join(format!("rucl_exe_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let exe_path = tmp.join("hello-rucl");
    let expr = format!(
        r#"(progn
             (defun main ()
               (format t "STANDALONE-OK:~A~%" (+ 20 22)))
             (sb-ext:save-lisp-and-die "{}" :toplevel #'main :executable t))"#,
        exe_path.display()
    );
    let out = Command::new(rucl)
        .args(["-e", &expr])
        .output()
        .expect("invoke rucl to build standalone executable");
    assert!(
        out.status.success(),
        "save-lisp-and-die failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(exe_path.exists(), "Standalone binary not created");

    let run = Command::new(&exe_path)
        .output()
        .expect("execute standalone binary directly");
    assert!(
        run.status.success(),
        "Standalone binary exited with {:?}, stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout), "STANDALONE-OK:42\n");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn ruclo_cli_new_check_test_run_and_build() {
    let rucl = env!("CARGO_BIN_EXE_rucl");
    let tmp = std::env::temp_dir().join(format!("rucl_ruclo_cli_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let proj_dir = tmp.join("demo-app");

    let new_out = Command::new(rucl)
        .args(["ruclo", "new", proj_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        new_out.status.success(),
        "ruclo new failed: {}",
        String::from_utf8_lossy(&new_out.stderr)
    );

    let chk_out = Command::new(rucl)
        .args(["ruclo", "check", proj_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        chk_out.status.success(),
        "ruclo check failed: {}",
        String::from_utf8_lossy(&chk_out.stderr)
    );

    let test_out = Command::new(rucl)
        .args(["ruclo", "test", proj_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        test_out.status.success(),
        "ruclo test failed: {}",
        String::from_utf8_lossy(&test_out.stderr)
    );

    let run_out = Command::new(rucl)
        .args(["ruclo", "run", proj_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "ruclo run failed: {}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&run_out.stdout).contains("42"),
        "Expected ruclo run output to include 42, got: {}",
        String::from_utf8_lossy(&run_out.stdout)
    );

    let bin_path = tmp.join("demo-app-bin");
    let bld_out = Command::new(rucl)
        .args([
            "ruclo",
            "build",
            proj_dir.to_str().unwrap(),
            "--output",
            bin_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        bld_out.status.success(),
        "ruclo build failed: {}",
        String::from_utf8_lossy(&bld_out.stderr)
    );
    assert!(bin_path.exists());

    let exec_out = Command::new(&bin_path).output().unwrap();
    assert!(
        exec_out.status.success(),
        "Built binary failed: {}",
        String::from_utf8_lossy(&exec_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&exec_out.stdout).contains("42"),
        "Built binary stdout={}",
        String::from_utf8_lossy(&exec_out.stdout)
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn cli_explain_opt_flag_outputs_notes() {
    let rucl = env!("CARGO_BIN_EXE_rucl");
    let out = Command::new(rucl)
        .args([
            "--explain-opt",
            "-e",
            "(defun f (x y) (declare (optimize (speed 3))) (+ x y))",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("GENERIC-ARITH"),
        "Expected --explain-opt stderr to contain GENERIC-ARITH, got: {stderr}"
    );

    let json_out = Command::new(rucl)
        .args([
            "--explain-opt-json",
            "-e",
            "(defun g (x y) (declare (optimize (speed 3))) (+ x y))",
        ])
        .output()
        .unwrap();
    assert!(json_out.status.success());
    let json_err = String::from_utf8_lossy(&json_out.stderr);
    assert!(
        json_err.contains("\"kind\":\"GENERIC-ARITH\""),
        "Expected JSON opt notes in stderr, got: {json_err}"
    );
}
