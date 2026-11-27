//! `rustyline` editor integration: balanced multi-line S-expression validator,
//! package/symbol/command/keyword completer, ANSI Lisp syntax highlighter, and live autodoc hinter.

use rucl_core::SymbolId;
use rucl_vm::{LambdaList, ParamPattern, Vm};
use rustyline::completion::{Completer, Pair};
use rustyline::highlight::{CmdKind, Highlighter};
use rustyline::hint::Hinter;
use rustyline::validate::{ValidationContext, ValidationResult, Validator};
use rustyline::{Context, Helper};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub const REPL_COMMANDS: &[&str] = &[
    ":help",
    ":h",
    ":p",
    ":l",
    ":c",
    ":i",
    ":d",
    ":t",
    ":untrace",
    ":trace-history",
    ":bp",
    ":unbp",
    ":bps",
    ":stick",
    ":who-calls",
    ":xref",
    ":lint",
    ":room",
    ":record",
    ":timeline",
    ":back",
    ":fwd",
    ":goto",
    ":why",
    ":fork-patch",
    ":commit-patch",
    ":discard-patch",
    ":q",
    ":quit",
    ":bt",
    ":f",
    ":u",
    ":e",
    ":ret",
    ":retry",
    ":s",
    ":n",
    ":o",
    ":r",
];

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BalanceStatus {
    Complete,
    Incomplete,
    ExtraClose,
}

