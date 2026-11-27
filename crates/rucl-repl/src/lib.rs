//! Modern CLISP-friendly + SLY-powerful Interactive REPL, Debugger Frontend,
//! and Live Object Inspector for RUCL.

pub mod editor;
pub mod slynk;

use editor::{BalanceStatus, CompletionSnapshot, RuclHelper, is_balanced_sexp};
use rucl_core::{SymbolId, Value};
use rucl_vm::{
    ConditionReport, ControlSignal, DebugAction, DebugRestartInfo, DebuggerFrontend,
    SourceSpan, StepAction, Vm,
};
use rucll::Rucll;
use rustyline::Editor;
use rustyline::error::ReadlineError;
use rustyline::history::DefaultHistory;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::rc::Rc;

/// Re-entrant REPL I/O channel supporting interactive TTY `rustyline`, piped stdin, and deterministic tests.
pub enum ReplIo {
    Tty {
        editor: Box<RefCell<Editor<RuclHelper, DefaultHistory>>>,
        helper_snap: Rc<RefCell<CompletionSnapshot>>,
        history_path: Option<PathBuf>,
    },
    PipeStdin,
    Scripted {
        inputs: RefCell<VecDeque<String>>,
        output: RefCell<String>,
    },
}

impl ReplIo {
    pub fn new_terminal(vm: &Vm) -> Rc<Self> {
        if !io::stdin().is_terminal() {
            return Rc::new(Self::PipeStdin);
        }
        let snap = Rc::new(RefCell::new(CompletionSnapshot::from_vm(vm)));
        let helper = RuclHelper {
            snapshot: Rc::clone(&snap),
        };
        let Ok(mut rl) = Editor::<RuclHelper, DefaultHistory>::new() else {
            return Rc::new(Self::PipeStdin);
        };
        rl.set_helper(Some(helper));
        let hist_path = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".rucl_history"));
        if let Some(ref p) = hist_path {
            let _ = rl.load_history(p);
        }
        Rc::new(Self::Tty {
            editor: Box::new(RefCell::new(rl)),
            helper_snap: snap,
            history_path: hist_path,
        })
    }

    pub fn new_scripted<I, S>(lines: I) -> Rc<Self>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Rc::new(Self::Scripted {
            inputs: RefCell::new(lines.into_iter().map(Into::into).collect()),
            output: RefCell::new(String::new()),
        })
    }

    pub fn scripted_output(&self) -> String {
        match self {
            Self::Scripted { output, .. } => output.borrow().clone(),
            _ => String::new(),
        }
    }

    pub fn refresh_completions(&self, vm: &Vm) {
        if let Self::Tty { helper_snap, .. } = self {
            *helper_snap.borrow_mut() = CompletionSnapshot::from_vm(vm);
        }
    }

    pub fn write_str(&self, s: &str) {
        match self {
            Self::Tty { .. } | Self::PipeStdin => {
                print!("{s}");
                let _ = io::stdout().flush();
            }
            Self::Scripted { output, .. } => {
                output.borrow_mut().push_str(s);
            }
        }
    }

    pub fn writeln(&self, s: &str) {
        self.write_str(s);
        self.write_str("\n");
    }

    pub fn read_entry(&self, prompt: &str) -> Option<String> {
        match self {
            Self::Tty { editor, .. } => {
                let mut ed = editor.borrow_mut();
                match ed.readline(prompt) {
                    Ok(line) => {
                        if !line.trim().is_empty() {
                            let _ = ed.add_history_entry(&line);
                        }
                        Some(line)
                    }
                    Err(ReadlineError::Interrupted) => Some(String::new()),
                    Err(ReadlineError::Eof | _) => None,
                }
            }
            Self::PipeStdin => {
                let stdin = io::stdin();
                let mut acc = String::new();
                let mut first = true;
                loop {
                    if first {
                        print!("{prompt}");
                        let _ = io::stdout().flush();
                    }
                    let mut line = String::new();
                    if stdin.lock().read_line(&mut line).unwrap_or(0) == 0 {
                        if acc.trim().is_empty() {
                            return None;
                        }
                        return Some(acc);
                    }
                    first = false;
                    acc.push_str(&line);
                    if acc.trim_start().starts_with(':')
                        || is_balanced_sexp(&acc) != BalanceStatus::Incomplete
                    {
                        return Some(acc);
                    }
                }
            }
            Self::Scripted { inputs, output } => {
                output.borrow_mut().push_str(prompt);
                inputs.borrow_mut().pop_front()
            }
        }
    }

    pub fn save_history(&self) {
        if let Self::Tty {
            editor,
            history_path: Some(p),
            ..
        } = self
        {
            let _ = editor.borrow_mut().save_history(p);
        }
    }
}

pub fn current_package_short_name(vm: &Vm) -> String {
    let pkg = vm.heap.symbols.current_pkg;
    let nicks = vm.heap.symbols.package_nicknames(pkg);
    if let Some(first) = nicks.first() {
        return first.clone();
    }
    vm.heap.symbols.package_name(pkg).to_string()
}

