//! Milestone 5.3 TDD Tests: `ruclo` TOML Manifests, Scaffolding, `rucll` Project Check,
//! Project Test Runner, Dependency Locking, and Executable Building.

use ruclo::RucloManifest;
use std::fs;

#[test]
fn ruclo_toml_parse_and_roundtrip() {
    let toml_src = r#"
[package]
name = "grid-solver"
version = "0.3.1"
description = "Fast solver"
license = "MIT"
serial = true
entry = "grid-solver:main"
components = ["src/package.lisp", "src/solver.lisp"]
tests = ["tests/solver-test.lisp"]

[dependencies]
alexandria = { dist = "quicklisp" }
cl-ppcre = { dist = "quicklisp" }
"#;
    let m = RucloManifest::from_ruclo_toml_str(toml_src).unwrap();
    assert_eq!(m.name, "grid-solver");
    assert_eq!(m.version.as_deref(), Some("0.3.1"));
    assert_eq!(m.entry.as_deref(), Some("grid-solver:main"));
    assert!(m.serial);
    assert_eq!(
        m.components,
        vec!["src/package.lisp", "src/solver.lisp"]
    );
    assert_eq!(m.tests, vec!["tests/solver-test.lisp"]);
    assert_eq!(m.depends_on, vec!["alexandria", "cl-ppcre"]);

    let roundtrip = m.to_ruclo_toml();
    let m2 = RucloManifest::from_ruclo_toml_str(&roundtrip).unwrap();
    assert_eq!(m2.name, m.name);
    assert_eq!(m2.entry, m.entry);
    assert_eq!(m2.components, m.components);
    assert_eq!(m2.tests, m.tests);
    assert_eq!(m2.depends_on, m.depends_on);
}

#[test]
fn ruclo_scaffold_check_test_and_lock() {
    let dir = std::env::temp_dir().join(format!("ruclo_scaffold_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);

    RucloManifest::scaffold_new(&dir, "my-demo").unwrap();
    assert!(dir.join("ruclo.toml").exists());
    assert!(dir.join("my-demo.asd").exists());
    assert!(dir.join("src/package.lisp").exists());
    assert!(dir.join("src/main.lisp").exists());
    assert!(dir.join("tests/main-test.lisp").exists());

    // 1. Clean scaffolded project has 0 lint errors/warnings
    let clean_diags = RucloManifest::check_project(&dir).unwrap();
    assert!(
        clean_diags.iter().all(|(_, ds)| ds.is_empty()),
        "Expected 0 diagnostics on scaffolded project, got: {clean_diags:?}"
    );

    // 2. Scaffolded test suite passes
    let (test_files, summary) = RucloManifest::run_project_tests(&dir).unwrap();
    assert_eq!(test_files, 1);
    assert!(summary.contains("PASS") || summary.contains("42"));

    // 3. Adding dependency updates ruclo.toml and generates ruclo.lock
    RucloManifest::add_dependency(&dir, "alexandria").unwrap();
    let (loaded, _) = RucloManifest::load_from_dir(&dir).unwrap();
    assert!(loaded.depends_on.contains(&"alexandria".to_string()));
    assert!(dir.join("ruclo.lock").exists());
    let lock = fs::read_to_string(dir.join("ruclo.lock")).unwrap();
    assert!(lock.contains("name = \"alexandria\""));

    // 4. Check catches lint diagnostics when problematic code is introduced
    fs::write(
        dir.join("src/main.lisp"),
        "(in-package :my-demo)\n(defvar bad 1)\n(defun main () bad)\n",
    )
    .unwrap();
    let diags = RucloManifest::check_project(&dir).unwrap();
    assert!(
        diags.iter().any(|(_, ds)| !ds.is_empty()),
        "Expected rucll earmuff diagnostic on non-*earmuff* defvar"
    );

    let _ = fs::remove_dir_all(&dir);
}
