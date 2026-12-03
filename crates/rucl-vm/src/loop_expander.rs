//! ANSI Common Lisp extended `LOOP` macro expander.
//!
//! Compiles `LOOP` clauses (`named`, `with`, sequential & `and`-parallel `for`/`as`,
//! `repeat`, `initially`, `finally`, `while`, `until`, `always`, `never`, `thereis`,
//! `when`/`unless`/`if`/`else`/`end`, `do`, `return`, `collect`/`append`/`nconc`,
//! `sum`/`count`/`maximize`/`minimize`, `into`) into standard `(block ... (let ... (tagbody ...)))`.

use crate::{ControlSignal, Vm};
use rucl_core::{SymbolId, Value};
use std::collections::HashMap;

const LOOP_STOP_KEYWORDS: &[&str] = &[
    "NAMED",
    "WITH",
    "INITIALLY",
    "FINALLY",
    "FOR",
    "AS",
    "REPEAT",
    "WHILE",
    "UNTIL",
    "ALWAYS",
    "NEVER",
    "THEREIS",
    "WHEN",
    "UNLESS",
    "IF",
    "ELSE",
    "END",
    "AND",
    "DO",
    "DOING",
    "COLLECT",
    "COLLECTING",
    "APPEND",
    "APPENDING",
    "NCONC",
    "NCONCING",
    "SUM",
    "SUMMING",
    "COUNT",
    "COUNTING",
    "MAXIMIZE",
    "MAXIMIZING",
    "MINIMIZE",
    "MINIMIZING",
    "RETURN",
];