/// Check whether `input` has balanced parentheses, strings `"..."`, and block comments `#|...|#`.
pub fn is_balanced_sexp(input: &str) -> BalanceStatus {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut paren_depth: i32 = 0;
    let mut block_depth: usize = 0;
    let mut in_string = false;

    while i < chars.len() {
        let c = chars[i];
        if in_string {
            if c == '\\' {
                i += 2;
                continue;
            }
            if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if block_depth > 0 {
            if c == '#' && i + 1 < chars.len() && chars[i + 1] == '|' {
                block_depth += 1;
                i += 2;
                continue;
            }
            if c == '|' && i + 1 < chars.len() && chars[i + 1] == '#' {
                block_depth -= 1;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if c == ';' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '"' {
            in_string = true;
            i += 1;
            continue;
        }
        if c == '#' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next == '|' {
                block_depth += 1;
                i += 2;
                continue;
            }
            if next == '\\' {
                i += 3;
                continue;
            }
        }
        if c == '(' {
            paren_depth += 1;
        } else if c == ')' {
            if paren_depth == 0 {
                return BalanceStatus::ExtraClose;
            }
            paren_depth -= 1;
        }
        i += 1;
    }

    if in_string || block_depth > 0 || paren_depth > 0 {
        BalanceStatus::Incomplete
    } else {
        BalanceStatus::Complete
    }
}

#[derive(Clone, Debug, Default)]
pub struct CompletionSnapshot {
    pub symbols: Vec<String>,
    pub packages: Vec<String>,
    pub arglists: HashMap<String, String>,
    pub commands: Vec<&'static str>,
}

fn format_param_pat(pat: &ParamPattern, vm: &Vm) -> String {
    match pat {
        ParamPattern::Symbol(s) => vm.heap.symbols.name(*s).to_ascii_lowercase(),
        ParamPattern::Destructure(sub) => format!("({})", format_lambda_list_inner(sub, vm)),
    }
}

fn format_lambda_list_inner(ll: &LambdaList, vm: &Vm) -> String {
    let mut parts = Vec::new();
    for p in &ll.required {
        parts.push(format_param_pat(p, vm));
    }
    if !ll.optional.is_empty() {
        parts.push("&optional".to_string());
        for o in &ll.optional {
            parts.push(format_param_pat(&o.pattern, vm));
        }
    }
    if let Some(ref rest) = ll.rest {
        parts.push("&rest".to_string());
        parts.push(format_param_pat(rest, vm));
    }
    if ll.has_keys || !ll.keys.is_empty() {
        parts.push("&key".to_string());
        for k in &ll.keys {
            parts.push(vm.heap.symbols.name(k.keyword).to_ascii_lowercase());
        }
    }
    parts.join(" ")
}

pub fn format_lambda_list(ll: &LambdaList, vm: &Vm) -> String {
    format!("({})", format_lambda_list_inner(ll, vm))
}

impl CompletionSnapshot {
    pub fn from_vm(vm: &Vm) -> Self {
        let mut syms_set = HashSet::new();
        let cur_pkg = vm.heap.symbols.current_pkg;
        for sid in vm.heap.symbols.package_symbols(cur_pkg) {
            syms_set.insert(vm.heap.symbols.name(sid).to_ascii_lowercase());
        }
        for sid in vm.heap.symbols.package_symbols(vm.heap.symbols.keyword_pkg) {
            syms_set.insert(format!(":{}", vm.heap.symbols.name(sid).to_ascii_lowercase()));
        }

        let mut packages = Vec::new();
        for pid in vm.heap.symbols.list_all_packages() {
            if vm.heap.symbols.is_package_deleted(pid) {
                continue;
            }
            let pname = vm.heap.symbols.package_name(pid).to_ascii_lowercase();
            packages.push(pname.clone());
            for nick in vm.heap.symbols.package_nicknames(pid) {
                packages.push(nick.to_ascii_lowercase());
            }
            if pid != cur_pkg && pid != vm.heap.symbols.cl_pkg && pid != vm.heap.symbols.keyword_pkg
            {
                let short = vm
                    .heap
                    .symbols
                    .package_nicknames(pid)
                    .first()
                    .map_or(pname, |n| n.to_ascii_lowercase());
                for eid in vm.heap.symbols.package_external_symbols(pid) {
                    syms_set.insert(format!(
                        "{short}:{}",
                        vm.heap.symbols.name(eid).to_ascii_lowercase()
                    ));
                }
            }
        }
        packages.sort();
        packages.dedup();

        let mut arglists = HashMap::new();
        let sym_count = vm.heap.symbols.symbol_count();
        for i in 0..sym_count {
            let sid = SymbolId(i as u32);
            let entry = vm.heap.symbols.get(sid);
            let Some((kind, idx)) = entry.function.as_function() else {
                continue;
            };
            let arglist_opt = match kind {
                0 => vm
                    .closures
                    .get(idx as usize)
                    .map(|c| format_lambda_list(&c.params, vm)),
                2 => vm.bytecode_chunks.get(idx as usize).map(|ch| {
                    ch.debug_info
                        .as_ref()
                        .and_then(|d| d.arglist.as_ref())
                        .map_or_else(
                            || {
                                let ps: Vec<String> =
                                    (0..ch.arity).map(|a| format!("arg{a}")).collect();
                                format!("({})", ps.join(" "))
                            },
                            |ll| format_lambda_list(ll, vm),
                        )
                }),
                3 => Some("(&rest args)".to_string()),
                _ => None,
            };
            if let Some(al) = arglist_opt {
                let sname = entry.name.to_ascii_lowercase();
                arglists.insert(sname.clone(), al.clone());
                let pkg = vm.heap.symbols.package_name(entry.package).to_ascii_lowercase();
                if pkg != "common-lisp" && pkg != "common-lisp-user" {
                    arglists.insert(format!("{pkg}:{sname}"), al);
                }
            }
        }

        let mut symbols: Vec<String> = syms_set.into_iter().collect();
        symbols.sort();

        Self {
            symbols,
            packages,
            arglists,
            commands: REPL_COMMANDS.to_vec(),
        }
    }
}

fn fuzzy_subseq_match(haystack: &str, needle: &str) -> bool {
    let mut n_chars = needle.chars();
    let Some(mut cur) = n_chars.next() else {
        return true;
    };
    for c in haystack.chars() {
        if c == cur {
            if let Some(next) = n_chars.next() {
                cur = next;
            } else {
                return true;
            }
        }
    }
    false
}

/// Pure completion helper for interactive editing and unit testing.
pub fn complete_token(
    snap: &CompletionSnapshot,
    line: &str,
    pos: usize,
) -> (usize, Vec<String>) {
    let prefix_slice = &line[..pos.min(line.len())];
    let start = prefix_slice
        .rfind(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '\'' | '`' | ',' | '"'))
        .map_or(0, |idx| idx + 1);
    let token = &prefix_slice[start..];
    if token.is_empty() {
        return (pos, Vec::new());
    }
    let lower = token.to_ascii_lowercase();

    if start == 0 && lower.starts_with(':') {
        let mut cmds: Vec<String> = snap
            .commands
            .iter()
            .filter(|c| c.starts_with(&lower))
            .map(|&s| s.to_string())
            .collect();
        if !cmds.is_empty() {
            cmds.sort();
            return (start, cmds);
        }
    }

    let mut exact_prefix = Vec::new();
    let mut fuzzy = Vec::new();
    for sym in &snap.symbols {
        if sym.starts_with(&lower) {
            exact_prefix.push(sym.clone());
        } else if lower.len() >= 2 && fuzzy_subseq_match(sym, &lower) {
            fuzzy.push(sym.clone());
        }
    }
    exact_prefix.sort();
    fuzzy.sort();
    exact_prefix.extend(fuzzy);
    exact_prefix.truncate(32);
    (start, exact_prefix)
}

/// Extract active operator autodoc hint for the innermost unclosed `(<op> ...` form.
pub fn autodoc_hint(snap: &CompletionSnapshot, line: &str) -> Option<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut in_string = false;
    let mut open_positions: Vec<usize> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            if c == '\\' {
                i += 2;
                continue;
            }
            if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_string = true;
        } else if c == '(' {
            open_positions.push(i);
        } else if c == ')' {
            open_positions.pop();
        }
        i += 1;
    }
    let open_idx = *open_positions.last()?;
    let after: String = chars[open_idx + 1..].iter().collect();
    let op_end = after
        .find(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .unwrap_or(after.len());
    if op_end == 0 || op_end == after.len() {
        return None;
    }
    let op_name = after[..op_end].to_ascii_lowercase();
    let arglist = snap.arglists.get(&op_name)?;
    Some(format!("  ; ({op_name} {}", arglist.trim_start_matches('(')))
}

