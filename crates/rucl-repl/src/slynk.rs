//! Built-in Slynk (SLY) and Swank (SLIME) TCP/S-expression wire protocol server (`rucl --slynk [port]`).

use crate::editor::{CompletionSnapshot, complete_token};
use rucl_core::{SymbolId, Value};
use rucl_vm::{
    ConditionReport, DebugAction, DebugRestartInfo, DebuggerFrontend, SourceSpan, Vm,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;

/// Lightweight wire S-expression AST for Slynk/Swank framing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sexp {
    Nil,
    T,
    Int(i64),
    Str(String),
    Sym(String),
    List(Vec<Sexp>),
}

impl Sexp {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) | Self::Sym(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[Sexp]> {
        match self {
            Self::List(items) => Some(items.as_slice()),
            Self::Nil => Some(&[]),
            _ => None,
        }
    }
}

pub fn format_sexp(sexp: &Sexp) -> String {
    match sexp {
        Sexp::Nil => "nil".to_string(),
        Sexp::T => "t".to_string(),
        Sexp::Int(n) => n.to_string(),
        Sexp::Str(s) => {
            let mut out = String::with_capacity(s.len() + 2);
            out.push('"');
            for c in s.chars() {
                match c {
                    '\\' => out.push_str("\\\\"),
                    '"' => out.push_str("\\\""),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    _ => out.push(c),
                }
            }
            out.push('"');
            out
        }
        Sexp::Sym(s) => s.clone(),
        Sexp::List(items) => {
            let inner: Vec<String> = items.iter().map(format_sexp).collect();
            format!("({})", inner.join(" "))
        }
    }
}

struct SexpParser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl SexpParser<'_> {
    fn skip_ws(&mut self) {
        while self.pos < self.src.len() && self.src[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parse(&mut self) -> Result<Sexp, String> {
        self.skip_ws();
        if self.pos >= self.src.len() {
            return Err("Unexpected EOF in wire S-expression".to_string());
        }
        match self.src[self.pos] {
            b'(' => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_ws();
                    if self.pos >= self.src.len() {
                        return Err("Unclosed '(' in wire S-expression".to_string());
                    }
                    if self.src[self.pos] == b')' {
                        self.pos += 1;
                        return Ok(if items.is_empty() {
                            Sexp::Nil
                        } else {
                            Sexp::List(items)
                        });
                    }
                    items.push(self.parse()?);
                }
            }
            b'\'' => {
                self.pos += 1;
                let inner = self.parse()?;
                Ok(Sexp::List(vec![Sexp::Sym("quote".to_string()), inner]))
            }
            b'"' => {
                self.pos += 1;
                let mut out = String::new();
                while self.pos < self.src.len() {
                    let b = self.src[self.pos];
                    self.pos += 1;
                    if b == b'"' {
                        return Ok(Sexp::Str(out));
                    }
                    if b == b'\\' && self.pos < self.src.len() {
                        let esc = self.src[self.pos];
                        self.pos += 1;
                        match esc {
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            other => out.push(other as char),
                        }
                    } else {
                        out.push(b as char);
                    }
                }
                Err("Unclosed string literal in wire S-expression".to_string())
            }
            _ => {
                let start = self.pos;
                while self.pos < self.src.len()
                    && !self.src[self.pos].is_ascii_whitespace()
                    && !matches!(self.src[self.pos], b'(' | b')' | b'"')
                {
                    self.pos += 1;
                }
                let tok = std::str::from_utf8(&self.src[start..self.pos])
                    .map_err(|e| e.to_string())?;
                if tok.eq_ignore_ascii_case("nil") {
                    Ok(Sexp::Nil)
                } else if tok.eq_ignore_ascii_case("t") {
                    Ok(Sexp::T)
                } else if let Ok(n) = tok.parse::<i64>() {
                    Ok(Sexp::Int(n))
                } else {
                    Ok(Sexp::Sym(tok.to_string()))
                }
            }
        }
    }
}

