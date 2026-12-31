//! Native Safe-Rust Intrinsics for Popular Common Lisp Ecosystem Packages.
//!
//! Pre-registers `ALEXANDRIA`, `CL-PPCRE`, `CL-WHO`, `FLEXI-STREAMS`, `CL-FAD`,
//! `SPLIT-SEQUENCE`, and `SERAPEUM` with exact Common Lisp / package semantics,
//! executing directly on native compiled Rust machine code with zero `unsafe`.

use crate::{ControlSignal, LexicalEnv, NativeClosure, Vm};
use rucl_core::{PackageId, SpecializedVector, SymbolId, Value};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

/// Small-buffer stack container for `Value`s that avoids heap allocation up to `N` items.
enum StackVals<const N: usize> {
    Inline { buf: [Value; N], len: usize },
    Heap(Vec<Value>),
}

impl<const N: usize> StackVals<N> {
    #[inline]
    fn new() -> Self {
        Self::Inline {
            buf: [Value::NIL; N],
            len: 0,
        }
    }

    #[inline]
    fn push(&mut self, v: Value) {
        match self {
            Self::Inline { buf, len } => {
                if *len < N {
                    buf[*len] = v;
                    *len += 1;
                } else {
                    let mut vec = Vec::with_capacity(N * 2);
                    vec.extend_from_slice(&buf[..*len]);
                    vec.push(v);
                    *self = Self::Heap(vec);
                }
            }
            Self::Heap(vec) => vec.push(v),
        }
    }

    #[inline]
    fn pop(&mut self) -> Option<Value> {
        match self {
            Self::Inline { buf, len } => {
                if *len == 0 {
                    None
                } else {
                    *len -= 1;
                    Some(buf[*len])
                }
            }
            Self::Heap(vec) => vec.pop(),
        }
    }

    #[inline]
    fn is_empty(&self) -> bool {
        match self {
            Self::Inline { len, .. } => *len == 0,
            Self::Heap(vec) => vec.is_empty(),
        }
    }

    #[inline]
    fn clear(&mut self) {
        match self {
            Self::Inline { len, .. } => *len = 0,
            Self::Heap(vec) => vec.clear(),
        }
    }

    #[inline]
    fn as_slice(&self) -> &[Value] {
        match self {
            Self::Inline { buf, len } => &buf[..*len],
            Self::Heap(vec) => vec.as_slice(),
        }
    }
}

/// Small-buffer stack string builder that avoids heap allocation up to `N` bytes.
enum StackBytes<const N: usize> {
    Inline { buf: [u8; N], len: usize },
    Heap(String),
}

impl<const N: usize> StackBytes<N> {
    #[inline]
    fn new() -> Self {
        Self::Inline {
            buf: [0; N],
            len: 0,
        }
    }

    #[inline]
    fn push_str(&mut self, s: &str) {
        match self {
            Self::Inline { buf, len } => {
                let bytes = s.as_bytes();
                if *len + bytes.len() <= N {
                    buf[*len..*len + bytes.len()].copy_from_slice(bytes);
                    *len += bytes.len();
                } else {
                    let mut out = String::with_capacity((*len + bytes.len()).max(N * 2));
                    // Safe because we only ever pushed valid UTF-8 slices.
                    if let Ok(prefix) = std::str::from_utf8(&buf[..*len]) {
                        out.push_str(prefix);
                    }
                    out.push_str(s);
                    *self = Self::Heap(out);
                }
            }
            Self::Heap(out) => out.push_str(s),
        }
    }

    #[inline]
    fn as_str(&self) -> &str {
        match self {
            Self::Inline { buf, len } => std::str::from_utf8(&buf[..*len]).unwrap_or(""),
            Self::Heap(out) => out.as_str(),
        }
    }
}

impl Vm {
    /// Register native safe-Rust implementations for high-volume Common Lisp ecosystem packages
    /// and mark those packages so Lisp `DEFUN` forms preserve native `kind == 1` intrinsics.
    pub(crate) fn register_ecosystem_intrinsics(&mut self) {
        let cl = self.heap.symbols.cl_pkg;
        let specs: [(&str, &[&str]); 11] = [
            ("ALEXANDRIA", &["ALEX"]),
            ("CL-PPCRE", &["PPCRE"]),
            ("CL-WHO", &["WHO"]),
            ("FLEXI-STREAMS", &["FLEX"]),
            ("CL-FAD", &["FAD"]),
            ("SPLIT-SEQUENCE", &[]),
            ("SERAPEUM", &[]),
            ("CL-BASE64", &["BASE64"]),
            ("ORG.MAPCAR.PARSE-NUMBER", &["PARSE-NUMBER"]),
            ("CL-UTILITIES", &[]),
            ("GRAPH-DB", &["GEOHASH"]),
        ];
        for (name, nicks) in specs {
            let pkg_id: PackageId = self.heap.symbols.make_package(name, nicks, &[cl]);
            if !self.accelerated_pkgs.contains(&pkg_id) {
                self.accelerated_pkgs.push(pkg_id);
            }
        }

        self.register_alexandria_intrinsics();
        self.register_ppcre_intrinsics();
        self.register_who_flex_fad_intrinsics();
        self.register_split_serapeum_intrinsics();
        self.register_cl_base64_intrinsics();
        self.register_parse_number_intrinsics();
        self.register_cl_utilities_intrinsics();
        self.register_geohash_intrinsics();
    }