#[derive(Clone)]
pub struct RuclHelper {
    pub snapshot: Rc<RefCell<CompletionSnapshot>>,
}

impl Helper for RuclHelper {}

impl Validator for RuclHelper {
    fn validate(&self, ctx: &mut ValidationContext) -> rustyline::Result<ValidationResult> {
        match is_balanced_sexp(ctx.input()) {
            BalanceStatus::Incomplete => Ok(ValidationResult::Incomplete),
            BalanceStatus::Complete | BalanceStatus::ExtraClose => {
                Ok(ValidationResult::Valid(None))
            }
        }
    }
}

impl Completer for RuclHelper {
    type Candidate = Pair;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        let snap = self.snapshot.borrow();
        let (start, items) = complete_token(&snap, line, pos);
        let pairs = items
            .into_iter()
            .map(|s| Pair {
                display: s.clone(),
                replacement: s,
            })
            .collect();
        Ok((start, pairs))
    }
}

impl Hinter for RuclHelper {
    type Hint = String;

    fn hint(&self, line: &str, pos: usize, _ctx: &Context<'_>) -> Option<String> {
        if pos < line.len() {
            return None;
        }
        let snap = self.snapshot.borrow();
        autodoc_hint(&snap, line)
    }
}

impl Highlighter for RuclHelper {
    fn highlight<'l>(&self, line: &'l str, _pos: usize) -> Cow<'l, str> {
        if line.is_empty() {
            return Cow::Borrowed(line);
        }
        let bytes = line.as_bytes();
        let mut out = String::with_capacity(line.len() + 32);
        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b';' {
                out.push_str("\x1b[90m");
                out.push_str(&line[i..]);
                out.push_str("\x1b[0m");
                break;
            }
            if b == b'"' {
                let start = i;
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 2;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
                out.push_str("\x1b[32m");
                out.push_str(&line[start..i]);
                out.push_str("\x1b[0m");
                continue;
            }
            if b == b':' {
                let start = i;
                i += 1;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'(' | b')')
                {
                    i += 1;
                }
                out.push_str("\x1b[36m");
                out.push_str(&line[start..i]);
                out.push_str("\x1b[0m");
                continue;
            }
            if b == b'(' || b == b')' {
                out.push_str("\x1b[1m");
                out.push(b as char);
                out.push_str("\x1b[0m");
                i += 1;
                continue;
            }
            let ch = line[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        Cow::Owned(out)
    }

    fn highlight_char(&self, _line: &str, _pos: usize, _kind: CmdKind) -> bool {
        true
    }

    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        Cow::Owned(format!("\x1b[2;3m{hint}\x1b[0m"))
    }
}
