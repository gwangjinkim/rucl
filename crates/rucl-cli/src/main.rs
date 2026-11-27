//! `rucl` CLI: Interactive REPL, `rucll` Linter (`--fix`), `ruclo` `.asd` Package Manager,
//! and `--agent-eval` JSON Sandbox Mode.

use rucl_mcp::McpServer;
use rucl_vm::{EvaluatorMode, Vm};
use rucll::Rucll;
use ruclo::RucloManifest;
use std::env;

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut vm = Vm::new();

    let mut arg_idx = 1;
    let mut core_toplevel = None;
    let mut explain_opt_mode: Option<bool> = None; // Some(false)=human, Some(true)=json
    while arg_idx < args.len() {
        match args[arg_idx].as_str() {
            "--interpret" => vm.set_evaluator_mode(EvaluatorMode::Interpret),
            "--compile" => vm.set_evaluator_mode(EvaluatorMode::Compile),
            "--auto" => vm.set_evaluator_mode(EvaluatorMode::Auto),
            "--explain-opt" => {
                vm.explain_opt = true;
                explain_opt_mode = Some(false);
            }
            "--explain-opt-json" => {
                vm.explain_opt = true;
                explain_opt_mode = Some(true);
            }
            "--core" => {
                if arg_idx + 1 >= args.len() {
                    eprintln!("error: option '--core' requires a file path");
                    std::process::exit(1);
                }
                arg_idx += 1;
                let (loaded_vm, top) = match Vm::load_core_file(std::path::Path::new(&args[arg_idx]))
                {
                    Ok(res) => res,
                    Err(sig) => {
                        eprintln!("{sig}");
                        std::process::exit(1);
                    }
                };
                vm = loaded_vm;
                core_toplevel = top;
            }
            _ => break,
        }
        arg_idx += 1;
    }
    let rest = &args[arg_idx..];

    if rest.is_empty()
        && let Some(top_fn) = core_toplevel
    {
        let mut top_env = rucl_vm::LexicalEnv::new();
        if let Err(sig) = vm.apply_function(top_fn, &[], &mut top_env) {
            eprintln!("{sig}");
            std::process::exit(1);
        }
        if !vm.stdout_capture.is_empty() {
            print!("{}", vm.stdout_capture);
        }
        return;
    }

    if !rest.is_empty() && (rest[0] == "--help" || rest[0] == "-h") {
        println!("RUCL 0.1.0 — Rust Unified Common Lisp (ANSI X3.226-1994 / ruclo / rucll)");
        println!("Usage: rucl [OPTIONS] [FILE.lisp]");
        println!("Options:");
        println!("  -e, --eval <expr>     Evaluate Lisp expression and print result");
        println!("  --script <file>       Run script and exit");
        println!("  --load <file>         Load file and exit");
        println!("  --agent-eval <expr>   Evaluate in JSON sandbox mode");
        println!("  --slynk [port]        Start Slynk/Swank TCP server (default 4005)");
        println!("  mcp                   Start Model Context Protocol server");
        println!("  ruclo <file.asd>      Parse ASDF system to ruclo.toml");
        println!("  rucll [--fix] <code>  Lint or auto-fix Common Lisp code");
        println!("  --help, -h            Show this help message");
        println!("  --version, -v         Show version");
        return;
    }

    if !rest.is_empty() && (rest[0] == "--version" || rest[0] == "-v") {
        println!("rucl 0.1.0");
        return;
    }

    if !rest.is_empty() && rest[0] == "mcp" {
        let mut mcp = McpServer::from_vm(vm);
        mcp.run_stdio_loop();
        return;
    }

    if !rest.is_empty() && (rest[0] == "--slynk" || rest[0] == "slynk") {
        let port = rest.get(1).and_then(|p| p.parse::<u16>().ok()).unwrap_or(4005);
        rucl_repl::slynk::run_slynk_server(vm, &format!("127.0.0.1:{port}"));
        return;
    }

    if !rest.is_empty() && (rest[0] == "--eval" || rest[0] == "-e") {
        if rest.len() < 2 {
            eprintln!("error: option '{}' requires an argument", rest[0]);
            std::process::exit(1);
        }
        match vm.eval_str(&rest[1]) {
            Ok(val) => {
                if !vm.stdout_capture.is_empty() {
                    print!("{}", vm.stdout_capture);
                }
                println!("{}", vm.heap.prin1(val));
                if let Some(json_mode) = explain_opt_mode
                    && !vm.last_opt_notes.is_empty()
                {
                    if json_mode {
                        eprintln!("{}", rucl_vm::compiler_opt::format_notes_json(&vm.last_opt_notes));
                    } else {
                        eprint!("{}", rucl_vm::compiler_opt::format_notes_human(&vm.last_opt_notes));
                    }
                }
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
            if rest.len() < 2 {
                eprintln!("error: option '{}' requires a file path", rest[0]);
                std::process::exit(1);
            }
            rest[1].as_str()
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
                if let Some(json_mode) = explain_opt_mode
                    && !vm.last_opt_notes.is_empty()
                {
                    if json_mode {
                        eprintln!("{}", rucl_vm::compiler_opt::format_notes_json(&vm.last_opt_notes));
                    } else {
                        eprint!("{}", rucl_vm::compiler_opt::format_notes_human(&vm.last_opt_notes));
                    }
                }
            }
            Err(sig) => {
                eprintln!("{sig}");
                std::process::exit(1);
            }
        }
        return;
    }

    if !rest.is_empty() && (rest[0] == "rucll" || rest[0] == "lint") {
        if rest.len() < 2 {
            eprintln!("error: command '{}' requires code to analyze", rest[0]);
            std::process::exit(1);
        }
        let fix_mode = rest.get(1).is_some_and(|a| a == "--fix");
        let code = if fix_mode {
            if rest.len() < 3 {
                eprintln!(
                    "error: command '{} --fix' requires code to analyze",
                    rest[0]
                );
                std::process::exit(1);
            }
            rest[2].as_str()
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

    if !rest.is_empty() && rest[0] == "ruclo" {
        if rest.len() < 2 {
            eprintln!("error: 'ruclo' requires a subcommand (install <sys>, update) or .asd file path");
            std::process::exit(1);
        }
        match rest[1].as_str() {
            "update" => match ruclo::quicklisp::update_quicklisp_dist() {
                Ok(info) => println!("Updated Quicklisp dist '{}' (version {})", info.name, info.version),
                Err(e) => {
                    eprintln!("ruclo update error: {e}");
                    std::process::exit(1);
                }
            },
            "install" => {
                if rest.len() < 3 {
                    eprintln!("error: 'ruclo install' requires a system name");
                    std::process::exit(1);
                }
                match ruclo::quicklisp::ensure_quicklisp_system(&rest[2]) {
                    Ok(dirs) => println!(
                        "Installed '{}' ({} registry dir(s))",
                        rest[2],
                        dirs.len()
                    ),
                    Err(e) => {
                        eprintln!("ruclo install error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            path_or_asd => {
                let src = std::fs::read_to_string(path_or_asd)
                    .unwrap_or_else(|_| path_or_asd.to_string());
                match RucloManifest::from_asd_str(&src) {
                    Ok(manifest) => {
                        print!("{}", manifest.to_ruclo_toml());
                    }
                    Err(e) => {
                        eprintln!("ruclo error: {e}");
                        std::process::exit(1);
                    }
                }
            }
        }
        return;
    }

    if !rest.is_empty() && rest[0] == "--agent-eval" {
        if rest.len() < 2 {
            eprintln!("error: option '--agent-eval' requires an expression");
            std::process::exit(1);
        }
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

    if let Some(arg) = rest.first() {
        eprintln!("error: unrecognized argument '{arg}'");
        eprintln!("Try 'rucl --help' for more information.");
        std::process::exit(1);
    }

    rucl_repl::run_interactive_repl(vm);
}