    fn register_alexandria_intrinsics(&mut self) {
        if let Some(alex_pkg) = self.heap.symbols.find_package("ALEXANDRIA") {
            let dc = self.heap.symbols.intern_in(alex_pkg, "DEFINE-CONSTANT");
            self.heap.symbols.export(alex_pkg, dc);
        }
        self.def_builtin_in_pkg("ALEXANDRIA", "CURRY", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "CURRY requires a function",
                    Value::NIL,
                ));
            }
            let func = vm.resolve_callable(args[0])?;
            let nc = if args.len() == 2 {
                NativeClosure::Curry1 { func, arg: args[1] }
            } else {
                NativeClosure::Curry {
                    func,
                    fixed: std::rc::Rc::from(&args[1..]),
                }
            };
            Ok(vm.alloc_native_closure(nc))
        });

        self.def_builtin_in_pkg("ALEXANDRIA", "RCURRY", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "RCURRY requires a function",
                    Value::NIL,
                ));
            }
            let func = vm.resolve_callable(args[0])?;
            let nc = if args.len() == 2 {
                NativeClosure::RCurry1 { func, arg: args[1] }
            } else {
                NativeClosure::RCurry {
                    func,
                    fixed: std::rc::Rc::from(&args[1..]),
                }
            };
            Ok(vm.alloc_native_closure(nc))
        });

        self.def_builtin_in_pkg("ALEXANDRIA", "COMPOSE", |vm, args| {
            if args.is_empty() {
                let id_sym = SymbolId(
                    vm.heap
                        .symbols
                        .intern_cl("IDENTITY")
                        .as_symbol_raw()
                        .unwrap(),
                );
                return Ok(vm.heap.symbols.get(id_sym).function);
            }
            if args.len() == 1 {
                return vm.resolve_callable(args[0]);
            }
            if args.len() == 2 {
                let outer = vm.resolve_callable(args[0])?;
                let inner = vm.resolve_callable(args[1])?;
                return Ok(vm.alloc_native_closure(NativeClosure::Compose2 { outer, inner }));
            }
            let mut funcs = Vec::with_capacity(args.len());
            for &f in args {
                funcs.push(vm.resolve_callable(f)?);
            }
            Ok(vm.alloc_native_closure(NativeClosure::Compose {
                funcs: funcs.into(),
            }))
        });

        self.def_builtin_in_pkg("ALEXANDRIA", "CONJOIN", |vm, args| {
            make_pred_combinator(vm, args, true)
        });
        self.def_builtin_in_pkg("ALEXANDRIA", "DISJOIN", |vm, args| {
            make_pred_combinator(vm, args, false)
        });

        self.flatten_builtin_idx = self.builtins.len() as u32;
        self.def_builtin_in_pkg("ALEXANDRIA", "FLATTEN", |vm, args| {
            let tree = args.first().copied().unwrap_or(Value::NIL);
            if tree.is_nil() {
                return Ok(Value::NIL);
            }
            let mut acc = Value::NIL;
            let mut stack = StackVals::<16>::new();
            stack.push(tree);
            while let Some(cur) = stack.pop() {
                if let Some(cid) = cur.as_cons() {
                    let car = vm.heap.conses.car(cid);
                    let cdr = vm.heap.conses.cdr(cid);
                    if !car.is_nil() {
                        stack.push(car);
                    }
                    if !cdr.is_nil() {
                        stack.push(cdr);
                    }
                } else {
                    acc = vm.heap.conses.cons(cur, acc);
                }
            }
            Ok(acc)
        });

        self.def_builtin_in_pkg("ALEXANDRIA", "IOTA", |vm, args| {
            let n = args
                .first()
                .and_then(|v| v.as_fixnum())
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "IOTA expects integer N", args[0]))?;
            if n <= 0 {
                return Ok(Value::NIL);
            }
            let start = lookup_kw(vm, &args[1..], "START").unwrap_or(Value::from_fixnum(0));
            let step = lookup_kw(vm, &args[1..], "STEP").unwrap_or(Value::from_fixnum(1));

            let count = n as usize;
            if let (Some(s), Some(st)) = (start.as_fixnum(), step.as_fixnum())
                && st
                    .checked_mul(n - 1)
                    .and_then(|d| s.checked_add(d))
                    .is_some_and(|end| (-(1_i64 << 59)..(1_i64 << 59)).contains(&end))
            {
                let mut acc = Value::NIL;
                let mut cur_val = s + st * (n - 1);
                for _ in 0..count {
                    acc = vm.heap.cons(Value::from_fixnum(cur_val), acc);
                    cur_val -= st;
                }
                return Ok(acc);
            }

            let mut items = Vec::with_capacity(count);
            let mut cur = start;
            for i in 0..count {
                items.push(cur);
                if i + 1 < count {
                    cur = vm.num_add(cur, step)?;
                }
            }
            Ok(vm.heap.list(&items))
        });

        self.def_builtin_in_pkg("ALEXANDRIA", "LASTCAR", |vm, args| {
            let mut cur = args.first().copied().unwrap_or(Value::NIL);
            if cur.is_nil() {
                return Ok(Value::NIL);
            }
            let Some(mut last_cid) = cur.as_cons() else {
                return Err(vm.make_error("TYPE-ERROR", "LASTCAR expects a list", cur));
            };
            while let Some(next_cid) = vm.heap.conses.cdr(last_cid).as_cons() {
                last_cid = next_cid;
                cur = vm.heap.conses.cdr(last_cid);
                let _ = cur;
            }
            Ok(vm.heap.conses.car(last_cid))
        });

        self.def_builtin_in_pkg("ALEXANDRIA", "MAPPEND", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAPPEND requires function and at least 1 list",
                    Value::NIL,
                ));
            }
            let fn_val = vm.resolve_callable(args[0])?;
            let mut out = StackVals::<16>::new();

            if args.len() == 2 {
                let mut cur = args[1];
                while let Some(cid) = cur.as_cons() {
                    let elem = vm.heap.conses.car(cid);
                    let next = vm.heap.conses.cdr(cid);
                    let mut piece = vm.call_function_fast(fn_val, &[elem])?;
                    while let Some(pcid) = piece.as_cons() {
                        out.push(vm.heap.conses.car(pcid));
                        piece = vm.heap.conses.cdr(pcid);
                    }
                    cur = next;
                }
                if !cur.is_nil() {
                    return Err(vm.make_error("TYPE-ERROR", "Expected proper list", args[1]));
                }
            } else {
                let mut cursors: Vec<Value> = args[1..].to_vec();
                let mut call_args = Vec::with_capacity(cursors.len());
                loop {
                    call_args.clear();
                    for cur in &mut cursors {
                        let Some(cid) = cur.as_cons() else {
                            return Ok(vm.heap.list(out.as_slice()));
                        };
                        call_args.push(vm.heap.conses.car(cid));
                        *cur = vm.heap.conses.cdr(cid);
                    }
                    let mut piece = vm.call_function_fast(fn_val, &call_args)?;
                    while let Some(cid) = piece.as_cons() {
                        out.push(vm.heap.conses.car(cid));
                        piece = vm.heap.conses.cdr(cid);
                    }
                }
            }
            Ok(vm.heap.list(out.as_slice()))
        });

        self.alist_hash_table_builtin_idx = self.builtins.len() as u32;
        self.def_builtin_in_pkg("ALEXANDRIA", "ALIST-HASH-TABLE", |vm, args| {
            let alist = args.first().copied().unwrap_or(Value::NIL);
            let ht = vm.heap.alloc_hash_table();
            let ht_id = vm.heap.hash_table_id(ht).unwrap();
            let mut cur = alist;
            let mut steps = 0usize;
            while let Some(cid) = cur.as_cons() {
                let entry = vm.heap.conses.car(cid);
                if let Some(ecid) = entry.as_cons() {
                    let key = vm.heap.conses.car(ecid);
                    let val = vm.heap.conses.cdr(ecid);
                    vm.heap.hash_table_insert_if_absent(ht_id, key, val);
                }
                cur = vm.heap.conses.cdr(cid);
                steps += 1;
                if steps > 1_000_000 {
                    return Err(vm.make_error(
                        "TYPE-ERROR",
                        "Circular list in ALIST-HASH-TABLE",
                        alist,
                    ));
                }
            }
            if !cur.is_nil() {
                return Err(vm.make_error("TYPE-ERROR", "Expected proper list", alist));
            }
            Ok(ht)
        });

        self.def_builtin_in_pkg("ALEXANDRIA", "HASH-TABLE-ALIST", |vm, args| {
            let ht = args.first().copied().unwrap_or(Value::NIL);
            let Some(ht_id) = vm.heap.hash_table_id(ht) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected HASH-TABLE", ht));
            };
            let mut acc = Value::NIL;
            for (k, v) in vm.heap.hash_tables[ht_id].iter() {
                let pair = vm.heap.conses.cons(k, v);
                acc = vm.heap.conses.cons(pair, acc);
            }
            Ok(acc)
        });

        self.def_builtin_in_pkg("ALEXANDRIA", "CLAMP", |vm, args| {
            if args.len() != 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "CLAMP requires (number min max)",
                    Value::NIL,
                ));
            }
            let (n, lo, hi) = (args[0], args[1], args[2]);
            if let (Some(fn_), Some(flo), Some(fhi)) =
                (n.as_fixnum(), lo.as_fixnum(), hi.as_fixnum())
            {
                return Ok(Value::from_fixnum(fn_.clamp(flo, fhi)));
            }
            if num_cmp_fast(vm, n, lo)? == Ordering::Less {
                Ok(lo)
            } else if num_cmp_fast(vm, n, hi)? == Ordering::Greater {
                Ok(hi)
            } else {
                Ok(n)
            }
        });

        self.def_builtin_in_pkg("ALEXANDRIA", "FACTORIAL", |vm, args| {
            let n = args
                .first()
                .and_then(|v| v.as_fixnum())
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "FACTORIAL expects integer", args[0]))?;
            if n < 0 {
                return Err(vm.make_error("ARITHMETIC-ERROR", "Negative factorial", args[0]));
            }
            let mut acc: i128 = 1;
            for i in 2..=n as i128 {
                acc = acc.checked_mul(i).ok_or_else(|| {
                    vm.make_error("ARITHMETIC-ERROR", "Factorial overflow", args[0])
                })?;
            }
            Ok(int128_to_value(vm, acc))
        });

        self.def_builtin_in_pkg("ALEXANDRIA", "BINOMIAL-COEFFICIENT", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "BINOMIAL-COEFFICIENT expects (n k)",
                    Value::NIL,
                ));
            }
            let n = args[0]
                .as_fixnum()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected integer N", args[0]))?;
            let k = args[1]
                .as_fixnum()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected integer K", args[1]))?;
            if k < 0 || k > n {
                return Ok(Value::from_fixnum(0));
            }
            let k = k.min(n - k) as i128;
            let n128 = n as i128;
            let mut acc: i128 = 1;
            for i in 0..k {
                acc = (acc * (n128 - i)) / (i + 1);
            }
            Ok(int128_to_value(vm, acc))
        });

        self.def_builtin_in_pkg("ALEXANDRIA", "MEAN", |vm, args| {
            let seq = args.first().copied().unwrap_or(Value::NIL);
            if seq.is_cons() || seq.is_nil() {
                let mut cur = seq;
                let mut fix_sum: i64 = 0;
                let mut count: i64 = 0;
                let mut all_fix = true;
                let mut sum_val = Value::from_fixnum(0);
                while let Some(cid) = cur.as_cons() {
                    let v = vm.heap.conses.car(cid);
                    cur = vm.heap.conses.cdr(cid);
                    count += 1;
                    if all_fix {
                        if let Some(f) = v.as_fixnum()
                            && let Some(next) = fix_sum.checked_add(f)
                            && (-(1_i64 << 59)..(1_i64 << 59)).contains(&next)
                        {
                            fix_sum = next;
                        } else {
                            all_fix = false;
                            sum_val = if count == 1 {
                                v
                            } else {
                                vm.num_add(Value::from_fixnum(fix_sum), v)?
                            };
                        }
                    } else {
                        sum_val = vm.num_add(sum_val, v)?;
                    }
                }
                if !cur.is_nil() {
                    return Err(vm.make_error("TYPE-ERROR", "Expected proper list", seq));
                }
                if count == 0 {
                    return Err(vm.make_error("DIVISION-BY-ZERO", "MEAN of empty sequence", seq));
                }
                if all_fix {
                    if fix_sum % count == 0 {
                        return Ok(Value::from_fixnum(fix_sum / count));
                    }
                    sum_val = Value::from_fixnum(fix_sum);
                }
                return vm.num_div(sum_val, Value::from_fixnum(count));
            }
            let mut elems = Vec::new();
            collect_seq_values(vm, seq, &mut elems)?;
            if elems.is_empty() {
                return Err(vm.make_error("DIVISION-BY-ZERO", "MEAN of empty sequence", seq));
            }
            let mut total = elems[0];
            for &v in &elems[1..] {
                total = vm.num_add(total, v)?;
            }
            vm.num_div(total, Value::from_fixnum(elems.len() as i64))
        });
    }

    fn register_ppcre_intrinsics(&mut self) {
        enum CompiledOrFn {
            Regex(Rc<CompiledRegex>),
            Fn(Value),
        }

        fn resolve_scanner(vm: &Vm, val: Value) -> Result<CompiledOrFn, ControlSignal> {
            if val.as_function().is_some() {
                Ok(CompiledOrFn::Fn(val))
            } else {
                Ok(CompiledOrFn::Regex(compile_cached_regex_val(vm, val)?))
            }
        }

        fn invoke_fn_scanner(
            vm: &mut Vm,
            scanner: Value,
            target_val: Value,
            start: usize,
            end: usize,
        ) -> Result<Option<RegexMatch>, ControlSignal> {
            let mut env = LexicalEnv::new();
            let ms_val = vm.apply_function(
                scanner,
                &[
                    target_val,
                    Value::from_fixnum(start as i64),
                    Value::from_fixnum(end as i64),
                ],
                &mut env,
            )?;
            if ms_val.is_nil() {
                return Ok(None);
            }
            let ms = ms_val.as_fixnum().unwrap_or(0).max(0) as usize;
            let me = vm
                .multiple_values
                .get(1)
                .and_then(|v| v.as_fixnum())
                .unwrap_or(ms as i64)
                .max(0) as usize;
            let rs_vals = vm
                .multiple_values
                .get(2)
                .copied()
                .filter(|v| !v.is_nil())
                .map(|v| vm.sequence_elements(v))
                .transpose()?
                .unwrap_or_default();
            let re_vals = vm
                .multiple_values
                .get(3)
                .copied()
                .filter(|v| !v.is_nil())
                .map(|v| vm.sequence_elements(v))
                .transpose()?
                .unwrap_or_default();
            let mut captures = Vec::with_capacity(rs_vals.len());
            for (sv, ev) in rs_vals.into_iter().zip(re_vals) {
                let a = sv.as_fixnum().map(|n| n.max(0) as usize);
                let b = ev.as_fixnum().map(|n| n.max(0) as usize);
                captures.push((a, b));
            }
            Ok(Some(RegexMatch {
                start: ms,
                end: me,
                captures,
            }))
        }

        fn build_reg_vecs(vm: &mut Vm, caps: &[(Option<usize>, Option<usize>)]) -> (Value, Value) {
            let mut rs = Vec::with_capacity(caps.len());
            let mut re = Vec::with_capacity(caps.len());
            for &(cs, ce) in caps {
                rs.push(cs.map_or(Value::NIL, |v| Value::from_fixnum(v as i64)));
                re.push(ce.map_or(Value::NIL, |v| Value::from_fixnum(v as i64)));
            }
            (vm.heap.alloc_vector(rs), vm.heap.alloc_vector(re))
        }

        fn apply_preserve_case(matched: &str, rep: &str) -> String {
            let mut saw_alpha = false;
            let mut all_upper = true;
            let mut first_upper = false;
            let mut rest_upper = false;
            for ch in matched.chars().filter(|c| c.is_alphabetic()) {
                let up = ch.is_uppercase();
                if !saw_alpha {
                    saw_alpha = true;
                    first_upper = up;
                    all_upper = up;
                } else {
                    if !up {
                        all_upper = false;
                    }
                    if up {
                        rest_upper = true;
                    }
                }
            }
            if !saw_alpha {
                return rep.to_string();
            }
            let alpha_count = matched.chars().filter(|c| c.is_alphabetic()).count();
            if all_upper && alpha_count > 1 {
                rep.to_uppercase()
            } else if first_upper && !rest_upper {
                let mut out = String::with_capacity(rep.len());
                let mut done = false;
                for ch in rep.chars() {
                    if !done && ch.is_alphabetic() {
                        for u in ch.to_uppercase() {
                            out.push(u);
                        }
                        done = true;
                    } else {
                        for l in ch.to_lowercase() {
                            out.push(l);
                        }
                    }
                }
                out
            } else {
                rep.to_string()
            }
        }

        struct RepMatch<'a> {
            simple_calls: bool,
            preserve_case: bool,
            target_val: Value,
            start: usize,
            end: usize,
            ms: usize,
            me: usize,
            caps: &'a [(Option<usize>, Option<usize>)],
        }

        fn eval_rep_callable<T: RegexText + ?Sized>(
            vm: &mut Vm,
            callable: Value,
            ctx: &RepMatch<'_>,
            text: &T,
            env: &mut LexicalEnv,
        ) -> Result<String, ControlSignal> {
            let fn_val = vm.resolve_callable(callable)?;
            let call_args: Vec<Value> = if ctx.simple_calls {
                let mut args = Vec::with_capacity(1 + ctx.caps.len());
                let mut m_buf = String::new();
                text.push_range(ctx.ms, ctx.me, &mut m_buf);
                args.push(vm.heap.alloc_str(&m_buf));
                for &(cs, ce) in ctx.caps {
                    if let (Some(a), Some(b)) = (cs, ce) {
                        let mut r_buf = String::new();
                        text.push_range(a, b, &mut r_buf);
                        args.push(vm.heap.alloc_str(&r_buf));
                    } else {
                        args.push(Value::NIL);
                    }
                }
                args
            } else {
                let (rs_vec, re_vec) = build_reg_vecs(vm, ctx.caps);
                vec![
                    ctx.target_val,
                    Value::from_fixnum(ctx.start as i64),
                    Value::from_fixnum(ctx.end as i64),
                    Value::from_fixnum(ctx.ms as i64),
                    Value::from_fixnum(ctx.me as i64),
                    rs_vec,
                    re_vec,
                ]
            };
            let res = vm.apply_function(fn_val, &call_args, env)?;
            Ok(vm.heap.get_str(res).unwrap_or_else(|| vm.heap.princ(res)))
        }

        fn eval_rep_item<T: RegexText + ?Sized>(
            vm: &mut Vm,
            rep_arg: Value,
            ctx: &RepMatch<'_>,
            text: &T,
            env: &mut LexicalEnv,
        ) -> Result<String, ControlSignal> {
            let mut expanded = String::new();
            if let Some(tpl) = vm.heap.get_str(rep_arg) {
                expand_replacement_template(&tpl, text, ctx.ms, ctx.me, ctx.caps, &mut expanded);
            } else if rep_arg.is_cons() {
                let parts = vm
                    .heap
                    .list_to_vec(rep_arg)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, rep_arg))?;
                for part in parts {
                    if let Some(s) = vm.heap.get_str(part) {
                        expand_replacement_template(
                            &s,
                            text,
                            ctx.ms,
                            ctx.me,
                            ctx.caps,
                            &mut expanded,
                        );
                    } else if let Some(n) = part.as_fixnum() {
                        if let Some((Some(a), Some(b))) = ctx.caps.get(n.max(0) as usize).copied() {
                            text.push_range(a, b, &mut expanded);
                        }
                    } else if let Some(sym_raw) = part.as_symbol_raw()
                        && vm.heap.symbols.get(SymbolId(sym_raw)).package
                            == vm.heap.symbols.keyword_pkg
                    {
                        match vm.heap.symbols.name(SymbolId(sym_raw)) {
                            "MATCH" => text.push_range(ctx.ms, ctx.me, &mut expanded),
                            "BEFORE-MATCH" => text.push_range(ctx.start, ctx.ms, &mut expanded),
                            "AFTER-MATCH" => text.push_range(ctx.me, ctx.end, &mut expanded),
                            _ => {}
                        }
                    } else {
                        let s = eval_rep_callable(vm, part, ctx, text, env)?;
                        expanded.push_str(&s);
                    }
                }
            } else {
                expanded = eval_rep_callable(vm, rep_arg, ctx, text, env)?;
            }
            if ctx.preserve_case {
                let mut matched = String::new();
                text.push_range(ctx.ms, ctx.me, &mut matched);
                Ok(apply_preserve_case(&matched, &expanded))
            } else {
                Ok(expanded)
            }
        }

        self.def_builtin_in_pkg("CL-PPCRE", "CREATE-SCANNER", |vm, args| {
            let Some(&first) = args.first() else {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "CREATE-SCANNER requires a regex",
                    Value::NIL,
                ));
            };
            if first.as_function().is_some() {
                return Ok(first);
            }
            if let Some(pat) = vm.heap.get_str(first) {
                let case_insensitive = lookup_kw(vm, &args[1..], "CASE-INSENSITIVE-MODE")
                    .is_some_and(Value::is_truthy);
                let final_pat = if case_insensitive && !pat.starts_with("(?i)") {
                    format!("(?i){pat}")
                } else {
                    pat
                };
                compile_cached_regex(&final_pat)
                    .map_err(|m| vm.make_error("SIMPLE-ERROR", &m, first))?;
                return Ok(if case_insensitive {
                    vm.heap.alloc_str(&final_pat)
                } else {
                    first
                });
            }
            Ok(first)
        });

        type ScanHit<'a> = (usize, usize, &'a [(Option<usize>, Option<usize>)]);

        fn emit_scan_mv(vm: &mut Vm, hit: Option<ScanHit<'_>>) -> Value {
            let Some((ms, me, caps)) = hit else {
                vm.multiple_values.clear();
                return Value::NIL;
            };
            let (rs_vec, re_vec) = build_reg_vecs(vm, caps);
            let sv = Value::from_fixnum(ms as i64);
            let ev = Value::from_fixnum(me as i64);
            vm.multiple_values.clear();
            vm.multiple_values
                .extend_from_slice(&[sv, ev, rs_vec, re_vec]);
            sv
        }

        self.def_builtin_in_pkg("CL-PPCRE", "SCAN", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SCAN requires (regex target)",
                    Value::NIL,
                ));
            }
            let scanner = resolve_scanner(vm, args[0])?;
            match scanner {
                CompiledOrFn::Regex(regex) if regex.num_captures <= 16 => {
                    let res = with_str_arg(vm, args[1], |target| {
                        let mut caps = [(None, None); 16];
                        let n = regex.num_captures;
                        let hit = if target.is_ascii() {
                            let (start, end) = parse_start_end(vm, &args[2..], target.len())?;
                            regex.find_into_slice(
                                &AsciiSlice(target.as_bytes()),
                                start,
                                end,
                                &mut caps[..n],
                            )
                        } else {
                            let chars: Vec<char> = target.chars().collect();
                            let (start, end) = parse_start_end(vm, &args[2..], chars.len())?;
                            regex.find_into_slice(&CharSlice(&chars), start, end, &mut caps[..n])
                        };
                        Ok(hit.map(|(ms, me)| (ms, me, caps, n)))
                    })??;
                    Ok(emit_scan_mv(
                        vm,
                        res.as_ref()
                            .map(|(ms, me, caps, n)| (*ms, *me, &caps[..*n])),
                    ))
                }
                CompiledOrFn::Regex(regex) => {
                    let found = with_str_arg(vm, args[1], |target| {
                        let char_len = if target.is_ascii() {
                            target.len()
                        } else {
                            target.chars().count()
                        };
                        let (start, end) = parse_start_end(vm, &args[2..], char_len)?;
                        Ok(regex.find_in(target, start, end))
                    })??;
                    Ok(emit_scan_mv(
                        vm,
                        found
                            .as_ref()
                            .map(|m| (m.start, m.end, m.captures.as_slice())),
                    ))
                }
                CompiledOrFn::Fn(fn_val) => {
                    let char_len = with_str_arg(vm, args[1], |target| target.chars().count())?;
                    let (start, end) = parse_start_end(vm, &args[2..], char_len)?;
                    let found = invoke_fn_scanner(vm, fn_val, args[1], start, end)?;
                    Ok(emit_scan_mv(
                        vm,
                        found
                            .as_ref()
                            .map(|m| (m.start, m.end, m.captures.as_slice())),
                    ))
                }
            }
        });

        // Independent, non-shadowing native safe-Rust regex package (`RUCL-REGEX`).
        // Remains untouched even when Quicklisp's `cl-ppcre` system is loaded.
        self.def_builtin_in_pkg("RUCL-REGEX", "COMPILE", |vm, args| {
            let Some(&first) = args.first() else {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "RUCL-REGEX:COMPILE requires a pattern string",
                    Value::NIL,
                ));
            };
            let pat = vm.heap.get_str(first).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "Expected pattern string", first)
            })?;
            let ci = lookup_kw(vm, &args[1..], "CASE-INSENSITIVE").is_some_and(Value::is_truthy);
            let final_pat = if ci && !pat.starts_with("(?i)") {
                format!("(?i){pat}")
            } else {
                pat
            };
            compile_cached_regex(&final_pat)
                .map_err(|m| vm.make_error("SIMPLE-ERROR", &m, first))?;
            Ok(if ci {
                vm.heap.alloc_str(&final_pat)
            } else {
                first
            })
        });

        self.rucl_regex_match_p_builtin_idx = self.builtins.len() as u32;
        self.def_builtin_in_pkg("RUCL-REGEX", "MATCH-P", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "RUCL-REGEX:MATCH-P requires (regex target)",
                    Value::NIL,
                ));
            }
            let CompiledOrFn::Regex(regex) = resolve_scanner(vm, args[0])? else {
                return Err(vm.make_error("TYPE-ERROR", "Expected regex pattern", args[0]));
            };
            let matched = with_str_arg(vm, args[1], |target| {
                if target.is_ascii() {
                    let (start, end) = parse_start_end(vm, &args[2..], target.len())?;
                    let mut caps = [(None, None); 16];
                    let n = regex.num_captures.min(16);
                    Ok(regex
                        .find_into_slice(&AsciiSlice(target.as_bytes()), start, end, &mut caps[..n])
                        .is_some())
                } else {
                    let chars: Vec<char> = target.chars().collect();
                    let (start, end) = parse_start_end(vm, &args[2..], chars.len())?;
                    let mut caps = [(None, None); 16];
                    let n = regex.num_captures.min(16);
                    Ok(regex
                        .find_into_slice(&CharSlice(&chars), start, end, &mut caps[..n])
                        .is_some())
                }
            })??;
            Ok(if matched { Value::T } else { Value::NIL })
        });

        // Parallel multi-core regex match counter using `Send + Sync` `CompiledRegexJit`.
        // Splits immutable byte slices across OS threads via `std::thread::scope` (zero locks).
        self.def_builtin_in_pkg("RUCL-REGEX", "COUNT-MATCHES-PAR", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "RUCL-REGEX:COUNT-MATCHES-PAR requires (regex lines-vector-or-string &optional threads)",
                    Value::NIL,
                ));
            }
            let CompiledOrFn::Regex(regex) = resolve_scanner(vm, args[0])? else {
                return Err(vm.make_error("TYPE-ERROR", "Expected regex pattern", args[0]));
            };
            let max_threads =
                std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
            let requested = args
                .get(2)
                .and_then(|v| v.as_fixnum())
                .map_or(max_threads, |n| n.max(1) as usize);

            // Zero-copy path: if `args[1]` is a single newline-delimited ASCII string, split
            // `&[u8]` slices directly across threads with zero String cloning!
            if vm.heap.is_str(args[1]) {
                let Some(ref jit) = regex.native_jit else {
                    let total = with_str_arg(vm, args[1], |buf| {
                        let mut caps = [(None, None); 16];
                        let ncap = regex.num_captures.min(16);
                        buf.lines()
                            .filter(|line| {
                                if line.is_ascii() {
                                    regex
                                        .find_into_slice(
                                            &AsciiSlice(line.as_bytes()),
                                            0,
                                            line.len(),
                                            &mut caps[..ncap],
                                        )
                                        .is_some()
                                } else {
                                    let chars: Vec<char> = line.chars().collect();
                                    regex
                                        .find_into_slice(
                                            &CharSlice(&chars),
                                            0,
                                            chars.len(),
                                            &mut caps[..ncap],
                                        )
                                        .is_some()
                                }
                            })
                            .count() as i64
                    })?;
                    return Ok(Value::from_fixnum(total));
                };
                let n_threads = requested.clamp(1, max_threads.max(1));
                let ncap = regex.num_captures.min(16) * 2;
                let total = with_str_arg(vm, args[1], |buf| {
                    let bytes = buf.as_bytes();
                    if n_threads <= 1 || bytes.len() < 4096 {
                        let mut raw_caps = [-1_i64; 16 * 2];
                        let mut count = 0_i64;
                        for line in bytes.split(|&b| b == b'\n') {
                            if !line.is_empty()
                                && line.is_ascii()
                                && jit
                                    .exec(line, 0, line.len(), &mut raw_caps[..ncap])
                                    .is_some()
                            {
                                count += 1;
                            }
                        }
                        return count;
                    }
                    // Partition on newline boundaries so zero lines are split mid-line.
                    let mut cuts = Vec::with_capacity(n_threads + 1);
                    cuts.push(0_usize);
                    for t in 1..n_threads {
                        let approx = (bytes.len() * t) / n_threads;
                        let prev = *cuts.last().unwrap();
                        let start = approx.max(prev);
                        if start < bytes.len() {
                            if let Some(rel) = memchr::memchr(b'\n', &bytes[start..]) {
                                cuts.push(start + rel + 1);
                            } else {
                                break;
                            }
                        }
                    }
                    cuts.push(bytes.len());
                    std::thread::scope(|scope| {
                        let mut handles = Vec::with_capacity(cuts.len().saturating_sub(1));
                        for w in cuts.windows(2) {
                            let slice = &bytes[w[0]..w[1]];
                            let jit_ref = std::sync::Arc::clone(jit);
                            handles.push(scope.spawn(move || {
                                let mut raw_caps = [-1_i64; 16 * 2];
                                let mut count = 0_i64;
                                for line in slice.split(|&b| b == b'\n') {
                                    if !line.is_empty()
                                        && line.is_ascii()
                                        && jit_ref
                                            .exec(line, 0, line.len(), &mut raw_caps[..ncap])
                                            .is_some()
                                    {
                                        count += 1;
                                    }
                                }
                                count
                            }));
                        }
                        handles.into_iter().map(|h| h.join().unwrap_or(0)).sum()
                    })
                })?;
                return Ok(Value::from_fixnum(total));
            }

            let Some((_, vec_idx)) = args[1].as_vector() else {
                return Err(vm.make_error("TYPE-ERROR", "Expected VECTOR of strings", args[1]));
            };
            let len = vm.heap.vector_active_len(args[1]).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "Expected VECTOR of strings", args[1])
            })?;
            let n_threads = requested.clamp(1, max_threads.max(1)).min(len.max(1));

            let elems: Vec<Value> = match vm.heap.vectors.get(vec_idx as usize) {
                Some(rucl_core::SpecializedVector::General(v)) => v[..len.min(v.len())].to_vec(),
                _ => {
                    return Err(vm.make_error("TYPE-ERROR", "Expected general VECTOR of strings", args[1]));
                }
            };
            let Some(ref jit) = regex.native_jit else {
                let mut total = 0_i64;
                let mut caps = [(None, None); 16];
                let ncap = regex.num_captures.min(16);
                for &elem in &elems {
                    let hit = with_str_arg(vm, elem, |s| {
                        if s.is_ascii() {
                            regex
                                .find_into_slice(
                                    &AsciiSlice(s.as_bytes()),
                                    0,
                                    s.len(),
                                    &mut caps[..ncap],
                                )
                                .is_some()
                        } else {
                            let chars: Vec<char> = s.chars().collect();
                            regex
                                .find_into_slice(&CharSlice(&chars), 0, chars.len(), &mut caps[..ncap])
                                .is_some()
                        }
                    })?;
                    if hit {
                        total += 1;
                    }
                }
                return Ok(Value::from_fixnum(total));
            };

            let mut lines: Vec<String> = Vec::with_capacity(elems.len());
            for &elem in &elems {
                lines.push(with_str_arg(vm, elem, str::to_owned)?);
            }
            if n_threads <= 1 || len < 256 {
                let mut raw_caps = [-1_i64; 16 * 2];
                let ncap = regex.num_captures.min(16) * 2;
                let mut total = 0_i64;
                for s in &lines {
                    if s.is_ascii()
                        && jit
                            .exec(s.as_bytes(), 0, s.len(), &mut raw_caps[..ncap])
                            .is_some()
                    {
                        total += 1;
                    }
                }
                return Ok(Value::from_fixnum(total));
            }
            let chunk_size = len.div_ceil(n_threads);
            let total: i64 = std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(n_threads);
                for chunk in lines.chunks(chunk_size) {
                    let jit_ref = std::sync::Arc::clone(jit);
                    let ncap = regex.num_captures.min(16) * 2;
                    handles.push(scope.spawn(move || {
                        let mut raw_caps = [-1_i64; 16 * 2];
                        let mut count = 0_i64;
                        for s in chunk {
                            if s.is_ascii()
                                && jit_ref
                                    .exec(s.as_bytes(), 0, s.len(), &mut raw_caps[..ncap])
                                    .is_some()
                            {
                                count += 1;
                            }
                        }
                        count
                    }));
                }
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap_or(0))
                    .sum()
            });
            Ok(Value::from_fixnum(total))
        });

        self.rucl_regex_scan_builtin_idx = self.builtins.len() as u32;
        self.def_builtin_in_pkg("RUCL-REGEX", "SCAN", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "RUCL-REGEX:SCAN requires (regex target)",
                    Value::NIL,
                ));
            }
            let CompiledOrFn::Regex(regex) = resolve_scanner(vm, args[0])? else {
                return Err(vm.make_error("TYPE-ERROR", "Expected regex pattern", args[0]));
            };
            if regex.num_captures <= 16 {
                let res = with_str_arg(vm, args[1], |target| {
                    let mut caps = [(None, None); 16];
                    let n = regex.num_captures;
                    let hit = if target.is_ascii() {
                        let (start, end) = parse_start_end(vm, &args[2..], target.len())?;
                        regex.find_into_slice(
                            &AsciiSlice(target.as_bytes()),
                            start,
                            end,
                            &mut caps[..n],
                        )
                    } else {
                        let chars: Vec<char> = target.chars().collect();
                        let (start, end) = parse_start_end(vm, &args[2..], chars.len())?;
                        regex.find_into_slice(&CharSlice(&chars), start, end, &mut caps[..n])
                    };
                    Ok(hit.map(|(ms, me)| (ms, me, caps, n)))
                })??;
                Ok(emit_scan_mv(
                    vm,
                    res.as_ref()
                        .map(|(ms, me, caps, n)| (*ms, *me, &caps[..*n])),
                ))
            } else {
                let found = with_str_arg(vm, args[1], |target| {
                    let char_len = if target.is_ascii() {
                        target.len()
                    } else {
                        target.chars().count()
                    };
                    let (start, end) = parse_start_end(vm, &args[2..], char_len)?;
                    Ok(regex.find_in(target, start, end))
                })??;
                Ok(emit_scan_mv(
                    vm,
                    found
                        .as_ref()
                        .map(|m| (m.start, m.end, m.captures.as_slice())),
                ))
            }
        });

        self.def_builtin_in_pkg("CL-PPCRE", "SCAN-TO-STRINGS", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SCAN-TO-STRINGS requires (regex target)",
                    Value::NIL,
                ));
            }
            let scanner = resolve_scanner(vm, args[0])?;
            enum ScanStrings {
                None,
                Ascii((usize, usize), Vec<Option<(usize, usize)>>),
                Owned(String, Vec<Option<String>>),
            }
            let res = match scanner {
                CompiledOrFn::Regex(regex) => with_str_arg(vm, args[1], |target| {
                    if target.is_ascii() {
                        let (start, end) = parse_start_end(vm, &args[2..], target.len())?;
                        let mut caps = vec![(None, None); regex.num_captures];
                        let Some((m_start, m_end)) = regex.find_into_slice(
                            &AsciiSlice(target.as_bytes()),
                            start,
                            end,
                            &mut caps,
                        ) else {
                            return Ok(ScanStrings::None);
                        };
                        let cap_ranges = caps.into_iter().map(|(cs, ce)| cs.zip(ce)).collect();
                        return Ok(ScanStrings::Ascii((m_start, m_end), cap_ranges));
                    }
                    let chars: Vec<char> = target.chars().collect();
                    let (start, end) = parse_start_end(vm, &args[2..], chars.len())?;
                    let Some(m) = regex.find_in_chars(&chars, start, end) else {
                        return Ok(ScanStrings::None);
                    };
                    let full: String = chars[m.start..m.end].iter().collect();
                    let caps = m
                        .captures
                        .into_iter()
                        .map(|(cs, ce)| cs.zip(ce).map(|(a, b)| chars[a..b].iter().collect()))
                        .collect();
                    Ok(ScanStrings::Owned(full, caps))
                })??,
                CompiledOrFn::Fn(fn_val) => {
                    let chars: Vec<char> =
                        with_str_arg(vm, args[1], |t| t.chars().collect::<Vec<char>>())?;
                    let (start, end) = parse_start_end(vm, &args[2..], chars.len())?;
                    if let Some(m) = invoke_fn_scanner(vm, fn_val, args[1], start, end)? {
                        let full: String = chars[m.start..m.end].iter().collect();
                        let caps = m
                            .captures
                            .into_iter()
                            .map(|(cs, ce)| cs.zip(ce).map(|(a, b)| chars[a..b].iter().collect()))
                            .collect();
                        ScanStrings::Owned(full, caps)
                    } else {
                        ScanStrings::None
                    }
                }
            };
            let (full_val, regs) = match res {
                ScanStrings::None => {
                    vm.multiple_values.clear();
                    return Ok(Value::NIL);
                }
                ScanStrings::Ascii((ms, me), cap_ranges) => {
                    let fv = vm.heap.alloc_substr(args[1], ms, me).unwrap_or(Value::NIL);
                    let mut rv = Vec::with_capacity(cap_ranges.len());
                    for r in cap_ranges {
                        if let Some((a, b)) = r {
                            rv.push(vm.heap.alloc_substr(args[1], a, b).unwrap_or(Value::NIL));
                        } else {
                            rv.push(Value::NIL);
                        }
                    }
                    (fv, rv)
                }
                ScanStrings::Owned(full, cap_strs) => {
                    let fv = vm.heap.alloc_str(&full);
                    let mut rv = Vec::with_capacity(cap_strs.len());
                    for c in cap_strs {
                        if let Some(s) = c {
                            rv.push(vm.heap.alloc_str(&s));
                        } else {
                            rv.push(Value::NIL);
                        }
                    }
                    (fv, rv)
                }
            };
            let regs_vec = vm.heap.alloc_vector(regs);
            vm.multiple_values.clear();
            vm.multiple_values.extend_from_slice(&[full_val, regs_vec]);
            Ok(full_val)
        });

        self.def_builtin_in_pkg("CL-PPCRE", "ALL-MATCHES-AS-STRINGS", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "ALL-MATCHES-AS-STRINGS requires (regex target)",
                    Value::NIL,
                ));
            }
            let scanner = resolve_scanner(vm, args[0])?;
            enum AllMatches {
                Ascii(Vec<(usize, usize)>),
                Owned(Vec<String>),
            }
            let res = match scanner {
                CompiledOrFn::Regex(regex) => with_str_arg(vm, args[1], |target| {
                    if target.is_ascii() {
                        let (start, end) = parse_start_end(vm, &args[2..], target.len())?;
                        let slice = AsciiSlice(target.as_bytes());
                        let mut ranges = Vec::new();
                        let mut caps = vec![(None, None); regex.num_captures];
                        let mut cur = start;
                        while cur <= end {
                            let Some((ms, me)) = regex.find_into_slice(&slice, cur, end, &mut caps)
                            else {
                                break;
                            };
                            ranges.push((ms, me));
                            cur = if me > cur { me } else { me + 1 };
                        }
                        return Ok(AllMatches::Ascii(ranges));
                    }
                    let chars: Vec<char> = target.chars().collect();
                    let (start, end) = parse_start_end(vm, &args[2..], chars.len())?;
                    let slice = CharSlice(&chars);
                    let mut owned = Vec::new();
                    let mut caps = vec![(None, None); regex.num_captures];
                    let mut cur = start;
                    while cur <= end {
                        let Some((ms, me)) = regex.find_into_slice(&slice, cur, end, &mut caps)
                        else {
                            break;
                        };
                        owned.push(chars[ms..me].iter().collect());
                        cur = if me > cur { me } else { me + 1 };
                    }
                    Ok(AllMatches::Owned(owned))
                })??,
                CompiledOrFn::Fn(fn_val) => {
                    let chars: Vec<char> =
                        with_str_arg(vm, args[1], |t| t.chars().collect::<Vec<char>>())?;
                    let (start, end) = parse_start_end(vm, &args[2..], chars.len())?;
                    let mut owned = Vec::new();
                    let mut cur = start;
                    while cur <= end {
                        let Some(m) = invoke_fn_scanner(vm, fn_val, args[1], cur, end)? else {
                            break;
                        };
                        owned.push(chars[m.start..m.end].iter().collect());
                        cur = if m.end > cur { m.end } else { m.end + 1 };
                    }
                    AllMatches::Owned(owned)
                }
            };
            match res {
                AllMatches::Ascii(ranges) => Ok(vm
                    .heap
                    .alloc_str_ranges_list(args[1], &ranges)
                    .unwrap_or(Value::NIL)),
                AllMatches::Owned(owned) => {
                    let mut acc = Value::NIL;
                    for s in owned.iter().rev() {
                        let v = vm.heap.alloc_str(s);
                        acc = vm.heap.cons(v, acc);
                    }
                    Ok(acc)
                }
            }
        });

        self.def_builtin_in_pkg("CL-PPCRE", "SPLIT", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SPLIT requires (regex target)",
                    Value::NIL,
                ));
            }
            let scanner = resolve_scanner(vm, args[0])?;
            let kw = &args[2..];
            let limit = lookup_kw(vm, kw, "LIMIT").and_then(Value::as_fixnum);
            let with_regs = lookup_kw(vm, kw, "WITH-REGISTERS-P").is_some_and(Value::is_truthy);
            let omit_unmatched =
                lookup_kw(vm, kw, "OMIT-UNMATCHED-P").is_some_and(Value::is_truthy);
            let keep_trailing_empty = limit.is_some();

            enum SplitPart {
                Str(String),
                Nil,
            }

            let (chars, is_ascii) = with_str_arg(vm, args[1], |target| {
                (target.chars().collect::<Vec<char>>(), target.is_ascii())
            })?;
            let (start, end) = parse_start_end(vm, kw, chars.len())?;
            if start >= end {
                return Ok(Value::NIL);
            }

            // Fast ASCII path when regex is compiled and no register emission is requested
            if !with_regs
                && is_ascii
                && let CompiledOrFn::Regex(regex) = &scanner
            {
                let ranges = with_str_arg(vm, args[1], |target| {
                    let slice = AsciiSlice(target.as_bytes());
                    let mut parts: Vec<(usize, usize)> = Vec::new();
                    let mut caps = vec![(None, None); regex.num_captures];
                    let mut cur = start;
                    let mut search_pos = start;
                    let mut chunk_count: i64 = 0;
                    while search_pos <= end {
                        if let Some(lim) = limit
                            && lim > 0
                            && chunk_count + 1 >= lim
                        {
                            break;
                        }
                        let Some((ms, me)) =
                            regex.find_into_slice(&slice, search_pos, end, &mut caps)
                        else {
                            break;
                        };
                        if ms == me && ms == cur {
                            if search_pos == end {
                                break;
                            }
                            search_pos += 1;
                            continue;
                        }
                        parts.push((cur, ms));
                        chunk_count += 1;
                        cur = me;
                        search_pos = me;
                    }
                    parts.push((cur, end));
                    if !keep_trailing_empty {
                        while parts.last().is_some_and(|&(a, b)| a == b) {
                            parts.pop();
                        }
                    }
                    parts
                })?;
                return Ok(vm
                    .heap
                    .alloc_str_ranges_list(args[1], &ranges)
                    .unwrap_or(Value::NIL));
            }

            let slice = CharSlice(&chars);
            let mut caps_buf = match &scanner {
                CompiledOrFn::Regex(r) => vec![(None, None); r.num_captures],
                CompiledOrFn::Fn(_) => Vec::new(),
            };
            let mut out_parts: Vec<(bool, SplitPart)> = Vec::new();
            let mut cur = start;
            let mut search_pos = start;
            let mut chunk_count: i64 = 0;
            while search_pos <= end {
                if let Some(lim) = limit
                    && lim > 0
                    && chunk_count + 1 >= lim
                {
                    break;
                }
                let found = match &scanner {
                    CompiledOrFn::Regex(r) => r
                        .find_into_slice(&slice, search_pos, end, &mut caps_buf)
                        .map(|(ms, me)| (ms, me, caps_buf.as_slice())),
                    CompiledOrFn::Fn(fn_val) => {
                        match invoke_fn_scanner(vm, *fn_val, args[1], search_pos, end)? {
                            Some(m) => {
                                caps_buf = m.captures;
                                Some((m.start, m.end, caps_buf.as_slice()))
                            }
                            None => None,
                        }
                    }
                };
                let Some((ms, me, caps_slice)) = found else {
                    break;
                };
                if ms == me && ms == cur {
                    if search_pos == end {
                        break;
                    }
                    search_pos += 1;
                    continue;
                }
                out_parts.push((false, SplitPart::Str(chars[cur..ms].iter().collect())));
                chunk_count += 1;
                if with_regs {
                    for &(cs, ce) in caps_slice {
                        if let (Some(a), Some(b)) = (cs, ce) {
                            out_parts.push((true, SplitPart::Str(chars[a..b].iter().collect())));
                        } else if !omit_unmatched {
                            out_parts.push((true, SplitPart::Nil));
                        }
                    }
                }
                cur = me;
                search_pos = me;
            }
            out_parts.push((false, SplitPart::Str(chars[cur..end].iter().collect())));
            if !keep_trailing_empty {
                while matches!(out_parts.last(), Some((false, SplitPart::Str(s))) if s.is_empty()) {
                    out_parts.pop();
                }
            }
            let mut acc = Value::NIL;
            for (_, part) in out_parts.into_iter().rev() {
                let v = match part {
                    SplitPart::Str(s) => vm.heap.alloc_str(&s),
                    SplitPart::Nil => Value::NIL,
                };
                acc = vm.heap.cons(v, acc);
            }
            Ok(acc)
        });

        self.def_builtin_in_pkg("CL-PPCRE", "REGEX-REPLACE-ALL", |vm, args| {
            if args.len() < 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "REGEX-REPLACE-ALL requires (regex target replacement)",
                    Value::NIL,
                ));
            }
            let scanner = resolve_scanner(vm, args[0])?;
            let rep_arg = args[2];
            let kw = &args[3..];
            let preserve_case = lookup_kw(vm, kw, "PRESERVE-CASE").is_some_and(Value::is_truthy);
            let simple_calls = lookup_kw(vm, kw, "SIMPLE-CALLS").is_some_and(Value::is_truthy);

            if !preserve_case
                && !simple_calls
                && let CompiledOrFn::Regex(regex) = &scanner
                && let Some(out) = vm.heap.with_str(rep_arg, |tpl| {
                    with_str_arg(vm, args[1], |target| {
                        if target.is_ascii() {
                            let (start, end) = parse_start_end(vm, kw, target.len())?;
                            let mut out = String::with_capacity(end.saturating_sub(start));
                            let slice = AsciiSlice(target.as_bytes());
                            let mut caps = vec![(None, None); regex.num_captures];
                            let mut cur = start;
                            let mut matched_any = false;
                            while cur <= end {
                                let Some((ms, me)) =
                                    regex.find_into_slice(&slice, cur, end, &mut caps)
                                else {
                                    break;
                                };
                                matched_any = true;
                                out.push_str(&target[cur..ms]);
                                expand_replacement_template(tpl, &slice, ms, me, &caps, &mut out);
                                if me > cur {
                                    cur = me;
                                } else {
                                    if cur < end {
                                        out.push(target.as_bytes()[cur] as char);
                                    }
                                    cur += 1;
                                }
                            }
                            if cur < end {
                                out.push_str(&target[cur..end]);
                            }
                            return Ok((out, matched_any));
                        }
                        let chars: Vec<char> = target.chars().collect();
                        let (start, end) = parse_start_end(vm, kw, chars.len())?;
                        let mut out = String::with_capacity(end.saturating_sub(start));
                        let slice = CharSlice(&chars);
                        let mut caps = vec![(None, None); regex.num_captures];
                        let mut cur = start;
                        let mut matched_any = false;
                        while cur <= end {
                            let Some((ms, me)) = regex.find_into_slice(&slice, cur, end, &mut caps)
                            else {
                                break;
                            };
                            matched_any = true;
                            for &ch in &chars[cur..ms] {
                                out.push(ch);
                            }
                            expand_replacement_template(tpl, &slice, ms, me, &caps, &mut out);
                            if me > cur {
                                cur = me;
                            } else {
                                if cur < end {
                                    out.push(chars[cur]);
                                }
                                cur += 1;
                            }
                        }
                        if cur < end {
                            for &ch in &chars[cur..end] {
                                out.push(ch);
                            }
                        }
                        Ok((out, matched_any))
                    })
                })
            {
                let (replaced, matched_any) = out??;
                let res_str = vm.heap.alloc_str(&replaced);
                let matched_val = if matched_any { Value::T } else { Value::NIL };
                vm.multiple_values.clear();
                vm.multiple_values
                    .extend_from_slice(&[res_str, matched_val]);
                return Ok(res_str);
            }

            let (chars, _) = with_str_arg(vm, args[1], |target| {
                (target.chars().collect::<Vec<char>>(), target.len())
            })?;
            let (start, end) = parse_start_end(vm, kw, chars.len())?;
            let mut out = String::with_capacity(end.saturating_sub(start));
            let slice = CharSlice(&chars);
            let mut caps = match &scanner {
                CompiledOrFn::Regex(r) => vec![(None, None); r.num_captures],
                CompiledOrFn::Fn(_) => Vec::new(),
            };
            let mut cur = start;
            let mut env = LexicalEnv::new();
            let mut matched_any = false;
            while cur <= end {
                let found = match &scanner {
                    CompiledOrFn::Regex(r) => r.find_into_slice(&slice, cur, end, &mut caps),
                    CompiledOrFn::Fn(fn_val) => {
                        match invoke_fn_scanner(vm, *fn_val, args[1], cur, end)? {
                            Some(m) => {
                                caps = m.captures;
                                Some((m.start, m.end))
                            }
                            None => None,
                        }
                    }
                };
                let Some((ms, me)) = found else {
                    break;
                };
                matched_any = true;
                for &ch in &chars[cur..ms] {
                    out.push(ch);
                }
                let rep_ctx = RepMatch {
                    simple_calls,
                    preserve_case,
                    target_val: args[1],
                    start,
                    end,
                    ms,
                    me,
                    caps: &caps,
                };
                let rep_piece = eval_rep_item(vm, rep_arg, &rep_ctx, &slice, &mut env)?;
                out.push_str(&rep_piece);
                if me > cur {
                    cur = me;
                } else {
                    if cur < end {
                        out.push(chars[cur]);
                    }
                    cur += 1;
                }
            }
            if cur < end {
                for &ch in &chars[cur..end] {
                    out.push(ch);
                }
            }
            let res_str = vm.heap.alloc_str(&out);
            let matched_val = if matched_any { Value::T } else { Value::NIL };
            vm.multiple_values.clear();
            vm.multiple_values
                .extend_from_slice(&[res_str, matched_val]);
            Ok(res_str)
        });
    }

    fn register_who_flex_fad_intrinsics(&mut self) {
        self.def_builtin_in_pkg("CL-WHO", "ESCAPE-STRING", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let escaped = with_str_arg(vm, val, |s| {
                if !s
                    .bytes()
                    .any(|b| matches!(b, b'&' | b'<' | b'>' | b'"' | b'\''))
                {
                    None
                } else {
                    let mut out = String::with_capacity(s.len() + 16);
                    escape_html_into(s, &mut out);
                    Some(out)
                }
            })?;
            match escaped {
                None => Ok(val),
                Some(out) => Ok(vm.heap.alloc_str(&out)),
            }
        });

        self.def_builtin_in_pkg("CL-WHO", "RENDER-HTML", |vm, args| {
            let form = args.first().copied().unwrap_or(Value::NIL);
            let mut out = String::with_capacity(128);
            render_who_form(vm, form, &mut out)?;
            Ok(vm.heap.alloc_str(&out))
        });

        self.def_builtin_in_pkg("FLEXI-STREAMS", "STRING-TO-OCTETS", |vm, args| {
            let s_val = args.first().copied().unwrap_or(Value::NIL);
            let is_latin1 = is_latin1_external_format(vm, &args[1..]);
            let elems = with_str_arg(vm, s_val, |s| {
                if is_latin1 {
                    let mut v = Vec::with_capacity(s.len());
                    for c in s.chars() {
                        v.push(Value::from_fixnum((c as u8) as i64));
                    }
                    v
                } else {
                    let bytes = s.as_bytes();
                    let mut v = Vec::with_capacity(bytes.len());
                    for &b in bytes {
                        v.push(Value::from_fixnum(i64::from(b)));
                    }
                    v
                }
            })?;
            Ok(vm.heap.alloc_vector(elems))
        });

        self.def_builtin_in_pkg("FLEXI-STREAMS", "OCTETS-TO-STRING", |vm, args| {
            let octets_val = args.first().copied().unwrap_or(Value::NIL);
            let is_latin1 = is_latin1_external_format(vm, &args[1..]);
            if let Some((_, vec_idx)) = octets_val.as_vector()
                && let SpecializedVector::U8(u8s) = &vm.heap.vectors[vec_idx as usize]
            {
                return if is_latin1 {
                    let text: String = u8s.iter().map(|&b| b as char).collect();
                    Ok(vm.heap.alloc_str(&text))
                } else {
                    let text = String::from_utf8_lossy(u8s);
                    let owned = text.into_owned();
                    Ok(vm.heap.alloc_str(&owned))
                };
            }
            let mut bytes = Vec::new();
            if let Some((_, vec_idx)) = octets_val.as_vector() {
                match &vm.heap.vectors[vec_idx as usize] {
                    SpecializedVector::General(vals) => {
                        bytes.reserve(vals.len());
                        for v in vals {
                            bytes.push(v.as_fixnum().unwrap_or(0) as u8);
                        }
                    }
                    SpecializedVector::I32(ints) => {
                        bytes.reserve(ints.len());
                        for &n in ints {
                            bytes.push(n as u8);
                        }
                    }
                    _ => {}
                }
            } else {
                let mut cur = octets_val;
                while let Some(cid) = cur.as_cons() {
                    bytes.push(vm.heap.conses.car(cid).as_fixnum().unwrap_or(0) as u8);
                    cur = vm.heap.conses.cdr(cid);
                }
            }
            let text = if is_latin1 {
                bytes.into_iter().map(|b| b as char).collect()
            } else {
                String::from_utf8_lossy(&bytes).into_owned()
            };
            Ok(vm.heap.alloc_str(&text))
        });

        self.def_builtin_in_pkg("CL-FAD", "DIRECTORY-PATHNAME-P", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let is_dir = with_str_arg(vm, val, |s| s.ends_with('/') || s.ends_with('\\'))?;
            Ok(if is_dir { Value::T } else { Value::NIL })
        });

        self.def_builtin_in_pkg("CL-FAD", "PATHNAME-AS-DIRECTORY", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let appended = with_str_arg(vm, val, |s| {
                if s.ends_with('/') || s.ends_with('\\') {
                    None
                } else {
                    let mut out = String::with_capacity(s.len() + 1);
                    out.push_str(s);
                    out.push('/');
                    Some(out)
                }
            })?;
            match appended {
                None => Ok(val),
                Some(out) => Ok(vm.heap.alloc_str(&out)),
            }
        });

        self.def_builtin_in_pkg("CL-FAD", "PATHNAME-AS-FILE", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let trimmed = with_str_arg(vm, val, |s| {
                let t = s.trim_end_matches(['/', '\\']);
                if t.len() == s.len() {
                    None
                } else {
                    Some(t.to_owned())
                }
            })?;
            match trimmed {
                None => Ok(val),
                Some(out) => Ok(vm.heap.alloc_str(&out)),
            }
        });

        self.def_builtin_in_pkg("CL-FAD", "FILE-EXISTS-P", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let exists = with_str_arg(vm, val, |s| Path::new(s).exists())?;
            Ok(if exists { Value::T } else { Value::NIL })
        });
    }

    fn register_split_serapeum_intrinsics(&mut self) {
        enum SplitMode {
            Delimiter(Value),
            If(Value),
            IfNot(Value),
        }

        fn eval_split_common(
            vm: &mut Vm,
            args: &[Value],
            kind: u8, // 0 = item, 1 = if, 2 = if-not
        ) -> Result<Value, ControlSignal> {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "SPLIT-SEQUENCE requires (target sequence)",
                    Value::NIL,
                ));
            }
            let target = args[0];
            let seq = args[1];
            let kw = &args[2..];
            if kind == 0 && seq.is_cons() && kw.is_empty() {
                let mut subseqs = StackVals::<8>::new();
                let mut chunk_buf = StackVals::<8>::new();
                let mut cur = seq;
                let mut idx: i64 = 0;
                while let Some(cid) = cur.as_cons() {
                    let v = vm.heap.conses.car(cid);
                    if v == target || vm.values_eql(v, target) {
                        subseqs.push(vm.heap.list(chunk_buf.as_slice()));
                        chunk_buf.clear();
                    } else {
                        chunk_buf.push(v);
                    }
                    idx += 1;
                    cur = vm.heap.conses.cdr(cid);
                }
                if !cur.is_nil() {
                    return Err(vm.make_error("TYPE-ERROR", "Expected proper list", seq));
                }
                subseqs.push(vm.heap.list(chunk_buf.as_slice()));
                let list = vm.heap.list(subseqs.as_slice());
                let stop_idx = Value::from_fixnum(idx);
                vm.multiple_values.clear();
                vm.multiple_values.extend_from_slice(&[list, stop_idx]);
                return Ok(list);
            }
            if kind == 0
                && seq.is_cons()
                && kw.len() == 2
                && kw[0]
                    .as_symbol_raw()
                    .is_some_and(|s| vm.heap.symbols.name(SymbolId(s)) == "REMOVE-EMPTY-SUBSEQS")
            {
                let remove_empty = kw[1].is_truthy();
                let mut subseqs = StackVals::<8>::new();
                let mut chunk_buf = StackVals::<8>::new();
                let mut cur = seq;
                let mut idx: i64 = 0;
                while let Some(cid) = cur.as_cons() {
                    let v = vm.heap.conses.car(cid);
                    if v == target || vm.values_eql(v, target) {
                        if !remove_empty || !chunk_buf.is_empty() {
                            subseqs.push(vm.heap.list(chunk_buf.as_slice()));
                        }
                        chunk_buf.clear();
                    } else {
                        chunk_buf.push(v);
                    }
                    idx += 1;
                    cur = vm.heap.conses.cdr(cid);
                }
                if !cur.is_nil() {
                    return Err(vm.make_error("TYPE-ERROR", "Expected proper list", seq));
                }
                if !remove_empty || !chunk_buf.is_empty() {
                    subseqs.push(vm.heap.list(chunk_buf.as_slice()));
                }
                let list = vm.heap.list(subseqs.as_slice());
                let stop_idx = Value::from_fixnum(idx);
                vm.multiple_values.clear();
                vm.multiple_values.extend_from_slice(&[list, stop_idx]);
                return Ok(list);
            }
            let (remove_empty, from_end, count_limit, key_fn, test_fn, test_not_fn) =
                if kw.is_empty() {
                    (false, false, None, None, None, None)
                } else {
                    let remove_empty =
                        lookup_kw(vm, kw, "REMOVE-EMPTY-SUBSEQS").is_some_and(Value::is_truthy);
                    let from_end = lookup_kw(vm, kw, "FROM-END").is_some_and(Value::is_truthy);
                    let count_limit = lookup_kw(vm, kw, "COUNT").and_then(Value::as_fixnum);
                    let key_fn = match lookup_kw(vm, kw, "KEY") {
                        Some(v) if !v.is_nil() => Some(vm.resolve_callable(v)?),
                        _ => None,
                    };
                    let test_fn = match lookup_kw(vm, kw, "TEST") {
                        Some(v) if !v.is_nil() => Some(vm.resolve_callable(v)?),
                        _ => None,
                    };
                    let test_not_fn = match lookup_kw(vm, kw, "TEST-NOT") {
                        Some(v) if !v.is_nil() => Some(vm.resolve_callable(v)?),
                        _ => None,
                    };
                    (remove_empty, from_end, count_limit, key_fn, test_fn, test_not_fn)
                };
            let mode = match kind {
                1 => SplitMode::If(vm.resolve_callable(target)?),
                2 => SplitMode::IfNot(vm.resolve_callable(target)?),
                _ => SplitMode::Delimiter(target),
            };

            if kind == 0
                && !from_end
                && key_fn.is_none()
                && test_fn.is_none()
                && test_not_fn.is_none()
            {
                if let Some(delim_ch) = target.as_char()
                    && delim_ch.is_ascii()
                    && let Some(ascii_res) = vm.heap.with_str(seq, |s| {
                        if !s.is_ascii() {
                            return Ok(None);
                        }
                        let (start, end) = if kw.is_empty() {
                            (0, s.len())
                        } else {
                            parse_start_end(vm, kw, s.len())?
                        };
                        let delim_b = delim_ch as u8;
                        let bytes = s.as_bytes();
                        let mut stack_ranges = [(0usize, 0usize); 8];
                        let mut stack_len = 0usize;
                        let mut heap_ranges: Option<Vec<(usize, usize)>> = None;
                        let mut cur = start;
                        let mut stop = end;
                        let mut hit_limit = false;
                        while let Some(rel) = memchr::memchr(delim_b, &bytes[cur..end]) {
                            let pos = cur + rel;
                            if !remove_empty || pos > cur {
                                let cur_count = heap_ranges.as_ref().map_or(stack_len, Vec::len);
                                if let Some(lim) = count_limit
                                    && cur_count as i64 >= lim
                                {
                                    stop = cur;
                                    hit_limit = true;
                                    break;
                                }
                                if let Some(v) = &mut heap_ranges {
                                    v.push((cur, pos));
                                } else if stack_len < stack_ranges.len() {
                                    stack_ranges[stack_len] = (cur, pos);
                                    stack_len += 1;
                                } else {
                                    let mut v = Vec::with_capacity(16);
                                    v.extend_from_slice(&stack_ranges);
                                    v.push((cur, pos));
                                    heap_ranges = Some(v);
                                }
                            }
                            cur = pos + 1;
                        }
                        if !hit_limit {
                            let cur_count = heap_ranges.as_ref().map_or(stack_len, Vec::len);
                            if let Some(lim) = count_limit
                                && cur_count as i64 >= lim
                            {
                                stop = cur;
                            } else if !remove_empty || end > cur {
                                if let Some(v) = &mut heap_ranges {
                                    v.push((cur, end));
                                } else if stack_len < stack_ranges.len() {
                                    stack_ranges[stack_len] = (cur, end);
                                    stack_len += 1;
                                } else {
                                    let mut v = Vec::with_capacity(16);
                                    v.extend_from_slice(&stack_ranges);
                                    v.push((cur, end));
                                    heap_ranges = Some(v);
                                }
                            }
                        }
                        Ok(Some((stack_ranges, stack_len, heap_ranges, stop)))
                    })
                    && let Some((stack_ranges, stack_len, heap_ranges, stop)) = ascii_res?
                {
                    let slice = match &heap_ranges {
                        Some(v) => v.as_slice(),
                        None => &stack_ranges[..stack_len],
                    };
                    let list = vm
                        .heap
                        .alloc_str_ranges_list(seq, slice)
                        .unwrap_or(Value::NIL);
                    let stop_idx = Value::from_fixnum(stop as i64);
                    vm.multiple_values.clear();
                    vm.multiple_values.extend_from_slice(&[list, stop_idx]);
                    return Ok(list);
                }

                if seq.is_cons()
                    && count_limit.is_none()
                    && lookup_kw(vm, kw, "START").is_none()
                    && lookup_kw(vm, kw, "END").is_none()
                {
                    let mut subseqs = StackVals::<32>::new();
                    let mut chunk_buf = StackVals::<32>::new();
                    let mut cur = seq;
                    let mut idx: i64 = 0;
                    while let Some(cid) = cur.as_cons() {
                        let v = vm.heap.conses.car(cid);
                        if v == target || vm.values_eql(v, target) {
                            if !remove_empty || !chunk_buf.is_empty() {
                                subseqs.push(vm.heap.list(chunk_buf.as_slice()));
                            }
                            chunk_buf.clear();
                        } else {
                            chunk_buf.push(v);
                        }
                        idx += 1;
                        cur = vm.heap.conses.cdr(cid);
                    }
                    if !cur.is_nil() {
                        return Err(vm.make_error("TYPE-ERROR", "Expected proper list", seq));
                    }
                    if !remove_empty || !chunk_buf.is_empty() {
                        subseqs.push(vm.heap.list(chunk_buf.as_slice()));
                    }
                    let list = vm.heap.list(subseqs.as_slice());
                    let stop_idx = Value::from_fixnum(idx);
                    vm.multiple_values.clear();
                    vm.multiple_values.extend_from_slice(&[list, stop_idx]);
                    return Ok(list);
                }
            }

            let is_str = vm.heap.get_str(seq).is_some();
            let is_vec = !is_str && seq.as_vector().is_some();
            let elems = vm.sequence_elements(seq)?;
            let (start, end) = parse_start_end(vm, kw, elems.len())?;
            let mut env = LexicalEnv::new();

            let check_match = |vm: &mut Vm,
                               env: &mut LexicalEnv,
                               raw: Value|
             -> Result<bool, ControlSignal> {
                let item = if let Some(kf) = key_fn {
                    vm.apply_function(kf, &[raw], env)?
                } else {
                    raw
                };
                match mode {
                    SplitMode::Delimiter(delim) => {
                        if let Some(tf) = test_fn {
                            Ok(vm.apply_function(tf, &[delim, item], env)?.is_truthy())
                        } else if let Some(tnf) = test_not_fn {
                            Ok(!vm.apply_function(tnf, &[delim, item], env)?.is_truthy())
                        } else {
                            Ok(vm.values_eql(delim, item))
                        }
                    }
                    SplitMode::If(pred) => Ok(vm.apply_function(pred, &[item], env)?.is_truthy()),
                    SplitMode::IfNot(pred) => {
                        Ok(!vm.apply_function(pred, &[item], env)?.is_truthy())
                    }
                }
            };

            let mut ranges: Vec<(usize, usize)> = Vec::new();
            let stop;
            let mut hit_limit = false;
            if from_end {
                let mut right = end;
                stop = start;
                let mut fin_stop = None;
                for idx in (start..end).rev() {
                    if check_match(vm, &mut env, elems[idx])? {
                        if !remove_empty || right > idx + 1 {
                            if let Some(lim) = count_limit
                                && ranges.len() as i64 >= lim
                            {
                                fin_stop = Some(right);
                                hit_limit = true;
                                break;
                            }
                            ranges.push((idx + 1, right));
                        }
                        right = idx;
                    }
                }
                if !hit_limit {
                    if let Some(lim) = count_limit
                        && ranges.len() as i64 >= lim
                    {
                        fin_stop = Some(right);
                    } else if !remove_empty || right > start {
                        ranges.push((start, right));
                    }
                }
                ranges.reverse();
                let final_stop = fin_stop.unwrap_or(stop);
                return finalize_split(vm, &elems, &ranges, final_stop, is_str, is_vec);
            }

            let mut cur = start;
            let mut fin_stop = None;
            for (i, &el) in elems.iter().enumerate().take(end).skip(start) {
                if check_match(vm, &mut env, el)? {
                    if !remove_empty || i > cur {
                        if let Some(lim) = count_limit
                            && ranges.len() as i64 >= lim
                        {
                            fin_stop = Some(cur);
                            hit_limit = true;
                            break;
                        }
                        ranges.push((cur, i));
                    }
                    cur = i + 1;
                }
            }
            if !hit_limit {
                if let Some(lim) = count_limit
                    && ranges.len() as i64 >= lim
                {
                    fin_stop = Some(cur);
                } else if !remove_empty || end > cur {
                    ranges.push((cur, end));
                }
            }
            let final_stop = fin_stop.unwrap_or(end);
            finalize_split(vm, &elems, &ranges, final_stop, is_str, is_vec)
        }

        fn finalize_split(
            vm: &mut Vm,
            elems: &[Value],
            ranges: &[(usize, usize)],
            stop: usize,
            is_str: bool,
            is_vec: bool,
        ) -> Result<Value, ControlSignal> {
            let mut subseqs = Vec::with_capacity(ranges.len());
            for &(a, b) in ranges {
                let chunk = if is_str {
                    let s: String = elems[a..b].iter().filter_map(|v| v.as_char()).collect();
                    vm.heap.alloc_str(&s)
                } else if is_vec {
                    vm.heap.alloc_vector(elems[a..b].to_vec())
                } else {
                    vm.heap.list(&elems[a..b])
                };
                subseqs.push(chunk);
            }
            let list = vm.heap.list(&subseqs);
            let stop_idx = Value::from_fixnum(stop as i64);
            vm.multiple_values.clear();
            vm.multiple_values.extend_from_slice(&[list, stop_idx]);
            Ok(list)
        }

        self.split_sequence_builtin_idx = self.builtins.len() as u32;
        self.def_builtin_in_pkg("SPLIT-SEQUENCE", "SPLIT-SEQUENCE", |vm, args| {
            eval_split_common(vm, args, 0)
        });
        self.def_builtin_in_pkg("SPLIT-SEQUENCE", "SPLIT-SEQUENCE-IF", |vm, args| {
            eval_split_common(vm, args, 1)
        });
        self.def_builtin_in_pkg("SPLIT-SEQUENCE", "SPLIT-SEQUENCE-IF-NOT", |vm, args| {
            eval_split_common(vm, args, 2)
        });

        self.def_builtin_in_pkg("SERAPEUM", "BATCHES", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "BATCHES requires (sequence n)",
                    Value::NIL,
                ));
            }
            let seq = args[0];
            let n = args[1]
                .as_fixnum()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected integer N", args[1]))?;
            if n <= 0 {
                return Err(vm.make_error("TYPE-ERROR", "BATCHES size must be positive", args[1]));
            }
            let even_only = lookup_kw(vm, &args[2..], "EVEN").is_some_and(Value::is_truthy);
            let step = n as usize;

            if let Some(res) = vm.heap.with_str(seq, |s| {
                if s.is_ascii() {
                    let mut ranges = Vec::new();
                    let mut pos = 0;
                    while pos < s.len() {
                        let next = (pos + step).min(s.len());
                        if even_only && next - pos < step {
                            break;
                        }
                        ranges.push((pos, next));
                        pos = next;
                    }
                    Ok(ranges)
                } else {
                    let chars: Vec<char> = s.chars().collect();
                    let mut owned = Vec::new();
                    for slice in chars.chunks(step) {
                        if even_only && slice.len() < step {
                            break;
                        }
                        owned.push(slice.iter().collect::<String>());
                    }
                    Err(owned)
                }
            }) {
                return match res {
                    Ok(ranges) => Ok(vm
                        .heap
                        .alloc_str_ranges_list(seq, &ranges)
                        .unwrap_or(Value::NIL)),
                    Err(owned) => {
                        let mut acc = Value::NIL;
                        for s in owned.iter().rev() {
                            let v = vm.heap.alloc_str(s);
                            acc = vm.heap.cons(v, acc);
                        }
                        Ok(acc)
                    }
                };
            }

            if seq.is_cons() || seq.is_nil() {
                let mut chunks = StackVals::<8>::new();
                let mut batch = StackVals::<8>::new();
                let mut cur = seq;
                while let Some(cid) = cur.as_cons() {
                    batch.push(vm.heap.conses.car(cid));
                    cur = vm.heap.conses.cdr(cid);
                    if batch.as_slice().len() == step {
                        chunks.push(vm.heap.list(batch.as_slice()));
                        batch.clear();
                    }
                }
                if !cur.is_nil() {
                    return Err(vm.make_error("TYPE-ERROR", "Expected proper list", seq));
                }
                if !even_only && !batch.is_empty() {
                    chunks.push(vm.heap.list(batch.as_slice()));
                }
                return Ok(vm.heap.list(chunks.as_slice()));
            }

            let mut elems = Vec::new();
            collect_seq_values(vm, seq, &mut elems)?;
            let is_vec = seq.as_vector().is_some();
            let mut chunks = Vec::new();
            for slice in elems.chunks(step) {
                if even_only && slice.len() < step {
                    break;
                }
                let item = if is_vec {
                    vm.heap.alloc_vector(slice.to_vec())
                } else {
                    vm.heap.list(slice)
                };
                chunks.push(item);
            }
            Ok(vm.heap.list(&chunks))
        });

        self.def_builtin_in_pkg("SERAPEUM", "PARTITION", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PARTITION requires (pred sequence)",
                    Value::NIL,
                ));
            }
            let pred = args[0];
            let seq = args[1];

            // Fast predicate identification (`evenp` / `oddp` / `plusp` / `minusp`) for fixnum loops
            let fast_pred = classify_fast_predicate(vm, pred);
            let mut kept = StackVals::<8>::new();
            let mut dropped = StackVals::<8>::new();

            if seq.is_cons() || seq.is_nil() {
                let mut cur = seq;
                while let Some(cid) = cur.as_cons() {
                    let el = vm.heap.conses.car(cid);
                    let next = vm.heap.conses.cdr(cid);
                    let is_match = eval_partition_pred(vm, pred, fast_pred, el)?;
                    if is_match {
                        kept.push(el);
                    } else {
                        dropped.push(el);
                    }
                    cur = next;
                }
                if !cur.is_nil() {
                    return Err(vm.make_error("TYPE-ERROR", "Expected proper list", seq));
                }
            } else {
                let mut elems = Vec::new();
                collect_seq_values(vm, seq, &mut elems)?;
                for el in elems {
                    let is_match = eval_partition_pred(vm, pred, fast_pred, el)?;
                    if is_match {
                        kept.push(el);
                    } else {
                        dropped.push(el);
                    }
                }
            }

            let kept_list = vm.heap.list(kept.as_slice());
            let dropped_list = vm.heap.list(dropped.as_slice());
            vm.multiple_values.clear();
            vm.multiple_values
                .extend_from_slice(&[kept_list, dropped_list]);
            Ok(kept_list)
        });

        self.def_builtin_in_pkg("SERAPEUM", "STRING-JOIN", |vm, args| {
            let seq = args.first().copied().unwrap_or(Value::NIL);
            let sep_val = args.get(1).copied().unwrap_or(Value::NIL);
            let has_sep = !sep_val.is_nil();
            if has_sep && vm.heap.with_str(sep_val, |_| ()).is_none() {
                return Err(vm.make_error("TYPE-ERROR", "Expected STRING", sep_val));
            }
            let mut out = StackBytes::<64>::new();
            let push_elem = |vm: &Vm, el: Value, out: &mut StackBytes<64>| {
                if vm.heap.with_str(el, |s| out.push_str(s)).is_none() {
                    let mut tmp = String::new();
                    vm.heap.push_prin1(el, &mut tmp);
                    out.push_str(&tmp);
                }
            };
            if seq.is_cons() || seq.is_nil() {
                let mut cur = seq;
                let mut first = true;
                while let Some(cid) = cur.as_cons() {
                    if !first && has_sep {
                        let _ = vm.heap.with_str(sep_val, |s| out.push_str(s));
                    }
                    first = false;
                    let el = vm.heap.conses.car(cid);
                    push_elem(vm, el, &mut out);
                    cur = vm.heap.conses.cdr(cid);
                }
                if !cur.is_nil() {
                    return Err(vm.make_error("TYPE-ERROR", "Expected proper list", seq));
                }
                return Ok(vm.heap.alloc_str(out.as_str()));
            }

            let mut elems = Vec::new();
            collect_seq_values(vm, seq, &mut elems)?;
            for (i, &el) in elems.iter().enumerate() {
                if i > 0 && has_sep {
                    let _ = vm.heap.with_str(sep_val, |s| out.push_str(s));
                }
                push_elem(vm, el, &mut out);
            }
            Ok(vm.heap.alloc_str(out.as_str()))
        });

        self.def_builtin_in_pkg("SERAPEUM", "FREQUENCIES", |vm, args| {
            let seq = args.first().copied().unwrap_or(Value::NIL);
            let ht = vm.heap.alloc_hash_table();
            let ht_id = vm.heap.hash_table_id(ht).unwrap();
            if seq.is_cons() || seq.is_nil() {
                let mut cur = seq;
                while let Some(cid) = cur.as_cons() {
                    let el = vm.heap.conses.car(cid);
                    vm.heap.hash_table_inc(ht_id, el);
                    cur = vm.heap.conses.cdr(cid);
                }
                if !cur.is_nil() {
                    return Err(vm.make_error("TYPE-ERROR", "Expected proper list", seq));
                }
                return Ok(ht);
            }
            let mut elems = Vec::new();
            collect_seq_values(vm, seq, &mut elems)?;
            for el in elems {
                vm.heap.hash_table_inc(ht_id, el);
            }
            Ok(ht)
        });
    }
}