pub fn parse_sexp(input: &str) -> Result<Sexp, String> {
    let mut p = SexpParser {
        src: input.as_bytes(),
        pos: 0,
    };
    p.parse()
}

pub fn read_slynk_packet<R: Read>(reader: &mut R) -> io::Result<Option<String>> {
    let mut hdr = [0u8; 6];
    match reader.read_exact(&mut hdr) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let hex_str = std::str::from_utf8(&hdr)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let len = usize::from_str_radix(hex_str.trim(), 16)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    String::from_utf8(body)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn write_slynk_packet<W: Write>(writer: &mut W, payload: &str) -> io::Result<()> {
    let frame = format!("{:06x}{payload}", payload.len());
    writer.write_all(frame.as_bytes())?;
    writer.flush()
}

fn canonical_rpc_name(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let base = lower
        .rsplit_once("::")
        .or_else(|| lower.rsplit_once(':'))
        .map_or(lower.as_str(), |(_, r)| r);
    base.to_string()
}

fn common_prefix(items: &[String]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut prefix = first.clone();
    for item in &items[1..] {
        let common_len = prefix
            .chars()
            .zip(item.chars())
            .take_while(|(a, b)| a == b)
            .count();
        prefix = prefix.chars().take(common_len).collect();
    }
    prefix
}

pub struct SlynkChannel {
    reader: RefCell<Box<dyn BufRead>>,
    writer: RefCell<Box<dyn Write>>,
    inspector_stack: RefCell<Vec<Value>>,
}

impl SlynkChannel {
    pub fn new(reader: Box<dyn BufRead>, writer: Box<dyn Write>) -> Rc<Self> {
        Rc::new(Self {
            reader: RefCell::new(reader),
            writer: RefCell::new(writer),
            inspector_stack: RefCell::new(Vec::new()),
        })
    }

    fn read_packet(&self) -> io::Result<Option<String>> {
        read_slynk_packet(&mut *self.reader.borrow_mut())
    }

    fn send_sexp(&self, sexp: &Sexp) {
        let text = format_sexp(sexp);
        let _ = write_slynk_packet(&mut *self.writer.borrow_mut(), &text);
    }

    fn send_return_ok(&self, id: &Sexp, result: Sexp) {
        self.send_sexp(&Sexp::List(vec![
            Sexp::Sym(":return".to_string()),
            Sexp::List(vec![Sexp::Sym(":ok".to_string()), result]),
            id.clone(),
        ]));
    }

    fn send_return_abort(&self, id: &Sexp, msg: &str) {
        self.send_sexp(&Sexp::List(vec![
            Sexp::Sym(":return".to_string()),
            Sexp::List(vec![
                Sexp::Sym(":abort".to_string()),
                Sexp::Str(msg.to_string()),
            ]),
            id.clone(),
        ]));
    }

    fn flush_vm_stdout(&self, vm: &mut Vm) {
        if !vm.stdout_capture.is_empty() {
            let out = std::mem::take(&mut vm.stdout_capture);
            self.send_sexp(&Sexp::List(vec![
                Sexp::Sym(":write-string".to_string()),
                Sexp::Str(out),
            ]));
        }
    }

    fn format_inspector_sexp(&self, vm: &Vm) -> Sexp {
        let stack = self.inspector_stack.borrow();
        let Some(&cur) = stack.last() else {
            return Sexp::Nil;
        };
        let obj = vm.inspect_object(cur);
        let mut content = vec![
            Sexp::Str(format!("Type: {}  {}", obj.type_name, obj.summary)),
            Sexp::List(vec![Sexp::Sym(":newline".to_string())]),
        ];
        for f in &obj.fields {
            content.push(Sexp::Str(format!("[{}] {}: ", f.index, f.label)));
            content.push(Sexp::List(vec![
                Sexp::Sym(":value".to_string()),
                Sexp::Str(vm.heap.prin1(f.value)),
                Sexp::Int(f.index as i64),
            ]));
            content.push(Sexp::List(vec![Sexp::Sym(":newline".to_string())]));
        }
        Sexp::List(vec![
            Sexp::Sym(":title".to_string()),
            Sexp::Str(obj.title),
            Sexp::Sym(":id".to_string()),
            Sexp::Int(0),
            Sexp::Sym(":content".to_string()),
            Sexp::List(content),
        ])
    }

    fn span_to_location(vm: &Vm, label: &str, sp: SourceSpan) -> Sexp {
        let fname = vm.source_table.file_name(sp.file_id);
        let snippet = vm
            .source_table
            .line_text(sp.file_id, sp.line)
            .unwrap_or("");
        Sexp::List(vec![
            Sexp::Str(label.to_string()),
            Sexp::List(vec![
                Sexp::Sym(":location".to_string()),
                Sexp::List(vec![
                    Sexp::Sym(":file".to_string()),
                    Sexp::Str(fname.to_string()),
                ]),
                Sexp::List(vec![
                    Sexp::Sym(":position".to_string()),
                    Sexp::Int(i64::from(sp.start) + 1),
                ]),
                Sexp::List(vec![
                    Sexp::Sym(":snippet".to_string()),
                    Sexp::Str(snippet.to_string()),
                ]),
            ]),
        ])
    }

    fn handle_common_rpc(
        &self,
        vm: &mut Vm,
        call_list: &[Sexp],
        active_frame_id: Option<u64>,
    ) -> Result<Sexp, String> {
        let op_raw = call_list
            .first()
            .and_then(Sexp::as_str)
            .ok_or_else(|| "Missing RPC operator".to_string())?;
        let rpc = canonical_rpc_name(op_raw);
        let args = &call_list[1..];

        match rpc.as_str() {
            "connection-info" => {
                let pkg = crate::current_package_short_name(vm);
                Ok(Sexp::List(vec![
                    Sexp::Sym(":pid".to_string()),
                    Sexp::Int(i64::from(std::process::id())),
                    Sexp::Sym(":style".to_string()),
                    Sexp::Nil,
                    Sexp::Sym(":encoding".to_string()),
                    Sexp::List(vec![
                        Sexp::Sym(":coding-systems".to_string()),
                        Sexp::List(vec![Sexp::Str("utf-8-unix".to_string())]),
                    ]),
                    Sexp::Sym(":lisp-implementation".to_string()),
                    Sexp::List(vec![
                        Sexp::Sym(":type".to_string()),
                        Sexp::Str("RUCL".to_string()),
                        Sexp::Sym(":name".to_string()),
                        Sexp::Str("RUCL".to_string()),
                        Sexp::Sym(":version".to_string()),
                        Sexp::Str("0.1.0".to_string()),
                    ]),
                    Sexp::Sym(":package".to_string()),
                    Sexp::List(vec![
                        Sexp::Sym(":name".to_string()),
                        Sexp::Str(pkg.clone()),
                        Sexp::Sym(":prompt".to_string()),
                        Sexp::Str(pkg),
                    ]),
                    Sexp::Sym(":version".to_string()),
                    Sexp::Str("1.0.0-rucl".to_string()),
                ]))
            }
            "create-repl" => {
                let pkg = crate::current_package_short_name(vm);
                Ok(Sexp::List(vec![Sexp::Str(pkg.clone()), Sexp::Str(pkg)]))
            }
            "listener-eval" | "interactive-eval" | "interactive-eval-region" => {
                let code = args
                    .first()
                    .and_then(Sexp::as_str)
                    .ok_or_else(|| "Expected Lisp code string".to_string())?;
                vm.stdout_capture.clear();
                let eval_res = if let Some(fid) = active_frame_id {
                    vm.debug_eval_in_frame(fid, code)
                } else {
                    vm.eval_str(code)
                };
                self.flush_vm_stdout(vm);
                match eval_res {
                    Ok(v) => {
                        let vals: Vec<Value> = if vm.multiple_values.is_empty() {
                            vec![v]
                        } else {
                            vm.multiple_values.clone()
                        };
                        let rendered: Vec<String> =
                            vals.iter().map(|&x| vm.heap.prin1(x)).collect();
                        if rpc == "listener-eval" {
                            Ok(Sexp::List(vec![
                                Sexp::Sym(":values".to_string()),
                                Sexp::List(
                                    rendered.into_iter().map(Sexp::Str).collect(),
                                ),
                            ]))
                        } else {
                            Ok(Sexp::Str(rendered.join(", ")))
                        }
                    }
                    Err(sig) => Err(sig.to_string()),
                }
            }
            "eval-and-grab-output" => {
                let code = args.first().and_then(Sexp::as_str).unwrap_or("");
                vm.stdout_capture.clear();
                let res = vm.eval_str(code).map_err(|e| e.to_string())?;
                let stdout = std::mem::take(&mut vm.stdout_capture);
                Ok(Sexp::List(vec![
                    Sexp::Str(stdout),
                    Sexp::Str(vm.heap.prin1(res)),
                ]))
            }
            "compile-string-for-emacs" => {
                let code = args.first().and_then(Sexp::as_str).unwrap_or("");
                let buffer = args.get(1).and_then(Sexp::as_str).unwrap_or("<emacs>");
                let filename = args.get(3).and_then(Sexp::as_str).unwrap_or(buffer);
                match vm.eval_str_in_source(filename, code) {
                    Ok(_) => Ok(Sexp::List(vec![
                        Sexp::Sym(":compilation-result".to_string()),
                        Sexp::Nil,
                        Sexp::T,
                        Sexp::Str("0.001".to_string()),
                        Sexp::Nil,
                        Sexp::Nil,
                    ])),
                    Err(sig) => {
                        let note = Sexp::List(vec![
                            Sexp::Sym(":message".to_string()),
                            Sexp::Str(sig.to_string()),
                            Sexp::Sym(":severity".to_string()),
                            Sexp::Sym(":error".to_string()),
                        ]);
                        Ok(Sexp::List(vec![
                            Sexp::Sym(":compilation-result".to_string()),
                            Sexp::List(vec![note]),
                            Sexp::Nil,
                            Sexp::Str("0.001".to_string()),
                            Sexp::Nil,
                            Sexp::Nil,
                        ]))
                    }
                }
            }
            "simple-completions" | "flex-completions" => {
                let prefix = args.first().and_then(Sexp::as_str).unwrap_or("");
                let snap = CompletionSnapshot::from_vm(vm);
                let (_, matches) = complete_token(&snap, prefix, prefix.len());
                let pfx = common_prefix(&matches);
                Ok(Sexp::List(vec![
                    Sexp::List(matches.into_iter().map(Sexp::Str).collect()),
                    Sexp::Str(pfx),
                ]))
            }
            "autodoc" | "operator-arglist" => {
                let snap = CompletionSnapshot::from_vm(vm);
                let op_name = if let Some(list) = args.first().and_then(Sexp::as_list) {
                    list.first().and_then(Sexp::as_str).unwrap_or("")
                } else {
                    args.first().and_then(Sexp::as_str).unwrap_or("")
                };
                let key = op_name
                    .trim_matches(|c| c == '(' || c == ')')
                    .to_ascii_lowercase();
                if let Some(al) = snap.arglists.get(&key) {
                    let s = format!("({key} {}", al.trim_start_matches('('));
                    if rpc == "autodoc" {
                        Ok(Sexp::List(vec![Sexp::Str(s), Sexp::T]))
                    } else {
                        Ok(Sexp::Str(s))
                    }
                } else if rpc == "autodoc" {
                    Ok(Sexp::List(vec![
                        Sexp::Sym(":not-available".to_string()),
                        Sexp::T,
                    ]))
                } else {
                    Ok(Sexp::Sym(":not-available".to_string()))
                }
            }
            "find-definitions-for-emacs" => {
                let raw_name = args.first().and_then(Sexp::as_str).unwrap_or("");
                let up = raw_name
                    .rsplit_once(':')
                    .map_or(raw_name, |(_, r)| r)
                    .to_ascii_uppercase();
                let mut locs = Vec::new();
                for sid in vm.heap.symbols.find_all_symbols(&up) {
                    for kind in [0_u8, 1, 2] {
                        if let Some(&sp) = vm.xref.def_spans.get(&(kind, sid)) {
                            locs.push(Self::span_to_location(vm, &up, sp));
                        }
                    }
                }
                Ok(if locs.is_empty() {
                    Sexp::Nil
                } else {
                    Sexp::List(locs)
                })
            }
            "xref" => {
                let kind_str = args
                    .first()
                    .and_then(Sexp::as_str)
                    .unwrap_or(":CALLS")
                    .trim_start_matches(':')
                    .to_ascii_uppercase();
                let sym_raw = args.get(1).and_then(Sexp::as_str).unwrap_or("");
                let sym_up = sym_raw
                    .rsplit_once(':')
                    .map_or(sym_raw, |(_, r)| r)
                    .to_ascii_uppercase();
                let sym_val = vm.heap.symbols.intern(&sym_up);
                let sid = SymbolId(sym_val.as_symbol_raw().unwrap());
                let map: &HashMap<SymbolId, Vec<SymbolId>> = match kind_str.as_str() {
                    "REFERENCES" => &vm.xref.readers_of,
                    "SETS" => &vm.xref.writers_of,
                    "MACROEXPANDS" => &vm.xref.macro_users_of,
                    _ => &vm.xref.callers_of,
                };
                let mut locs = Vec::new();
                if let Some(users) = map.get(&sid) {
                    for &u in users {
                        let uname = vm.heap.symbols.name(u);
                        if let Some(&sp) = vm.xref.def_spans.get(&(0, u)) {
                            locs.push(Self::span_to_location(vm, uname, sp));
                        } else {
                            locs.push(Sexp::List(vec![
                                Sexp::Str(uname.to_string()),
                                Sexp::List(vec![
                                    Sexp::Sym(":location".to_string()),
                                    Sexp::List(vec![
                                        Sexp::Sym(":buffer".to_string()),
                                        Sexp::Str("<repl>".to_string()),
                                    ]),
                                    Sexp::List(vec![
                                        Sexp::Sym(":position".to_string()),
                                        Sexp::Int(1),
                                    ]),
                                ]),
                            ]));
                        }
                    }
                }
                Ok(if locs.is_empty() {
                    Sexp::Nil
                } else {
                    Sexp::List(locs)
                })
            }
            "macroexpand-1" | "macroexpand-all" => {
                let code = args.first().and_then(Sexp::as_str).unwrap_or("nil");
                let macro_fn = if rpc == "macroexpand-1" {
                    "macroexpand-1"
                } else {
                    "macroexpand"
                };
                let expr = format!("({macro_fn} '{code})");
                let v = vm.eval_str(&expr).map_err(|e| e.to_string())?;
                Ok(Sexp::Str(vm.heap.prin1(v)))
            }
            "describe-symbol" | "describe-definition-for-emacs" => {
                let raw_name = args.first().and_then(Sexp::as_str).unwrap_or("");
                let up = raw_name
                    .rsplit_once(':')
                    .map_or(raw_name, |(_, r)| r)
                    .to_ascii_uppercase();
                let sv = vm.heap.symbols.intern(&up);
                Ok(Sexp::Str(vm.describe_string(sv)))
            }
            "disassemble-form" => {
                let form_str = args.first().and_then(Sexp::as_str).unwrap_or("nil");
                vm.stdout_capture.clear();
                let _ = vm
                    .eval_str(&format!("(disassemble {form_str})"))
                    .map_err(|e| e.to_string())?;
                Ok(Sexp::Str(std::mem::take(&mut vm.stdout_capture)))
            }
            "init-inspector" => {
                let expr = args.first().and_then(Sexp::as_str).unwrap_or("nil");
                let val = if let Some(fid) = active_frame_id {
                    vm.debug_eval_in_frame(fid, expr)
                } else {
                    vm.eval_str(expr)
                }
                .map_err(|e| e.to_string())?;
                let mut st = self.inspector_stack.borrow_mut();
                st.clear();
                st.push(val);
                drop(st);
                Ok(self.format_inspector_sexp(vm))
            }
            "inspect-nth-part" => {
                let idx = args.first().and_then(Sexp::as_int).unwrap_or(0) as usize;
                let cur_opt = self.inspector_stack.borrow().last().copied();
                if let Some(cur) = cur_opt {
                    let obj = vm.inspect_object(cur);
                    if let Some(f) = obj.fields.get(idx) {
                        self.inspector_stack.borrow_mut().push(f.value);
                    }
                }
                Ok(self.format_inspector_sexp(vm))
            }
            "inspector-pop" => {
                let mut st = self.inspector_stack.borrow_mut();
                if st.len() > 1 {
                    st.pop();
                }
                drop(st);
                Ok(self.format_inspector_sexp(vm))
            }
            "inspector-reinspect" => Ok(self.format_inspector_sexp(vm)),
            "quit-inspector" => {
                self.inspector_stack.borrow_mut().clear();
                Ok(Sexp::Nil)
            }
            _ => Err(format!("Unsupported Slynk/Swank RPC: {rpc}")),
        }
    }
}

impl DebuggerFrontend for SlynkChannel {
    fn on_debug_entry(
        &self,
        vm: &mut Vm,
        level: u32,
        condition: &ConditionReport,
        restarts: &[DebugRestartInfo],
    ) -> DebugAction {
        let bt = vm.debug_backtrace(false);
        let cond_sexp = Sexp::List(vec![
            Sexp::Str(condition.message.clone()),
            Sexp::Str(format!("  [Condition of type {}]", condition.condition_type)),
            Sexp::Nil,
        ]);
        let restarts_sexp = Sexp::List(
            restarts
                .iter()
                .map(|r| Sexp::List(vec![Sexp::Str(r.name.clone()), Sexp::Str(r.report.clone())]))
                .collect(),
        );
        let frames_sexp = Sexp::List(
            bt.iter()
                .map(|f| {
                    let arg_s: Vec<String> = f.args.iter().map(|&a| vm.heap.prin1(a)).collect();
                    Sexp::List(vec![
                        Sexp::Int(f.index as i64),
                        Sexp::Str(format!("({} {})", f.fn_name, arg_s.join(" "))),
                    ])
                })
                .collect(),
        );

        self.send_sexp(&Sexp::List(vec![
            Sexp::Sym(":debug".to_string()),
            Sexp::Int(1),
            Sexp::Int(i64::from(level)),
            cond_sexp,
            restarts_sexp,
            frames_sexp,
            Sexp::Nil,
        ]));
        self.send_sexp(&Sexp::List(vec![
            Sexp::Sym(":debug-activate".to_string()),
            Sexp::Int(1),
            Sexp::Int(i64::from(level)),
            Sexp::Nil,
        ]));

        let action = loop {
            let Ok(Some(pkt)) = self.read_packet() else {
                break DebugAction::Abort {
                    target_level: level.saturating_sub(1),
                };
            };
            let Ok(sexp) = parse_sexp(&pkt) else {
                continue;
            };
            let Some(items) = sexp.as_list() else {
                continue;
            };
            if items.len() < 5
                || !items[0]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(":emacs-rex"))
            {
                continue;
            }
            let form = &items[1];
            let id = &items[4];
            let Some(call) = form.as_list() else {
                self.send_return_abort(id, "Malformed :emacs-rex form");
                continue;
            };
            let rpc = call
                .first()
                .and_then(Sexp::as_str)
                .map(canonical_rpc_name)
                .unwrap_or_default();
            let args = &call[1..];
            let cur_bt = vm.debug_backtrace(false);

            match rpc.as_str() {
                "backtrace" => {
                    let start = args.first().and_then(Sexp::as_int).unwrap_or(0).max(0) as usize;
                    let end = args
                        .get(1)
                        .and_then(Sexp::as_int)
                        .map_or(cur_bt.len(), |n| (n.max(0) as usize).min(cur_bt.len()));
                    let out: Vec<Sexp> = cur_bt[start.min(cur_bt.len())..end]
                        .iter()
                        .map(|f| {
                            let arg_s: Vec<String> =
                                f.args.iter().map(|&a| vm.heap.prin1(a)).collect();
                            Sexp::List(vec![
                                Sexp::Int(f.index as i64),
                                Sexp::Str(format!("({} {})", f.fn_name, arg_s.join(" "))),
                            ])
                        })
                        .collect();
                    self.send_return_ok(id, if out.is_empty() { Sexp::Nil } else { Sexp::List(out) });
                }
                "frame-locals-and-catch-tags" => {
                    let fidx = args.first().and_then(Sexp::as_int).unwrap_or(0).max(0) as usize;
                    let locals = cur_bt.get(fidx).map_or_else(Vec::new, |f| {
                        f.locals
                            .iter()
                            .enumerate()
                            .map(|(li, lv)| {
                                Sexp::List(vec![
                                    Sexp::Sym(":name".to_string()),
                                    Sexp::Str(lv.name.clone()),
                                    Sexp::Sym(":id".to_string()),
                                    Sexp::Int(li as i64),
                                    Sexp::Sym(":value".to_string()),
                                    Sexp::Str(vm.heap.prin1(lv.value)),
                                ])
                            })
                            .collect()
                    });
                    let locals_sexp = if locals.is_empty() {
                        Sexp::Nil
                    } else {
                        Sexp::List(locals)
                    };
                    self.send_return_ok(id, Sexp::List(vec![locals_sexp, Sexp::Nil]));
                }
                "eval-string-in-frame" => {
                    let expr = args.first().and_then(Sexp::as_str).unwrap_or("nil");
                    let fidx = args.get(1).and_then(Sexp::as_int).unwrap_or(0).max(0) as usize;
                    let fid_opt = cur_bt.get(fidx).map(|f| f.frame_id);
                    vm.stdout_capture.clear();
                    let res = if let Some(fid) = fid_opt {
                        vm.debug_eval_in_frame(fid, expr)
                    } else {
                        vm.eval_str(expr)
                    };
                    self.flush_vm_stdout(vm);
                    match res {
                        Ok(v) => self.send_return_ok(id, Sexp::Str(vm.heap.prin1(v))),
                        Err(sig) => self.send_return_abort(id, &sig.to_string()),
                    }
                }
                "invoke-nth-restart-for-emacs" => {
                    let n = args
                        .get(1)
                        .and_then(Sexp::as_int)
                        .or_else(|| args.first().and_then(Sexp::as_int))
                        .unwrap_or(0)
                        .max(0) as usize;
                    let mut r_args = Vec::new();
                    if let Some(arg_expr) = args.get(2).and_then(Sexp::as_str)
                        && let Ok(v) = vm.eval_str(arg_expr)
                    {
                        r_args.push(v);
                    }
                    self.send_return_ok(id, Sexp::Nil);
                    break DebugAction::InvokeRestart {
                        index: n,
                        args: r_args,
                    };
                }
                "return-from-frame" => {
                    let fidx = args.first().and_then(Sexp::as_int).unwrap_or(0).max(0) as usize;
                    let expr = args.get(1).and_then(Sexp::as_str).unwrap_or("nil");
                    if let Some(f) = cur_bt.get(fidx) {
                        match vm.debug_eval_in_frame(f.frame_id, expr) {
                            Ok(v) => {
                                let mvs = if vm.multiple_values.is_empty() {
                                    vec![v]
                                } else {
                                    vm.multiple_values.clone()
                                };
                                self.send_return_ok(id, Sexp::Nil);
                                break DebugAction::ReturnFromFrame {
                                    frame_id: f.frame_id,
                                    value: v,
                                    multiple_values: mvs,
                                };
                            }
                            Err(sig) => self.send_return_abort(id, &sig.to_string()),
                        }
                    } else {
                        self.send_return_abort(id, "Frame index out of range");
                    }
                }
                "restart-frame" => {
                    let fidx = args.first().and_then(Sexp::as_int).unwrap_or(0).max(0) as usize;
                    if let Some(f) = cur_bt.get(fidx) {
                        self.send_return_ok(id, Sexp::Nil);
                        break DebugAction::RestartFrame {
                            frame_id: f.frame_id,
                            new_args: None,
                        };
                    }
                    self.send_return_abort(id, "Frame index out of range");
                }
                "throw-to-toplevel" | "sldb-abort" => {
                    self.send_return_ok(id, Sexp::Nil);
                    let target = if rpc == "throw-to-toplevel" {
                        0
                    } else {
                        level.saturating_sub(1)
                    };
                    break DebugAction::Abort {
                        target_level: target,
                    };
                }
                "sldb-continue" => {
                    self.send_return_ok(id, Sexp::Nil);
                    if let Some(c) = restarts.iter().position(|r| r.name == "CONTINUE") {
                        break DebugAction::InvokeRestart {
                            index: c,
                            args: Vec::new(),
                        };
                    }
                    break DebugAction::Continue;
                }
                _ => {
                    let fid = cur_bt.first().map(|f| f.frame_id);
                    match self.handle_common_rpc(vm, call, fid) {
                        Ok(res) => self.send_return_ok(id, res),
                        Err(err) => self.send_return_abort(id, &err),
                    }
                }
            }
        };

        self.send_sexp(&Sexp::List(vec![
            Sexp::Sym(":debug-return".to_string()),
            Sexp::Int(1),
            Sexp::Int(i64::from(level)),
            Sexp::Nil,
        ]));
        action
    }
}