fn shift_cl_var(vm: &mut Vm, older: &str, old: &str, cur: &str, new_val: Value) {
    let cl = vm.heap.symbols.cl_pkg;
    let older_s = vm
        .heap
        .symbols
        .intern_in(cl, older);
    let old_s = vm.heap.symbols.intern_in(cl, old);
    let cur_s = vm.heap.symbols.intern_in(cl, cur);
    let old_v = vm.heap.symbols.get(old_s).value;
    let cur_v = vm.heap.symbols.get(cur_s).value;
    vm.heap.symbols.get_mut(older_s).value = old_v;
    vm.heap.symbols.get_mut(old_s).value = cur_v;
    vm.heap.symbols.get_mut(cur_s).value = new_val;
}

fn set_cl_var(vm: &mut Vm, name: &str, val: Value) {
    let cl = vm.heap.symbols.cl_pkg;
    let s = vm.heap.symbols.intern_in(cl, name);
    vm.heap.symbols.get_mut(s).value = val;
}

fn print_eval_values(vm: &mut Vm, io: &ReplIo, primary: Value) {
    if !vm.stdout_capture.is_empty() {
        let out = std::mem::take(&mut vm.stdout_capture);
        io.write_str(&out);
        if !out.ends_with('\n') {
            io.writeln("");
        }
    }
    let vals: Vec<Value> = if vm.multiple_values.is_empty() {
        vec![primary]
    } else {
        vm.multiple_values.clone()
    };
    for v in vals {
        let pres_idx = vm.record_presentation(v);
        io.writeln(&format!("{}  ; #v{pres_idx}", vm.heap.prin1(v)));
    }
}

/// Interactive CLISP + SLY Debugger & Stepper & Inspector Frontend.
pub struct ReplDebuggerFrontend {
    pub io: Rc<ReplIo>,
}

impl ReplDebuggerFrontend {
    pub fn new(io: Rc<ReplIo>) -> Self {
        Self { io }
    }
}

pub fn run_inspector_loop(vm: &mut Vm, io: &ReplIo, initial: Value) {
    let mut stack = vec![initial];
    while let Some(&cur) = stack.last() {
        let obj = vm.inspect_object(cur);
        io.writeln(&format!("\n--- INSPECT: {} [{}] ---", obj.title, obj.type_name));
        if !obj.summary.is_empty() {
            io.writeln(&format!("  {}", obj.summary));
        }
        for f in &obj.fields {
            let ro = if f.editable { "" } else { " (read-only)" };
            io.writeln(&format!(
                "  [{}] {}: {}{ro}",
                f.index,
                f.label,
                vm.heap.prin1(f.value)
            ));
        }
        let prompt = format!("INSPECT[{}]> ", stack.len());
        let Some(raw) = io.read_entry(&prompt) else {
            break;
        };
        let cmd = raw.trim();
        if cmd.is_empty() {
            continue;
        }
        if cmd == "q" || cmd == ":q" {
            break;
        }
        if cmd == "u" || cmd == "pop" || cmd == ":u" {
            if stack.len() > 1 {
                stack.pop();
            } else {
                break;
            }
            continue;
        }
        if cmd == "d" || cmd == ":d" {
            io.write_str(&vm.describe_string(cur));
            continue;
        }
        if let Some(rest) = cmd.strip_prefix("set ") {
            let mut parts = rest.trim().splitn(2, char::is_whitespace);
            let idx_opt = parts.next().and_then(|s| s.parse::<usize>().ok());
            let expr_opt = parts.next().map(str::trim);
            if let (Some(idx), Some(expr)) = (idx_opt, expr_opt) {
                match vm.eval_str(expr) {
                    Ok(nv) => match vm.inspect_set_field(cur, idx, nv) {
                        Ok(()) => io.writeln(&format!("Updated field [{idx}] => {}", vm.heap.prin1(nv))),
                        Err(sig) => io.writeln(&format!("Inspect set error: {sig}")),
                    },
                    Err(sig) => io.writeln(&format!("Eval error: {sig}")),
                }
            } else {
                io.writeln("Usage: set <field-index> <lisp-expr>");
            }
            continue;
        }
        if let Ok(idx) = cmd.parse::<usize>() {
            if let Some(f) = obj.fields.get(idx) {
                stack.push(f.value);
            } else {
                io.writeln(&format!("No field index {idx}"));
            }
            continue;
        }
        io.writeln("Inspector commands: <N> drill down, set <N> <expr>, u parent, d describe, q quit.");
    }
}