#[derive(Copy, Clone)]
enum FastPred {
    Evenp,
    Oddp,
    Plusp,
    Minusp,
    Zerop,
}

fn classify_fast_predicate(vm: &Vm, pred: Value) -> Option<FastPred> {
    let check_name = |name: &str| match name {
        "EVENP" => Some(FastPred::Evenp),
        "ODDP" => Some(FastPred::Oddp),
        "PLUSP" => Some(FastPred::Plusp),
        "MINUSP" => Some(FastPred::Minusp),
        "ZEROP" => Some(FastPred::Zerop),
        _ => None,
    };
    if let Some(sr) = pred.as_symbol_raw() {
        return check_name(vm.heap.symbols.name(SymbolId(sr)));
    }
    if let Some((1, idx)) = pred.as_function() {
        return check_name(vm.builtins[idx as usize].0);
    }
    None
}

#[inline]
fn is_latin1_external_format(vm: &Vm, kw_args: &[Value]) -> bool {
    let Some(v) = lookup_kw(vm, kw_args, "EXTERNAL-FORMAT") else {
        return false;
    };
    if let Some(sr) = v.as_symbol_raw() {
        let name = vm.heap.symbols.name(SymbolId(sr));
        let stripped = name.strip_prefix(':').unwrap_or(name);
        return stripped.eq_ignore_ascii_case("LATIN-1")
            || stripped.eq_ignore_ascii_case("ISO-8859-1");
    }
    matches!(vm.designator_str(v).as_str(), "LATIN-1" | "ISO-8859-1")
}