/// Process Slynk/Swank RPC messages on an arbitrary stream pair until EOF.
pub fn serve_slynk_channel(mut vm: Vm, chan: &Rc<SlynkChannel>) {
    vm.set_debugger_frontend(Some(Rc::clone(chan) as Rc<dyn DebuggerFrontend>), true);
    while let Ok(Some(pkt)) = chan.read_packet() {
        let Ok(sexp) = parse_sexp(&pkt) else {
            continue;
        };
        let Some(items) = sexp.as_list() else {
            continue;
        };
        if items.len() < 5
            || !items[0]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(":emacs-rex"))
        {
            continue;
        }
        let form = &items[1];
        let id = &items[4];
        let Some(call) = form.as_list() else {
            chan.send_return_abort(id, "Malformed :emacs-rex form");
            continue;
        };
        match chan.handle_common_rpc(&mut vm, call, None) {
            Ok(res) => chan.send_return_ok(id, res),
            Err(err) => chan.send_return_abort(id, &err),
        }
    }
}

pub fn serve_slynk_tcp_stream(vm: Vm, stream: TcpStream) -> io::Result<()> {
    let reader_stream = stream.try_clone()?;
    let chan = SlynkChannel::new(
        Box::new(BufReader::new(reader_stream)),
        Box::new(stream),
    );
    serve_slynk_channel(vm, &chan);
    Ok(())
}

pub fn start_slynk_listener(addr: &str) -> io::Result<TcpListener> {
    TcpListener::bind(addr)
}

pub fn run_slynk_server(vm: Vm, addr: &str) {
    let listener = match start_slynk_listener(addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Slynk listen error on {addr}: {e}");
            std::process::exit(1);
        }
    };
    let bound = listener
        .local_addr()
        .map_or_else(|_| addr.to_string(), |a| a.to_string());
    eprintln!("; RUCL Slynk/Swank server listening on {bound}");
    if let Ok((stream, _peer)) = listener.accept() {
        let _ = serve_slynk_tcp_stream(vm, stream);
    }
}
