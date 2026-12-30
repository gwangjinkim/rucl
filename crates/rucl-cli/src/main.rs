//! `rucl` CLI: Interactive REPL, `rucll` Linter (`--fix`), `ruclo` `.asd` Package Manager,
//! and `--agent-eval` JSON Sandbox Mode.

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use rucl_mcp::McpServer;
use rucl_vm::{EvaluatorMode, Vm};
use rucll::Rucll;
use ruclo::RucloManifest;
use std::env;

fn run_embedded_core(core_bytes: &[u8]) -> ! {
    let mut vm = Vm::new();
    let toplevel = match rucl_vm::fasl::load_core_bytes(&mut vm, core_bytes) {
        Ok(res) => res,
        Err(sig) => {
            eprintln!("{sig}");
            std::process::exit(1);
        }
    };
    if let Some(pkg) = vm.heap.symbols.find_package("SB-EXT") {
        let argv_sym = vm.heap.symbols.intern_in(pkg, "*POSIX-ARGV*");
        let argv: Vec<rucl_core::Value> = env::args()
            .map(|s| vm.heap.alloc_str(&s))
            .collect();
        let argv_list = vm.heap.list(&argv);
        vm.heap.symbols.set_val(argv_sym, argv_list);
    }
    if let Some(top_fn) = toplevel {
        let mut top_env = rucl_vm::LexicalEnv::new();
        if let Err(sig) = vm.apply_function(top_fn, &[], &mut top_env) {
            eprintln!("{sig}");
            std::process::exit(1);
        }
        if !vm.stdout_capture.is_empty() {
            print!("{}", vm.stdout_capture);
        }
    } else {
        rucl_repl::run_interactive_repl(vm);
    }
    std::process::exit(0);
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if let Ok(exe_path) = env::current_exe()
        && let Some(core_bytes) = rucl_vm::fasl::extract_embedded_core(&exe_path)
    {
        run_embedded_core(&core_bytes);
    }
    if args.get(1).is_some_and(|a| a == "--core-embedded") {
        let Some(target_path) = args.get(2) else {
            eprintln!("error: option '--core-embedded' requires a file path");
            std::process::exit(1);
        };
        let Some(core_bytes) =
            rucl_vm::fasl::extract_embedded_core(std::path::Path::new(target_path))
        else {
            eprintln!("error: no embedded RUCLCORE image found in {target_path}");
            std::process::exit(1);
        };
        run_embedded_core(&core_bytes);
    }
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
        println!("  -e, --eval <expr>          Evaluate Lisp expression and print result");
        println!("  --script <file>            Run script and exit");
        println!("  --load <file>              Load file and exit");
        println!("  --explain-opt              Print rustc-style optimization notes to stderr");
        println!("  --explain-opt-json         Print optimization notes as JSON to stderr");
        println!("  --agent-eval <expr>        Evaluate in JSON sandbox mode");
        println!("  --slynk [port]             Start Slynk/Swank TCP server (default 4005)");
        println!("  mcp                        Start Model Context Protocol server");
        println!("  ruclo <cmd|file.asd>       Manage RUCL projects (new|add|check|test|run|build|lock|install|update)");
        println!("  rucll [--fix] <code>       Lint or auto-fix Common Lisp code");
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
            eprintln!("error: 'ruclo' requires a subcommand (new, add, check, test, run, build, lock, install, update) or .asd file");
            std::process::exit(1);
        }
        match rest[1].as_str() {
            "new" => {
                let target = rest.get(2).map_or(".", String::as_str);
                let dir = std::path::Path::new(target);
                let proj_name = dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("rucl-app");
                match RucloManifest::scaffold_new(dir, proj_name) {
                    Ok(()) => println!("Created RUCL project `{proj_name}` at {}", dir.display()),
                    Err(e) => {
                        eprintln!("ruclo new error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            "add" => {
                let Some(dep) = rest.get(2) else {
                    eprintln!("error: 'ruclo add' requires a dependency name");
                    std::process::exit(1);
                };
                let dir = std::path::Path::new(rest.get(3).map_or(".", String::as_str));
                match RucloManifest::add_dependency(dir, dep) {
                    Ok(()) => println!("Added `{dep}` to {} and updated ruclo.lock", dir.display()),
                    Err(e) => {
                        eprintln!("ruclo add error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            "check" => {
                let dir = std::path::Path::new(rest.get(2).map_or(".", String::as_str));
                match RucloManifest::check_project(dir) {
                    Ok(all) => {
                        let mut total_diags = 0_usize;
                        for (file, diags) in all {
                            for d in diags {
                                eprintln!("{file}: {d}");
                                total_diags += 1;
                            }
                        }
                        if total_diags > 0 {
                            std::process::exit(1);
                        }
                        println!("ruclo check: 0 issues found");
                    }
                    Err(e) => {
                        eprintln!("ruclo check error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            "test" => {
                let dir = std::path::Path::new(rest.get(2).map_or(".", String::as_str));
                match RucloManifest::run_project_tests(dir) {
                    Ok((count, summary)) => {
                        println!("ruclo test: {count} test file(s) passed ({summary})");
                    }
                    Err(e) => {
                        eprintln!("ruclo test error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            "run" => {
                let dir = std::path::Path::new(rest.get(2).map_or(".", String::as_str));
                match RucloManifest::run_project(dir) {
                    Ok(out) => print!("{out}"),
                    Err(e) => {
                        eprintln!("ruclo run error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            "build" => {
                let mut dir_str = ".";
                let mut out_opt: Option<&str> = None;
                let mut i = 2;
                while i < rest.len() {
                    match rest[i].as_str() {
                        "--output" | "-o" if i + 1 < rest.len() => {
                            out_opt = Some(rest[i + 1].as_str());
                            i += 2;
                        }
                        other if !other.starts_with('-') => {
                            dir_str = other;
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }
                let dir = std::path::Path::new(dir_str);
                let default_out = match RucloManifest::load_from_dir(dir) {
                    Ok((m, _)) => dir.join("target").join(m.name),
                    Err(e) => {
                        eprintln!("ruclo build error: {e}");
                        std::process::exit(1);
                    }
                };
                let out_path = out_opt.map_or(default_out, std::path::PathBuf::from);
                let rt_exe = env::current_exe().ok();
                match RucloManifest::build_executable(dir, &out_path, rt_exe.as_deref()) {
                    Ok(sz) => println!("Built executable {} ({sz} bytes)", out_path.display()),
                    Err(e) => {
                        eprintln!("ruclo build error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            "lock" => {
                let dir = std::path::Path::new(rest.get(2).map_or(".", String::as_str));
                match RucloManifest::load_from_dir(dir) {
                    Ok((m, _)) => {
                        if let Err(e) = std::fs::write(dir.join("ruclo.lock"), m.generate_lockfile()) {
                            eprintln!("ruclo lock error: {e}");
                            std::process::exit(1);
                        }
                        println!("Generated {}", dir.join("ruclo.lock").display());
                    }
                    Err(e) => {
                        eprintln!("ruclo lock error: {e}");
                        std::process::exit(1);
                    }
                }
            }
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