#[inline]
fn lookup_kw(vm: &Vm, kw_args: &[Value], name: &str) -> Option<Value> {
    if kw_args.len() < 2 {
        return None;
    }
    for pair in kw_args.as_chunks::<2>().0 {
        if let Some(sr) = pair[0].as_symbol_raw() {
            let sname = vm.heap.symbols.name(SymbolId(sr));
            let stripped = sname.strip_prefix(':').unwrap_or(sname);
            if stripped.eq_ignore_ascii_case(name) {
                return Some(pair[1]);
            }
        }
    }
    None
}

#[inline]
fn parse_start_end(
    vm: &Vm,
    kw_args: &[Value],
    len: usize,
) -> Result<(usize, usize), ControlSignal> {
    if kw_args.len() < 2 {
        return Ok((0, len));
    }
    let start = lookup_kw(vm, kw_args, "START")
        .and_then(Value::as_fixnum)
        .unwrap_or(0)
        .max(0) as usize;
    let end = lookup_kw(vm, kw_args, "END")
        .filter(|v| !v.is_nil())
        .and_then(Value::as_fixnum)
        .map_or(len, |n| (n.max(0) as usize).min(len));
    if start > end {
        return Err(vm.make_error("TYPE-ERROR", "START index exceeds END index", Value::NIL));
    }
    Ok((start, end))
}