enum Wrap {
    SeqBind(Value, Value),
    ParBind(Vec<(Value, Value)>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListAccKind {
    Collect,
    Append,
    Nconc,
}

struct ListAcc {
    head_var: Value,
    tail_var: Value,
    explicit_into: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NumAccKind {
    Sum,
    Count,
    Maximize,
    Minimize,
}

struct ForSub {
    pattern: Value,
    check_exprs: Vec<Value>,
    rhs_expr: Value,
    post_step_exprs: Vec<Value>,
}

pub(crate) struct LoopExpander<'a> {
    vm: &'a mut Vm,
    tokens: Vec<Value>,
    pos: usize,
    form: Value,
    block_name: Value,
    end_tag: Value,
    first_flag: Value,
    first_flag_used: bool,
    wrappers: Vec<Wrap>,
    initially: Vec<Value>,
    body_forms: Vec<Value>,
    finally: Vec<Value>,
    default_ret: Option<Value>,
    list_accs: HashMap<String, ListAcc>,
    num_accs: HashMap<String, Value>,
    saw_boolean_ret: bool,
    bound_vars: std::collections::HashSet<SymbolId>,
}

impl<'a> LoopExpander<'a> {
    pub fn expand(vm: &'a mut Vm, tail: Value, form: Value) -> Result<Value, ControlSignal> {
        let tokens = vm
            .heap
            .list_to_vec(tail)
            .map_err(|msg| vm.make_error("PROGRAM-ERROR", &msg, form))?;

        // Simple `(loop)` or `(loop (form1) ...)` compiles to an infinite loop around a nil block.
        if tokens.is_empty() || tokens.iter().all(|tok| tok.is_cons()) {
            let block_sym = vm.heap.symbols.intern_cl("BLOCK");
            let tagbody_sym = vm.heap.symbols.intern_cl("TAGBODY");
            let go_sym = vm.heap.symbols.intern_cl("GO");
            let tag = vm.gensym_val("LOOP");
            let mut tb_items = Vec::with_capacity(tokens.len() + 3);
            tb_items.push(tagbody_sym);
            tb_items.push(tag);
            tb_items.extend_from_slice(&tokens);
            tb_items.push(vm.heap.list(&[go_sym, tag]));
            let tb = vm.heap.list(&tb_items);
            return Ok(vm.heap.list(&[block_sym, Value::NIL, tb]));
        }

        let end_tag = vm.gensym_val("END");
        let first_flag = vm.gensym_val("FIRST");
        let exp = Self {
            vm,
            tokens,
            pos: 0,
            form,
            block_name: Value::NIL,
            end_tag,
            first_flag,
            first_flag_used: false,
            wrappers: Vec::new(),
            initially: Vec::new(),
            body_forms: Vec::new(),
            finally: Vec::new(),
            default_ret: None,
            list_accs: HashMap::new(),
            num_accs: HashMap::new(),
            saw_boolean_ret: false,
            bound_vars: std::collections::HashSet::new(),
        };
        exp.run()
    }

    fn record_bound_pattern(&mut self, pat: Value) -> Result<(), ControlSignal> {
        if pat.is_nil() {
            return Ok(());
        }
        if let Some(sr) = pat.as_symbol_raw() {
            let sym = SymbolId(sr);
            if !self.bound_vars.insert(sym) {
                return Err(self.vm.make_error(
                    "PROGRAM-ERROR",
                    &format!(
                        "Duplicate LOOP variable binding: {}",
                        self.vm.heap.symbols.name(sym)
                    ),
                    pat,
                ));
            }
            return Ok(());
        }
        if let Some(cid) = pat.as_cons() {
            let car = self.vm.heap.conses.car(cid);
            let cdr = self.vm.heap.conses.cdr(cid);
            self.record_bound_pattern(car)?;
            self.record_bound_pattern(cdr)?;
        }
        Ok(())
    }

    #[inline]
    fn cl_sym(&mut self, name: &str) -> Value {
        self.vm.heap.symbols.intern_cl(name)
    }

    #[inline]
    fn single_binding(&mut self, var: Value, init: Value) -> Value {
        let pair = self.vm.heap.list(&[var, init]);
        self.vm.heap.list(&[pair])
    }

    #[inline]
    fn kw_at(&self, idx: usize) -> Option<&str> {
        self.tokens
            .get(idx)
            .and_then(|val| val.as_symbol_raw())
            .map(|raw| self.vm.heap.symbols.name(SymbolId(raw)))
    }

    #[inline]
    fn is_kw_at(&self, idx: usize, expected: &str) -> bool {
        self.kw_at(idx) == Some(expected)
    }

    #[inline]
    fn is_stop_kw_at(&self, idx: usize) -> bool {
        self.kw_at(idx)
            .is_some_and(|name| LOOP_STOP_KEYWORDS.contains(&name))
    }

    fn next_token(&mut self, context: &str) -> Result<Value, ControlSignal> {
        if let Some(&val) = self.tokens.get(self.pos) {
            self.pos += 1;
            Ok(val)
        } else {
            Err(self.vm.make_error(
                "PROGRAM-ERROR",
                &format!("Unexpected end of LOOP in {context}"),
                self.form,
            ))
        }
    }

    fn collect_body_forms_until_kw(&mut self) -> Vec<Value> {
        let mut forms = Vec::new();
        while self.pos < self.tokens.len() && !self.is_stop_kw_at(self.pos) {
            forms.push(self.tokens[self.pos]);
            self.pos += 1;
        }
        forms
    }

    fn run(mut self) -> Result<Value, ControlSignal> {
        if self.is_kw_at(self.pos, "NAMED") {
            self.pos += 1;
            self.block_name = self.next_token("NAMED")?;
        }

        while self.pos < self.tokens.len() {
            let Some(kw) = self.kw_at(self.pos).map(str::to_string) else {
                let tok = self.tokens[self.pos];
                return Err(self.vm.make_error(
                    "PROGRAM-ERROR",
                    "Expected LOOP clause keyword",
                    tok,
                ));
            };
            self.pos += 1;
            match kw.as_str() {
                "WITH" => self.parse_with_clause()?,
                "INITIALLY" => {
                    let forms = self.collect_body_forms_until_kw();
                    self.initially.extend(forms);
                }
                "FINALLY" => {
                    let forms = self.collect_body_forms_until_kw();
                    self.finally.extend(forms);
                }
                "FOR" | "AS" => self.parse_for_group()?,
                "REPEAT" => {
                    let count_expr = self.next_token("REPEAT")?;
                    let cnt_var = self.vm.gensym_val("REP");
                    self.wrappers.push(Wrap::SeqBind(cnt_var, count_expr));
                    let when_sym = self.cl_sym("WHEN");
                    let le_sym = self.cl_sym("<=");
                    let go_sym = self.cl_sym("GO");
                    let decf_sym = self.cl_sym("DECF");
                    let cond = self.vm.heap.list(&[le_sym, cnt_var, Value::from_fixnum(0)]);
                    let go_end = self.vm.heap.list(&[go_sym, self.end_tag]);
                    self.body_forms
                        .push(self.vm.heap.list(&[when_sym, cond, go_end]));
                    self.body_forms
                        .push(self.vm.heap.list(&[decf_sym, cnt_var]));
                }
                _ => {
                    self.pos -= 1;
                    let form = self.parse_action_clause()?;
                    self.body_forms.push(form);
                }
            }
        }

        self.build_expanded()
    }

    fn parse_optional_type_spec_val(&mut self) -> Option<Value> {
        if self.pos >= self.tokens.len() {
            return None;
        }
        if self.is_kw_at(self.pos, "OF-TYPE") {
            if self.pos + 1 < self.tokens.len() {
                let ts = self.tokens[self.pos + 1];
                self.pos += 2;
                return Some(ts);
            }
            self.pos += 1;
            return None;
        }
        let Some(name) = self.kw_at(self.pos) else {
            if self.tokens[self.pos].is_cons() && !self.is_kw_at(self.pos + 1, "=") {
                if matches!(
                    self.kw_at(self.pos + 1),
                    Some(
                        "=" | "IN"
                            | "ON"
                            | "ACROSS"
                            | "FROM"
                            | "UPFROM"
                            | "DOWNFROM"
                            | "TO"
                            | "UPTO"
                            | "BELOW"
                            | "DOWNTO"
                            | "ABOVE"
                            | "BY"
                            | "BEING"
                            | "AND"
                    )
                ) {
                    let ts = self.tokens[self.pos];
                    self.pos += 1;
                    return Some(ts);
                }
            }
            return None;
        };
        if !matches!(
            name,
            "=" | "IN"
                | "ON"
                | "ACROSS"
                | "FROM"
                | "UPFROM"
                | "DOWNFROM"
                | "TO"
                | "UPTO"
                | "BELOW"
                | "DOWNTO"
                | "ABOVE"
                | "BY"
                | "BEING"
                | "AND"
        ) && !LOOP_STOP_KEYWORDS.contains(&name)
        {
            let ts = self.tokens[self.pos];
            self.pos += 1;
            return Some(ts);
        }
        None
    }

    fn skip_optional_type_spec(&mut self) {
        let _ = self.parse_optional_type_spec_val();
    }

    fn default_init_for_type(&mut self, pat: Value, ts: Value) -> Value {
        if pat.is_nil() {
            return Value::NIL;
        }
        if let Some(cid) = pat.as_cons() {
            let car_pat = self.vm.heap.conses.car(cid);
            let cdr_pat = self.vm.heap.conses.cdr(cid);
            let (car_ts, cdr_ts) = if let Some(tcid) = ts.as_cons() {
                (
                    self.vm.heap.conses.car(tcid),
                    self.vm.heap.conses.cdr(tcid),
                )
            } else {
                (ts, ts)
            };
            let car_v = self.default_init_for_type(car_pat, car_ts);
            let cdr_v = self.default_init_for_type(cdr_pat, cdr_ts);
            return self.vm.heap.cons(car_v, cdr_v);
        }
        if self.vm.check_typep(Value::NIL, ts).unwrap_or(false) {
            return Value::NIL;
        }
        let z_int = Value::from_fixnum(0);
        if self.vm.check_typep(z_int, ts).unwrap_or(false) {
            return z_int;
        }
        let z_f32 = Value::from_f32(0.0);
        if self.vm.check_typep(z_f32, ts).unwrap_or(false) {
            return z_f32;
        }
        let z_f64 = self.vm.heap.alloc_f64(0.0);
        if self.vm.check_typep(z_f64, ts).unwrap_or(false) {
            return z_f64;
        }
        Value::NIL
    }

    fn parse_with_clause(&mut self) -> Result<(), ControlSignal> {
        let mut pairs = Vec::new();
        loop {
            let pat = self.next_token("WITH variable")?;
            self.record_bound_pattern(pat)?;
            let type_spec = self.parse_optional_type_spec_val();
            let init = if self.is_kw_at(self.pos, "=") {
                self.pos += 1;
                self.next_token("WITH = initializer")?
            } else if let Some(ts) = type_spec {
                let d = self.default_init_for_type(pat, ts);
                if d.is_cons() {
                    let q = self.cl_sym("QUOTE");
                    self.vm.heap.list(&[q, d])
                } else {
                    d
                }
            } else {
                Value::NIL
            };
            pairs.push((pat, init));
            if self.is_kw_at(self.pos, "AND") {
                self.pos += 1;
            } else {
                break;
            }
        }
        if pairs.len() == 1 {
            let (pat, init) = pairs[0];
            self.wrappers.push(Wrap::SeqBind(pat, init));
        } else {
            self.wrappers.push(Wrap::ParBind(pairs));
        }
        Ok(())
    }

    fn parse_for_group(&mut self) -> Result<(), ControlSignal> {
        let mut group = Vec::new();
        loop {
            group.push(self.parse_single_for()?);
            if self.is_kw_at(self.pos, "AND") {
                self.pos += 1;
            } else {
                break;
            }
        }
        if group.len() == 1 {
            let sub = group.into_iter().next().expect("single FOR clause");
            for check in sub.check_exprs {
                self.body_forms.push(check);
            }
            let assign = self.emit_destructure_assign(sub.pattern, sub.rhs_expr);
            self.body_forms.push(assign);
            for post in sub.post_step_exprs {
                self.body_forms.push(post);
            }
        } else {
            // Parallel `AND` group: run bounds checks first, evaluate all RHS values into
            // temporaries while old iteration bindings are still live, advance iterators,
            // and finally commit assignments.
            let mut temps = Vec::with_capacity(group.len());
            for sub in &group {
                for &check in &sub.check_exprs {
                    self.body_forms.push(check);
                }
                let tmp = self.vm.gensym_val("AND");
                self.wrappers.push(Wrap::SeqBind(tmp, Value::NIL));
                let setq_sym = self.cl_sym("SETQ");
                self.body_forms
                    .push(self.vm.heap.list(&[setq_sym, tmp, sub.rhs_expr]));
                temps.push((sub.pattern, tmp));
            }
            for sub in &group {
                for &post in &sub.post_step_exprs {
                    self.body_forms.push(post);
                }
            }
            for (pat, tmp) in temps {
                let assign = self.emit_destructure_assign(pat, tmp);
                self.body_forms.push(assign);
            }
        }
        Ok(())
    }

    fn parse_single_for(&mut self) -> Result<ForSub, ControlSignal> {
        let pattern = self.next_token("FOR variable")?;
        self.record_bound_pattern(pattern)?;
        self.skip_optional_type_spec();

        let prep = self.kw_at(self.pos).map(str::to_string).unwrap_or_default();
        let sub = match prep.as_str() {
            "IN" | "ON" => {
                self.pos += 1;
                let list_expr = self.next_token("FOR IN/ON list")?;
                let by_fn = if self.is_kw_at(self.pos, "BY") {
                    self.pos += 1;
                    Some(self.next_token("FOR BY")?)
                } else {
                    None
                };
                let tail_var = self.vm.gensym_val("TAIL");
                self.wrappers.push(Wrap::SeqBind(tail_var, list_expr));
                let by_var = by_fn.map(|fn_expr| {
                    let bv = self.vm.gensym_val("BY");
                    self.wrappers.push(Wrap::SeqBind(bv, fn_expr));
                    bv
                });

                let unless_sym = self.cl_sym("UNLESS");
                let consp_sym = self.cl_sym("CONSP");
                let go_sym = self.cl_sym("GO");
                let consp_test = self.vm.heap.list(&[consp_sym, tail_var]);
                let go_end = self.vm.heap.list(&[go_sym, self.end_tag]);
                let check = if prep == "IN" {
                    // Use inline CONSP on the hot path; only call ENDP on non-nil atom tails to
                    // preserve ANSI type-error signaling for improper lists.
                    let when_sym = self.cl_sym("WHEN");
                    let endp_sym = self.cl_sym("ENDP");
                    let endp_call = self.vm.heap.list(&[endp_sym, tail_var]);
                    let improper_check = self.vm.heap.list(&[when_sym, tail_var, endp_call]);
                    self.vm
                        .heap
                        .list(&[unless_sym, consp_test, improper_check, go_end])
                } else {
                    self.vm.heap.list(&[unless_sym, consp_test, go_end])
                };

                let rhs_expr = if prep == "IN" {
                    let car_sym = self.cl_sym("CAR");
                    self.vm.heap.list(&[car_sym, tail_var])
                } else {
                    tail_var
                };

                let setq_sym = self.cl_sym("SETQ");
                let next_tail = if let Some(bv) = by_var {
                    let funcall_sym = self.cl_sym("FUNCALL");
                    self.vm.heap.list(&[funcall_sym, bv, tail_var])
                } else {
                    let cdr_sym = self.cl_sym("CDR");
                    self.vm.heap.list(&[cdr_sym, tail_var])
                };
                let advance = self.vm.heap.list(&[setq_sym, tail_var, next_tail]);

                Ok(ForSub {
                    pattern,
                    check_exprs: vec![check],
                    rhs_expr,
                    post_step_exprs: vec![advance],
                })
            }
            "ACROSS" => {
                self.pos += 1;
                let vec_expr = self.next_token("FOR ACROSS vector")?;
                let vec_var = self.vm.gensym_val("VEC");
                let idx_var = self.vm.gensym_val("IDX");
                let len_var = self.vm.gensym_val("LEN");
                let len_sym = self.cl_sym("LENGTH");
                self.wrappers.push(Wrap::SeqBind(vec_var, vec_expr));
                self.wrappers
                    .push(Wrap::SeqBind(idx_var, Value::from_fixnum(0)));
                let len_call = self.vm.heap.list(&[len_sym, vec_var]);
                self.wrappers.push(Wrap::SeqBind(len_var, len_call));

                let when_sym = self.cl_sym("WHEN");
                let ge_sym = self.cl_sym(">=");
                let go_sym = self.cl_sym("GO");
                let cond = self.vm.heap.list(&[ge_sym, idx_var, len_var]);
                let go_end = self.vm.heap.list(&[go_sym, self.end_tag]);
                let check = self.vm.heap.list(&[when_sym, cond, go_end]);

                let aref_sym = self.cl_sym("AREF");
                let rhs_expr = self.vm.heap.list(&[aref_sym, vec_var, idx_var]);
                let incf_sym = self.cl_sym("INCF");
                let advance = self.vm.heap.list(&[incf_sym, idx_var]);

                Ok(ForSub {
                    pattern,
                    check_exprs: vec![check],
                    rhs_expr,
                    post_step_exprs: vec![advance],
                })
            }
            "=" => {
                self.pos += 1;
                let init_expr = self.next_token("FOR = initializer")?;
                let rhs_expr = if self.is_kw_at(self.pos, "THEN") {
                    self.pos += 1;
                    let step_expr = self.next_token("FOR THEN stepper")?;
                    let if_sym = self.cl_sym("IF");
                    self.first_flag_used = true;
                    self.vm
                        .heap
                        .list(&[if_sym, self.first_flag, init_expr, step_expr])
                } else {
                    init_expr
                };
                Ok(ForSub {
                    pattern,
                    check_exprs: Vec::new(),
                    rhs_expr,
                    post_step_exprs: Vec::new(),
                })
            }
            "FROM" | "UPFROM" | "DOWNFROM" | "TO" | "UPTO" | "BELOW" | "DOWNTO" | "ABOVE"
            | "BY" => {
                let num_sub = self.parse_numeric_for(pattern)?;
                if pattern.as_symbol_raw().is_some() && !pattern.is_nil() {
                    self.wrappers.push(Wrap::SeqBind(pattern, num_sub.rhs_expr));
                    return Ok(num_sub);
                }
                Ok(num_sub)
            }
            "BEING" => self.parse_being_for(pattern),
            _ => Err(self.vm.make_error(
                "PROGRAM-ERROR",
                &format!("Unsupported FOR clause preposition: {prep}"),
                self.form,
            )),
        }?;
        self.bind_pattern_vars_to_nil(pattern);
        Ok(sub)
    }

    fn runtime_sym(&mut self, name: &str) -> Value {
        let pkg_id = self
            .vm
            .heap
            .symbols
            .find_package("RUCL-RUNTIME")
            .expect("RUCL-RUNTIME package registered");
        let sym = self.vm.heap.symbols.intern_in(pkg_id, name);
        Value::from_symbol_raw(sym.0)
    }

    fn endp_check_and_advance(&mut self, seq_var: Value) -> (Value, Value) {
        let when_sym = self.cl_sym("WHEN");
        let endp_sym = self.cl_sym("ENDP");
        let go_sym = self.cl_sym("GO");
        let cdr_sym = self.cl_sym("CDR");
        let setq_sym = self.cl_sym("SETQ");
        let is_end = self.vm.heap.list(&[endp_sym, seq_var]);
        let go_end = self.vm.heap.list(&[go_sym, self.end_tag]);
        let check = self.vm.heap.list(&[when_sym, is_end, go_end]);
        let next_tail = self.vm.heap.list(&[cdr_sym, seq_var]);
        let advance = self.vm.heap.list(&[setq_sym, seq_var, next_tail]);
        (check, advance)
    }

    fn parse_being_for(&mut self, pattern: Value) -> Result<ForSub, ControlSignal> {
        self.pos += 1; // consume BEING
        if self.is_kw_at(self.pos, "THE") || self.is_kw_at(self.pos, "EACH") {
            self.pos += 1;
        }
        let kind_tok = self.next_token("FOR BEING specifier")?;
        let kind = kind_tok
            .as_symbol_raw()
            .map(|raw| self.vm.heap.symbols.name(SymbolId(raw)).to_string())
            .unwrap_or_default();

        let car_sym = self.cl_sym("CAR");
        let cdr_sym = self.cl_sym("CDR");

        match kind.as_str() {
            "HASH-KEY" | "HASH-KEYS" | "HASH-VALUE" | "HASH-VALUES" => {
                let is_keys = matches!(kind.as_str(), "HASH-KEY" | "HASH-KEYS");
                if !(self.is_kw_at(self.pos, "OF") || self.is_kw_at(self.pos, "IN")) {
                    return Err(self.vm.make_error(
                        "PROGRAM-ERROR",
                        "FOR BEING HASH-KEYS/HASH-VALUES expects OF or IN",
                        self.form,
                    ));
                }
                self.pos += 1;
                let ht_expr = self.next_token("FOR BEING hash-table")?;
                let mut using_pat: Option<Value> = None;
                if self.is_kw_at(self.pos, "USING") {
                    self.pos += 1;
                    let spec = self.next_token("FOR BEING USING")?;
                    let items = self.vm.heap.list_to_vec(spec).map_err(|_| {
                        self.vm
                            .make_error("PROGRAM-ERROR", "Invalid LOOP USING clause", spec)
                    })?;
                    if items.len() != 2 {
                        return Err(self.vm.make_error(
                            "PROGRAM-ERROR",
                            "LOOP USING expects (HASH-VALUE var) or (HASH-KEY var)",
                            spec,
                        ));
                    }
                    let ukind = items[0]
                        .as_symbol_raw()
                        .map(|raw| self.vm.heap.symbols.name(SymbolId(raw)).to_string())
                        .unwrap_or_default();
                    let expected = if is_keys { "HASH-VALUE" } else { "HASH-KEY" };
                    if ukind != expected {
                        return Err(self.vm.make_error(
                            "PROGRAM-ERROR",
                            &format!("LOOP USING expected {expected}"),
                            spec,
                        ));
                    }
                    self.record_bound_pattern(items[1])?;
                    self.bind_pattern_vars_to_nil(items[1]);
                    using_pat = Some(items[1]);
                }

                let pairs_var = self.vm.gensym_val("HT");
                let pairs_fn = self.runtime_sym("LOOP-HT-PAIRS");
                let init_call = self.vm.heap.list(&[pairs_fn, ht_expr]);
                self.wrappers.push(Wrap::SeqBind(pairs_var, init_call));

                let (check, advance) = self.endp_check_and_advance(pairs_var);
                let pair_expr = self.vm.heap.list(&[car_sym, pairs_var]);
                let (final_pat, rhs_expr) = if let Some(other_pat) = using_pat {
                    let combined = if is_keys {
                        self.vm.heap.cons(pattern, other_pat)
                    } else {
                        self.vm.heap.cons(other_pat, pattern)
                    };
                    (combined, pair_expr)
                } else {
                    let acc = if is_keys { car_sym } else { cdr_sym };
                    (pattern, self.vm.heap.list(&[acc, pair_expr]))
                };
                Ok(ForSub {
                    pattern: final_pat,
                    check_exprs: vec![check],
                    rhs_expr,
                    post_step_exprs: vec![advance],
                })
            }
            "SYMBOL" | "SYMBOLS" | "PRESENT-SYMBOL" | "PRESENT-SYMBOLS" | "EXTERNAL-SYMBOL"
            | "EXTERNAL-SYMBOLS" => {
                let pkg_expr = if self.is_kw_at(self.pos, "OF") || self.is_kw_at(self.pos, "IN") {
                    self.pos += 1;
                    Some(self.next_token("FOR BEING symbols package")?)
                } else {
                    None
                };
                let syms_var = self.vm.gensym_val("SYMS");
                let kw_pkg = self.vm.heap.symbols.keyword_pkg;
                let mode_sym = self.vm.heap.symbols.intern_in(kw_pkg, &kind);
                let mode_kw = Value::from_symbol_raw(mode_sym.0);
                let syms_fn = self.runtime_sym("LOOP-PKG-SYMS");
                let init_call = match pkg_expr {
                    Some(pe) => self.vm.heap.list(&[syms_fn, mode_kw, pe]),
                    None => self.vm.heap.list(&[syms_fn, mode_kw]),
                };
                self.wrappers.push(Wrap::SeqBind(syms_var, init_call));

                let (check, advance) = self.endp_check_and_advance(syms_var);
                let rhs_expr = self.vm.heap.list(&[car_sym, syms_var]);
                Ok(ForSub {
                    pattern,
                    check_exprs: vec![check],
                    rhs_expr,
                    post_step_exprs: vec![advance],
                })
            }
            _ => Err(self.vm.make_error(
                "PROGRAM-ERROR",
                &format!("Unsupported LOOP FOR BEING specifier: {kind}"),
                self.form,
            )),
        }
    }

    fn parse_numeric_for(&mut self, pattern: Value) -> Result<ForSub, ControlSignal> {
        let cur_var = self.vm.gensym_val("CUR");
        let step_var = self.vm.gensym_val("STEP");
        let mut saw_start = false;
        let mut saw_step = false;
        let mut end_info: Option<(Value, bool)> = None; // (limit_var, inclusive)
        let mut descending = false;

        while let Some(kw) = self.kw_at(self.pos).map(str::to_string) {
            match kw.as_str() {
                "FROM" | "UPFROM" => {
                    self.pos += 1;
                    let expr = self.next_token("FOR FROM")?;
                    self.wrappers.push(Wrap::SeqBind(cur_var, expr));
                    saw_start = true;
                }
                "DOWNFROM" => {
                    self.pos += 1;
                    let expr = self.next_token("FOR DOWNFROM")?;
                    self.wrappers.push(Wrap::SeqBind(cur_var, expr));
                    saw_start = true;
                    descending = true;
                }
                "TO" | "UPTO" => {
                    self.pos += 1;
                    let expr = self.next_token("FOR TO")?;
                    let limit_var = self.vm.gensym_val("LIM");
                    self.wrappers.push(Wrap::SeqBind(limit_var, expr));
                    end_info = Some((limit_var, true));
                }
                "BELOW" => {
                    self.pos += 1;
                    let expr = self.next_token("FOR BELOW")?;
                    let limit_var = self.vm.gensym_val("LIM");
                    self.wrappers.push(Wrap::SeqBind(limit_var, expr));
                    end_info = Some((limit_var, false));
                }
                "DOWNTO" => {
                    self.pos += 1;
                    let expr = self.next_token("FOR DOWNTO")?;
                    let limit_var = self.vm.gensym_val("LIM");
                    self.wrappers.push(Wrap::SeqBind(limit_var, expr));
                    end_info = Some((limit_var, true));
                    descending = true;
                }
                "ABOVE" => {
                    self.pos += 1;
                    let expr = self.next_token("FOR ABOVE")?;
                    let limit_var = self.vm.gensym_val("LIM");
                    self.wrappers.push(Wrap::SeqBind(limit_var, expr));
                    end_info = Some((limit_var, false));
                    descending = true;
                }
                "BY" => {
                    self.pos += 1;
                    let expr = self.next_token("FOR BY")?;
                    self.wrappers.push(Wrap::SeqBind(step_var, expr));
                    saw_step = true;
                }
                _ => break,
            }
        }

        if !saw_start {
            self.wrappers
                .push(Wrap::SeqBind(cur_var, Value::from_fixnum(0)));
        }
        if !saw_step {
            self.wrappers
                .push(Wrap::SeqBind(step_var, Value::from_fixnum(1)));
        }

        let mut check_exprs = Vec::new();
        let unless_sym = self.cl_sym("UNLESS");
        let setq_sym = self.cl_sym("SETQ");
        let arith_sym = self.cl_sym(if descending { "-" } else { "+" });
        let stepped = self.vm.heap.list(&[arith_sym, cur_var, step_var]);
        let set_cur = self.vm.heap.list(&[setq_sym, cur_var, stepped]);
        self.first_flag_used = true;
        check_exprs.push(self.vm.heap.list(&[unless_sym, self.first_flag, set_cur]));

        if let Some((limit_var, inclusive)) = end_info {
            let cmp_op = match (descending, inclusive) {
                (false, true) => ">",
                (false, false) => ">=",
                (true, true) => "<",
                (true, false) => "<=",
            };
            let when_sym = self.cl_sym("WHEN");
            let cmp_sym = self.cl_sym(cmp_op);
            let go_sym = self.cl_sym("GO");
            let cmp_form = self.vm.heap.list(&[cmp_sym, cur_var, limit_var]);
            let go_end = self.vm.heap.list(&[go_sym, self.end_tag]);
            check_exprs.push(self.vm.heap.list(&[when_sym, cmp_form, go_end]));
        }

        Ok(ForSub {
            pattern,
            check_exprs,
            rhs_expr: cur_var,
            post_step_exprs: Vec::new(),
        })
    }

    fn parse_action_clause(&mut self) -> Result<Value, ControlSignal> {
        let kw_tok = self.next_token("LOOP clause")?;
        let kw = kw_tok
            .as_symbol_raw()
            .map(|raw| self.vm.heap.symbols.name(SymbolId(raw)).to_string())
            .unwrap_or_default();
        match kw.as_str() {
            "WHILE" => {
                let cond = self.next_token("WHILE")?;
                let unless_sym = self.cl_sym("UNLESS");
                let go_sym = self.cl_sym("GO");
                let go_end = self.vm.heap.list(&[go_sym, self.end_tag]);
                Ok(self.vm.heap.list(&[unless_sym, cond, go_end]))
            }
            "UNTIL" => {
                let cond = self.next_token("UNTIL")?;
                let when_sym = self.cl_sym("WHEN");
                let go_sym = self.cl_sym("GO");
                let go_end = self.vm.heap.list(&[go_sym, self.end_tag]);
                Ok(self.vm.heap.list(&[when_sym, cond, go_end]))
            }
            "ALWAYS" | "NEVER" => {
                if self.list_accs.contains_key("DEFAULT") || self.num_accs.contains_key("DEFAULT") {
                    return Err(self.vm.make_error(
                        "PROGRAM-ERROR",
                        "Incompatible LOOP accumulation clauses",
                        kw_tok,
                    ));
                }
                let cond = self.next_token(&kw)?;
                if !self.saw_boolean_ret && self.default_ret.is_none() {
                    self.saw_boolean_ret = true;
                    self.default_ret = Some(Value::T);
                }
                let branch_sym = self.cl_sym(if kw == "ALWAYS" { "UNLESS" } else { "WHEN" });
                let ret_from = self.cl_sym("RETURN-FROM");
                let ret_nil = self.vm.heap.list(&[ret_from, self.block_name, Value::NIL]);
                Ok(self.vm.heap.list(&[branch_sym, cond, ret_nil]))
            }
            "THEREIS" => {
                if self.list_accs.contains_key("DEFAULT") || self.num_accs.contains_key("DEFAULT") {
                    return Err(self.vm.make_error(
                        "PROGRAM-ERROR",
                        "Incompatible LOOP accumulation clauses",
                        kw_tok,
                    ));
                }
                self.saw_boolean_ret = true;
                let expr = self.next_token("THEREIS")?;
                let it_var = self.vm.gensym_val("IT");
                self.wrappers.push(Wrap::SeqBind(it_var, Value::NIL));
                let when_sym = self.cl_sym("WHEN");
                let setq_sym = self.cl_sym("SETQ");
                let ret_from = self.cl_sym("RETURN-FROM");
                let set_it = self.vm.heap.list(&[setq_sym, it_var, expr]);
                let ret_it = self.vm.heap.list(&[ret_from, self.block_name, it_var]);
                Ok(self.vm.heap.list(&[when_sym, set_it, ret_it]))
            }
            "DO" | "DOING" => {
                let forms = self.collect_body_forms_until_kw();
                let progn_sym = self.cl_sym("PROGN");
                let mut items = Vec::with_capacity(1 + forms.len());
                items.push(progn_sym);
                items.extend(forms);
                Ok(self.vm.heap.list(&items))
            }
            "RETURN" => {
                let expr = self.next_token("RETURN")?;
                let ret_from = self.cl_sym("RETURN-FROM");
                Ok(self.vm.heap.list(&[ret_from, self.block_name, expr]))
            }
            "WHEN" | "UNLESS" | "IF" => {
                let cond = self.next_token(&kw)?;
                let mut then_forms = Vec::new();
                loop {
                    then_forms.push(self.parse_action_clause()?);
                    if self.is_kw_at(self.pos, "AND") {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                let mut else_forms = Vec::new();
                if self.is_kw_at(self.pos, "ELSE") {
                    self.pos += 1;
                    loop {
                        else_forms.push(self.parse_action_clause()?);
                        if self.is_kw_at(self.pos, "AND") {
                            self.pos += 1;
                        } else {
                            break;
                        }
                    }
                }
                if self.is_kw_at(self.pos, "END") {
                    self.pos += 1;
                }
                let it_target = if kw == "UNLESS" {
                    else_forms.first().copied()
                } else {
                    then_forms.first().copied()
                };
                let it_sym_opt = it_target.and_then(|f| {
                    Self::find_symbol_named(self.vm, &[f], "IT")
                });
                let progn_sym = self.cl_sym("PROGN");
                let if_sym = self.cl_sym("IF");
                if let Some(it_sym) = it_sym_opt {
                    let tmp_sym = self.vm.gensym_val("LOOP-IT");
                    let let_sym = self.cl_sym("LET");
                    let sm_sym = self.cl_sym("SYMBOL-MACROLET");
                    let not_sym = self.cl_sym("NOT");
                    let sm_pair = self.vm.heap.list(&[it_sym, tmp_sym]);
                    let sm_binds = self.vm.heap.list(&[sm_pair]);
                    let bind_pair = self.vm.heap.list(&[tmp_sym, cond]);
                    let let_binds = self.vm.heap.list(&[bind_pair]);
                    let wrap_first = |vm: &mut Vm, forms: &[Value]| -> Value {
                        if forms.is_empty() {
                            return Value::NIL;
                        }
                        let wrapped0 = vm.heap.list(&[sm_sym, sm_binds, forms[0]]);
                        let mut list = Vec::with_capacity(1 + forms.len());
                        list.push(progn_sym);
                        list.push(wrapped0);
                        list.extend_from_slice(&forms[1..]);
                        vm.heap.list(&list)
                    };
                    let make_plain = |vm: &mut Vm, forms: &[Value]| -> Value {
                        if forms.is_empty() {
                            return Value::NIL;
                        }
                        let mut list = Vec::with_capacity(1 + forms.len());
                        list.push(progn_sym);
                        list.extend_from_slice(forms);
                        vm.heap.list(&list)
                    };
                    let (test_expr, t_branch, e_branch) = if kw == "UNLESS" {
                        (
                            self.vm.heap.list(&[not_sym, tmp_sym]),
                            make_plain(self.vm, &then_forms),
                            wrap_first(self.vm, &else_forms),
                        )
                    } else {
                        (
                            tmp_sym,
                            wrap_first(self.vm, &then_forms),
                            make_plain(self.vm, &else_forms),
                        )
                    };
                    let if_form = self.vm.heap.list(&[if_sym, test_expr, t_branch, e_branch]);
                    Ok(self.vm.heap.list(&[let_sym, let_binds, if_form]))
                } else {
                    let mut then_list = vec![progn_sym];
                    then_list.extend(then_forms);
                    let then_progn = self.vm.heap.list(&then_list);
                    let mut else_list = vec![progn_sym];
                    else_list.extend(else_forms);
                    let else_progn = if else_list.len() > 1 {
                        self.vm.heap.list(&else_list)
                    } else {
                        Value::NIL
                    };
                    let cond_form = if kw == "UNLESS" {
                        let not_sym = self.cl_sym("NOT");
                        self.vm.heap.list(&[not_sym, cond])
                    } else {
                        cond
                    };
                    Ok(self
                        .vm
                        .heap
                        .list(&[if_sym, cond_form, then_progn, else_progn]))
                }
            }
            "COLLECT" | "COLLECTING" => self.parse_list_acc(ListAccKind::Collect),
            "APPEND" | "APPENDING" => self.parse_list_acc(ListAccKind::Append),
            "NCONC" | "NCONCING" => self.parse_list_acc(ListAccKind::Nconc),
            "SUM" | "SUMMING" => self.parse_num_acc(NumAccKind::Sum),
            "COUNT" | "COUNTING" => self.parse_num_acc(NumAccKind::Count),
            "MAXIMIZE" | "MAXIMIZING" => self.parse_num_acc(NumAccKind::Maximize),
            "MINIMIZE" | "MINIMIZING" => self.parse_num_acc(NumAccKind::Minimize),
            _ => Err(self.vm.make_error(
                "PROGRAM-ERROR",
                &format!("Unsupported LOOP clause keyword: {kw}"),
                kw_tok,
            )),
        }
    }

    fn parse_into_var(&mut self) -> Result<Option<(String, Value)>, ControlSignal> {
        if self.is_kw_at(self.pos, "INTO") {
            self.pos += 1;
            let var_val = self.next_token("INTO variable")?;
            let var_name = var_val
                .as_symbol_raw()
                .map(|raw| self.vm.heap.symbols.name(SymbolId(raw)).to_string())
                .unwrap_or_default();
            Ok(Some((var_name, var_val)))
        } else {
            Ok(None)
        }
    }

    fn parse_list_acc(&mut self, kind: ListAccKind) -> Result<Value, ControlSignal> {
        let expr = self.next_token("list accumulator expression")?;
        let into = self.parse_into_var()?;
        let (key, head_var, explicit_into) = match into {
            Some((name, val)) => (format!("USER:{name}"), val, true),
            None => ("DEFAULT".to_string(), self.vm.gensym_val("ACC"), false),
        };
        if !explicit_into && (self.saw_boolean_ret || self.num_accs.contains_key("DEFAULT")) {
            return Err(self.vm.make_error(
                "PROGRAM-ERROR",
                "Incompatible LOOP accumulation clauses",
                self.form,
            ));
        }
        let (head_var, tail_var, explicit_into) = if let Some(existing) = self.list_accs.get(&key) {
            (existing.head_var, existing.tail_var, existing.explicit_into)
        } else {
            if explicit_into {
                if self.num_accs.contains_key(&key) {
                    return Err(self.vm.make_error(
                        "PROGRAM-ERROR",
                        "Incompatible LOOP INTO accumulation clauses",
                        head_var,
                    ));
                }
                self.record_bound_pattern(head_var)?;
            }
            let tail_var = self.vm.gensym_val("TAIL");
            if explicit_into {
                self.wrappers.push(Wrap::SeqBind(head_var, Value::NIL));
                self.wrappers.push(Wrap::SeqBind(tail_var, Value::NIL));
            } else {
                // Use a dummy sentinel cons so DEFAULT collect/append never needs a per-iteration
                // `(if tail ...)` branch; return `(cdr head_var)` on loop exit.
                let cons_sym = self.cl_sym("CONS");
                let cdr_sym = self.cl_sym("CDR");
                let sentinel = self.vm.heap.list(&[cons_sym, Value::NIL, Value::NIL]);
                self.wrappers.push(Wrap::SeqBind(head_var, sentinel));
                self.wrappers.push(Wrap::SeqBind(tail_var, head_var));
                if self.default_ret.is_none() {
                    self.default_ret = Some(self.vm.heap.list(&[cdr_sym, head_var]));
                }
            }
            self.list_accs.insert(
                key,
                ListAcc {
                    head_var,
                    tail_var,
                    explicit_into,
                },
            );
            (head_var, tail_var, explicit_into)
        };

        let let_sym = self.cl_sym("LET");
        let cons_sym = self.cl_sym("CONS");
        let if_sym = self.cl_sym("IF");
        let setf_sym = self.cl_sym("SETF");
        let cdr_sym = self.cl_sym("CDR");
        let setq_sym = self.cl_sym("SETQ");

        match kind {
            ListAccKind::Collect => {
                let new_cell = self.vm.heap.list(&[cons_sym, expr, Value::NIL]);
                if !explicit_into {
                    let tail_cdr = self.vm.heap.list(&[cdr_sym, tail_var]);
                    let link_tail = self.vm.heap.list(&[setf_sym, tail_cdr, new_cell]);
                    return Ok(self.vm.heap.list(&[setq_sym, tail_var, link_tail]));
                }
                let cell_var = self.vm.gensym_val("CELL");
                let binding = self.single_binding(cell_var, new_cell);
                let tail_cdr = self.vm.heap.list(&[cdr_sym, tail_var]);
                let link_tail = self.vm.heap.list(&[setf_sym, tail_cdr, cell_var]);
                let init_head = self.vm.heap.list(&[setq_sym, head_var, cell_var]);
                let splice = self.vm.heap.list(&[if_sym, tail_var, link_tail, init_head]);
                let adv_tail = self.vm.heap.list(&[setq_sym, tail_var, cell_var]);
                Ok(self
                    .vm
                    .heap
                    .list(&[let_sym, binding, splice, adv_tail, head_var]))
            }
            ListAccKind::Append | ListAccKind::Nconc => {
                let copy_list_sym = self.cl_sym("COPY-LIST");
                let last_sym = self.cl_sym("LAST");
                let when_sym = self.cl_sym("WHEN");
                let seg_var = self.vm.gensym_val("SEG");
                let seg_init = if kind == ListAccKind::Append {
                    self.vm.heap.list(&[copy_list_sym, expr])
                } else {
                    expr
                };
                let binding = self.single_binding(seg_var, seg_init);
                let tail_cdr = self.vm.heap.list(&[cdr_sym, tail_var]);
                let link_tail = self.vm.heap.list(&[setf_sym, tail_cdr, seg_var]);
                let last_seg = self.vm.heap.list(&[last_sym, seg_var]);
                let adv_tail = self.vm.heap.list(&[setq_sym, tail_var, last_seg]);
                if !explicit_into {
                    let body = self.vm.heap.list(&[when_sym, seg_var, link_tail, adv_tail]);
                    return Ok(self.vm.heap.list(&[let_sym, binding, body]));
                }
                let init_head = self.vm.heap.list(&[setq_sym, head_var, seg_var]);
                let splice = self.vm.heap.list(&[if_sym, tail_var, link_tail, init_head]);
                let body = self.vm.heap.list(&[when_sym, seg_var, splice, adv_tail]);
                Ok(self.vm.heap.list(&[let_sym, binding, body, head_var]))
            }
        }
    }

    fn parse_optional_num_type_spec(&mut self) -> Option<Value> {
        if self.pos >= self.tokens.len() {
            return None;
        }
        if self.is_kw_at(self.pos, "OF-TYPE") {
            if self.pos + 1 < self.tokens.len() {
                let ts = self.tokens[self.pos + 1];
                self.pos += 2;
                return Some(ts);
            }
            self.pos += 1;
            return None;
        }
        if matches!(
            self.kw_at(self.pos),
            Some("FIXNUM" | "FLOAT" | "T" | "NIL")
        ) {
            let ts = self.tokens[self.pos];
            self.pos += 1;
            return Some(ts);
        }
        None
    }

    fn parse_num_acc(&mut self, kind: NumAccKind) -> Result<Value, ControlSignal> {
        let expr = self.next_token("numeric accumulator expression")?;
        let into = self.parse_into_var()?;
        let type_spec = self.parse_optional_num_type_spec();
        let (key, acc_var, explicit_into) = match into {
            Some((name, val)) => (format!("USER:{name}"), val, true),
            None => ("DEFAULT".to_string(), self.vm.gensym_val("NACC"), false),
        };
        if !explicit_into && (self.saw_boolean_ret || self.list_accs.contains_key("DEFAULT")) {
            return Err(self.vm.make_error(
                "PROGRAM-ERROR",
                "Incompatible LOOP accumulation clauses",
                self.form,
            ));
        }
        let acc_var = if let Some(&existing) = self.num_accs.get(&key) {
            existing
        } else {
            if explicit_into {
                if self.list_accs.contains_key(&key) {
                    return Err(self.vm.make_error(
                        "PROGRAM-ERROR",
                        "Incompatible LOOP INTO accumulation clauses",
                        acc_var,
                    ));
                }
                self.record_bound_pattern(acc_var)?;
            }
            let init_val = match kind {
                NumAccKind::Sum | NumAccKind::Count => {
                    if let Some(ts) = type_spec {
                        let z_int = Value::from_fixnum(0);
                        let z_f32 = Value::from_f32(0.0);
                        if self.vm.check_typep(z_int, ts).unwrap_or(false) {
                            z_int
                        } else if self.vm.check_typep(z_f32, ts).unwrap_or(false) {
                            z_f32
                        } else {
                            let z_f64 = self.vm.heap.alloc_f64(0.0);
                            if self.vm.check_typep(z_f64, ts).unwrap_or(false) {
                                z_f64
                            } else {
                                z_int
                            }
                        }
                    } else {
                        Value::from_fixnum(0)
                    }
                }
                NumAccKind::Maximize | NumAccKind::Minimize => Value::NIL,
            };
            self.wrappers.push(Wrap::SeqBind(acc_var, init_val));
            if !explicit_into && self.default_ret.is_none() {
                self.default_ret = Some(acc_var);
            }
            self.num_accs.insert(key, acc_var);
            acc_var
        };

        let setq_sym = self.cl_sym("SETQ");
        match kind {
            NumAccKind::Sum => {
                let plus_sym = self.cl_sym("+");
                let sum = self.vm.heap.list(&[plus_sym, acc_var, expr]);
                Ok(self.vm.heap.list(&[setq_sym, acc_var, sum]))
            }
            NumAccKind::Count => {
                let when_sym = self.cl_sym("WHEN");
                let incf_sym = self.cl_sym("INCF");
                let step = self.vm.heap.list(&[incf_sym, acc_var]);
                Ok(self.vm.heap.list(&[when_sym, expr, step]))
            }
            NumAccKind::Maximize | NumAccKind::Minimize => {
                let let_sym = self.cl_sym("LET");
                let cand = self.vm.gensym_val("CAND");
                let binding = self.single_binding(cand, expr);
                let when_sym = self.cl_sym("WHEN");
                let or_sym = self.cl_sym("OR");
                let null_sym = self.cl_sym("NULL");
                let cmp_sym = self.cl_sym(if kind == NumAccKind::Maximize {
                    ">"
                } else {
                    "<"
                });
                let is_null = self.vm.heap.list(&[null_sym, acc_var]);
                let cmp = self.vm.heap.list(&[cmp_sym, cand, acc_var]);
                let cond = self.vm.heap.list(&[or_sym, is_null, cmp]);
                let update = self.vm.heap.list(&[setq_sym, acc_var, cand]);
                let inner = self.vm.heap.list(&[when_sym, cond, update]);
                Ok(self.vm.heap.list(&[let_sym, binding, inner, acc_var]))
            }
        }
    }

    fn collect_pattern_vars(&self, pat: Value, out: &mut Vec<Value>) {
        if let Some(cid) = pat.as_cons() {
            self.collect_pattern_vars(self.vm.heap.conses.car(cid), out);
            self.collect_pattern_vars(self.vm.heap.conses.cdr(cid), out);
        } else if pat.is_symbol() && !pat.is_nil() && pat != Value::T && !out.contains(&pat) {
            out.push(pat);
        }
    }

    fn bind_pattern_vars_to_nil(&mut self, pat: Value) {
        let mut vars = Vec::new();
        self.collect_pattern_vars(pat, &mut vars);
        for var in vars {
            self.wrappers.push(Wrap::SeqBind(var, Value::NIL));
        }
    }

    fn emit_destructure_assign(&mut self, pat: Value, rhs_expr: Value) -> Value {
        if pat.is_nil() || pat == Value::T {
            return rhs_expr;
        }
        if pat.is_symbol() {
            let setq_sym = self.cl_sym("SETQ");
            return self.vm.heap.list(&[setq_sym, pat, rhs_expr]);
        }
        if let Some(cid) = pat.as_cons() {
            let car_pat = self.vm.heap.conses.car(cid);
            let cdr_pat = self.vm.heap.conses.cdr(cid);
            let tmp = self.vm.gensym_val("PAT");
            let let_sym = self.cl_sym("LET");
            let car_sym = self.cl_sym("CAR");
            let cdr_sym = self.cl_sym("CDR");
            let binding = self.single_binding(tmp, rhs_expr);
            let mut body = vec![let_sym, binding];
            if !car_pat.is_nil() && car_pat != Value::T {
                let car_val = self.vm.heap.list(&[car_sym, tmp]);
                body.push(self.emit_destructure_assign(car_pat, car_val));
            }
            if !cdr_pat.is_nil() && cdr_pat != Value::T {
                let cdr_val = self.vm.heap.list(&[cdr_sym, tmp]);
                body.push(self.emit_destructure_assign(cdr_pat, cdr_val));
            }
            return self.vm.heap.list(&body);
        }
        rhs_expr
    }

    fn wrap_pattern_binding(&mut self, pat: Value, init: Value, inner: Value) -> Value {
        if pat.is_symbol() {
            let let_sym = self.cl_sym("LET");
            let binding = self.single_binding(pat, init);
            return self.vm.heap.list(&[let_sym, binding, inner]);
        }
        let mut syms = Vec::new();
        self.collect_pattern_syms(pat, &mut syms);
        let let_sym = self.cl_sym("LET");
        let bindings: Vec<Value> = syms
            .into_iter()
            .map(|s| self.vm.heap.list(&[s, Value::NIL]))
            .collect();
        let blist = self.vm.heap.list(&bindings);
        let assign = self.emit_destructure_assign(pat, init);
        self.vm.heap.list(&[let_sym, blist, assign, inner])
    }

    fn collect_pattern_syms(&self, pat: Value, out: &mut Vec<Value>) {
        if pat.is_nil() {
            return;
        }
        if pat.is_symbol() {
            if !out.contains(&pat) {
                out.push(pat);
            }
            return;
        }
        if let Some(cid) = pat.as_cons() {
            self.collect_pattern_syms(self.vm.heap.conses.car(cid), out);
            self.collect_pattern_syms(self.vm.heap.conses.cdr(cid), out);
        }
    }

    fn find_symbol_named(vm: &Vm, roots: &[Value], target: &str) -> Option<Value> {
        let mut stack: Vec<Value> = roots.to_vec();
        let mut budget = 4096usize;
        while let Some(v) = stack.pop() {
            if let Some(s_raw) = v.as_symbol_raw()
                && vm.heap.symbols.name(SymbolId(s_raw)) == target
            {
                return Some(v);
            }
            if let Some(cid) = v.as_cons() {
                if budget == 0 {
                    return None;
                }
                budget -= 1;
                stack.push(vm.heap.conses.cdr(cid));
                stack.push(vm.heap.conses.car(cid));
            }
        }
        None
    }

    fn form_needs_loop_finish_macrolet(&self, root: Value, lf_sym: Value) -> bool {
        let mut stack = vec![root];
        let mut budget = 4096usize;
        while let Some(v) = stack.pop() {
            if v == lf_sym {
                return true;
            }
            if let Some(cid) = v.as_cons() {
                if budget == 0 {
                    return true;
                }
                budget -= 1;
                let head = self.vm.heap.conses.car(cid);
                let tail = self.vm.heap.conses.cdr(cid);
                if let Some(s_raw) = head.as_symbol_raw() {
                    let entry = self.vm.heap.symbols.get(SymbolId(s_raw));
                    if entry.is_macro && entry.package != self.vm.heap.symbols.cl_pkg {
                        return true;
                    }
                }
                stack.push(tail);
                stack.push(head);
            }
        }
        false
    }

    fn build_expanded(&mut self) -> Result<Value, ControlSignal> {
        let block_sym = self.cl_sym("BLOCK");
        let tagbody_sym = self.cl_sym("TAGBODY");
        let go_sym = self.cl_sym("GO");
        let setq_sym = self.cl_sym("SETQ");
        let ret_from = self.cl_sym("RETURN-FROM");
        let loop_tag = self.vm.gensym_val("LOOP");

        let mut tb_items = Vec::new();
        tb_items.push(tagbody_sym);
        tb_items.extend_from_slice(&self.initially);
        tb_items.push(loop_tag);
        tb_items.extend_from_slice(&self.body_forms);
        if self.first_flag_used {
            tb_items.push(self.vm.heap.list(&[setq_sym, self.first_flag, Value::NIL]));
        }
        tb_items.push(self.vm.heap.list(&[go_sym, loop_tag]));
        tb_items.push(self.end_tag);
        tb_items.extend_from_slice(&self.finally);
        let ret_val = self.default_ret.unwrap_or(Value::NIL);
        tb_items.push(self.vm.heap.list(&[ret_from, self.block_name, ret_val]));

        let tb_form = self.vm.heap.list(&tb_items);
        let lf_sym = self.cl_sym("LOOP-FINISH");
        let mut inner = if self.form_needs_loop_finish_macrolet(tb_form, lf_sym) {
            let macrolet_sym = self.cl_sym("MACROLET");
            let quote_sym = self.cl_sym("QUOTE");
            let go_end_form = self.vm.heap.list(&[go_sym, self.end_tag]);
            let quoted_go = self.vm.heap.list(&[quote_sym, go_end_form]);
            let lf_clause = self.vm.heap.list(&[lf_sym, Value::NIL, quoted_go]);
            let lf_bindings = self.vm.heap.list(&[lf_clause]);
            self.vm.heap.list(&[macrolet_sym, lf_bindings, tb_form])
        } else {
            tb_form
        };
        let wrappers = std::mem::take(&mut self.wrappers);
        for wrap in wrappers.into_iter().rev() {
            match wrap {
                Wrap::SeqBind(pat, init) => {
                    inner = self.wrap_pattern_binding(pat, init, inner);
                }
                Wrap::ParBind(pairs) => {
                    if pairs.iter().all(|(pat, _)| pat.is_symbol()) {
                        let let_sym = self.cl_sym("LET");
                        let bindings_vec: Vec<Value> = pairs
                            .iter()
                            .map(|&(pat, init)| self.vm.heap.list(&[pat, init]))
                            .collect();
                        let bindings = self.vm.heap.list(&bindings_vec);
                        inner = self.vm.heap.list(&[let_sym, bindings, inner]);
                    } else {
                        let temps: Vec<Value> =
                            pairs.iter().map(|_| self.vm.gensym_val("PAR")).collect();
                        for (&(pat, _), &tmp) in pairs.iter().zip(&temps).rev() {
                            inner = self.wrap_pattern_binding(pat, tmp, inner);
                        }
                        let let_sym = self.cl_sym("LET");
                        let tbinds: Vec<Value> = temps
                            .iter()
                            .zip(&pairs)
                            .map(|(&tmp, &(_, init))| self.vm.heap.list(&[tmp, init]))
                            .collect();
                        let bindings = self.vm.heap.list(&tbinds);
                        inner = self.vm.heap.list(&[let_sym, bindings, inner]);
                    }
                }
            }
        }
        if self.first_flag_used {
            let let_sym = self.cl_sym("LET");
            let first_bind = self.single_binding(self.first_flag, Value::T);
            inner = self.vm.heap.list(&[let_sym, first_bind, inner]);
        }

        Ok(self.vm.heap.list(&[block_sym, self.block_name, inner]))
    }
}