impl DebuggerFrontend for ReplDebuggerFrontend {
    fn on_debug_entry(
        &self,
        vm: &mut Vm,
        level: u32,
        condition: &ConditionReport,
        restarts: &[DebugRestartInfo],
    ) -> DebugAction {
        self.io.writeln(&format!(
            "\n*** Debugger [Level {level}] {}: {}",
            condition.condition_type, condition.message
        ));
        let mut include_internal = false;
        let mut selected_idx: usize = 0;

        {
            let frames = vm.debug_backtrace(include_internal);
            if let Some(top) = frames.first()
                && let Some(ref snip) = top.snippet
            {
                self.io.writeln(snip);
            }
        }

        self.io.writeln("Restarts:");
        for r in restarts {
            self.io
                .writeln(&format!("  {}: [{}] {}", r.index, r.name, r.report));
        }
        self.io.writeln(
            "Type 0-N for restart, :bt backtrace, :l locals, :e eval, :ret val, :retry, :h help.",
        );

        loop {
            let pkg = current_package_short_name(vm);
            let prompt = format!("{pkg}[{level}]> ");
            let Some(raw) = self.io.read_entry(&prompt) else {
                return DebugAction::Abort {
                    target_level: level.saturating_sub(1),
                };
            };
            let cmd = raw.trim();
            if cmd.is_empty() {
                continue;
            }
            if cmd == ":h" || cmd == ":help" {
                self.io.writeln(
                    "Debugger commands:\n  0-N              Invoke numbered restart\n  :r N [args...]   Invoke restart N with evaluated argument(s)\n  :bt [:bt full]   Show backtrace frames\n  :f N / :u / :d   Select frame N / caller (:u) / callee (:d)\n  :l               Show selected frame source snippet and local variables\n  :e <form>        Evaluate <form> inside selected frame's lexical env\n  :ret <form>      Return value(s) of <form> from selected frame\n  :retry [args...] Restart selected frame (reloads redefined functions)\n  :s / :n / :o / :c  Step into / over / out / continue\n  :i [expr]        Open interactive inspector\n  :t <fn>          Trace function\n  :q               Abort debugger level",
                );
                continue;
            }
            if cmd == ":q" || cmd == ":quit" {
                return DebugAction::Abort {
                    target_level: level.saturating_sub(1),
                };
            }
            if cmd == ":bt" || cmd == ":bt full" {
                include_internal = cmd == ":bt full";
                let frames = vm.debug_backtrace(include_internal);
                if selected_idx >= frames.len() {
                    selected_idx = 0;
                }
                if frames.is_empty() {
                    self.io.writeln("  (no Lisp frames)");
                }
                for f in &frames {
                    let marker = if f.index == selected_idx { ">" } else { " " };
                    let arg_s: Vec<String> = f.args.iter().map(|&a| vm.heap.prin1(a)).collect();
                    let loc = f.span.map_or_else(String::new, |sp| {
                        format!(
                            "  [{}:{}:{}]",
                            vm.source_table.file_name(sp.file_id),
                            sp.line,
                            sp.col
                        )
                    });
                    self.io.writeln(&format!(
                        " {marker}[{}] ({} {}) [{}]{loc}",
                        f.index,
                        f.fn_name,
                        arg_s.join(" "),
                        f.tier
                    ));
                }
                continue;
            }

            let frames = vm.debug_backtrace(include_internal);
            if selected_idx >= frames.len() {
                selected_idx = 0;
            }
            let selected_frame = frames.get(selected_idx).cloned();

            if let Ok(r_idx) = cmd.parse::<usize>() {
                if let Some(r) = restarts.get(r_idx) {
                    let mut r_args = Vec::new();
                    if matches!(r.name.as_str(), "USE-VALUE" | "STORE-VALUE") {
                        if let Some(arg_raw) = self.io.read_entry("Enter value form: ") {
                            let arg_src = arg_raw.trim();
                            if !arg_src.is_empty() {
                                let eval_res = if let Some(ref f) = selected_frame {
                                    vm.debug_eval_in_frame(f.frame_id, arg_src)
                                } else {
                                    vm.eval_str(arg_src)
                                };
                                match eval_res {
                                    Ok(v) => r_args.push(v),
                                    Err(sig) => {
                                        self.io.writeln(&format!("Restart arg error: {sig}"));
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                    return DebugAction::InvokeRestart {
                        index: r.index,
                        args: r_args,
                    };
                }
                self.io.writeln(&format!("Invalid restart index {r_idx}"));
                continue;
            }

            if let Some(rest) = cmd.strip_prefix(":r ") {
                let mut parts = rest.trim().splitn(2, char::is_whitespace);
                if let Some(idx) = parts.next().and_then(|s| s.parse::<usize>().ok()) {
                    let mut r_args = Vec::new();
                    if let Some(expr) = parts.next()
                        && !expr.trim().is_empty()
                    {
                        let eval_res = if let Some(ref f) = selected_frame {
                            vm.debug_eval_in_frame(f.frame_id, expr.trim())
                        } else {
                            vm.eval_str(expr.trim())
                        };
                        match eval_res {
                            Ok(v) => r_args.push(v),
                            Err(sig) => {
                                self.io.writeln(&format!("Restart arg error: {sig}"));
                                continue;
                            }
                        }
                    }
                    return DebugAction::InvokeRestart {
                        index: idx,
                        args: r_args,
                    };
                }
                self.io.writeln("Usage: :r <restart-index> [arg-expr]");
                continue;
            }

            if let Some(rest) = cmd.strip_prefix(":f ") {
                if let Ok(n) = rest.trim().parse::<usize>()
                    && n < frames.len()
                {
                    selected_idx = n;
                    let f = &frames[selected_idx];
                    self.io
                        .writeln(&format!("Selected frame [{}]: {}", f.index, f.fn_name));
                } else {
                    self.io.writeln("Frame index out of range");
                }
                continue;
            }
            if cmd == ":u" {
                if selected_idx + 1 < frames.len() {
                    selected_idx += 1;
                    let f = &frames[selected_idx];
                    self.io
                        .writeln(&format!("Selected frame [{}]: {}", f.index, f.fn_name));
                } else {
                    self.io.writeln("Already at outermost frame");
                }
                continue;
            }
            if cmd == ":d" {
                if selected_idx > 0 {
                    selected_idx -= 1;
                    let f = &frames[selected_idx];
                    self.io
                        .writeln(&format!("Selected frame [{}]: {}", f.index, f.fn_name));
                } else {
                    self.io.writeln("Already at innermost frame");
                }
                continue;
            }
            if cmd == ":l" {
                if let Some(ref f) = selected_frame {
                    self.io
                        .writeln(&format!("Frame [{}] ({}):", f.index, f.fn_name));
                    if let Some(ref snip) = f.snippet {
                        self.io.writeln(snip);
                    }
                    if f.locals.is_empty() {
                        self.io.writeln("  (no lexical locals in scope)");
                    }
                    for lv in &f.locals {
                        self.io
                            .writeln(&format!("  {} = {}", lv.name, vm.heap.prin1(lv.value)));
                    }
                } else {
                    self.io.writeln("No frame selected");
                }
                continue;
            }

            if let Some(rest) = cmd.strip_prefix(":ret ") {
                if let Some(ref f) = selected_frame {
                    match vm.debug_eval_in_frame(f.frame_id, rest.trim()) {
                        Ok(val) => {
                            let mvs = if vm.multiple_values.is_empty() {
                                vec![val]
                            } else {
                                vm.multiple_values.clone()
                            };
                            return DebugAction::ReturnFromFrame {
                                frame_id: f.frame_id,
                                value: val,
                                multiple_values: mvs,
                            };
                        }
                        Err(sig) => self.io.writeln(&format!("Error evaluating :ret: {sig}")),
                    }
                }
                continue;
            }

            if cmd == ":retry" || cmd.starts_with(":retry ") {
                if let Some(ref f) = selected_frame {
                    let arg_src = cmd.strip_prefix(":retry").unwrap_or("").trim();
                    let new_args = if arg_src.is_empty() {
                        None
                    } else {
                        let wrapped = format!("(list {arg_src})");
                        match vm.debug_eval_in_frame(f.frame_id, &wrapped) {
                            Ok(v) => vm.heap.list_to_vec(v).ok(),
                            Err(sig) => {
                                self.io.writeln(&format!("Error evaluating :retry args: {sig}"));
                                continue;
                            }
                        }
                    };
                    return DebugAction::RestartFrame {
                        frame_id: f.frame_id,
                        new_args,
                    };
                }
                self.io.writeln("No frame selected to retry");
                continue;
            }

            if matches!(cmd, ":s" | ":n" | ":o" | ":c") {
                match cmd {
                    ":s" => {
                        vm.step_state.active = true;
                        vm.step_state.mode = StepAction::StepInto;
                    }
                    ":n" => {
                        vm.step_state.active = true;
                        vm.step_state.mode = StepAction::StepOver;
                        vm.step_state.target_depth = vm.step_state.depth;
                    }
                    ":o" => {
                        vm.step_state.active = true;
                        vm.step_state.mode = StepAction::StepOut;
                        vm.step_state.target_depth = vm.step_state.depth;
                    }
                    _ => vm.step_state.active = false,
                }
                vm.recompute_debug_flags();
                return DebugAction::Continue;
            }

            if cmd == ":i" || cmd.starts_with(":i ") {
                let expr = cmd.strip_prefix(":i").unwrap_or("").trim();
                let target = if expr.is_empty() {
                    if condition.instance != Value::UNBOUND {
                        condition.instance
                    } else {
                        vm.heap.alloc_str(&condition.message)
                    }
                } else {
                    let res = if let Some(ref f) = selected_frame {
                        vm.debug_eval_in_frame(f.frame_id, expr)
                    } else {
                        vm.eval_str(expr)
                    };
                    match res {
                        Ok(v) => v,
                        Err(sig) => {
                            self.io.writeln(&format!("Inspect eval error: {sig}"));
                            continue;
                        }
                    }
                };
                run_inspector_loop(vm, &self.io, target);
                continue;
            }

            if let Some(rest) = cmd.strip_prefix(":t ") {
                let expr = format!("(trace {})", rest.trim());
                match vm.eval_str(&expr) {
                    Ok(v) => self.io.writeln(&format!("Traced: {}", vm.heap.prin1(v))),
                    Err(sig) => self.io.writeln(&format!("Trace error: {sig}")),
                }
                continue;
            }

            let eval_src = cmd.strip_prefix(":e ").map_or(cmd, str::trim);
            let res = if let Some(ref f) = selected_frame {
                vm.debug_eval_in_frame(f.frame_id, eval_src)
            } else {
                vm.eval_str(eval_src)
            };
            match res {
                Ok(v) => print_eval_values(vm, &self.io, v),
                Err(sig) => self.io.writeln(&format!("Condition: {sig}")),
            }
        }
    }

    fn on_step(
        &self,
        vm: &mut Vm,
        form: Value,
        span: Option<SourceSpan>,
        depth: usize,
    ) -> StepAction {
        let loc = span.map_or_else(String::new, |sp| {
            format!(" [{}:{}:{}]", vm.source_table.file_name(sp.file_id), sp.line, sp.col)
        });
        self.io.writeln(&format!(
            "STEP[{depth}]: {}{loc}",
            vm.heap.prin1(form)
        ));
        let Some(raw) = self.io.read_entry("STEP (:s into, :n over, :o out, :c cont, expr)> ") else {
            return StepAction::Continue;
        };
        let cmd = raw.trim();
        match cmd {
            "" | ":s" | "s" => StepAction::StepInto,
            ":n" | "n" => StepAction::StepOver,
            ":o" | "o" => StepAction::StepOut,
            ":c" | "c" => StepAction::Continue,
            other => StepAction::Eval(other.to_string()),
        }
    }

    fn on_inspect(&self, vm: &mut Vm, val: Value) -> bool {
        run_inspector_loop(vm, &self.io, val);
        true
    }
}

/// Interactive REPL Session owning a `Vm` and `ReplIo`.
pub struct ReplSession {
    pub vm: Vm,
    pub io: Rc<ReplIo>,
    pub last_replay_branch: Option<String>,
}

impl ReplSession {
    pub fn new(mut vm: Vm, io: Rc<ReplIo>) -> Self {
        let fe = Rc::new(ReplDebuggerFrontend::new(Rc::clone(&io)));
        vm.set_debugger_frontend(Some(fe), true);
        Self {
            vm,
            io,
            last_replay_branch: None,
        }
    }

    fn format_cursor_line(view: &rucl_vm::TimelineCursorView) -> String {
        if let Some(ref ev) = view.event {
            format!(
                "  => step {}/{}: [{}] {} {} {} -> {}",
                view.current_step,
                view.total_steps,
                ev.kind.as_str(),
                ev.fn_name,
                ev.target,
                ev.old_val,
                ev.new_val
            )
        } else {
            format!("  => step 0/{} (initial pre-eval state)", view.total_steps)
        }
    }

    fn handle_colon_command(&mut self, cmd: &str) -> bool {
        if cmd == ":q" || cmd == ":quit" {
            return true;
        }
        if cmd == ":h" || cmd == ":help" {
            self.io.writeln(
                "RUCL REPL Commands:\n  :h / :help           Show this help\n  :p <pkg>             Switch *PACKAGE*\n  :l <file>            Load Lisp source file\n  :c <file>            Compile Lisp file to .fasl\n  :i <expr>            Inspect object interactively\n  :d <expr>            Describe object\n  :t <fn>              Trace function\n  :untrace [fn]        Untrace function(s)\n  :trace-history       Show SLY trace history\n  :bp <fn>             Set function breakpoint\n  :unbp <fn|id>        Remove breakpoint\n  :bps                 List breakpoints\n  :stick               Show recorded stickers\n  :who-calls <sym>     Show callers via SB-INTROSPECT\n  :xref <sym>          Show cross-references for symbol\n  :lint <expr>         Run rucll linter diagnostics\n  :record <form>       Record execution timeline for time-travel\n  :timeline [n]        Show recorded timeline events around cursor\n  :back [n] / :fwd [n] Play backward / forward along timeline\n  :goto <step>         Jump live VM to exact recorded step\n  :why <target>        Reverse watchpoint: trace writes to variable/slot\n  :fork-patch <form>   Speculatively apply patch & replay timeline\n  :commit-patch [id]   Commit speculative replay branch into VM\n  :discard-patch [id]  Discard speculative replay branch\n  :room                Print memory & GC report\n  :q / :quit           Exit REPL",
            );
            return false;
        }
        if cmd == ":room" {
            let report = self.vm.format_room_report();
            self.io.write_str(&report);
            return false;
        }
        if cmd == ":trace-history" {
            let mut out = String::new();
            for ev in &self.vm.trace_history {
                let vs = ev.values.as_ref().map_or_else(
                    || "(aborted)".to_string(),
                    |xs| {
                        xs.iter()
                            .map(|&x| self.vm.heap.prin1(x))
                            .collect::<Vec<_>>()
                            .join(", ")
                    },
                );
                let _ = writeln!(
                    out,
                    "  #{}: [{}] {} {:?} => {} ({} ns)",
                    ev.id,
                    ev.depth,
                    ev.fn_name,
                    ev.args.iter().map(|&a| self.vm.heap.prin1(a)).collect::<Vec<_>>(),
                    vs,
                    ev.duration_ns
                );
            }
            if out.is_empty() {
                self.io.writeln("  (trace history is empty)");
            } else {
                self.io.write_str(&out);
            }
            return false;
        }
        if cmd == ":stick" {
            if self.vm.stickers.is_empty() {
                self.io.writeln("  (no stickers recorded)");
            }
            for s in &self.vm.stickers {
                let vals: Vec<String> = s.values.iter().map(|&v| self.vm.heap.prin1(v)).collect();
                self.io
                    .writeln(&format!("  [{}] '{}' hits={}: {}", s.id, s.label, s.hit_count, vals.join(", ")));
            }
            return false;
        }
        if cmd == ":bps" {
            if self.vm.breakpoints.is_empty() {
                self.io.writeln("  (no active breakpoints)");
            }
            for bp in &self.vm.breakpoints {
                let name = self.vm.heap.symbols.name(bp.fn_sym);
                self.io.writeln(&format!(
                    "  #{} {name} enabled={} hits={}",
                    bp.id, bp.enabled, bp.hit_count
                ));
            }
            return false;
        }
        if let Some(pkg) = cmd.strip_prefix(":p ") {
            let p_up = pkg.trim().to_ascii_uppercase();
            match self.vm.eval_str(&format!("(in-package :{})", p_up.trim_start_matches(':'))) {
                Ok(v) => self.io.writeln(&self.vm.heap.prin1(v)),
                Err(sig) => self.io.writeln(&format!("Package switch error: {sig}")),
            }
            return false;
        }
        if let Some(file) = cmd.strip_prefix(":l ") {
            let path = file.trim().trim_matches('"');
            match self.vm.eval_str(&format!("(load {:?})", path)) {
                Ok(v) => self.io.writeln(&self.vm.heap.prin1(v)),
                Err(sig) => self.io.writeln(&format!("Load error: {sig}")),
            }
            return false;
        }
        if let Some(file) = cmd.strip_prefix(":c ") {
            let path = file.trim().trim_matches('"');
            match self.vm.eval_str(&format!("(compile-file {:?})", path)) {
                Ok(v) => self.io.writeln(&self.vm.heap.prin1(v)),
                Err(sig) => self.io.writeln(&format!("Compile error: {sig}")),
            }
            return false;
        }
        if let Some(expr) = cmd.strip_prefix(":i ") {
            match self.vm.eval_str(expr.trim()) {
                Ok(v) => run_inspector_loop(&mut self.vm, &self.io, v),
                Err(sig) => self.io.writeln(&format!("Inspect eval error: {sig}")),
            }
            return false;
        }
        if let Some(expr) = cmd.strip_prefix(":d ") {
            match self.vm.eval_str(expr.trim()) {
                Ok(v) => self.io.write_str(&self.vm.describe_string(v)),
                Err(sig) => self.io.writeln(&format!("Describe eval error: {sig}")),
            }
            return false;
        }
        if let Some(fn_name) = cmd.strip_prefix(":t ") {
            match self.vm.eval_str(&format!("(trace {})", fn_name.trim())) {
                Ok(v) => self.io.writeln(&format!("Traced: {}", self.vm.heap.prin1(v))),
                Err(sig) => self.io.writeln(&format!("Trace error: {sig}")),
            }
            return false;
        }
        if cmd == ":untrace" || cmd.starts_with(":untrace ") {
            let rest = cmd.strip_prefix(":untrace").unwrap_or("").trim();
            match self.vm.eval_str(&format!("(untrace {rest})")) {
                Ok(v) => self.io.writeln(&format!("Untraced: {}", self.vm.heap.prin1(v))),
                Err(sig) => self.io.writeln(&format!("Untrace error: {sig}")),
            }
            return false;
        }
        if let Some(fn_name) = cmd.strip_prefix(":bp ") {
            let sym_val = self.vm.heap.symbols.intern(&fn_name.trim().to_ascii_uppercase());
            if let Some(sr) = sym_val.as_symbol_raw() {
                let id = self.vm.set_breakpoint(SymbolId(sr), None);
                self.io.writeln(&format!("Breakpoint #{id} set on {}", fn_name.trim()));
            }
            return false;
        }
        if let Some(arg) = cmd.strip_prefix(":unbp ") {
            let t = arg.trim();
            let removed = if let Ok(id) = t.parse::<u64>() {
                self.vm.remove_breakpoint(Some(id), None)
            } else {
                let sv = self.vm.heap.symbols.intern(&t.to_ascii_uppercase());
                self.vm
                    .remove_breakpoint(None, sv.as_symbol_raw().map(SymbolId))
            };
            self.io.writeln(&format!("Removed {removed} breakpoint(s)"));
            return false;
        }
        if let Some(sym) = cmd.strip_prefix(":who-calls ") {
            match self
                .vm
                .eval_str(&format!("(sb-introspect:who-calls '{})", sym.trim()))
            {
                Ok(v) => self.io.writeln(&self.vm.heap.prin1(v)),
                Err(sig) => self.io.writeln(&format!("Xref error: {sig}")),
            }
            return false;
        }
        if let Some(sym) = cmd.strip_prefix(":xref ") {
            let s = sym.trim();
            for label in ["WHO-CALLS", "WHO-REFERENCES", "WHO-SETS", "WHO-MACROEXPANDS"] {
                if let Ok(v) = self
                    .vm
                    .eval_str(&format!("(sb-introspect:{label} '{s})"))
                {
                    self.io.writeln(&format!("  {label}: {}", self.vm.heap.prin1(v)));
                }
            }
            return false;
        }
        if let Some(code) = cmd.strip_prefix(":lint ") {
            match Rucll::check_str(code.trim()) {
                Ok(diags) if diags.is_empty() => self.io.writeln("rucll: clean (0 warnings)"),
                Ok(diags) => {
                    for d in diags {
                        self.io.write_str(&format!("{d}"));
                    }
                }
                Err(e) => self.io.writeln(&format!("rucll error: {e}")),
            }
            return false;
        }
        if let Some(form) = cmd.strip_prefix(":record ") {
            let run = self.vm.record_eval(form.trim());
            if let Some(err) = run.error {
                self.io
                    .writeln(&format!("Recorded {} steps => ERROR: {err}", run.total_steps));
            } else {
                self.io.writeln(&format!(
                    "Recorded {} steps => {}",
                    run.total_steps,
                    run.result.as_deref().unwrap_or("NIL")
                ));
            }
            return false;
        }
        if cmd == ":timeline" || cmd.starts_with(":timeline ") {
            let limit = cmd
                .strip_prefix(":timeline")
                .unwrap_or("")
                .trim()
                .parse::<usize>()
                .unwrap_or(25);
            let Some(tl) = self.vm.timeline() else {
                self.io.writeln("  (no timeline recorded; use :record <form>)");
                return false;
            };
            self.io.writeln(&format!(
                "Timeline ({} steps, cursor={}): {}",
                tl.events.len(),
                tl.cursor_step,
                tl.form_src
            ));
            for ev in tl.events.iter().take(limit) {
                let marker = if ev.step == tl.cursor_step { "=>" } else { "  " };
                self.io.writeln(&format!(
                    "{marker} #{}: [{}] {} {} {} -> {}",
                    ev.step,
                    ev.kind.as_str(),
                    ev.fn_name,
                    ev.target,
                    ev.old_val,
                    ev.new_val
                ));
            }
            return false;
        }
        if cmd == ":back" || cmd.starts_with(":back ") {
            let n = cmd
                .strip_prefix(":back")
                .unwrap_or("")
                .trim()
                .parse::<usize>()
                .unwrap_or(1);
            match self.vm.timeline_step_back(n) {
                Ok(view) => self.io.writeln(&Self::format_cursor_line(&view)),
                Err(e) => self.io.writeln(&format!("Time-travel error: {e}")),
            }
            return false;
        }
        if cmd == ":fwd" || cmd.starts_with(":fwd ") {
            let n = cmd
                .strip_prefix(":fwd")
                .unwrap_or("")
                .trim()
                .parse::<usize>()
                .unwrap_or(1);
            match self.vm.timeline_step_forward(n) {
                Ok(view) => self.io.writeln(&Self::format_cursor_line(&view)),
                Err(e) => self.io.writeln(&format!("Time-travel error: {e}")),
            }
            return false;
        }
        if let Some(arg) = cmd.strip_prefix(":goto ") {
            let Ok(step) = arg.trim().parse::<usize>() else {
                self.io.writeln("Usage: :goto <step>");
                return false;
            };
            match self.vm.timeline_goto(step) {
                Ok(view) => self.io.writeln(&Self::format_cursor_line(&view)),
                Err(e) => self.io.writeln(&format!("Time-travel error: {e}")),
            }
            return false;
        }
        if let Some(target) = cmd.strip_prefix(":why ") {
            let hits = self.vm.timeline_reverse_watch(target.trim(), None);
            if hits.is_empty() {
                self.io.writeln(&format!("No recorded writes matching '{}'", target.trim()));
            } else {
                for ev in hits {
                    self.io.writeln(&format!(
                        "  step #{} [{} in {}]: {} {} -> {}",
                        ev.step,
                        ev.kind.as_str(),
                        ev.fn_name,
                        ev.target,
                        ev.old_val,
                        ev.new_val
                    ));
                }
            }
            return false;
        }
        if let Some(patch) = cmd.strip_prefix(":fork-patch ") {
            match self.vm.timeline_fork_and_replay(patch.trim(), None, None) {
                Ok(cmp) => {
                    self.last_replay_branch = Some(cmp.branch_id.clone());
                    let orig_s = cmp
                        .original_error
                        .as_deref()
                        .or(cmp.original_result.as_deref())
                        .unwrap_or("NIL");
                    let new_s = cmp
                        .patched_error
                        .as_deref()
                        .or(cmp.patched_result.as_deref())
                        .unwrap_or("NIL");
                    self.io.writeln(&format!(
                        "Speculative branch '{}' ({} -> {} steps): orig=[{orig_s}] vs patched=[{new_s}]",
                        cmp.branch_id, cmp.original_steps, cmp.patched_steps
                    ));
                    if let Some(ref detail) = cmp.first_divergence_detail {
                        self.io.writeln(&format!("  First divergence: {detail}"));
                    }
                }
                Err(e) => self.io.writeln(&format!("Fork-replay error: {e}")),
            }
            return false;
        }
        if cmd == ":commit-patch" || cmd.starts_with(":commit-patch ") {
            let arg = cmd.strip_prefix(":commit-patch").unwrap_or("").trim();
            let bid = if arg.is_empty() {
                self.last_replay_branch.clone()
            } else {
                Some(arg.to_string())
            };
            let Some(bid) = bid else {
                self.io.writeln("No speculative branch to commit");
                return false;
            };
            match self.vm.commit_branch(&bid) {
                Ok(()) => {
                    if self.last_replay_branch.as_deref() == Some(bid.as_str()) {
                        self.last_replay_branch = None;
                    }
                    self.io.writeln(&format!("Committed branch '{bid}' to live VM"));
                }
                Err(e) => self.io.writeln(&format!("Commit error: {e}")),
            }
            return false;
        }
        if cmd == ":discard-patch" || cmd.starts_with(":discard-patch ") {
            let arg = cmd.strip_prefix(":discard-patch").unwrap_or("").trim();
            let bid = if arg.is_empty() {
                self.last_replay_branch.clone()
            } else {
                Some(arg.to_string())
            };
            let Some(bid) = bid else {
                self.io.writeln("No speculative branch to discard");
                return false;
            };
            match self.vm.discard_branch(&bid) {
                Ok(()) => {
                    if self.last_replay_branch.as_deref() == Some(bid.as_str()) {
                        self.last_replay_branch = None;
                    }
                    self.io.writeln(&format!("Discarded branch '{bid}'"));
                }
                Err(e) => self.io.writeln(&format!("Discard error: {e}")),
            }
            return false;
        }
        self.io
            .writeln(&format!("Unknown REPL command '{cmd}'. Type :h for help."));
        false
    }

    pub fn eval_repl_input(&mut self, input: &str) {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return;
        }
        if trimmed == "(quit)" || trimmed == "(sb-ext:exit)" {
            return;
        }
        if trimmed.starts_with(':')
            && let Some(sym_end) = trimmed.find(char::is_whitespace)
            && !trimmed.starts_with("::")
            && editor::REPL_COMMANDS.contains(&&trimmed[..sym_end])
        {
            let _ = self.handle_colon_command(trimmed);
            return;
        }
        if trimmed.starts_with(':')
            && editor::REPL_COMMANDS.contains(&trimmed)
        {
            let _ = self.handle_colon_command(trimmed);
            return;
        }

        let processed = match self.vm.preprocess_reader_macros(trimmed) {
            Ok(p) => p,
            Err(sig) => {
                self.io.writeln(&format!("Reader macro error: {sig}"));
                return;
            }
        };
        self.vm
            .source_table
            .add_source("<repl>", processed.clone());
        let forms = {
            let mut reader = self.vm.make_reader(&processed);
            let mut list = Vec::new();
            loop {
                match self.vm.read_next_with_vm(&mut reader) {
                    Ok(Some(f)) => list.push(f),
                    Ok(None) => break,
                    Err(sig) => {
                        self.io.writeln(&format!("Reader error: {sig}"));
                        return;
                    }
                }
            }
            list
        };

        for form in forms {
            set_cl_var(&mut self.vm, "-", form);
            self.vm.stdout_capture.clear();
            let res = self.vm.eval_toplevel(form);
            match res {
                Ok(val) => {
                    let all_vals = if self.vm.multiple_values.is_empty() {
                        vec![val]
                    } else {
                        self.vm.multiple_values.clone()
                    };
                    let val_list = self.vm.heap.list(&all_vals);
                    shift_cl_var(&mut self.vm, "+++", "++", "+", form);
                    shift_cl_var(&mut self.vm, "***", "**", "*", val);
                    shift_cl_var(&mut self.vm, "///", "//", "/", val_list);
                    print_eval_values(&mut self.vm, &self.io, val);
                }
                Err(ControlSignal::DebugAbort { .. }) => {
                    self.io.writeln("; Returned to top-level");
                    break;
                }
                Err(ControlSignal::Condition(rep)) => {
                    self.io
                        .writeln(&format!("Condition {}: {}", rep.condition_type, rep.message));
                }
                Err(other) => {
                    self.io.writeln(&format!("{other}"));
                }
            }
        }
    }

    pub fn run(&mut self) {
        self.io.writeln(
            "RUCL 0.1.0 — Rust Unified Common Lisp (ANSI X3.226-1994 / CLISP+SLY Debugger / ruclo / rucll)",
        );
        self.io.writeln("Type :h for REPL & debugger commands, :q to exit.");

        loop {
            self.io.refresh_completions(&self.vm);
            let pkg = current_package_short_name(&self.vm);
            let prompt = format!("{pkg}> ");
            let Some(line) = self.io.read_entry(&prompt) else {
                break;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if matches!(trimmed, ":q" | ":quit" | "(quit)") {
                break;
            }
            if trimmed.starts_with(':') {
                let first_tok = trimmed.split_whitespace().next().unwrap_or("");
                if editor::REPL_COMMANDS.contains(&first_tok) {
                    if self.handle_colon_command(trimmed) {
                        break;
                    }
                    continue;
                }
            }
            self.eval_repl_input(&line);
        }
        self.io.save_history();
    }
}

pub fn run_interactive_repl(vm: Vm) {
    let io = ReplIo::new_terminal(&vm);
    let mut session = ReplSession::new(vm, io);
    session.run();
}