#[inline]
fn eval_partition_pred(
    vm: &mut Vm,
    pred: Value,
    fast_pred: Option<FastPred>,
    el: Value,
) -> Result<bool, ControlSignal> {
    Ok(match (fast_pred, el.as_fixnum()) {
        (Some(FastPred::Evenp), Some(n)) => (n & 1) == 0,
        (Some(FastPred::Oddp), Some(n)) => (n & 1) != 0,
        (Some(FastPred::Plusp), Some(n)) => n > 0,
        (Some(FastPred::Minusp), Some(n)) => n < 0,
        (Some(FastPred::Zerop), Some(n)) => n == 0,
        _ => vm.call_function_fast(pred, &[el])?.is_truthy(),
    })
}

#[inline]
fn with_str_arg<R>(vm: &Vm, v: Value, f: impl FnOnce(&str) -> R) -> Result<R, ControlSignal> {
    vm.heap
        .with_str(v, f)
        .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected STRING", v))
}

fn compile_cached_regex_val(vm: &Vm, v: Value) -> Result<Rc<CompiledRegex>, ControlSignal> {
    with_str_arg(vm, v, compile_cached_regex)?.map_err(|m| vm.make_error("SIMPLE-ERROR", &m, v))
}

#[inline]
fn num_cmp_fast(vm: &Vm, a: Value, b: Value) -> Result<Ordering, ControlSignal> {
    if let (Some(fa), Some(fb)) = (a.as_fixnum(), b.as_fixnum()) {
        return Ok(fa.cmp(&fb));
    }
    vm.num_cmp(a, b)
}

fn make_pred_combinator(
    vm: &mut Vm,
    args: &[Value],
    is_conjoin: bool,
) -> Result<Value, ControlSignal> {
    if args.len() == 1 {
        return vm.resolve_callable(args[0]);
    }
    if args.len() == 2 {
        let p1 = vm.resolve_callable(args[0])?;
        let p2 = vm.resolve_callable(args[1])?;
        return Ok(vm.alloc_native_closure(if is_conjoin {
            NativeClosure::Conjoin2 { p1, p2 }
        } else {
            NativeClosure::Disjoin2 { p1, p2 }
        }));
    }
    let mut preds = Vec::with_capacity(args.len());
    for &p in args {
        preds.push(vm.resolve_callable(p)?);
    }
    Ok(vm.alloc_native_closure(if is_conjoin {
        NativeClosure::Conjoin {
            preds: preds.into(),
        }
    } else {
        NativeClosure::Disjoin {
            preds: preds.into(),
        }
    }))
}

#[inline]
fn int128_to_value(vm: &mut Vm, n: i128) -> Value {
    if (-(1_i128 << 59)..(1_i128 << 59)).contains(&n) {
        Value::from_fixnum(n as i64)
    } else {
        vm.heap.alloc_int(n)
    }
}

fn collect_seq_values(vm: &Vm, seq: Value, out: &mut Vec<Value>) -> Result<(), ControlSignal> {
    if seq.is_nil() {
        return Ok(());
    }
    if seq.is_cons() {
        let mut cur = seq;
        while let Some(cid) = cur.as_cons() {
            out.push(vm.heap.conses.car(cid));
            cur = vm.heap.conses.cdr(cid);
        }
        return Ok(());
    }
    if let Some(s) = vm.heap.get_str(seq) {
        for ch in s.chars() {
            out.push(Value::from_char(ch));
        }
        return Ok(());
    }
    if let Some((_, vec_idx)) = seq.as_vector() {
        match &vm.heap.vectors[vec_idx as usize] {
            SpecializedVector::General(items) => out.extend_from_slice(items),
            SpecializedVector::GeneralSlice { .. } => {
                if let Some(items) = vm.heap.vectors.general_at(vec_idx as usize) {
                    out.extend_from_slice(items);
                }
            }
            SpecializedVector::String(s) => {
                for ch in s.chars() {
                    out.push(Value::from_char(ch));
                }
            }
            SpecializedVector::StringSlice {
                base_idx,
                start,
                len,
            } => {
                let st = *start as usize;
                let en = st + (*len as usize);
                for ch in vm.heap.vectors[*base_idx as usize].as_str().unwrap_or("")[st..en].chars()
                {
                    out.push(Value::from_char(ch));
                }
            }
            SpecializedVector::U8(bytes) => {
                for &b in bytes {
                    out.push(Value::from_fixnum(b as i64));
                }
            }
            SpecializedVector::I32(ints) => {
                for &i in ints {
                    out.push(Value::from_fixnum(i as i64));
                }
            }
            SpecializedVector::F64(_) => {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "Direct F64 vector iteration unsupported in sequence helper",
                    seq,
                ));
            }
        }
        return Ok(());
    }
    Err(vm.make_error("TYPE-ERROR", "Expected SEQUENCE", seq))
}

fn escape_html_into(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#039;"),
            _ => out.push(ch),
        }
    }
}

#[inline]
fn push_ascii_lowercase(s: &str, out: &mut String) {
    for b in s.bytes() {
        out.push(b.to_ascii_lowercase() as char);
    }
}

fn render_who_form(vm: &Vm, form: Value, out: &mut String) -> Result<(), ControlSignal> {
    if form.is_nil() {
        return Ok(());
    }
    if vm
        .heap
        .with_str(form, |s| escape_html_into(s, out))
        .is_some()
    {
        return Ok(());
    }
    if let Some(head_cid) = form.as_cons() {
        let head = vm.heap.conses.car(head_cid);
        let Some(head_sym_raw) = head.as_symbol_raw() else {
            let mut cur = form;
            while let Some(cid) = cur.as_cons() {
                let item = vm.heap.conses.car(cid);
                render_who_form(vm, item, out)?;
                cur = vm.heap.conses.cdr(cid);
            }
            if !cur.is_nil() {
                return Err(vm.make_error("PROGRAM-ERROR", "Expected proper list", form));
            }
            return Ok(());
        };
        let tag_name = vm.heap.symbols.name(SymbolId(head_sym_raw));
        out.push('<');
        push_ascii_lowercase(tag_name, out);

        let mut rest = vm.heap.conses.cdr(head_cid);
        while let Some(attr_cid) = rest.as_cons() {
            let attr_key = vm.heap.conses.car(attr_cid);
            let after_key = vm.heap.conses.cdr(attr_cid);
            let Some(val_cid) = after_key.as_cons() else {
                break;
            };
            let Some(attr_sym_raw) = attr_key.as_symbol_raw() else {
                break;
            };
            if vm.heap.symbols.get(SymbolId(attr_sym_raw)).package != vm.heap.symbols.keyword_pkg {
                break;
            }
            let attr_val = vm.heap.conses.car(val_cid);
            let attr_name = vm.heap.symbols.name(SymbolId(attr_sym_raw));
            out.push(' ');
            push_ascii_lowercase(attr_name, out);
            out.push_str("=\"");
            if vm
                .heap
                .with_str(attr_val, |s| escape_html_into(s, out))
                .is_none()
            {
                let formatted = vm.heap.prin1(attr_val);
                escape_html_into(&formatted, out);
            }
            out.push('"');
            rest = vm.heap.conses.cdr(val_cid);
        }

        out.push('>');
        while let Some(child_cid) = rest.as_cons() {
            let child = vm.heap.conses.car(child_cid);
            render_who_form(vm, child, out)?;
            rest = vm.heap.conses.cdr(child_cid);
        }
        if !rest.is_nil() {
            return Err(vm.make_error("PROGRAM-ERROR", "Expected proper list", form));
        }
        out.push_str("</");
        push_ascii_lowercase(tag_name, out);
        out.push('>');
        return Ok(());
    }
    vm.heap.push_prin1(form, out);
    Ok(())
}

