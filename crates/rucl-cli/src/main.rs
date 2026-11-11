//! `rucl` CLI: Interactive REPL, `rucll` Linter (`--fix`), `ruclo` `.asd` Package Manager,
//! and `--agent-eval` JSON Sandbox Mode.

use rucl_mcp::McpServer;
use rucl_vm::{ControlSignal, EvaluatorMode, Vm};
use rucll::Rucll;
use ruclo::RucloManifest;
use std::env;
use std::io::{self, BufRead, Write};

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut vm = Vm::new();

    let mut arg_idx = 1;
    while arg_idx < args.len() {
        match args[arg_idx].as_str() {
            "--interpret" => vm.set_evaluator_mode(EvaluatorMode::Interpret),
            "--compile" => vm.set_evaluator_mode(EvaluatorMode::Compile),
            "--auto" => vm.set_evaluator_mode(EvaluatorMode::Auto),
            _ => break,
        }
        arg_idx += 1;
    }
    let rest = &args[arg_idx..];

    if !rest.is_empty() && rest[0] == "mcp" {
        let mut mcp = McpServer { vm };
        mcp.run_stdio_loop();
        return;
    }

    if rest.len() >= 2 && rest[0] == "--eval" {
        match vm.eval_str(&rest[1]) {
            Ok(val) => {
                if !vm.stdout_capture.is_empty() {
                    print!("{}", vm.stdout_capture);
                }
                println!("{}", vm.heap.prin1(val));
            }
            Err(sig) => {
                eprintln!("{sig}");
                std::process::exit(1);
            }
        }
        return;
    }

    let is_lisp_file = rest.first().is_some_and(|a| {
        std::path::Path::new(a)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lisp"))
    });
    if !rest.is_empty()
        && (rest[0] == "--script" || rest[0] == "--load" || rest[0] == "run" || is_lisp_file)
    {
        let path = if is_lisp_file {
            rest[0].as_str()
        } else {
            rest.get(1).map_or("", String::as_str)
        };
        let src = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("File error reading {path}: {e}");
                std::process::exit(1);
            }
        };
        match vm.eval_str(&src) {
            Ok(_) => {
                if !vm.stdout_capture.is_empty() {
                    print!("{}", vm.stdout_capture);
                }
            }
            Err(sig) => {
                eprintln!("{sig}");
                std::process::exit(1);
            }
        }
        return;
    }

    if rest.len() >= 2 && (rest[0] == "rucll" || rest[0] == "lint") {
        let fix_mode = rest.get(1).is_some_and(|a| a == "--fix");
        let code = if fix_mode {
            rest.get(2).map_or("", String::as_str)
        } else {
            rest[1].as_str()
        };
        if fix_mode {
            match Rucll::fix_str(code) {
                Ok((fixed, diags)) => {
                    for d in &diags {
                        eprint!("{d}");
                    }
                    println!("{fixed}");
                }
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        } else {
            match Rucll::check_str(code) {
                Ok(diags) => {
                    for d in &diags {
                        print!("{d}");
                    }
                }
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        }
        return;
    }

    if rest.len() >= 2 && rest[0] == "ruclo" {
        match RucloManifest::from_asd_str(&rest[1]) {
            Ok(manifest) => {
                print!("{}", manifest.to_ruclo_toml());
            }
            Err(e) => {
                eprintln!("ruclo error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    if rest.len() >= 2 && rest[0] == "--agent-eval" {
        // AI-Agent JSON mode: evaluates with fuel bound and outputs structured JSON!
        match vm.eval_sandboxed(&rest[1], 1_000_000, true) {
            Ok(val) => {
                let prin1 = vm.heap.prin1(val).replace('"', "\\\"");
                println!(r#"{{"status":"OK","result":"{prin1}"}}"#);
            }
            Err(rep) => {
                println!("{}", rep.to_json());
            }
        }
        return;
    }

    println!("RUCL 0.1.0 — Rust Unified Common Lisp (ANSI X3.226-1994 / ruclo / rucll)");
    println!("Type :q to exit.");
    let stdin = io::stdin();
    let mut stdout = io::stdout();

    loop {
        print!("CL-USER> ");
        let _ = stdout.flush();
        let mut line = String::new();
        if stdin.lock().read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed == ":q" || trimmed == "(quit)" {
            break;
        }
        if trimmed.is_empty() {
            continue;
        }
        vm.stdout_capture.clear();
        match vm.eval_str(trimmed) {
            Ok(val) => {
                if !vm.stdout_capture.is_empty() {
                    print!("{}", vm.stdout_capture);
                }
                if vm.multiple_values.len() > 1 {
                    for v in &vm.multiple_values {
                        println!("{}", vm.heap.prin1(*v));
                    }
                } else {
                    println!("{}", vm.heap.prin1(val));
                }
            }
            Err(ControlSignal::Condition(rep)) => {
                eprintln!("Condition {}: {}", rep.condition_type, rep.message);
            }
            Err(other) => eprintln!("{other}"),
        }
    }
}
