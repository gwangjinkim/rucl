//! `rucl` CLI: Interactive REPL, `rucll` Linter (`--fix`), `ruclo` `.asd` Package Manager,
//! and `--agent-eval` JSON Sandbox Mode.

use rucl_mcp::McpServer;
use rucl_vm::{ControlSignal, Vm};
use rucll::Rucll;
use ruclo::RucloManifest;
use std::env;
use std::io::{self, BufRead, Write};

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut vm = Vm::new();

    if args.len() >= 2 && args[1] == "mcp" {
        let mut mcp = McpServer { vm };
        mcp.run_stdio_loop();
        return;
    }

    if args.len() >= 3 && args[1] == "--eval" {
        match vm.eval_str(&args[2]) {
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

    let is_lisp_file = args.get(1).is_some_and(|a| {
        std::path::Path::new(a)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lisp"))
    });
    if args.len() >= 2
        && (args[1] == "--script" || args[1] == "--load" || args[1] == "run" || is_lisp_file)
    {
        let path = if is_lisp_file {
            &args[1]
        } else {
            args.get(2).map_or("", String::as_str)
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

    if args.len() >= 3 && (args[1] == "rucll" || args[1] == "lint") {
        let fix_mode = args.get(2).is_some_and(|a| a == "--fix");
        let code = if fix_mode {
            args.get(3).map_or("", String::as_str)
        } else {
            args[2].as_str()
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

    if args.len() >= 3 && args[1] == "ruclo" {
        match RucloManifest::from_asd_str(&args[2]) {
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

    if args.len() >= 3 && args[1] == "--agent-eval" {
        // AI-Agent JSON mode: evaluates with fuel bound and outputs structured JSON!
        match vm.eval_sandboxed(&args[2], 1_000_000, true) {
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