fn expand_replacement_template<T: RegexText + ?Sized>(
    tpl: &str,
    text: &T,
    m_start: usize,
    m_end: usize,
    captures: &[(Option<usize>, Option<usize>)],
    out: &mut String,
) {
    if !tpl.contains('\\') {
        out.push_str(tpl);
        return;
    }
    let mut it = tpl.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.peek().copied() {
                Some('&' | '0') => {
                    it.next();
                    text.push_range(m_start, m_end, out);
                }
                Some(d @ '1'..='9') => {
                    it.next();
                    let idx = (d as usize) - ('1' as usize);
                    if let Some((Some(a), Some(b))) = captures.get(idx).copied() {
                        text.push_range(a, b, out);
                    }
                }
                Some(esc) => {
                    it.next();
                    out.push(esc);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
}

// ============================================================================
// Pure Safe-Rust Backtracking PCRE-Compatible Regex Engine
// ============================================================================

#[inline(always)]
fn mask_set_byte(mask: &mut [u64; 2], b: u8) {
    if b < 128 {
        mask[(b >> 6) as usize] |= 1u64 << (b & 63);
    }
}

#[inline(always)]
fn mask_has_byte(mask: [u64; 2], b: u8) -> bool {
    b < 128 && ((mask[(b >> 6) as usize] >> (b & 63)) & 1) != 0
}

#[inline(always)]
fn mask_matches_char(mask: [u64; 2], ch: char) -> bool {
    let u = ch as u32;
    u < 128 && ((mask[(u >> 6) as usize] >> (u & 63)) & 1) != 0
}

#[inline(always)]
fn masks_disjoint(a: [u64; 2], b: [u64; 2]) -> bool {
    (a[0] & b[0]) == 0 && (a[1] & b[1]) == 0
}

#[derive(Clone, Debug)]
struct CharClass {
    negated: bool,
    ranges: Vec<(char, char)>,
    chars: Vec<char>,
    shortcut_mask: u8,
    lut_cs: [u64; 2],
    lut_ci: [u64; 2],
    has_non_ascii: bool,
}

impl CharClass {
    fn matches_uncached(&self, ch: char, ci: bool) -> bool {
        let mut hit = ((self.shortcut_mask & 1) != 0 && ch.is_ascii_digit())
            || ((self.shortcut_mask & 2) != 0 && (ch.is_ascii_alphanumeric() || ch == '_'))
            || ((self.shortcut_mask & 4) != 0 && ch.is_ascii_whitespace());
        if !hit {
            let c_cmp = if ci { ch.to_ascii_lowercase() } else { ch };
            hit = self.chars.iter().any(|&x| {
                let x_cmp = if ci { x.to_ascii_lowercase() } else { x };
                x_cmp == c_cmp
            }) || self.ranges.iter().any(|&(lo, hi)| {
                let lo_c = if ci { lo.to_ascii_lowercase() } else { lo };
                let hi_c = if ci { hi.to_ascii_lowercase() } else { hi };
                c_cmp >= lo_c && c_cmp <= hi_c
            });
        }
        if self.negated { !hit } else { hit }
    }

    fn build_luts(&mut self) {
        self.lut_cs = [0; 2];
        self.lut_ci = [0; 2];
        for b in 0u8..128u8 {
            let ch = b as char;
            if self.matches_uncached(ch, false) {
                mask_set_byte(&mut self.lut_cs, b);
            }
            if self.matches_uncached(ch, true) {
                mask_set_byte(&mut self.lut_ci, b);
            }
        }
        self.has_non_ascii = self.negated
            || self.chars.iter().any(|&c| (c as u32) >= 128)
            || self.ranges.iter().any(|&(_, hi)| (hi as u32) >= 128);
    }

    #[inline(always)]
    fn matches(&self, ch: char, ci: bool) -> bool {
        if (ch as u32) < 128 {
            let lut = if ci { self.lut_ci } else { self.lut_cs };
            return mask_has_byte(lut, ch as u8);
        }
        self.matches_uncached(ch, ci)
    }
}

#[derive(Clone, Debug)]
enum RegexNode {
    Literal(char),
    Any,
    StartAnchor,
    EndAnchor,
    WordBoundary(bool),
    Digit(bool),
    Space(bool),
    Word(bool),
    Class(CharClass),
    Seq(Vec<RegexNode>),
    CaptureStart(usize),
    CaptureEnd(usize),
    Alt(Vec<Vec<RegexNode>>),
    Repeat {
        inner: Box<RegexNode>,
        min: usize,
        max: Option<usize>,
        greedy: bool,
    },
}

type CaptureSnap = Vec<(Option<usize>, Option<usize>)>;

type AsciiMask = [u64; 2];

const INLINE_CAPTURE_CAP: usize = 8;

#[allow(clippy::large_enum_variant)]
enum CaptureSave {
    Inline([(Option<usize>, Option<usize>); INLINE_CAPTURE_CAP], usize),
    Heap(CaptureSnap),
}

impl CaptureSave {
    #[inline]
    fn save(caps: &[(Option<usize>, Option<usize>)]) -> Self {
        if caps.len() <= INLINE_CAPTURE_CAP {
            let mut arr = [(None, None); INLINE_CAPTURE_CAP];
            arr[..caps.len()].copy_from_slice(caps);
            Self::Inline(arr, caps.len())
        } else {
            Self::Heap(caps.to_vec())
        }
    }

    #[inline]
    fn restore(&self, caps: &mut [(Option<usize>, Option<usize>)]) {
        match self {
            Self::Inline(arr, len) => caps.copy_from_slice(&arr[..*len]),
            Self::Heap(vec) => caps.copy_from_slice(vec),
        }
    }
}

#[derive(Copy, Clone, Debug)]
enum AsciiOp {
    Byte(u8),
    Mask(AsciiMask),
    RepeatMaskGreedy { mask: AsciiMask, min: usize },
    RepeatMaskDisjoint { mask: AsciiMask, min: usize },
    StartAnchor,
    EndAnchor,
    CaptureStart(u8),
    CaptureEnd(u8),
    Jump(u32),
    Split(u32, u32),
    Match,
}

fn compile_ascii_node(
    node: &RegexNode,
    ci: bool,
    disjoint_next: bool,
    out: &mut Vec<AsciiOp>,
) -> bool {
    match node {
        RegexNode::Literal(ch) => {
            if (*ch as u32) >= 128 {
                return false;
            }
            let b = *ch as u8;
            if ci && b.is_ascii_alphabetic() {
                let mut m = [0u64; 2];
                mask_set_byte(&mut m, b.to_ascii_lowercase());
                mask_set_byte(&mut m, b.to_ascii_uppercase());
                out.push(AsciiOp::Mask(m));
            } else {
                out.push(AsciiOp::Byte(b));
            }
            true
        }
        RegexNode::Any => {
            let mut m = [u64::MAX; 2];
            m[0] &= !(1u64 << b'\n');
            out.push(AsciiOp::Mask(m));
            true
        }
        RegexNode::StartAnchor => {
            out.push(AsciiOp::StartAnchor);
            true
        }
        RegexNode::EndAnchor => {
            out.push(AsciiOp::EndAnchor);
            true
        }
        RegexNode::CaptureStart(i) => {
            if *i >= 16 {
                return false;
            }
            out.push(AsciiOp::CaptureStart(*i as u8));
            true
        }
        RegexNode::CaptureEnd(i) => {
            if *i >= 16 {
                return false;
            }
            out.push(AsciiOp::CaptureEnd(*i as u8));
            true
        }
        RegexNode::Digit(_) | RegexNode::Space(_) | RegexNode::Word(_) | RegexNode::Class(_) => {
            let Some((m, false)) = node_ascii_mask(node, ci) else {
                return false;
            };
            out.push(AsciiOp::Mask(m));
            true
        }
        RegexNode::Seq(inner) => compile_ascii_seq(inner, ci, out),
        RegexNode::Alt(branches) => {
            if branches.is_empty() {
                return false;
            }
            let mut end_jumps = Vec::with_capacity(branches.len());
            for (bi, br) in branches.iter().enumerate() {
                let is_last = bi + 1 == branches.len();
                let split_pc = if is_last {
                    None
                } else {
                    let pc = out.len();
                    out.push(AsciiOp::Split((pc + 1) as u32, 0));
                    Some(pc)
                };
                if !compile_ascii_seq(br, ci, out) {
                    return false;
                }
                if !is_last {
                    let jpc = out.len();
                    out.push(AsciiOp::Jump(0));
                    end_jumps.push(jpc);
                }
                if let Some(spc) = split_pc {
                    let next = out.len() as u32;
                    out[spc] = AsciiOp::Split((spc + 1) as u32, next);
                }
            }
            let end_pc = out.len() as u32;
            for jpc in end_jumps {
                out[jpc] = AsciiOp::Jump(end_pc);
            }
            true
        }
        RegexNode::Repeat {
            inner,
            min,
            max: None,
            greedy: true,
        } => {
            if let Some((m, false)) = node_ascii_mask(inner, ci) {
                if disjoint_next {
                    out.push(AsciiOp::RepeatMaskDisjoint { mask: m, min: *min });
                } else {
                    out.push(AsciiOp::RepeatMaskGreedy { mask: m, min: *min });
                }
                return true;
            }
            false
        }
        _ => false,
    }
}

fn compile_ascii_seq(seq: &[RegexNode], ci: bool, out: &mut Vec<AsciiOp>) -> bool {
    for (i, node) in seq.iter().enumerate() {
        let disjoint_next = if let RegexNode::Repeat {
            inner,
            max: None,
            greedy: true,
            ..
        } = node
            && let Some((atom_m, false)) = node_ascii_mask(inner, ci)
        {
            next_mandatory_ascii_mask(&seq[i + 1..], &[], ci)
                .is_some_and(|(next_m, has_non_ascii)| {
                    !has_non_ascii && masks_disjoint(atom_m, next_m)
                })
        } else {
            false
        };
        if !compile_ascii_node(node, ci, disjoint_next, out) {
            return false;
        }
    }
    true
}

fn compile_ascii_prog(nodes: &[RegexNode], ci: bool) -> Option<Vec<AsciiOp>> {
    let mut ops = Vec::with_capacity(nodes.len() * 2 + 1);
    if !compile_ascii_seq(nodes, ci, &mut ops) {
        return None;
    }
    ops.push(AsciiOp::Match);
    Some(ops)
}

#[derive(Copy, Clone)]
enum BtFrame {
    Pc { pc: u32, pos: usize },
    UndoCapStart { idx: u8, prev: Option<usize> },
    UndoCapEnd { idx: u8, prev: Option<usize> },
}

#[inline]
fn exec_ascii_prog(
    ops: &[AsciiOp],
    bytes: &[u8],
    start: usize,
    end: usize,
    captures: &mut [(Option<usize>, Option<usize>)],
) -> Option<usize> {
    const INLINE_BT: usize = 16;
    let mut pc: usize = 0;
    let mut pos: usize = start;
    let mut bt_inline = [BtFrame::Pc { pc: 0, pos: 0 }; INLINE_BT];
    let mut bt_len: usize = 0;
    let mut bt_spill: Vec<BtFrame> = Vec::new();
    let push_bt = |frame: BtFrame,
                   bt_inline: &mut [BtFrame; INLINE_BT],
                   bt_len: &mut usize,
                   bt_spill: &mut Vec<BtFrame>| {
        if *bt_len < INLINE_BT {
            bt_inline[*bt_len] = frame;
            *bt_len += 1;
        } else {
            bt_spill.push(frame);
        }
    };
    let pop_bt = |bt_inline: &[BtFrame; INLINE_BT],
                  bt_len: &mut usize,
                  bt_spill: &mut Vec<BtFrame>|
     -> Option<BtFrame> {
        if let Some(f) = bt_spill.pop() {
            return Some(f);
        }
        if *bt_len > 0 {
            *bt_len -= 1;
            return Some(bt_inline[*bt_len]);
        }
        None
    };
    loop {
        match ops[pc] {
            AsciiOp::Byte(b) => {
                if pos < end && bytes[pos] == b {
                    pos += 1;
                    pc += 1;
                    continue;
                }
            }
            AsciiOp::Mask(m) => {
                if pos < end && mask_has_byte(m, bytes[pos]) {
                    pos += 1;
                    pc += 1;
                    continue;
                }
            }
            AsciiOp::RepeatMaskDisjoint { mask, min } => {
                let s = pos;
                while pos < end && mask_has_byte(mask, bytes[pos]) {
                    pos += 1;
                }
                if pos - s >= min {
                    pc += 1;
                    continue;
                }
            }
            AsciiOp::RepeatMaskGreedy { mask, min } => {
                let s = pos;
                while pos < end && mask_has_byte(mask, bytes[pos]) {
                    pos += 1;
                }
                if pos - s >= min {
                    let next_pc = (pc + 1) as u32;
                    for p in (s + min)..pos {
                        push_bt(BtFrame::Pc { pc: next_pc, pos: p }, &mut bt_inline, &mut bt_len, &mut bt_spill);
                    }
                    pc += 1;
                    continue;
                }
            }
            AsciiOp::StartAnchor => {
                if pos == 0 {
                    pc += 1;
                    continue;
                }
            }
            AsciiOp::EndAnchor => {
                if pos == end {
                    pc += 1;
                    continue;
                }
            }
            AsciiOp::CaptureStart(i) => {
                let slot = &mut captures[i as usize];
                if bt_len > 0 || !bt_spill.is_empty() {
                    push_bt(
                        BtFrame::UndoCapStart {
                            idx: i,
                            prev: slot.0,
                        },
                        &mut bt_inline,
                        &mut bt_len,
                        &mut bt_spill,
                    );
                }
                slot.0 = Some(pos);
                pc += 1;
                continue;
            }
            AsciiOp::CaptureEnd(i) => {
                let slot = &mut captures[i as usize];
                if bt_len > 0 || !bt_spill.is_empty() {
                    push_bt(
                        BtFrame::UndoCapEnd {
                            idx: i,
                            prev: slot.1,
                        },
                        &mut bt_inline,
                        &mut bt_len,
                        &mut bt_spill,
                    );
                }
                slot.1 = Some(pos);
                pc += 1;
                continue;
            }
            AsciiOp::Jump(t) => {
                pc = t as usize;
                continue;
            }
            AsciiOp::Split(a, b) => {
                push_bt(
                    BtFrame::Pc { pc: b, pos },
                    &mut bt_inline,
                    &mut bt_len,
                    &mut bt_spill,
                );
                pc = a as usize;
                continue;
            }
            AsciiOp::Match => return Some(pos),
        }
        // Backtrack on mismatch.
        loop {
            match pop_bt(&bt_inline, &mut bt_len, &mut bt_spill)? {
                BtFrame::Pc {
                    pc: bpc,
                    pos: bpos,
                } => {
                    pc = bpc as usize;
                    pos = bpos;
                    break;
                }
                BtFrame::UndoCapStart { idx, prev } => {
                    captures[idx as usize].0 = prev;
                }
                BtFrame::UndoCapEnd { idx, prev } => {
                    captures[idx as usize].1 = prev;
                }
            }
        }
    }
}

fn compile_regex_jit_seq(
    seq: &[RegexNode],
    rest: &[&[RegexNode]],
    ci: bool,
    at_regex_end: bool,
    out: &mut Vec<rucl_jit::regex_arm64::RegexJitOp>,
) -> bool {
    use rucl_jit::regex_arm64::RegexJitOp;
    for (i, node) in seq.iter().enumerate() {
        let rest_all_end = at_regex_end
            && seq[i + 1..]
                .iter()
                .all(|n| matches!(n, RegexNode::CaptureEnd(_) | RegexNode::EndAnchor));
        match node {
            RegexNode::Literal(ch) => {
                if (*ch as u32) >= 128 {
                    return false;
                }
                let b = *ch as u8;
                if ci && b.is_ascii_alphabetic() {
                    let mut m = [0_u64; 2];
                    mask_set_byte(&mut m, b.to_ascii_lowercase());
                    mask_set_byte(&mut m, b.to_ascii_uppercase());
                    out.push(RegexJitOp::Mask(m));
                } else {
                    out.push(RegexJitOp::Byte(b));
                }
            }
            RegexNode::Any => {
                let mut m = [u64::MAX; 2];
                m[0] &= !(1_u64 << b'\n');
                out.push(RegexJitOp::Mask(m));
            }
            RegexNode::StartAnchor => out.push(RegexJitOp::StartAnchor),
            RegexNode::EndAnchor => out.push(RegexJitOp::EndAnchor),
            RegexNode::CaptureStart(c) => {
                if *c >= 16 {
                    return false;
                }
                out.push(RegexJitOp::CaptureStart(*c as u8));
            }
            RegexNode::CaptureEnd(c) => {
                if *c >= 16 {
                    return false;
                }
                out.push(RegexJitOp::CaptureEnd(*c as u8));
            }
            RegexNode::Digit(_)
            | RegexNode::Space(_)
            | RegexNode::Word(_)
            | RegexNode::Class(_) => {
                let Some((m, false)) = node_ascii_mask(node, ci) else {
                    return false;
                };
                out.push(RegexJitOp::Mask(m));
            }
            RegexNode::Seq(inner) => {
                let mut next_rest = Vec::with_capacity(rest.len() + 1);
                next_rest.push(&seq[i + 1..]);
                next_rest.extend_from_slice(rest);
                if !compile_regex_jit_seq(inner, &next_rest, ci, rest_all_end, out) {
                    return false;
                }
            }
            RegexNode::Repeat {
                inner,
                min,
                max: None,
                greedy: true,
            } => {
                let Some((atom_m, false)) = node_ascii_mask(inner, ci) else {
                    return false;
                };
                let is_disjoint = next_mandatory_ascii_mask(&seq[i + 1..], rest, ci)
                    .is_some_and(|(next_m, has_non_ascii)| {
                        !has_non_ascii && masks_disjoint(atom_m, next_m)
                    })
                    || rest_all_end;
                if !is_disjoint || *min > usize::from(u16::MAX) {
                    return false;
                }
                out.push(RegexJitOp::RepeatMaskDisjoint {
                    mask: atom_m,
                    min: *min as u16,
                });
            }
            RegexNode::Alt(branches) if branches.len() == 2 => {
                // Fast deterministic 2-branch literal alternation with disjoint first bytes
                // (e.g. `(GET|POST)`): no backtracking past the branch is ever needed!
                let br_lits = |b: &[RegexNode]| -> Option<Vec<char>> {
                    b.iter()
                        .map(|n| match n {
                            RegexNode::Literal(c) if (*c as u32) < 128 => Some(*c),
                            _ => None,
                        })
                        .collect()
                };
                let (Some(b0), Some(b1)) = (br_lits(&branches[0]), br_lits(&branches[1])) else {
                    return false;
                };
                if b0.is_empty() || b1.is_empty() {
                    return false;
                }
                let first_eq = if ci {
                    b0[0].eq_ignore_ascii_case(&b1[0])
                } else {
                    b0[0] == b1[0]
                };
                if first_eq {
                    return false;
                }
                out.push(RegexJitOp::SavePos);
                let set_fail_idx = out.len();
                out.push(RegexJitOp::SetFailOp(0));
                if !compile_regex_jit_seq(&branches[0], &[], ci, false, out) {
                    return false;
                }
                out.push(RegexJitOp::ClearFail);
                let jump_end_idx = out.len();
                out.push(RegexJitOp::JumpOp(0));
                let br1_start = out.len() as u32;
                out[set_fail_idx] = RegexJitOp::SetFailOp(br1_start);
                out.push(RegexJitOp::RestorePos);
                if !compile_regex_jit_seq(&branches[1], &[], ci, false, out) {
                    return false;
                }
                let end_idx = out.len() as u32;
                out[jump_end_idx] = RegexJitOp::JumpOp(end_idx);
            }
            _ => return false,
        }
    }
    true
}

fn compile_native_regex(
    nodes: &[RegexNode],
    ci: bool,
) -> Option<std::sync::Arc<rucl_jit::regex_arm64::CompiledRegexJit>> {
    let mut ops = Vec::with_capacity(nodes.len() * 2);
    if !compile_regex_jit_seq(nodes, &[], ci, true, &mut ops) {
        return None;
    }
    rucl_jit::regex_arm64::compile_regex_arm64(&ops)
}

struct CompiledRegex {
    nodes: Vec<RegexNode>,
    ascii_prog: Option<Vec<AsciiOp>>,
    native_jit: Option<std::sync::Arc<rucl_jit::regex_arm64::CompiledRegexJit>>,
    num_captures: usize,
    case_insensitive: bool,
    anchored_start: bool,
    start_mask: Option<AsciiMask>,
    disjoint_prefix: Option<(usize, AsciiMask, AsciiMask)>,
    disjoint_next_byte: Option<u8>,
}

struct RegexHints {
    anchored_start: bool,
    start_mask: Option<AsciiMask>,
    disjoint_prefix: Option<(usize, AsciiMask, AsciiMask)>,
    disjoint_next_byte: Option<u8>,
}

#[inline]
const fn mask_single_byte(mask: AsciiMask) -> Option<u8> {
    match (mask[0].count_ones(), mask[1].count_ones()) {
        (1, 0) => Some(mask[0].trailing_zeros() as u8),
        (0, 1) => Some((64 + mask[1].trailing_zeros()) as u8),
        _ => None,
    }
}

fn node_ascii_mask(node: &RegexNode, ci: bool) -> Option<([u64; 2], bool)> {
    let mut mask = [0u64; 2];
    match node {
        RegexNode::Literal(ch) => {
            if (*ch as u32) < 128 {
                let b = *ch as u8;
                mask_set_byte(&mut mask, b);
                if ci {
                    mask_set_byte(&mut mask, b.to_ascii_lowercase());
                    mask_set_byte(&mut mask, b.to_ascii_uppercase());
                }
                Some((mask, false))
            } else {
                Some((mask, true))
            }
        }
        RegexNode::Any => {
            for b in 0u8..128u8 {
                if b != b'\n' {
                    mask_set_byte(&mut mask, b);
                }
            }
            Some((mask, true))
        }
        RegexNode::Digit(neg) => {
            for b in b'0'..=b'9' {
                mask_set_byte(&mut mask, b);
            }
            if *neg {
                mask[0] = !mask[0];
                mask[1] = !mask[1];
                Some((mask, true))
            } else {
                Some((mask, false))
            }
        }
        RegexNode::Space(neg) => {
            for b in 0u8..128u8 {
                if (b as char).is_ascii_whitespace() {
                    mask_set_byte(&mut mask, b);
                }
            }
            if *neg {
                mask[0] = !mask[0];
                mask[1] = !mask[1];
                Some((mask, true))
            } else {
                Some((mask, false))
            }
        }
        RegexNode::Word(neg) => {
            for b in 0u8..128u8 {
                let c = b as char;
                if c.is_ascii_alphanumeric() || c == '_' {
                    mask_set_byte(&mut mask, b);
                }
            }
            if *neg {
                mask[0] = !mask[0];
                mask[1] = !mask[1];
                Some((mask, true))
            } else {
                Some((mask, false))
            }
        }
        RegexNode::Class(cls) => {
            Some((if ci { cls.lut_ci } else { cls.lut_cs }, false))
        }
        _ => None,
    }
}

fn first_mandatory_ascii_mask(seq: &[RegexNode], ci: bool) -> Option<(AsciiMask, bool)> {
    for node in seq {
        match node {
            RegexNode::CaptureStart(_)
            | RegexNode::CaptureEnd(_)
            | RegexNode::StartAnchor
            | RegexNode::EndAnchor
            | RegexNode::WordBoundary(_) => {}
            RegexNode::Seq(inner) => {
                return first_mandatory_ascii_mask(inner, ci);
            }
            RegexNode::Alt(branches) => {
                let mut acc = [0u64; 2];
                let mut non_ascii = false;
                for br in branches {
                    let (m, na) = first_mandatory_ascii_mask(br, ci)?;
                    acc[0] |= m[0];
                    acc[1] |= m[1];
                    non_ascii |= na;
                }
                return Some((acc, non_ascii));
            }
            RegexNode::Repeat { inner, min, .. } => {
                if *min == 0 {
                    return None;
                }
                return match inner.as_ref() {
                    RegexNode::Seq(inner_seq) => first_mandatory_ascii_mask(inner_seq, ci),
                    other => node_ascii_mask(other, ci),
                };
            }
            other => return node_ascii_mask(other, ci),
        }
    }
    None
}

fn next_mandatory_ascii_mask(
    tail: &[RegexNode],
    rest: &[&[RegexNode]],
    ci: bool,
) -> Option<(AsciiMask, bool)> {
    for (idx, node) in tail.iter().enumerate() {
        match node {
            RegexNode::CaptureStart(_) | RegexNode::CaptureEnd(_) => {}
            _ => return first_mandatory_ascii_mask(&tail[idx..], ci),
        }
    }
    for &seg in rest {
        if let Some(res) = first_mandatory_ascii_mask(seg, ci) {
            return Some(res);
        }
        let captures_only = seg
            .iter()
            .all(|n| matches!(n, RegexNode::CaptureStart(_) | RegexNode::CaptureEnd(_)));
        if !captures_only {
            return None;
        }
    }
    None
}

fn find_disjoint_prefix(
    seq: &[RegexNode],
    rest: &[&[RegexNode]],
    ci: bool,
) -> Option<(usize, AsciiMask, AsciiMask)> {
    for (idx, node) in seq.iter().enumerate() {
        match node {
            RegexNode::CaptureStart(_) | RegexNode::CaptureEnd(_) => {}
            RegexNode::Seq(inner) => {
                let mut next_rest = Vec::with_capacity(rest.len() + 1);
                next_rest.push(&seq[idx + 1..]);
                next_rest.extend_from_slice(rest);
                return find_disjoint_prefix(inner, &next_rest, ci);
            }
            RegexNode::Repeat {
                inner,
                min,
                max: None,
                greedy: true,
            } if *min >= 1 => {
                if let Some((atom_m, false)) = node_ascii_mask(inner, ci)
                    && let Some((next_m, false)) =
                        next_mandatory_ascii_mask(&seq[idx + 1..], rest, ci)
                    && masks_disjoint(atom_m, next_m)
                {
                    return Some((*min, atom_m, next_m));
                }
                return None;
            }
            _ => return None,
        }
    }
    None
}

fn compute_regex_hints(nodes: &[RegexNode], ci: bool) -> RegexHints {
    let mut anchored_start = false;
    for node in nodes {
        match node {
            RegexNode::CaptureStart(_) | RegexNode::CaptureEnd(_) => {}
            RegexNode::StartAnchor => {
                anchored_start = true;
                break;
            }
            _ => break,
        }
    }
    let start_mask = first_mandatory_ascii_mask(nodes, ci).map(|(m, _)| m);
    let disjoint_prefix = if anchored_start {
        None
    } else {
        find_disjoint_prefix(nodes, &[], ci)
    };
    let disjoint_next_byte = disjoint_prefix.and_then(|(_, _, next_m)| mask_single_byte(next_m));
    RegexHints {
        anchored_start,
        start_mask,
        disjoint_prefix,
        disjoint_next_byte,
    }
}

struct RegexMatch {
    start: usize,
    end: usize,
    captures: Vec<(Option<usize>, Option<usize>)>,
}

thread_local! {
    static REGEX_CACHE: RefCell<HashMap<String, Rc<CompiledRegex>>> = RefCell::new(HashMap::new());
}

type RegexMruEntry = Option<(String, Rc<CompiledRegex>)>;

thread_local! {
    static REGEX_MRU: std::cell::RefCell<[RegexMruEntry; 2]> =
        const { std::cell::RefCell::new([None, None]) };
}

fn compile_cached_regex(pattern: &str) -> Result<Rc<CompiledRegex>, String> {
    if let Some(hit) = REGEX_MRU.with(|mru| {
        let slots = mru.borrow();
        if let Some((ref k, ref v)) = slots[0]
            && k == pattern
        {
            return Some(Rc::clone(v));
        }
        if let Some((ref k, ref v)) = slots[1]
            && k == pattern
        {
            return Some(Rc::clone(v));
        }
        None
    }) {
        return Ok(hit);
    }
    let compiled: Rc<CompiledRegex> = REGEX_CACHE.with(|cell| {
        if let Some(hit) = cell.borrow().get(pattern) {
            return Ok::<_, String>(Rc::clone(hit));
        }
        let compiled = Rc::new(RegexParser::new(pattern).parse()?);
        let mut map = cell.borrow_mut();
        if map.len() >= 256 {
            map.clear();
        }
        map.insert(pattern.to_string(), Rc::clone(&compiled));
        Ok(compiled)
    })?;
    REGEX_MRU.with(|mru| {
        let mut slots = mru.borrow_mut();
        slots[1] = slots[0].take();
        slots[0] = Some((pattern.to_string(), Rc::clone(&compiled)));
    });
    Ok(compiled)
}

struct RegexParser {
    chars: Vec<char>,
    pos: usize,
    num_captures: usize,
    case_insensitive: bool,
}

impl RegexParser {
    fn new(pattern: &str) -> Self {
        Self {
            chars: pattern.chars().collect(),
            pos: 0,
            num_captures: 0,
            case_insensitive: false,
        }
    }

    fn parse(mut self) -> Result<CompiledRegex, String> {
        let nodes = self.parse_alt(false)?;
        let hints = compute_regex_hints(&nodes, self.case_insensitive);
        let ascii_prog = compile_ascii_prog(&nodes, self.case_insensitive);
        let native_jit = compile_native_regex(&nodes, self.case_insensitive);
        Ok(CompiledRegex {
            nodes,
            ascii_prog,
            native_jit,
            num_captures: self.num_captures,
            case_insensitive: self.case_insensitive,
            anchored_start: hints.anchored_start,
            start_mask: hints.start_mask,
            disjoint_prefix: hints.disjoint_prefix,
            disjoint_next_byte: hints.disjoint_next_byte,
        })
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn parse_alt(&mut self, in_group: bool) -> Result<Vec<RegexNode>, String> {
        let mut branches = Vec::new();
        branches.push(self.parse_seq(in_group)?);
        while self.peek() == Some('|') {
            self.next();
            branches.push(self.parse_seq(in_group)?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap())
        } else {
            Ok(vec![RegexNode::Alt(branches)])
        }
    }

    fn parse_seq(&mut self, in_group: bool) -> Result<Vec<RegexNode>, String> {
        let mut seq = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || (in_group && c == ')') {
                break;
            }
            let atom = self.parse_atom()?;
            if let Some(node) = self.parse_quantifier(atom)? {
                seq.push(node);
            }
        }
        Ok(seq)
    }

    fn parse_atom(&mut self) -> Result<RegexNode, String> {
        let c = self
            .next()
            .ok_or_else(|| "Unexpected end of regex".to_string())?;
        match c {
            '^' => Ok(RegexNode::StartAnchor),
            '$' => Ok(RegexNode::EndAnchor),
            '.' => Ok(RegexNode::Any),
            '[' => self.parse_class(),
            '(' => {
                let mut cap_idx = None;
                if self.peek() == Some('?') {
                    self.next();
                    match self.peek() {
                        Some(':') => {
                            self.next();
                        }
                        Some('i') => {
                            self.next();
                            if self.peek() == Some(')') {
                                self.next();
                                self.case_insensitive = true;
                                return Ok(RegexNode::Seq(Vec::new()));
                            }
                            if self.peek() == Some(':') {
                                self.next();
                                self.case_insensitive = true;
                            }
                        }
                        _ => {}
                    }
                } else {
                    cap_idx = Some(self.num_captures);
                    self.num_captures += 1;
                }
                let inner = self.parse_alt(true)?;
                if self.next() != Some(')') {
                    return Err("Unclosed '(' in regex".to_string());
                }
                if let Some(id) = cap_idx {
                    let mut wrapped = Vec::with_capacity(inner.len() + 2);
                    wrapped.push(RegexNode::CaptureStart(id));
                    wrapped.extend(inner);
                    wrapped.push(RegexNode::CaptureEnd(id));
                    Ok(RegexNode::Seq(wrapped))
                } else {
                    Ok(RegexNode::Seq(inner))
                }
            }
            '\\' => {
                let esc = self
                    .next()
                    .ok_or_else(|| "Trailing backslash in regex".to_string())?;
                Ok(match esc {
                    'd' => RegexNode::Digit(false),
                    'D' => RegexNode::Digit(true),
                    's' => RegexNode::Space(false),
                    'S' => RegexNode::Space(true),
                    'w' => RegexNode::Word(false),
                    'W' => RegexNode::Word(true),
                    'b' => RegexNode::WordBoundary(false),
                    'B' => RegexNode::WordBoundary(true),
                    'n' => RegexNode::Literal('\n'),
                    'r' => RegexNode::Literal('\r'),
                    't' => RegexNode::Literal('\t'),
                    other => RegexNode::Literal(other),
                })
            }
            other => Ok(RegexNode::Literal(other)),
        }
    }

    fn parse_class(&mut self) -> Result<RegexNode, String> {
        let mut cls = CharClass {
            negated: false,
            ranges: Vec::new(),
            chars: Vec::new(),
            shortcut_mask: 0,
            lut_cs: [0; 2],
            lut_ci: [0; 2],
            has_non_ascii: false,
        };
        if self.peek() == Some('^') {
            self.next();
            cls.negated = true;
        }
        let mut first = true;
        while let Some(c) = self.next() {
            if c == ']' && !first {
                cls.build_luts();
                return Ok(RegexNode::Class(cls));
            }
            first = false;
            if c == '\\' {
                let esc = self
                    .next()
                    .ok_or_else(|| "Trailing backslash in regex class".to_string())?;
                match esc {
                    'd' => cls.shortcut_mask |= 1,
                    'w' => cls.shortcut_mask |= 2,
                    's' => cls.shortcut_mask |= 4,
                    'n' => cls.chars.push('\n'),
                    't' => cls.chars.push('\t'),
                    'r' => cls.chars.push('\r'),
                    other => cls.chars.push(other),
                }
                continue;
            }
            if self.peek() == Some('-')
                && self
                    .chars
                    .get(self.pos + 1)
                    .copied()
                    .is_some_and(|hi| hi != ']')
            {
                self.next();
                let hi = self.next().unwrap();
                cls.ranges.push((c, hi));
            } else {
                cls.chars.push(c);
            }
        }
        Err("Unclosed '[' in regex".to_string())
    }

    fn parse_quantifier(&mut self, atom: RegexNode) -> Result<Option<RegexNode>, String> {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.next();
                (0, None)
            }
            Some('+') => {
                self.next();
                (1, None)
            }
            Some('?') => {
                self.next();
                (0, Some(1))
            }
            Some('{') => {
                let save = self.pos;
                self.next();
                if let Some(bounds) = self.parse_brace_bounds() {
                    bounds
                } else {
                    self.pos = save;
                    return Ok(Some(atom));
                }
            }
            _ => return Ok(Some(atom)),
        };
        let mut greedy = true;
        if self.peek() == Some('?') {
            self.next();
            greedy = false;
        }
        Ok(Some(RegexNode::Repeat {
            inner: Box::new(atom),
            min,
            max,
            greedy,
        }))
    }

    fn parse_brace_bounds(&mut self) -> Option<(usize, Option<usize>)> {
        let mut min_s = String::new();
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            min_s.push(self.next().unwrap());
        }
        let min: usize = min_s.parse().ok()?;
        match self.next()? {
            '}' => Some((min, Some(min))),
            ',' => {
                if self.peek() == Some('}') {
                    self.next();
                    Some((min, None))
                } else {
                    let mut max_s = String::new();
                    while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                        max_s.push(self.next().unwrap());
                    }
                    if self.next() != Some('}') {
                        return None;
                    }
                    let max: usize = max_s.parse().ok()?;
                    Some((min, Some(max)))
                }
            }
            _ => None,
        }
    }
}

impl CompiledRegex {
    fn find_in(&self, target: &str, start: usize, end: usize) -> Option<RegexMatch> {
        if target.is_ascii() {
            let bytes = target.as_bytes();
            return self.find_in_slice(&AsciiSlice(bytes), start, end);
        }
        let chars: Vec<char> = target.chars().collect();
        self.find_in_slice(&CharSlice(&chars), start, end)
    }

    fn find_in_chars(&self, chars: &[char], start: usize, end: usize) -> Option<RegexMatch> {
        self.find_in_slice(&CharSlice(chars), start, end)
    }

    fn find_into_slice<T: RegexText + ?Sized>(
        &self,
        text: &T,
        start: usize,
        end: usize,
        captures: &mut [(Option<usize>, Option<usize>)],
    ) -> Option<(usize, usize)> {
        if self.anchored_start && start > 0 {
            return None;
        }
        let max_try = if self.anchored_start { start } else { end };
        if let Some(bytes) = text.ascii_bytes() {
            let mut try_pos = start;
            while try_pos <= max_try {
                if let (Some((min_rep, atom_m, _)), Some(needle)) =
                    (self.disjoint_prefix, self.disjoint_next_byte)
                {
                    let search_from = try_pos.saturating_add(min_rep);
                    if search_from >= end {
                        break;
                    }
                    let Some(rel) = memchr::memchr(needle, &bytes[search_from..end]) else {
                        break;
                    };
                    let pivot = search_from + rel;
                    let mut s = pivot;
                    while s > try_pos && mask_has_byte(atom_m, bytes[s - 1]) {
                        s -= 1;
                    }
                    if pivot - s < min_rep || s > max_try {
                        try_pos = pivot + 1;
                        continue;
                    }
                    if let Some(ref jit) = self.native_jit {
                        let mut raw_caps = [-1_i64; 16 * 2];
                        let n = captures.len().min(16);
                        if let Some(m_end) = jit.exec(bytes, s, end, &mut raw_caps[..n * 2]) {
                            for i in 0..n {
                                let cs = raw_caps[i * 2];
                                let ce = raw_caps[i * 2 + 1];
                                captures[i] = (
                                    (cs >= 0).then_some(cs as usize),
                                    (ce >= 0).then_some(ce as usize),
                                );
                            }
                            return Some((s, m_end));
                        }
                    } else if let Some(ref prog) = self.ascii_prog {
                        captures.fill((None, None));
                        if let Some(m_end) = exec_ascii_prog(prog, bytes, s, end, captures) {
                            return Some((s, m_end));
                        }
                    } else {
                        captures.fill((None, None));
                        if let Some(m_end) =
                            self.match_seq(&self.nodes, &[], text, s, end, captures)
                        {
                            return Some((s, m_end));
                        }
                    }
                    try_pos = pivot + 1;
                    continue;
                }
                if let Some(sm) = self.start_mask {
                    while try_pos < end && try_pos <= max_try && !mask_has_byte(sm, bytes[try_pos])
                    {
                        try_pos += 1;
                    }
                    if try_pos >= end || try_pos > max_try {
                        break;
                    }
                }
                if let Some((min_rep, atom_m, next_m)) = self.disjoint_prefix {
                    let mut p = try_pos;
                    while p < end && mask_has_byte(atom_m, bytes[p]) {
                        p += 1;
                    }
                    if p - try_pos < min_rep || p >= end || !mask_has_byte(next_m, bytes[p]) {
                        try_pos = p + 1;
                        continue;
                    }
                }
                if let Some(ref jit) = self.native_jit {
                    let mut raw_caps = [-1_i64; 16 * 2];
                    let n = captures.len().min(16);
                    if let Some(m_end) = jit.exec(bytes, try_pos, end, &mut raw_caps[..n * 2]) {
                        for i in 0..n {
                            let cs = raw_caps[i * 2];
                            let ce = raw_caps[i * 2 + 1];
                            captures[i] = (
                                (cs >= 0).then_some(cs as usize),
                                (ce >= 0).then_some(ce as usize),
                            );
                        }
                        return Some((try_pos, m_end));
                    }
                } else if let Some(ref prog) = self.ascii_prog {
                    captures.fill((None, None));
                    if let Some(m_end) = exec_ascii_prog(prog, bytes, try_pos, end, captures) {
                        return Some((try_pos, m_end));
                    }
                } else {
                    captures.fill((None, None));
                    if let Some(m_end) =
                        self.match_seq(&self.nodes, &[], text, try_pos, end, captures)
                    {
                        return Some((try_pos, m_end));
                    }
                }
                try_pos += 1;
            }
            return None;
        }
        for try_pos in start..=max_try {
            captures.fill((None, None));
            if let Some(m_end) = self.match_seq(&self.nodes, &[], text, try_pos, end, captures) {
                return Some((try_pos, m_end));
            }
        }
        None
    }

    fn find_in_slice<T: RegexText + ?Sized>(
        &self,
        text: &T,
        start: usize,
        end: usize,
    ) -> Option<RegexMatch> {
        let mut captures = vec![(None, None); self.num_captures];
        self.find_into_slice(text, start, end, &mut captures)
            .map(|(ms, me)| RegexMatch {
                start: ms,
                end: me,
                captures,
            })
    }

    #[inline]
    fn match_single_char(&self, node: &RegexNode, ch: char) -> Option<bool> {
        Some(match node {
            RegexNode::Literal(expected) => {
                if self.case_insensitive {
                    ch.eq_ignore_ascii_case(expected)
                } else {
                    ch == *expected
                }
            }
            RegexNode::Any => ch != '\n',
            RegexNode::Digit(neg) => ch.is_ascii_digit() != *neg,
            RegexNode::Space(neg) => ch.is_ascii_whitespace() != *neg,
            RegexNode::Word(neg) => (ch.is_ascii_alphanumeric() || ch == '_') != *neg,
            RegexNode::Class(cls) => cls.matches(ch, self.case_insensitive),
            _ => return None,
        })
    }

    fn match_seq<T: RegexText + ?Sized>(
        &self,
        seq: &[RegexNode],
        rest: &[&[RegexNode]],
        text: &T,
        pos: usize,
        end: usize,
        caps: &mut [(Option<usize>, Option<usize>)],
    ) -> Option<usize> {
        if seq.is_empty() {
            return if rest.is_empty() {
                Some(pos)
            } else {
                self.match_seq(rest[0], &rest[1..], text, pos, end, caps)
            };
        }
        match &seq[0] {
            RegexNode::Literal(expected) => {
                if pos < end {
                    let ch = text.char_at(pos);
                    let eq = if self.case_insensitive {
                        ch.eq_ignore_ascii_case(expected)
                    } else {
                        ch == *expected
                    };
                    if eq {
                        return self.match_seq(&seq[1..], rest, text, pos + 1, end, caps);
                    }
                }
                None
            }
            RegexNode::Any => {
                if pos < end && text.char_at(pos) != '\n' {
                    self.match_seq(&seq[1..], rest, text, pos + 1, end, caps)
                } else {
                    None
                }
            }
            RegexNode::StartAnchor => {
                if pos == 0 {
                    self.match_seq(&seq[1..], rest, text, pos, end, caps)
                } else {
                    None
                }
            }
            RegexNode::EndAnchor => {
                if pos == end {
                    self.match_seq(&seq[1..], rest, text, pos, end, caps)
                } else {
                    None
                }
            }
            RegexNode::WordBoundary(neg) => {
                let is_w =
                    |p: Option<char>| p.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
                let left = if pos > 0 {
                    Some(text.char_at(pos - 1))
                } else {
                    None
                };
                let right = if pos < end {
                    Some(text.char_at(pos))
                } else {
                    None
                };
                let is_bound = is_w(left) != is_w(right);
                if is_bound != *neg {
                    self.match_seq(&seq[1..], rest, text, pos, end, caps)
                } else {
                    None
                }
            }
            RegexNode::Digit(neg) => {
                if pos < end && (text.char_at(pos).is_ascii_digit() != *neg) {
                    self.match_seq(&seq[1..], rest, text, pos + 1, end, caps)
                } else {
                    None
                }
            }
            RegexNode::Space(neg) => {
                if pos < end && (text.char_at(pos).is_ascii_whitespace() != *neg) {
                    self.match_seq(&seq[1..], rest, text, pos + 1, end, caps)
                } else {
                    None
                }
            }
            RegexNode::Word(neg) => {
                if pos < end {
                    let ch = text.char_at(pos);
                    let w = ch.is_ascii_alphanumeric() || ch == '_';
                    if w != *neg {
                        return self.match_seq(&seq[1..], rest, text, pos + 1, end, caps);
                    }
                }
                None
            }
            RegexNode::Class(cls) => {
                if pos < end && cls.matches(text.char_at(pos), self.case_insensitive) {
                    self.match_seq(&seq[1..], rest, text, pos + 1, end, caps)
                } else {
                    None
                }
            }
            RegexNode::Alt(branches) => {
                let mut next_rest = Vec::with_capacity(rest.len() + 1);
                next_rest.push(&seq[1..]);
                next_rest.extend_from_slice(rest);
                let snap = (!caps.is_empty()).then(|| CaptureSave::save(caps));
                for br in branches {
                    if let Some(m) = self.match_seq(br, &next_rest, text, pos, end, caps) {
                        return Some(m);
                    }
                    if let Some(ref s) = snap {
                        s.restore(caps);
                    }
                }
                None
            }
            RegexNode::Seq(inner) => {
                let mut next_rest = Vec::with_capacity(rest.len() + 1);
                next_rest.push(&seq[1..]);
                next_rest.extend_from_slice(rest);
                let snap = (!caps.is_empty()).then(|| CaptureSave::save(caps));
                if let Some(m) = self.match_seq(inner, &next_rest, text, pos, end, caps) {
                    return Some(m);
                }
                if let Some(ref s) = snap {
                    s.restore(caps);
                }
                None
            }
            RegexNode::CaptureStart(id) => {
                let saved = caps[*id];
                caps[*id] = (Some(pos), None);
                let res = self.match_seq(&seq[1..], rest, text, pos, end, caps);
                if res.is_none() {
                    caps[*id] = saved;
                }
                res
            }
            RegexNode::CaptureEnd(id) => {
                let saved = caps[*id];
                caps[*id].1 = Some(pos);
                let res = self.match_seq(&seq[1..], rest, text, pos, end, caps);
                if res.is_none() {
                    caps[*id] = saved;
                }
                res
            }
            RegexNode::Repeat {
                inner,
                min,
                max,
                greedy,
            } => self.match_repeat(
                inner,
                *min,
                *max,
                *greedy,
                &seq[1..],
                rest,
                text,
                pos,
                end,
                caps,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn match_repeat<T: RegexText + ?Sized>(
        &self,
        atom: &RegexNode,
        min: usize,
        max: Option<usize>,
        greedy: bool,
        tail: &[RegexNode],
        rest: &[&[RegexNode]],
        text: &T,
        pos: usize,
        end: usize,
        caps: &mut [(Option<usize>, Option<usize>)],
    ) -> Option<usize> {
        // Zero-allocation fast path for single-character leaf atoms (`Literal`, `.`, `\d`, `\s`, `\w`, `[...]`)
        if self.match_single_char(atom, '\0').is_some() {
            let mut cur = pos;
            for _ in 0..min {
                if cur >= end
                    || !self
                        .match_single_char(atom, text.char_at(cur))
                        .unwrap_or(false)
                {
                    return None;
                }
                cur += 1;
            }
            let extra_limit = max.map_or(usize::MAX, |m| m.saturating_sub(min));
            let mut max_pos = cur;
            while max_pos < end
                && (max_pos - cur) < extra_limit
                && self
                    .match_single_char(atom, text.char_at(max_pos))
                    .unwrap_or(false)
            {
                max_pos += 1;
            }
            let next_m = next_mandatory_ascii_mask(tail, rest, self.case_insensitive);
            let atom_m = node_ascii_mask(atom, self.case_insensitive);
            let disjoint_next = matches!(
                (atom_m, next_m),
                (Some((am, false)), Some((nm, false))) if masks_disjoint(am, nm)
            );
            if disjoint_next && let Some((nm, false)) = next_m {
                if max_pos >= end || !mask_matches_char(nm, text.char_at(max_pos)) {
                    return None;
                }
                return self.match_seq(tail, rest, text, max_pos, end, caps);
            }
            if caps.is_empty() {
                let next_mask_strict = match next_m {
                    Some((nm, false)) => Some(nm),
                    _ => None,
                };
                if greedy {
                    for p in (cur..=max_pos).rev() {
                        if let Some(nm) = next_mask_strict
                            && (p >= end || !mask_matches_char(nm, text.char_at(p)))
                        {
                            continue;
                        }
                        if let Some(m) = self.match_seq(tail, rest, text, p, end, caps) {
                            return Some(m);
                        }
                    }
                } else {
                    for p in cur..=max_pos {
                        if let Some(nm) = next_mask_strict
                            && (p >= end || !mask_matches_char(nm, text.char_at(p)))
                        {
                            continue;
                        }
                        if let Some(m) = self.match_seq(tail, rest, text, p, end, caps) {
                            return Some(m);
                        }
                    }
                }
                return None;
            }
            let snap = CaptureSave::save(caps);
            let next_mask_strict = match next_m {
                Some((nm, false)) => Some(nm),
                _ => None,
            };
            if greedy {
                for p in (cur..=max_pos).rev() {
                    if let Some(nm) = next_mask_strict
                        && (p >= end || !mask_matches_char(nm, text.char_at(p)))
                    {
                        continue;
                    }
                    if let Some(m) = self.match_seq(tail, rest, text, p, end, caps) {
                        return Some(m);
                    }
                    snap.restore(caps);
                }
            } else {
                for p in cur..=max_pos {
                    if let Some(nm) = next_mask_strict
                        && (p >= end || !mask_matches_char(nm, text.char_at(p)))
                    {
                        continue;
                    }
                    if let Some(m) = self.match_seq(tail, rest, text, p, end, caps) {
                        return Some(m);
                    }
                    snap.restore(caps);
                }
            }
            return None;
        }

        let one_atom = std::slice::from_ref(atom);
        // Satisfy mandatory `min` repetitions iteratively first
        let mut cur = pos;
        let mut count = 0usize;
        if min > 0 {
            let snap = caps.to_vec();
            while count < min {
                let Some(next_pos) = self.match_seq(one_atom, &[], text, cur, end, caps) else {
                    caps.copy_from_slice(&snap);
                    return None;
                };
                cur = next_pos;
                count += 1;
            }
            return self.match_repeat(
                atom,
                0,
                max.map(|m| m.saturating_sub(min)),
                greedy,
                tail,
                rest,
                text,
                cur,
                end,
                caps,
            );
        }

        // Now min == 0: collect all reachable step positions and capture snapshots up to `max`
        let limit = max.unwrap_or(usize::MAX);
        let mut states: Vec<(usize, CaptureSnap)> = vec![(pos, caps.to_vec())];
        let mut cur_pos = pos;
        let mut cur_caps = caps.to_vec();
        while states.len() - 1 < limit {
            let Some(next_p) = self.match_seq(one_atom, &[], text, cur_pos, end, &mut cur_caps)
            else {
                break;
            };
            if next_p == cur_pos {
                break;
            }
            cur_pos = next_p;
            states.push((cur_pos, cur_caps.clone()));
        }

        if greedy {
            for (p, step_caps) in states.iter().rev() {
                caps.copy_from_slice(step_caps);
                if let Some(m) = self.match_seq(tail, rest, text, *p, end, caps) {
                    return Some(m);
                }
            }
        } else {
            for (p, step_caps) in &states {
                caps.copy_from_slice(step_caps);
                if let Some(m) = self.match_seq(tail, rest, text, *p, end, caps) {
                    return Some(m);
                }
            }
        }
        caps.copy_from_slice(&states[0].1);
        None
    }
}

trait RegexText {
    fn char_at(&self, idx: usize) -> char;
    fn ascii_bytes(&self) -> Option<&[u8]>;
    fn push_range(&self, start: usize, end: usize, out: &mut String);
}

struct AsciiSlice<'a>(&'a [u8]);
impl RegexText for AsciiSlice<'_> {
    #[inline(always)]
    fn char_at(&self, idx: usize) -> char {
        self.0[idx] as char
    }

    #[inline(always)]
    fn ascii_bytes(&self) -> Option<&[u8]> {
        Some(self.0)
    }

    #[inline]
    fn push_range(&self, start: usize, end: usize, out: &mut String) {
        if let Ok(s) = std::str::from_utf8(&self.0[start..end]) {
            out.push_str(s);
        }
    }
}

struct CharSlice<'a>(&'a [char]);
impl RegexText for CharSlice<'_> {
    #[inline(always)]
    fn char_at(&self, idx: usize) -> char {
        self.0[idx]
    }

    #[inline(always)]
    fn ascii_bytes(&self) -> Option<&[u8]> {
        None
    }

    #[inline]
    fn push_range(&self, start: usize, end: usize, out: &mut String) {
        for &ch in &self.0[start..end] {
            out.push(ch);
        }
    }
}

// ============================================================================
// CL-BASE64, PARSE-NUMBER, CL-UTILITIES, and GEOHASH Native Safe-Rust Intrinsics
// ============================================================================

fn encode_base64(bytes: &[u8], uri: bool, columns: usize) -> String {
    let table: &[u8; 64] = if uri {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
    } else {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
    };
    let pad_char = b'=';
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4 + 16);
    let mut col = 0;
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);

        let c0 = table[(b0 >> 2) as usize];
        let c1 = table[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize];
        let c2 = if chunk.len() > 1 {
            table[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize]
        } else {
            pad_char
        };
        let c3 = if chunk.len() > 2 {
            table[(b2 & 0x3F) as usize]
        } else {
            pad_char
        };
        for &ch in &[c0, c1, c2, c3] {
            if columns > 0 && col == columns {
                out.push('\n');
                col = 0;
            }
            out.push(ch as char);
            col += 1;
        }
    }
    out
}

fn decode_base64(s: &str, uri: bool) -> Result<Vec<u8>, &'static str> {
    let mut rev_table = [0xFF_u8; 256];
    let table = if uri {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
    } else {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
    };
    for (i, &b) in table.iter().enumerate() {
        rev_table[b as usize] = i as u8;
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf = 0_u32;
    let mut bits = 0;
    for &b in s.as_bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        let val = rev_table[b as usize];
        if val == 0xFF {
            return Err("Bad character in Base64 data");
        }
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Ok(out)
}

fn bigint_mod_pow(
    base: &rucl_core::BigInt,
    exp: &rucl_core::BigInt,
    modulus: &rucl_core::BigInt,
) -> Option<rucl_core::BigInt> {
    if modulus.is_zero() || modulus.is_negative() {
        return None;
    }
    if exp.is_zero() {
        return Some(rucl_core::BigInt::one());
    }
    let (_, mut base_rem) = base.div_rem(modulus)?;
    if base_rem.is_negative() {
        base_rem = base_rem.add(modulus);
    }
    let mut res = rucl_core::BigInt::one();
    let mut e = exp.clone();
    while !e.is_zero() {
        if e.test_bit(0) {
            let prod = res.mul(&base_rem);
            let (_, rem) = prod.div_rem(modulus)?;
            res = rem;
        }
        let b_sqr = base_rem.mul(&base_rem);
        let (_, rem) = b_sqr.div_rem(modulus)?;
        base_rem = rem;
        e = e.shr_bits(1);
    }
    Some(res)
}

impl Vm {
    fn register_cl_base64_intrinsics(&mut self) {
        self.def_builtin_in_pkg("CL-BASE64", "STRING-TO-BASE64-STRING", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "STRING-TO-BASE64-STRING requires input",
                    Value::NIL,
                ));
            }
            let input_val = args[0];
            let uri = lookup_kw(vm, &args[1..], "URI").is_some_and(Value::is_truthy);
            let columns = lookup_kw(vm, &args[1..], "COLUMNS")
                .and_then(Value::as_fixnum)
                .unwrap_or(0)
                .max(0) as usize;

            let s_opt = vm.heap.get_str(input_val);
            let bytes_vec;
            let bytes: &[u8] = if let Some(ref s) = s_opt {
                s.as_bytes()
            } else if let Some((_, v_idx)) = input_val.as_vector() {
                match &vm.heap.vectors[v_idx as usize] {
                    SpecializedVector::String(s) => s.as_bytes(),
                    SpecializedVector::U8(u) => u.as_slice(),
                    SpecializedVector::General(g) => {
                        bytes_vec = g
                            .iter()
                            .map(|v| v.as_fixnum().unwrap_or(0) as u8)
                            .collect::<Vec<u8>>();
                        &bytes_vec
                    }
                    _ => {
                        return Err(vm.make_error(
                            "TYPE-ERROR",
                            "Expected string or byte vector",
                            input_val,
                        ));
                    }
                }
            } else {
                return Err(vm.make_error(
                    "TYPE-ERROR",
                    "Expected string or byte vector",
                    input_val,
                ));
            };

            let encoded = encode_base64(bytes, uri, columns);
            Ok(vm.heap.alloc_str(&encoded))
        });

        self.def_builtin_in_pkg("CL-BASE64", "BASE64-STRING-TO-STRING", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "BASE64-STRING-TO-STRING requires input",
                    Value::NIL,
                ));
            }
            let input_val = args[0];
            let uri = lookup_kw(vm, &args[1..], "URI").is_some_and(Value::is_truthy);
            let Some(s) = vm.heap.get_str(input_val) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected string input", input_val));
            };
            let decoded_bytes = decode_base64(s.as_str(), uri)
                .map_err(|msg| vm.make_error("BASE64-ERROR", msg, input_val))?;
            let dec_str = String::from_utf8_lossy(&decoded_bytes).into_owned();
            Ok(vm.heap.alloc_str(&dec_str))
        });

        self.def_builtin_in_pkg("CL-BASE64", "INTEGER-TO-BASE64-STRING", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "INTEGER-TO-BASE64-STRING requires integer",
                    Value::NIL,
                ));
            }
            let uri = lookup_kw(vm, &args[1..], "URI").is_some_and(Value::is_truthy);
            let n = vm
                .heap
                .get_int(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected integer", args[0]))?;
            let mut val = n.unsigned_abs();
            let mut bytes = Vec::new();
            if val == 0 {
                bytes.push(0);
            } else {
                while val > 0 {
                    bytes.push((val & 0xFF) as u8);
                    val >>= 8;
                }
                bytes.reverse();
            }
            let encoded = encode_base64(&bytes, uri, 0);
            Ok(vm.heap.alloc_str(&encoded))
        });
    }

    fn register_parse_number_intrinsics(&mut self) {
        fn eval_parse_number(
            vm: &mut Vm,
            args: &[Value],
            allow_neg: bool,
        ) -> Result<Value, ControlSignal> {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "PARSE-NUMBER requires string",
                    Value::NIL,
                ));
            }
            let input_val = args[0];
            let Some(raw_s) = vm.heap.get_str(input_val) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected string input", input_val));
            };
            let kw = &args[1..];
            let start = lookup_kw(vm, kw, "START")
                .and_then(Value::as_fixnum)
                .unwrap_or(0)
                .max(0) as usize;
            let end = lookup_kw(vm, kw, "END")
                .and_then(Value::as_fixnum)
                .map_or(raw_s.len(), |n| (n.max(0) as usize).min(raw_s.len()))
                .max(start);
            let radix = lookup_kw(vm, kw, "RADIX")
                .and_then(Value::as_fixnum)
                .unwrap_or(10)
                .clamp(2, 36) as u32;
            let float_format_kw = lookup_kw(vm, kw, "FLOAT-FORMAT");

            let slice = &raw_s[start..end];
            let trimmed = slice.trim_matches(|c: char| c.is_ascii_whitespace());
            if trimmed.is_empty() {
                return Err(vm.make_error("INVALID-NUMBER", "Empty number string", input_val));
            }
            // Check internal whitespace
            if trimmed.chars().any(|c| c.is_ascii_whitespace()) {
                return Err(vm.make_error(
                    "INVALID-NUMBER",
                    "Whitespace inside the number",
                    input_val,
                ));
            }

            let is_neg = trimmed.starts_with('-');
            if is_neg && !allow_neg {
                return Err(vm.make_error("INVALID-NUMBER", "Invalid usage of -", input_val));
            }
            let rest = if trimmed.starts_with('-') || trimmed.starts_with('+') {
                &trimmed[1..]
            } else {
                trimmed
            };
            if rest.is_empty() || rest.starts_with('/') {
                return Err(vm.make_error("INVALID-NUMBER", "Invalid number syntax", input_val));
            }

            // Check ratio: e.g. "22/7"
            if let Some((num_s, den_s)) = rest.split_once('/') {
                if den_s.contains('/')
                    || den_s.is_empty()
                    || den_s.starts_with('+')
                    || den_s.starts_with('-')
                {
                    return Err(vm.make_error("INVALID-NUMBER", "Invalid ratio syntax", input_val));
                }
                let num_i = i128::from_str_radix(num_s, radix).map_err(|_| {
                    vm.make_error("INVALID-NUMBER", "Invalid ratio numerator", input_val)
                })?;
                let den_i = i128::from_str_radix(den_s, radix).map_err(|_| {
                    vm.make_error("INVALID-NUMBER", "Invalid ratio denominator", input_val)
                })?;
                if den_i == 0 {
                    return Err(vm.make_error(
                        "DIVISION-BY-ZERO",
                        "Zero ratio denominator",
                        input_val,
                    ));
                }
                let signed_num = if is_neg { -num_i } else { num_i };
                let ratio_val = vm
                    .heap
                    .alloc_ratio(signed_num, den_i)
                    .map_err(|e| vm.make_error("ARITHMETIC-ERROR", &e, input_val))?;
                return Ok(ratio_val);
            }

            // Check float: decimal point '.' or exponent marker ('d','e','f','s','l')
            let has_dot = rest.contains('.');
            let exp_idx = rest.find(|c: char| {
                matches!(c, 'd' | 'D' | 'e' | 'E' | 'f' | 'F' | 's' | 'S' | 'l' | 'L')
            });
            if has_dot || exp_idx.is_some() {
                if radix != 10 {
                    return Err(vm.make_error(
                        "INVALID-NUMBER",
                        "Only decimal numbers can contain exponent markers or dots",
                        input_val,
                    ));
                }
                let exp_char = exp_idx.map(|idx| rest.as_bytes()[idx] as char);
                let actual_exp_idx = exp_idx.map(|idx| {
                    if trimmed.starts_with('-') || trimmed.starts_with('+') {
                        idx + 1
                    } else {
                        idx
                    }
                });
                let mut norm = String::with_capacity(trimmed.len());
                for (i, ch) in trimmed.chars().enumerate() {
                    if Some(i) == actual_exp_idx {
                        norm.push('e');
                    } else {
                        norm.push(ch);
                    }
                }
                let f_val: f64 = norm.parse().map_err(|_| {
                    vm.make_error("INVALID-NUMBER", "Invalid float format", input_val)
                })?;
                let is_double = match exp_char {
                    Some('d' | 'D') => true,
                    Some('f' | 'F' | 's' | 'S') => false,
                    _ => {
                        if let Some(ff) = float_format_kw {
                            let sym_name = vm
                                .heap
                                .symbols
                                .name(SymbolId(ff.as_symbol_raw().unwrap_or(0)));
                            matches!(sym_name, "DOUBLE-FLOAT" | "LONG-FLOAT")
                        } else {
                            false
                        }
                    }
                };
                return Ok(if is_double {
                    vm.heap.alloc_f64(f_val)
                } else {
                    Value::from_f32(f_val as f32)
                });
            }

            // Integer
            let int_res = if radix == 10 {
                if let Ok(n) = trimmed.parse::<i64>() {
                    Some(vm.heap.alloc_int(n as i128))
                } else if let Ok(n) = i128::from_str_radix(trimmed, radix) {
                    Some(vm.heap.alloc_int(n))
                } else {
                    None
                }
            } else {
                i128::from_str_radix(trimmed, radix)
                    .ok()
                    .map(|n| vm.heap.alloc_int(n))
            };
            if let Some(v) = int_res {
                return Ok(v);
            }
            let bn = rucl_core::BigInt::from_str_radix(trimmed, radix)
                .ok_or_else(|| vm.make_error("INVALID-NUMBER", "Invalid integer", input_val))?;
            Ok(vm.heap.alloc_bigint(bn))
        }

        self.def_builtin_in_pkg("ORG.MAPCAR.PARSE-NUMBER", "PARSE-NUMBER", |vm, args| {
            eval_parse_number(vm, args, true)
        });
        self.def_builtin_in_pkg(
            "ORG.MAPCAR.PARSE-NUMBER",
            "PARSE-REAL-NUMBER",
            |vm, args| eval_parse_number(vm, args, true),
        );
        self.def_builtin_in_pkg(
            "ORG.MAPCAR.PARSE-NUMBER",
            "PARSE-POSITIVE-REAL-NUMBER",
            |vm, args| eval_parse_number(vm, args, false),
        );
    }

    fn register_cl_utilities_intrinsics(&mut self) {
        self.def_builtin_in_pkg("CL-UTILITIES", "EXPT-MOD", |vm, args| {
            if args.len() < 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "EXPT-MOD requires (n exponent modulus)",
                    Value::NIL,
                ));
            }
            let base_bn = vm
                .heap
                .get_bigint(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected integer base", args[0]))?;
            let exp_bn = vm
                .heap
                .get_bigint(args[1])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected integer exponent", args[1]))?;
            let mod_bn = vm
                .heap
                .get_bigint(args[2])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected integer modulus", args[2]))?;

            if mod_bn.is_zero() {
                return Err(vm.make_error("DIVISION-BY-ZERO", "Modulus cannot be zero", args[2]));
            }

            // Fast path: fits in u64 / u128
            if let (Some(b), Some(e), Some(m)) =
                (base_bn.to_i64(), exp_bn.to_i64(), mod_bn.to_i64())
                && b >= 0
                && e >= 0
                && m > 0
            {
                let mut res = 1_u128;
                let mut cur = (b as u128) % (m as u128);
                let mut p = e as u64;
                let m_128 = m as u128;
                while p > 0 {
                    if (p & 1) == 1 {
                        res = (res * cur) % m_128;
                    }
                    cur = (cur * cur) % m_128;
                    p >>= 1;
                }
                return Ok(vm.heap.alloc_int(res as i128));
            }

            let res = bigint_mod_pow(&base_bn, &exp_bn, &mod_bn).ok_or_else(|| {
                vm.make_error("ARITHMETIC-ERROR", "Modular exponentiation error", args[2])
            })?;
            Ok(vm.heap.alloc_bigint(res))
        });
    }

    fn register_geohash_intrinsics(&mut self) {
        const GEOHASH_BASE32: &[u8; 32] = b"0123456789bcdefghjkmnpqrstuvwxyz";

        fn encode_gh(lat: f64, lon: f64, precision: usize) -> String {
            let mut lat_lo = -90.0_f64;
            let mut lat_hi = 90.0_f64;
            let mut lon_lo = -180.0_f64;
            let mut lon_hi = 180.0_f64;
            let mut even_bit = true;
            let mut bit = 0;
            let mut idx = 0_usize;
            let mut chars = String::with_capacity(precision);
            while chars.len() < precision {
                if even_bit {
                    let mid = f64::midpoint(lon_lo, lon_hi);
                    if lon >= mid {
                        idx = (idx << 1) | 1;
                        lon_lo = mid;
                    } else {
                        idx <<= 1;
                        lon_hi = mid;
                    }
                } else {
                    let mid = f64::midpoint(lat_lo, lat_hi);
                    if lat >= mid {
                        idx = (idx << 1) | 1;
                        lat_lo = mid;
                    } else {
                        idx <<= 1;
                        lat_hi = mid;
                    }
                }
                even_bit = !even_bit;
                bit += 1;
                if bit == 5 {
                    chars.push(GEOHASH_BASE32[idx] as char);
                    bit = 0;
                    idx = 0;
                }
            }
            chars
        }

        fn bbox_gh(hash: &str) -> Option<(f64, f64, f64, f64)> {
            let mut lat_lo = -90.0_f64;
            let mut lat_hi = 90.0_f64;
            let mut lon_lo = -180.0_f64;
            let mut lon_hi = 180.0_f64;
            let mut even_bit = true;
            for ch in hash.chars() {
                let low = ch.to_ascii_lowercase();
                let cd = GEOHASH_BASE32.iter().position(|&c| c as char == low)?;
                for mask in [16, 8, 4, 2, 1] {
                    if even_bit {
                        let mid = f64::midpoint(lon_lo, lon_hi);
                        if (cd & mask) != 0 {
                            lon_lo = mid;
                        } else {
                            lon_hi = mid;
                        }
                    } else {
                        let mid = f64::midpoint(lat_lo, lat_hi);
                        if (cd & mask) != 0 {
                            lat_lo = mid;
                        } else {
                            lat_hi = mid;
                        }
                    }
                    even_bit = !even_bit;
                }
            }
            Some((lon_lo, lat_lo, lon_hi, lat_hi))
        }

        fn cell_size_gh(precision: usize) -> (f64, f64) {
            let lon_bits = (5 * precision).div_ceil(2);
            let lat_bits = (5 * precision) / 2;
            (
                360.0 / (1_u64 << lon_bits) as f64,
                180.0 / (1_u64 << lat_bits) as f64,
            )
        }

        fn neighbor_gh(cell: &str, dlon: f64, dlat: f64) -> Option<String> {
            let precision = cell.len();
            let (min_lon, min_lat, max_lon, max_lat) = bbox_gh(cell)?;
            let (lw, lh) = cell_size_gh(precision);
            let nlat = f64::midpoint(min_lat, max_lat) + dlat * lh;
            let mut nlon = f64::midpoint(min_lon, max_lon) + dlon * lw;
            if !(-90.0..=90.0).contains(&nlat) {
                return None;
            }
            nlon = ((nlon + 180.0).rem_euclid(360.0)) - 180.0;
            Some(encode_gh(nlat, nlon, precision))
        }

        self.def_builtin_in_pkg("GRAPH-DB", "GEOHASH-ENCODE", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "GEOHASH-ENCODE requires (lat lon [precision])",
                    Value::NIL,
                ));
            }
            let lat = vm
                .heap
                .get_f64(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected real lat", args[0]))?;
            let lon = vm
                .heap
                .get_f64(args[1])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected real lon", args[1]))?;
            let precision = args
                .get(2)
                .copied()
                .and_then(Value::as_fixnum)
                .unwrap_or(12)
                .clamp(1, 22) as usize;
            let s = encode_gh(lat, lon, precision);
            Ok(vm.heap.alloc_str(&s))
        });

        self.def_builtin_in_pkg("GRAPH-DB", "GEOHASH-BBOX", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "GEOHASH-BBOX requires hash string",
                    Value::NIL,
                ));
            }
            let Some(hash) = vm.heap.get_str(args[0]) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected hash string", args[0]));
            };
            let (min_lon, min_lat, max_lon, max_lat) = bbox_gh(&hash).ok_or_else(|| {
                vm.make_error("PROGRAM-ERROR", "Invalid geohash character", args[0])
            })?;
            let v_min_lon = vm.heap.alloc_f64(min_lon);
            let v_min_lat = vm.heap.alloc_f64(min_lat);
            let v_max_lon = vm.heap.alloc_f64(max_lon);
            let v_max_lat = vm.heap.alloc_f64(max_lat);
            vm.multiple_values.clear();
            vm.multiple_values
                .extend_from_slice(&[v_min_lon, v_min_lat, v_max_lon, v_max_lat]);
            Ok(v_min_lon)
        });

        self.def_builtin_in_pkg("GRAPH-DB", "GEOHASH-DECODE", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "GEOHASH-DECODE requires hash string",
                    Value::NIL,
                ));
            }
            let Some(hash) = vm.heap.get_str(args[0]) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected hash string", args[0]));
            };
            let (min_lon, min_lat, max_lon, max_lat) = bbox_gh(&hash).ok_or_else(|| {
                vm.make_error("PROGRAM-ERROR", "Invalid geohash character", args[0])
            })?;
            let center_lat = f64::midpoint(min_lat, max_lat);
            let center_lon = f64::midpoint(min_lon, max_lon);
            let v_lat = vm.heap.alloc_f64(center_lat);
            let v_lon = vm.heap.alloc_f64(center_lon);
            vm.multiple_values.clear();
            vm.multiple_values.extend_from_slice(&[v_lat, v_lon]);
            Ok(v_lat)
        });

        self.def_builtin_in_pkg("GRAPH-DB", "GEOHASH-NEIGHBORS", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "GEOHASH-NEIGHBORS requires cell string",
                    Value::NIL,
                ));
            }
            let Some(cell) = vm.heap.get_str(args[0]) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected cell string", args[0]));
            };
            let mut seen = std::collections::HashSet::new();
            let mut neighbors = Vec::with_capacity(8);
            for dlat in [-1.0, 0.0, 1.0] {
                for dlon in [-1.0, 0.0, 1.0] {
                    if dlat == 0.0 && dlon == 0.0 {
                        continue;
                    }
                    if let Some(nb) = neighbor_gh(&cell, dlon, dlat) {
                        if nb != cell && seen.insert(nb.clone()) {
                            neighbors.push(vm.heap.alloc_str(&nb));
                        }
                    }
                }
            }
            Ok(vm.heap.list(&neighbors))
        });

        self.def_builtin_in_pkg("GRAPH-DB", "GEOHASH-COVERING", |vm, args| {
            if args.len() < 4 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "GEOHASH-COVERING requires min-lon min-lat max-lon max-lat",
                    Value::NIL,
                ));
            }
            let min_lon = vm
                .heap
                .get_f64(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected real min-lon", args[0]))?
                .clamp(-180.0, 180.0);
            let min_lat = vm
                .heap
                .get_f64(args[1])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected real min-lat", args[1]))?
                .clamp(-90.0, 90.0);
            let max_lon = vm
                .heap
                .get_f64(args[2])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected real max-lon", args[2]))?
                .clamp(-180.0, 180.0);
            let max_lat = vm
                .heap
                .get_f64(args[3])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected real max-lat", args[3]))?
                .clamp(-90.0, 90.0);

            let kw = &args[4..];
            let max_cells = lookup_kw(vm, kw, "MAX-CELLS")
                .and_then(Value::as_fixnum)
                .unwrap_or(256)
                .max(1) as usize;
            let explicit_prec = lookup_kw(vm, kw, "PRECISION")
                .and_then(Value::as_fixnum)
                .map(|n| n.clamp(1, 12) as usize);

            let dlon = (max_lon - min_lon).max(0.0);
            let dlat = (max_lat - min_lat).max(0.0);

            let mut fits = 1;
            for p in 1..=12 {
                let (lw, lh) = cell_size_gh(p);
                let count = (1 + (dlon / lw).ceil() as usize) * (1 + (dlat / lh).ceil() as usize);
                if count <= max_cells {
                    fits = p;
                } else {
                    break;
                }
            }
            let prec = explicit_prec.map_or(fits, |ep| ep.min(fits));
            let (lw, lh) = cell_size_gh(prec);
            let nlon = 1 + (dlon / lw).ceil() as usize;
            let nlat = 1 + (dlat / lh).ceil() as usize;

            let mut seen = std::collections::HashSet::new();
            let mut cells = Vec::new();
            for i in 0..=nlon {
                let lon = max_lon.min(min_lon + (i as f64) * lw);
                for j in 0..=nlat {
                    let lat = max_lat.min(min_lat + (j as f64) * lh);
                    let cell = encode_gh(lat, lon, prec);
                    if seen.insert(cell.clone()) {
                        cells.push(vm.heap.alloc_str(&cell));
                    }
                }
            }
            Ok(vm.heap.list(&cells))
        });
    }
}
