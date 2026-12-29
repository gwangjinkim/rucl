use super::{
    BuiltinFn, ClassMeta, ControlSignal, HashMap, Heap, LambdaList, LexicalEnv, MethodQualifier,
    ParamPattern, SpecializedVector, SymbolId, Value, Vm,
};

#[derive(Clone, Debug)]
pub(crate) enum AlienTypeSpec {
    Scalar(String),
    Pointer(Box<AlienTypeSpec>),
    Struct(Vec<(String, AlienTypeSpec, usize)>, usize),
}

#[derive(Clone, Debug)]
pub(crate) struct CffiStructLayout {
    pub fields: Vec<(String, String, usize)>,
    pub size: usize,
}

#[derive(Clone, Debug, Default)]
pub struct FfiRegistry {
    pub(crate) cffi_structs: HashMap<String, CffiStructLayout>,
    pub(crate) cffi_enums: HashMap<String, Vec<(String, i64)>>,
    pub(crate) alien_types: HashMap<String, AlienTypeSpec>,
    pub(crate) cffi_typedefs: HashMap<String, String>,
    pub(crate) cffi_libraries: HashMap<String, Vec<String>>,
}

impl Vm {
    /// Initialize standard `SB-*` compatibility packages (`SB-EXT`, `SB-THREAD`, `SB-SYS`,
    /// `SB-INTROSPECT`, `SB-MOP`, `SB-BSD-SOCKETS`, `UIOP`) backed by safe Rust `std`!
    pub(crate) fn register_sbcl_compat_packages(&mut self) {
        let cl_pkg = self.heap.symbols.cl_pkg;
        for (pkg, nicks) in [
            ("SB-EXT", &[][..]),
            ("SB-C-RUST", &[][..]),
            ("SB-THREAD", &[][..]),
            ("SB-SYS", &[][..]),
            ("SB-INTROSPECT", &[][..]),
            ("SB-MOP", &[][..]),
            ("SB-PCL", &[][..]),
            ("SB-BSD-SOCKETS", &[][..]),
            ("UIOP", &["ASDF/INTERFACE"][..]),
        ] {
            self.heap.symbols.make_package(pkg, nicks, &[cl_pkg]);
        }
        if let Some(sb_mop_pkg) = self.heap.symbols.find_package("SB-MOP") {
            self.heap
                .symbols
                .make_package("CLOSER-MOP", &[], &[cl_pkg, sb_mop_pkg]);
        }
        // `SB-SEQUENCE` uses no packages so `sb-sequence:length` / `sb-sequence:elt`
        // stay isolated from `CL:LENGTH` and `CL:ELT`.
        let sb_seq_pkg = self.heap.symbols.make_package("SB-SEQUENCE", &[], &[]);
        for sym_name in [
            "LENGTH",
            "ELT",
            "ADJUST-SEQUENCE",
            "MAKE-SEQUENCE-LIKE",
            "EMPTYP",
            "DOSEQUENCE",
            "PROTOCOL-UNIMPLEMENTED",
        ] {
            let sym = self.heap.symbols.intern_in(sb_seq_pkg, sym_name);
            self.heap.symbols.export(sb_seq_pkg, sym);
        }

        // Populate `*FEATURES*` in `COMMON-LISP`
        let feats: Vec<Value> = [
            ":RUCL",
            ":ANSI-CL",
            ":COMMON-LISP",
            ":IEEE-FLOATING-POINT",
            ":UNIX",
            ":SBCL-COMPAT",
            ":SBCL",
            ":SB-THREAD",
            ":BORDEAUX-THREADS",
            ":THREAD-SUPPORT",
        ]
        .iter()
        .map(|k| self.heap.symbols.intern(k))
        .collect();
        let feat_list = self.heap.list(&feats);
        let feat_sym_val = self.heap.symbols.intern_cl("*FEATURES*");
        let feat_sym = SymbolId(feat_sym_val.as_symbol_raw().unwrap());
        self.heap.symbols.get_mut(feat_sym).is_special = true;
        self.heap.symbols.get_mut(feat_sym).value = feat_list;

        // `SB-EXT:*EVALUATOR-MODE*` -> `:AUTO` (default), `:INTERPRET`, or `:COMPILE`
        if let Some(sb_ext_pkg) = self.heap.symbols.find_package("SB-EXT") {
            let mode_sym_id = self.heap.symbols.intern_in(sb_ext_pkg, "*EVALUATOR-MODE*");
            self.heap.symbols.export(sb_ext_pkg, mode_sym_id);
            let kw_auto = self.heap.symbols.intern(":AUTO");
            let kw_interpret = self.heap.symbols.intern(":INTERPRET");
            let kw_compile = self.heap.symbols.intern(":COMPILE");
            self.heap.symbols.get_mut(mode_sym_id).is_special = true;
            self.heap.symbols.get_mut(mode_sym_id).value = kw_auto;
            self.evaluator_mode_sym = Some(mode_sym_id);
            self.kw_auto = kw_auto;
            self.kw_interpret = kw_interpret;
            self.kw_compile = kw_compile;
        }

        // `SB-EXT:WEAK-POINTER` class & GC / Weak-Pointer / Finalizer APIs
        if let Some(sb_ext_pkg) = self.heap.symbols.find_package("SB-EXT") {
            let wp_sym = SymbolId(self.heap.symbols.intern_in(sb_ext_pkg, "WEAK-POINTER").0);
            self.heap.symbols.export(sb_ext_pkg, wp_sym);
            let wp_cid = rucl_core::ClassId(self.classes.len() as u32);
            let t_cid = self
                .heap
                .symbols
                .find_in(self.heap.symbols.cl_pkg, "T")
                .and_then(|s| self.class_by_name.get(&s).copied())
                .unwrap_or(rucl_core::ClassId(0));
            let cpl = if t_cid == wp_cid {
                vec![wp_cid]
            } else {
                vec![wp_cid, t_cid]
            };
            self.classes.push(ClassMeta {
                id: wp_cid,
                name: wp_sym,
                class_object: Value::NIL,
                cpl,
                slots: Vec::new(),
                slot_initargs: Vec::new(),
                slot_class_owner: Vec::new(),
                class_slot_values: HashMap::new(),
                slot_initfuncs: Vec::new(),
                struct_initforms: Vec::new(),
                read_only_slots: Vec::new(),
                default_initargs: Vec::new(),
            });
            self.class_by_name.insert(wp_sym, wp_cid);
            self.weak_pointer_cid = wp_cid;
        }

        // `SB-EXT:GC` -> Triggers Nursery Minor GC (or full Major GC with `:FULL T`)!
        self.gc_builtin_idx = self.builtins.len() as u32;
        self.def_builtin_in_pkg("SB-EXT", "GC", |vm, args| {
            if vm.in_jit_depth > 0 {
                return Ok(Value::from_fixnum(0));
            }
            let mut full = false;
            for pair in args.chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "FULL" && !pair[1].is_nil() {
                    full = true;
                }
            }
            if full {
                let stats = vm.collect_major_gc();
                Ok(Value::from_fixnum(
                    (stats.conses_reclaimed
                        + stats.vectors_reclaimed
                        + stats.numbers_reclaimed
                        + stats.instances_reclaimed
                        + stats.hash_tables_reclaimed) as i64,
                ))
            } else {
                let promoted = vm.collect_minor_gc();
                Ok(Value::from_fixnum(promoted as i64))
            }
        });

        self.def_builtin_in_pkg("SB-EXT", "MAKE-WEAK-POINTER", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAKE-WEAK-POINTER requires 1 argument",
                    Value::NIL,
                ));
            }
            let slot = vm.heap.alloc_weak_pointer_slot(args[0]);
            Ok(vm.heap.alloc_instance(
                vm.weak_pointer_cid,
                vec![Value::from_fixnum(i64::from(slot))],
            ))
        });
        self.def_builtin_in_pkg("SB-EXT", "WEAK-POINTER-P", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "WEAK-POINTER-P requires 1 argument",
                    Value::NIL,
                ));
            }
            let is_wp = args[0]
                .as_instance()
                .is_some_and(|(cid, _)| cid == vm.weak_pointer_cid);
            Ok(if is_wp { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-EXT", "WEAK-POINTER-VALUE", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "WEAK-POINTER-VALUE requires 1 argument",
                    Value::NIL,
                ));
            }
            let Some((cid, idx)) = args[0].as_instance() else {
                return Err(vm.make_error("TYPE-ERROR", "Expected WEAK-POINTER", args[0]));
            };
            if cid != vm.weak_pointer_cid {
                return Err(vm.make_error("TYPE-ERROR", "Expected WEAK-POINTER", args[0]));
            }
            let wp_slot = vm
                .heap
                .instances
                .get(idx as usize)
                .and_then(|slots| slots.first())
                .and_then(|v| v.as_fixnum())
                .unwrap_or(-1);
            vm.multiple_values.clear();
            if wp_slot >= 0
                && let Some(target) = vm.heap.weak_pointer_get(wp_slot as u32)
            {
                vm.multiple_values.push(target);
                vm.multiple_values.push(Value::T);
                Ok(target)
            } else {
                vm.multiple_values.push(Value::NIL);
                vm.multiple_values.push(Value::NIL);
                Ok(Value::NIL)
            }
        });
        self.def_builtin_in_pkg("SB-EXT", "FINALIZE", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FINALIZE requires object and function",
                    Value::NIL,
                ));
            }
            let obj = args[0];
            let func = args[1];
            vm.finalizers.push((obj, func));
            Ok(obj)
        });
        self.def_builtin_in_pkg("SB-EXT", "CANCEL-FINALIZATION", |vm, args| {
            if args.len() != 1 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "CANCEL-FINALIZATION requires 1 argument",
                    Value::NIL,
                ));
            }
            let obj = args[0];
            vm.finalizers.retain(|(target, _)| *target != obj);
            Ok(obj)
        });

        // `SB-EXT:FUNCTION-TIER` -> Returns `0` (Tier-0 AST), `1` (Tier-1 Bytecode), or `2` (Native/JIT)!
        self.def_builtin_in_pkg("SB-EXT", "FUNCTION-TIER", |vm, args| {
            let target = args.first().copied().unwrap_or(Value::NIL);
            let fn_val = if let Some(s) = target.as_symbol_raw() {
                vm.heap.symbols.get(SymbolId(s)).function
            } else {
                target
            };
            let tier = match fn_val.as_function() {
                Some((2, bc_idx)) => {
                    if vm.bytecode_chunks[bc_idx as usize].jit_code.is_some() {
                        2
                    } else {
                        1
                    }
                }
                Some((0, c_idx)) => match vm.closures[c_idx as usize].compiled_bc {
                    Some(bc_idx) if vm.bytecode_chunks[bc_idx as usize].jit_code.is_some() => 2,
                    Some(_) => 1,
                    None => 0,
                },
                Some((1, _)) => 2,
                _ => 0,
            };
            Ok(Value::from_fixnum(tier))
        });

        // `SB-C-RUST` — Rust/RUCL compiler & JIT introspection equivalents to SBCL's `SB-C`!
        fn resolve_bc_idx(vm: &Vm, target: Value) -> Option<u32> {
            let fn_val = if let Some(s) = target.as_symbol_raw() {
                vm.heap.symbols.get(SymbolId(s)).function
            } else {
                target
            };
            match fn_val.as_function() {
                Some((2, bc_idx)) => Some(bc_idx),
                Some((0, c_idx)) => vm.closures[c_idx as usize].compiled_bc,
                _ => None,
            }
        }
        self.def_builtin_in_pkg("SB-C-RUST", "FUNCTION-TIER", |vm, args| {
            let target = args.first().copied().unwrap_or(Value::NIL);
            let tier = match resolve_bc_idx(vm, target) {
                Some(bc_idx) if vm.bytecode_chunks[bc_idx as usize].jit_code.is_some() => 2,
                Some(_) => 1,
                None => {
                    let fn_val = if let Some(s) = target.as_symbol_raw() {
                        vm.heap.symbols.get(SymbolId(s)).function
                    } else {
                        target
                    };
                    if matches!(fn_val.as_function(), Some((1, _))) {
                        2
                    } else {
                        0
                    }
                }
            };
            Ok(Value::from_fixnum(tier))
        });
        self.def_builtin_in_pkg("SB-C-RUST", "JIT-COMPILED-P", |vm, args| {
            let target = args.first().copied().unwrap_or(Value::NIL);
            let is_jit = resolve_bc_idx(vm, target)
                .is_some_and(|bc_idx| vm.bytecode_chunks[bc_idx as usize].jit_code.is_some());
            Ok(if is_jit { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-C-RUST", "BYTECODE-LENGTH", |vm, args| {
            let target = args.first().copied().unwrap_or(Value::NIL);
            Ok(match resolve_bc_idx(vm, target) {
                Some(bc_idx) => {
                    Value::from_fixnum(vm.bytecode_chunks[bc_idx as usize].code.len() as i64)
                }
                None => Value::NIL,
            })
        });
        self.def_builtin_in_pkg("SB-C-RUST", "BYTECODE-OP-NAMES", |vm, args| {
            let target = args.first().copied().unwrap_or(Value::NIL);
            let Some(bc_idx) = resolve_bc_idx(vm, target) else {
                return Ok(Value::NIL);
            };
            let ops: Vec<String> = vm.bytecode_chunks[bc_idx as usize]
                .code
                .iter()
                .map(|op| format!("{op:?}"))
                .collect();
            let vals: Vec<Value> = ops.into_iter().map(|s| vm.heap.alloc_str(&s)).collect();
            Ok(vm.heap.list(&vals))
        });
        self.def_builtin_in_pkg("SB-C-RUST", "COMPILER-INFO", |vm, args| {
            let target = args.first().copied().unwrap_or(Value::NIL);
            let Some(bc_idx) = resolve_bc_idx(vm, target) else {
                return Ok(Value::NIL);
            };
            let chunk = &vm.bytecode_chunks[bc_idx as usize];
            let tier = if chunk.jit_code.is_some() { 2 } else { 1 };
            let ops_len = chunk.code.len() as i64;
            let has_loop = if chunk.has_loop { Value::T } else { Value::NIL };
            let callees_len = chunk.jit_callees.len() as i64;
            let gfs_len = chunk.jit_gfs.len() as i64;
            let k_tier = vm.heap.symbols.intern(":TIER");
            let k_ops = vm.heap.symbols.intern(":OPS");
            let k_loop = vm.heap.symbols.intern(":HAS-LOOP");
            let k_callees = vm.heap.symbols.intern(":JIT-CALLEES");
            let k_gfs = vm.heap.symbols.intern(":JIT-GFS");
            Ok(vm.heap.list(&[
                k_tier,
                Value::from_fixnum(tier),
                k_ops,
                Value::from_fixnum(ops_len),
                k_loop,
                has_loop,
                k_callees,
                Value::from_fixnum(callees_len),
                k_gfs,
                Value::from_fixnum(gfs_len),
            ]))
        });

        // `SB-EXT:SAVE-LISP-AND-DIE` -> Save precompiled core image or standalone executable (`:executable t`)
        self.def_builtin_in_pkg("SB-EXT", "SAVE-LISP-AND-DIE", |vm, args| {
            let path_val = args.first().copied().ok_or_else(|| {
                vm.make_error(
                    "PROGRAM-ERROR",
                    "SAVE-LISP-AND-DIE requires a filename",
                    Value::NIL,
                )
            })?;
            let path_str = vm
                .heap
                .get_str(path_val)
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected path string", path_val))?;
            let mut toplevel: Option<Value> = None;
            let mut executable = false;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2
                    && let Some(sr) = pair[0].as_symbol_raw()
                {
                    match vm.heap.symbols.name(SymbolId(sr)) {
                        "TOPLEVEL" if !pair[1].is_nil() => toplevel = Some(pair[1]),
                        "EXECUTABLE" => executable = !pair[1].is_nil(),
                        _ => {}
                    }
                }
            }
            if executable {
                crate::fasl::save_executable_file(
                    vm,
                    std::path::Path::new(&path_str),
                    toplevel,
                    None,
                )?;
            } else {
                crate::fasl::save_core_file(vm, std::path::Path::new(&path_str), toplevel)?;
            }
            Ok(Value::T)
        });

        // `SB-EXT:POSIX-GETENV` & `UIOP:GETENV` -> `std::env::var`
        let getenv_fn: BuiltinFn = |vm, args| {
            let key = args
                .first()
                .and_then(|v| vm.heap.get_str(*v))
                .ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "Expected string env var name", Value::NIL)
                })?;
            match std::env::var(&key) {
                Ok(val) => Ok(vm.heap.alloc_str(&val)),
                Err(_) => Ok(Value::NIL),
            }
        };
        self.def_builtin_in_pkg("SB-EXT", "POSIX-GETENV", getenv_fn);
        self.def_builtin_in_pkg("UIOP", "GETENV", getenv_fn);

        // `SB-THREAD` real OS threads + `BORDEAUX-THREADS` are registered by `threads.rs`.
        // `SB-SYS:INT-SAP` & `SB-SYS:SAP-INT` (System Area Pointers for FFI)
        self.def_builtin_in_pkg("SB-SYS", "INT-SAP", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::from_fixnum(0)))
        });
        self.def_builtin_in_pkg("SB-SYS", "SAP-INT", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::from_fixnum(0)))
        });

        // `SB-INTROSPECT` -> Inspects function parameters, cross-references, and source locations!
        fn param_pattern_to_val(heap: &mut Heap, pat: &ParamPattern) -> Value {
            match pat {
                ParamPattern::Symbol(s) => Value::from_symbol_raw(s.0),
                ParamPattern::Destructure(ll) => lambda_list_to_val(heap, ll),
            }
        }
        fn lambda_list_to_val(heap: &mut Heap, ll: &LambdaList) -> Value {
            let mut items = Vec::new();
            for pat in &ll.required {
                items.push(param_pattern_to_val(heap, pat));
            }
            if !ll.optional.is_empty() {
                items.push(heap.symbols.intern_cl("&OPTIONAL"));
                for opt in &ll.optional {
                    let p = param_pattern_to_val(heap, &opt.pattern);
                    if opt.default == Value::NIL && opt.supplied_p.is_none() {
                        items.push(p);
                    } else if let Some(sp) = opt.supplied_p {
                        items.push(heap.list(&[p, opt.default, Value::from_symbol_raw(sp.0)]));
                    } else {
                        items.push(heap.list(&[p, opt.default]));
                    }
                }
            }
            if let Some(rest) = &ll.rest {
                items.push(heap.symbols.intern_cl("&REST"));
                items.push(param_pattern_to_val(heap, rest));
            }
            if ll.has_keys || !ll.keys.is_empty() || ll.allow_other_keys {
                items.push(heap.symbols.intern_cl("&KEY"));
                for kp in &ll.keys {
                    let p = param_pattern_to_val(heap, &kp.pattern);
                    if kp.default == Value::NIL && kp.supplied_p.is_none() {
                        items.push(p);
                    } else if let Some(sp) = kp.supplied_p {
                        items.push(heap.list(&[p, kp.default, Value::from_symbol_raw(sp.0)]));
                    } else {
                        items.push(heap.list(&[p, kp.default]));
                    }
                }
                if ll.allow_other_keys {
                    items.push(heap.symbols.intern_cl("&ALLOW-OTHER-KEYS"));
                }
            }
            if !ll.aux.is_empty() {
                items.push(heap.symbols.intern_cl("&AUX"));
                for &(sym, init) in &ll.aux {
                    if init == Value::NIL {
                        items.push(Value::from_symbol_raw(sym.0));
                    } else {
                        items.push(heap.list(&[Value::from_symbol_raw(sym.0), init]));
                    }
                }
            }
            heap.list(&items)
        }

        self.def_builtin_in_pkg("SB-INTROSPECT", "FUNCTION-LAMBDA-LIST", |vm, args| {
            let target = args.first().copied().unwrap_or(Value::NIL);
            let fn_val = if let Some(s) = target.as_symbol_raw() {
                vm.heap.symbols.get(SymbolId(s)).function
            } else {
                target
            };
            match fn_val.as_function() {
                Some((0, idx)) => {
                    let ll = vm.closures[idx as usize].params.clone();
                    Ok(lambda_list_to_val(&mut vm.heap, &ll))
                }
                Some((2, bc_idx)) => {
                    if let Some(ll) = vm.bytecode_chunks[bc_idx as usize]
                        .debug_info
                        .as_ref()
                        .and_then(|d| d.arglist.clone())
                    {
                        return Ok(lambda_list_to_val(&mut vm.heap, &ll));
                    }
                    let chunk = &vm.bytecode_chunks[bc_idx as usize];
                    let mut items = Vec::with_capacity(chunk.arity as usize + 4);
                    for i in 0..chunk.arity {
                        items.push(vm.heap.symbols.intern(&format!("ARG{i}")));
                    }
                    if let Some(ref spec) = chunk.param_spec {
                        let opt_n = spec.opt_supplied_p.len();
                        if opt_n > 0 {
                            items.push(vm.heap.symbols.intern_cl("&OPTIONAL"));
                            for i in 0..opt_n {
                                items.push(vm.heap.symbols.intern(&format!("OPT{i}")));
                            }
                        }
                        if spec.has_rest {
                            items.push(vm.heap.symbols.intern_cl("&REST"));
                            items.push(vm.heap.symbols.intern("REST"));
                        }
                        if spec.has_keys {
                            items.push(vm.heap.symbols.intern_cl("&KEY"));
                            for &kw in &spec.keys {
                                let kw_name = vm.heap.symbols.name(kw).to_string();
                                let clean = kw_name.strip_prefix(':').unwrap_or(&kw_name);
                                items.push(vm.heap.symbols.intern(clean));
                            }
                            if spec.allow_other_keys {
                                items.push(vm.heap.symbols.intern_cl("&ALLOW-OTHER-KEYS"));
                            }
                        }
                    }
                    Ok(vm.heap.list(&items))
                }
                Some((3, gf_idx)) => {
                    let first_fn = vm
                        .generics
                        .get(gf_idx as usize)
                        .and_then(|g| g.methods.first())
                        .map(|m| m.closure);
                    if let Some(mf) = first_fn
                        && let Some((0, idx)) = mf.as_function()
                    {
                        let ll = vm.closures[idx as usize].params.clone();
                        return Ok(lambda_list_to_val(&mut vm.heap, &ll));
                    }
                    Ok(Value::NIL)
                }
                _ => Ok(Value::NIL),
            }
        });

        fn xref_lookup(vm: &mut Vm, args: &[Value], mode: u8) -> Result<Value, ControlSignal> {
            let Some(sym_raw) = args.first().and_then(|v| v.as_symbol_raw()) else {
                return Ok(Value::NIL);
            };
            let sym = SymbolId(sym_raw);
            let empty = Vec::new();
            let callers = match mode {
                0 => vm.xref.callers_of.get(&sym).unwrap_or(&empty),
                1 => vm.xref.readers_of.get(&sym).unwrap_or(&empty),
                2 => vm.xref.writers_of.get(&sym).unwrap_or(&empty),
                _ => vm.xref.macro_users_of.get(&sym).unwrap_or(&empty),
            };
            let vals: Vec<Value> = callers
                .iter()
                .map(|s| Value::from_symbol_raw(s.0))
                .collect();
            Ok(vm.heap.list(&vals))
        }
        self.def_builtin_in_pkg("SB-INTROSPECT", "WHO-CALLS", |vm, args| {
            xref_lookup(vm, args, 0)
        });
        self.def_builtin_in_pkg("SB-INTROSPECT", "WHO-REFERENCES", |vm, args| {
            xref_lookup(vm, args, 1)
        });
        self.def_builtin_in_pkg("SB-INTROSPECT", "WHO-SETS", |vm, args| {
            xref_lookup(vm, args, 2)
        });
        self.def_builtin_in_pkg("SB-INTROSPECT", "WHO-MACROEXPANDS", |vm, args| {
            xref_lookup(vm, args, 3)
        });
        self.def_builtin_in_pkg(
            "SB-INTROSPECT",
            "FIND-DEFINITION-SOURCES-BY-NAME",
            |vm, args| {
                let Some(sym_raw) = args.first().and_then(|v| v.as_symbol_raw()) else {
                    return Ok(Value::NIL);
                };
                let sym = SymbolId(sym_raw);
                let kind_filter = args.get(1).and_then(|&v| {
                    if v.is_nil() || v == Value::T {
                        None
                    } else {
                        match vm.designator_str(v).as_str() {
                            "FUNCTION" | "MACRO" | "GENERIC-FUNCTION" | "METHOD" => Some(0u8),
                            "VARIABLE" | "CONSTANT" => Some(1u8),
                            "CLASS" | "STRUCT" | "STRUCTURE" | "TYPE" | "CONDITION" => Some(2u8),
                            _ => None,
                        }
                    }
                });
                let mut spans = Vec::new();
                for k in [0u8, 1u8, 2u8] {
                    if kind_filter.is_some_and(|f| f != k) {
                        continue;
                    }
                    if let Some(&sp) = vm.xref.def_spans.get(&(k, sym)) {
                        spans.push(sp);
                    }
                }
                let tag = vm.heap.symbols.intern(":RUCL-DEF-SOURCE");
                let mut out = Vec::with_capacity(spans.len());
                for sp in spans {
                    let fname = vm.source_table.file_name(sp.file_id).to_string();
                    let path_val = if fname == "<eval>" || fname == "<unknown>" {
                        Value::NIL
                    } else {
                        vm.parse_pathname_str(&fname)
                    };
                    out.push(vm.heap.alloc_vector(vec![
                        tag,
                        path_val,
                        Value::from_fixnum(i64::from(sp.start)),
                        Value::from_fixnum(i64::from(sp.line)),
                        Value::from_fixnum(i64::from(sp.col)),
                    ]));
                }
                Ok(vm.heap.list(&out))
            },
        );
        self.def_builtin_in_pkg("SB-INTROSPECT", "DEFINITION-SOURCE-PATHNAME", |vm, args| {
            let ds = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = ds.as_vector()
                && let Some(SpecializedVector::General(vec)) = vm.heap.vectors.get(v_idx as usize)
                && vec.len() >= 2
            {
                return Ok(vec[1]);
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg(
            "SB-INTROSPECT",
            "DEFINITION-SOURCE-CHARACTER-OFFSET",
            |vm, args| {
                let ds = args.first().copied().unwrap_or(Value::NIL);
                if let Some((0, v_idx)) = ds.as_vector()
                    && let Some(SpecializedVector::General(vec)) =
                        vm.heap.vectors.get(v_idx as usize)
                    && vec.len() >= 3
                {
                    return Ok(vec[2]);
                }
                Ok(Value::NIL)
            },
        );
        self.def_builtin_in_pkg("RUCL", "SOURCE-LOCATION", |vm, args| {
            let Some(sym_raw) = args.first().and_then(|v| v.as_symbol_raw()) else {
                return Ok(Value::NIL);
            };
            let sym = SymbolId(sym_raw);
            let kind = args.get(1).map(|&v| match vm.designator_str(v).as_str() {
                "VARIABLE" => 1u8,
                "CLASS" | "STRUCT" | "TYPE" => 2u8,
                _ => 0u8,
            });
            let found = if let Some(k) = kind {
                vm.xref.def_spans.get(&(k, sym)).copied()
            } else {
                vm.xref
                    .def_spans
                    .get(&(0, sym))
                    .or_else(|| vm.xref.def_spans.get(&(1, sym)))
                    .or_else(|| vm.xref.def_spans.get(&(2, sym)))
                    .copied()
            };
            let Some(sp) = found else {
                return Ok(Value::NIL);
            };
            let fname = vm.source_table.file_name(sp.file_id).to_string();
            let f_val = vm.heap.alloc_str(&fname);
            Ok(vm.heap.list(&[
                f_val,
                Value::from_fixnum(i64::from(sp.line)),
                Value::from_fixnum(i64::from(sp.col)),
            ]))
        });

        // `CL:FIND-CLASS`, `CL:CLASS-NAME`, `CL:CLASS-OF` + `SB-MOP` / `CLOSER-MOP` introspection!
        self.find_class_builtin_idx = self.builtins.len() as u32;
        self.def_builtin("FIND-CLASS", |vm, args| {
            if args.is_empty() || args.len() > 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FIND-CLASS requires 1 to 3 arguments",
                    Value::NIL,
                ));
            }
            let sym_val = args[0];
            let Some(s_raw) = sym_val.as_symbol_raw() else {
                return Err(vm.make_error("TYPE-ERROR", "FIND-CLASS expects a SYMBOL", sym_val));
            };
            let errorp = args.get(1).copied().unwrap_or(Value::T);
            if let Some(&cid) = vm.class_by_name.get(&SymbolId(s_raw)) {
                return Ok(vm.classes[cid.0 as usize].class_object);
            }
            if errorp.is_nil() {
                Ok(Value::NIL)
            } else {
                Err(vm.make_error("ERROR", "Class not found", sym_val))
            }
        });
        self.def_builtin_in_pkg("RUCL", "%FIND-METHOD", |vm, args| {
            let gf = args.first().copied().unwrap_or(Value::NIL);
            let quals = args.get(1).copied().unwrap_or(Value::NIL);
            let specs = args.get(2).copied().unwrap_or(Value::NIL);
            let errorp = args.get(3).copied().unwrap_or(Value::T);
            let Some((3, gf_idx)) = gf.as_function() else {
                return Err(vm.make_error("TYPE-ERROR", "Expected a generic function", gf));
            };
            let (target_qual, target_custom): (MethodQualifier, Option<SymbolId>) =
                if quals.is_nil() {
                    (MethodQualifier::Primary, None)
                } else {
                    let qlist = vm
                        .heap
                        .list_to_vec(quals)
                        .map_err(|m| vm.make_error("TYPE-ERROR", &m, quals))?;
                    if qlist.is_empty() {
                        (MethodQualifier::Primary, None)
                    } else if qlist.len() == 1 {
                        match vm.designator_str(qlist[0]).as_str() {
                            "BEFORE" => (MethodQualifier::Before, None),
                            "AFTER" => (MethodQualifier::After, None),
                            "AROUND" => (MethodQualifier::Around, None),
                            _ if qlist[0].as_symbol_raw().is_some() => (
                                MethodQualifier::Primary,
                                qlist[0].as_symbol_raw().map(SymbolId),
                            ),
                            _ => {
                                if errorp.is_nil() {
                                    return Ok(Value::NIL);
                                }
                                return Err(vm.make_error("ERROR", "Method not found", gf));
                            }
                        }
                    } else if errorp.is_nil() {
                        return Ok(Value::NIL);
                    } else {
                        return Err(vm.make_error("ERROR", "Method not found", gf));
                    }
                };
            let spec_list = if specs.is_nil() {
                Vec::new()
            } else {
                vm.heap
                    .list_to_vec(specs)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, specs))?
            };
            if let Some(ref ll) = vm.generics[gf_idx as usize].lambda_list
                && spec_list.len() != ll.required.len()
            {
                return Err(vm.make_error(
                    "ERROR",
                    "Wrong number of specializers in FIND-METHOD",
                    specs,
                ));
            }
            let mut target_cids: Vec<Option<rucl_core::ClassId>> =
                Vec::with_capacity(spec_list.len());
            let mut target_eqls: Vec<Option<Value>> = Vec::with_capacity(spec_list.len());
            for s in spec_list {
                if let Some(cid) = vm.resolve_class_id(s) {
                    let t_sym = vm.heap.symbols.find_in(vm.heap.symbols.cl_pkg, "T");
                    if Some(vm.classes[cid.0 as usize].name) == t_sym {
                        target_cids.push(None);
                    } else {
                        target_cids.push(Some(cid));
                    }
                    target_eqls.push(None);
                } else if s.is_cons() {
                    let parts = vm
                        .heap
                        .list_to_vec(s)
                        .map_err(|m| vm.make_error("TYPE-ERROR", &m, s))?;
                    if parts.len() == 2
                        && parts[0]
                            .as_symbol_raw()
                            .is_some_and(|sr| vm.heap.symbols.name(SymbolId(sr)) == "EQL")
                    {
                        target_cids.push(None);
                        target_eqls.push(Some(parts[1]));
                    } else {
                        target_cids.push(None);
                        target_eqls.push(None);
                    }
                } else {
                    target_cids.push(None);
                    target_eqls.push(None);
                }
            }
            if let Some(g) = vm.generics.get(gf_idx as usize) {
                for m in &g.methods {
                    let custom_ok = match (m.custom_qualifier, target_custom) {
                        (None, None) => true,
                        (Some(a), Some(b)) => {
                            a == b || vm.heap.symbols.name(a) == vm.heap.symbols.name(b)
                        }
                        _ => false,
                    };
                    if m.qualifier == target_qual
                        && custom_ok
                        && m.specializers == target_cids
                        && m.eql_specializers.len() == target_eqls.len()
                        && m.eql_specializers
                            .iter()
                            .zip(target_eqls.iter())
                            .all(|(a, b)| match (a, b) {
                                (None, None) => true,
                                (Some(va), Some(vb)) => vm.values_eql(*va, *vb),
                                _ => false,
                            })
                    {
                        let m_obj = vm
                            .method_objects
                            .get(&m.closure.0)
                            .copied()
                            .unwrap_or(m.closure);
                        return Ok(m_obj);
                    }
                }
            }
            if errorp.is_nil() {
                Ok(Value::NIL)
            } else {
                Err(vm.make_error("ERROR", "No matching method found", gf))
            }
        });
        self.def_builtin_in_pkg("RUCL", "%CLASS-NAME", |vm, args| {
            let cls = args.first().copied().unwrap_or(Value::NIL);
            if let Some(cid) = vm.resolve_class_id(cls)
                && let Some(meta) = vm.classes.get(cid.0 as usize)
            {
                return Ok(Value::from_symbol_raw(meta.name.0));
            }
            if let Some((cid, _)) = vm.instance_class_and_idx(cls)
                && let Some(meta) = vm.classes.get(cid.0 as usize)
            {
                return Ok(Value::from_symbol_raw(meta.name.0));
            }
            Ok(Value::NIL)
        });
        self.def_builtin("CLASS-OF", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            if let Some((3, gf_idx)) = val.as_function()
                && let Some(&gf_cid) = vm.gf_classes.get(&gf_idx)
                && let Some(meta) = vm.classes.get(gf_cid.0 as usize)
            {
                return Ok(meta.class_object);
            }
            if let Some((cid, _)) = vm.instance_class_and_idx(val)
                && let Some(meta) = vm.classes.get(cid.0 as usize)
            {
                return Ok(meta.class_object);
            }
            if let Some(cid) = vm.builtin_class_id(val)
                && let Some(meta) = vm.classes.get(cid.0 as usize)
            {
                return Ok(meta.class_object);
            }
            let t_sym = vm.heap.symbols.intern_cl("T");
            if let Some(cid) = vm.resolve_class_id(t_sym) {
                return Ok(vm.classes[cid.0 as usize].class_object);
            }
            Ok(Value::NIL)
        });

        let class_slots_fn: crate::BuiltinFn = |vm, args| {
            let Some(meta) = vm.resolve_class_meta(args.first().copied().unwrap_or(Value::NIL))
            else {
                return Ok(Value::NIL);
            };
            let mut defs = Vec::with_capacity(meta.slots.len());
            for (s_name, initarg, initform) in meta.slots {
                defs.push(vm.make_slot_def(s_name, initarg, initform));
            }
            Ok(vm.heap.list(&defs))
        };
        self.def_builtin_in_pkg("SB-MOP", "CLASS-SLOTS", class_slots_fn);
        self.def_builtin_in_pkg("SB-MOP", "COMPUTE-SLOTS", class_slots_fn);
        self.def_builtin_in_pkg("SB-MOP", "CLASS-DIRECT-SLOTS", |vm, args| {
            let Some(meta) = vm.resolve_class_meta(args.first().copied().unwrap_or(Value::NIL))
            else {
                return Ok(Value::NIL);
            };
            let mut defs = Vec::with_capacity(meta.slots.len());
            for (s_name, initarg, initform) in meta.slots {
                defs.push(vm.make_slot_def(s_name, initarg, initform));
            }
            Ok(vm.heap.list(&defs))
        });
        self.def_builtin_in_pkg("SB-MOP", "SLOT-DEFINITION-NAME", |vm, args| {
            let sd = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = sd.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 2
            {
                return Ok(vec[1]);
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-MOP", "SLOT-DEFINITION-INITARGS", |vm, args| {
            let sd = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = sd.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 3
                && !vec[2].is_nil()
            {
                let ia = vec[2];
                return Ok(vm.heap.list(&[ia]));
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-MOP", "SLOT-DEFINITION-INITFORM", |vm, args| {
            let sd = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = sd.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 4
            {
                return Ok(vec[3]);
            }
            Ok(Value::NIL)
        });
        let cpl_fn: crate::BuiltinFn = |vm, args| {
            let Some(meta) = vm.resolve_class_meta(args.first().copied().unwrap_or(Value::NIL))
            else {
                return Ok(Value::NIL);
            };
            let cpl_vals: Vec<Value> = meta
                .cpl
                .iter()
                .filter_map(|cid| vm.classes.get(cid.0 as usize))
                .map(|m| Value::from_symbol_raw(m.name.0))
                .collect();
            Ok(vm.heap.list(&cpl_vals))
        };
        self.def_builtin_in_pkg("SB-MOP", "CLASS-PRECEDENCE-LIST", cpl_fn);
        self.def_builtin_in_pkg("SB-MOP", "COMPUTE-CLASS-PRECEDENCE-LIST", cpl_fn);
        self.def_builtin_in_pkg("SB-MOP", "CLASS-DIRECT-SUBCLASSES", |vm, args| {
            let Some(meta) = vm.resolve_class_meta(args.first().copied().unwrap_or(Value::NIL))
            else {
                return Ok(Value::NIL);
            };
            let subs: Vec<Value> = vm
                .classes
                .iter()
                .filter(|c| c.id != meta.id && c.cpl.get(1) == Some(&meta.id))
                .map(|c| Value::from_symbol_raw(c.name.0))
                .collect();
            Ok(vm.heap.list(&subs))
        });
        self.def_builtin_in_pkg("SB-MOP", "CLASS-DIRECT-SUPERCLASSES", |vm, args| {
            let Some(meta) = vm.resolve_class_meta(args.first().copied().unwrap_or(Value::NIL))
            else {
                return Ok(Value::NIL);
            };
            let supers: Vec<Value> = meta
                .cpl
                .iter()
                .skip(1)
                .take(1)
                .filter_map(|cid| vm.classes.get(cid.0 as usize))
                .map(|m| Value::from_symbol_raw(m.name.0))
                .collect();
            Ok(vm.heap.list(&supers))
        });
        self.def_builtin_in_pkg("SB-MOP", "FINALIZE-INHERITANCE", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::NIL))
        });
        self.def_builtin_in_pkg(
            "SB-MOP",
            "COMPUTE-APPLICABLE-METHODS-USING-CLASSES",
            |vm, args| {
                let gf_val = args.first().copied().unwrap_or(Value::NIL);
                let classes_val = args.get(1).copied().unwrap_or(Value::NIL);
                let Some((3, gf_idx)) = gf_val.as_function() else {
                    vm.multiple_values.clear();
                    vm.multiple_values.push(Value::NIL);
                    vm.multiple_values.push(Value::T);
                    return Ok(Value::NIL);
                };
                let class_vals = vm.heap.list_to_vec(classes_val).unwrap_or_default();
                let class_cpls: Vec<Vec<rucl_core::ClassId>> = class_vals
                    .iter()
                    .map(|&cv| {
                        vm.resolve_class_meta(cv)
                            .map(|m| m.cpl)
                            .unwrap_or_default()
                    })
                    .collect();
                let mut matched = Vec::new();
                if let Some(gf) = vm.generics.get(gf_idx as usize).cloned() {
                    for (m_idx, m) in gf.methods.iter().enumerate() {
                        if m.eql_specializers.iter().any(Option::is_some) {
                            vm.multiple_values.clear();
                            vm.multiple_values.push(Value::NIL);
                            vm.multiple_values.push(Value::NIL);
                            return Ok(Value::NIL);
                        }
                        let mut ok = true;
                        for (sp, cpl) in m.specializers.iter().zip(class_cpls.iter()) {
                            if let Some(req_cid) = sp
                                && !cpl.contains(req_cid)
                            {
                                ok = false;
                                break;
                            }
                        }
                        if ok {
                            matched.push(Value::from_fixnum(m_idx as i64));
                        }
                    }
                }
                let res = vm.heap.list(&matched);
                vm.multiple_values.clear();
                vm.multiple_values.push(res);
                vm.multiple_values.push(Value::T);
                Ok(res)
            },
        );
        self.def_builtin_in_pkg("SB-MOP", "ENSURE-FINALIZED", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::NIL))
        });
        self.def_builtin_in_pkg("SB-MOP", "CLASS-FINALIZED-P", |_, _| Ok(Value::T));
        self.def_builtin_in_pkg("SB-MOP", "GENERIC-FUNCTION-METHODS", |vm, args| {
            let gf_val = args.first().copied().unwrap_or(Value::NIL);
            let gf_id = if let Some(s_raw) = gf_val.as_symbol_raw() {
                vm.heap.symbols.get(SymbolId(s_raw)).function.as_function()
            } else {
                gf_val.as_function()
            };
            if let Some((3, idx)) = gf_id
                && let Some(gf) = vm.generics.get(idx as usize)
            {
                let mut m_vals = Vec::with_capacity(gf.methods.len());
                let m_tag = vm.heap.symbols.intern(":RUCL-METHOD");
                for m in &gf.methods {
                    let specs: Vec<Value> = m
                        .specializers
                        .iter()
                        .enumerate()
                        .map(|(i, sp)| {
                            if let Some(Some(eql_v)) = m.eql_specializers.get(i) {
                                *eql_v
                            } else if let Some(cid) = sp {
                                vm.classes
                                    .get(cid.0 as usize)
                                    .map_or(Value::T, |c| Value::from_symbol_raw(c.name.0))
                            } else {
                                Value::T
                            }
                        })
                        .collect();
                    let specs_list = vm.heap.list(&specs);
                    let qual = match m.qualifier {
                        MethodQualifier::Primary => Value::NIL,
                        MethodQualifier::Before => vm.heap.symbols.intern(":BEFORE"),
                        MethodQualifier::After => vm.heap.symbols.intern(":AFTER"),
                        MethodQualifier::Around => vm.heap.symbols.intern(":AROUND"),
                    };
                    let m_vec = vm.heap.alloc_vector(vec![m_tag, specs_list, qual]);
                    m_vals.push(m_vec);
                }
                return Ok(vm.heap.list(&m_vals));
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-MOP", "METHOD-SPECIALIZERS", |vm, args| {
            let m = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = m.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 2
            {
                return Ok(vec[1]);
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-PCL", "CLASSP", |vm, args| {
            let is_cls = args.first().copied().is_some_and(|v| {
                v.as_instance()
                    .is_some_and(|(_, inst_idx)| vm.class_id_by_object.contains_key(&inst_idx))
            });
            Ok(if is_cls { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-MOP", "VALIDATE-SUPERCLASS", |_, _| Ok(Value::T));
        self.def_builtin_in_pkg("SB-MOP", "CLASS-PROTOTYPE", |vm, args| {
            let Some(cid) = args.first().copied().and_then(|v| vm.resolve_class_id(v)) else {
                return Ok(Value::NIL);
            };
            let n = vm.classes.get(cid.0 as usize).map_or(0, |c| c.slots.len());
            Ok(vm.heap.alloc_instance(cid, vec![Value::UNBOUND; n]))
        });
        self.def_builtin_in_pkg("SB-MOP", "SLOT-DEFINITION-ALLOCATION", |vm, _| {
            Ok(vm.heap.symbols.intern(":INSTANCE"))
        });
        self.def_builtin_in_pkg("SB-MOP", "SLOT-DEFINITION-TYPE", |_, _| Ok(Value::T));
        self.def_builtin_in_pkg("SB-MOP", "SLOT-DEFINITION-INITFUNCTION", |vm, args| {
            let slot_def = args.first().copied().unwrap_or(Value::NIL);
            let form = vm
                .heap
                .list_to_vec(slot_def)
                .ok()
                .and_then(|v| v.get(2).copied())
                .unwrap_or(Value::NIL);
            let sym = vm.gensym_val("INITFN");
            let lam = vm.heap.symbols.intern_cl("LAMBDA");
            let lexpr = vm.heap.list(&[lam, Value::NIL, form]);
            let _ = sym;
            let mut env = LexicalEnv::new();
            vm.eval(lexpr, &mut env)
        });
        if let Some(pkg_id) = self.heap.symbols.find_package("SB-MOP") {
            let closer_pkg = self.heap.symbols.find_package("CLOSER-MOP");
            for name in [
                "DIRECT-SLOT-DEFINITION",
                "EFFECTIVE-SLOT-DEFINITION",
                "EQL-SPECIALIZER",
                "FORWARD-REFERENCED-CLASS",
                "FUNCALLABLE-STANDARD-CLASS",
                "FUNCALLABLE-STANDARD-OBJECT",
                "METAOBJECT",
                "SLOT-DEFINITION",
                "SPECIALIZER",
                "STANDARD-ACCESSOR-METHOD",
                "STANDARD-DIRECT-SLOT-DEFINITION",
                "STANDARD-EFFECTIVE-SLOT-DEFINITION",
                "STANDARD-READER-METHOD",
                "STANDARD-SLOT-DEFINITION",
                "STANDARD-WRITER-METHOD",
                "ACCESSOR-METHOD-SLOT-DEFINITION",
                "ADD-DEPENDENT",
                "ADD-DIRECT-METHOD",
                "ADD-DIRECT-SUBCLASS",
                "CLASS-DEFAULT-INITARGS",
                "CLASS-DIRECT-DEFAULT-INITARGS",
                "CLASS-DIRECT-SLOTS",
                "CLASS-DIRECT-SUBCLASSES",
                "CLASS-DIRECT-SUPERCLASSES",
                "CLASS-FINALIZED-P",
                "CLASS-PRECEDENCE-LIST",
                "CLASS-PROTOTYPE",
                "CLASS-SLOTS",
                "COMPUTE-APPLICABLE-METHODS-USING-CLASSES",
                "COMPUTE-CLASS-PRECEDENCE-LIST",
                "COMPUTE-DEFAULT-INITARGS",
                "COMPUTE-DISCRIMINATING-FUNCTION",
                "COMPUTE-EFFECTIVE-METHOD",
                "COMPUTE-EFFECTIVE-SLOT-DEFINITION",
                "COMPUTE-SLOTS",
                "DIRECT-SLOT-DEFINITION-CLASS",
                "EFFECTIVE-SLOT-DEFINITION-CLASS",
                "ENSURE-CLASS",
                "ENSURE-CLASS-USING-CLASS",
                "ENSURE-FINALIZED",
                "ENSURE-GENERIC-FUNCTION-USING-CLASS",
                "EQL-SPECIALIZER-OBJECT",
                "EXTRACT-LAMBDA-LIST",
                "EXTRACT-SPECIALIZER-NAMES",
                "FINALIZE-INHERITANCE",
                "FIND-METHOD-COMBINATION",
                "FUNCALLABLE-STANDARD-INSTANCE-ACCESS",
                "GENERIC-FUNCTION-ARGUMENT-PRECEDENCE-ORDER",
                "GENERIC-FUNCTION-DECLARATIONS",
                "GENERIC-FUNCTION-LAMBDA-LIST",
                "GENERIC-FUNCTION-METHOD-CLASS",
                "GENERIC-FUNCTION-METHOD-COMBINATION",
                "GENERIC-FUNCTION-METHODS",
                "GENERIC-FUNCTION-NAME",
                "INTERN-EQL-SPECIALIZER",
                "MAKE-METHOD-LAMBDA",
                "MAP-DEPENDENTS",
                "METHOD-FUNCTION",
                "METHOD-GENERIC-FUNCTION",
                "METHOD-LAMBDA-LIST",
                "METHOD-QUALIFIERS",
                "METHOD-SPECIALIZERS",
                "READER-METHOD-CLASS",
                "REMOVE-DEPENDENT",
                "REMOVE-DIRECT-METHOD",
                "REMOVE-DIRECT-SUBCLASS",
                "SET-FUNCALLABLE-INSTANCE-FUNCTION",
                "SLOT-BOUNDP-USING-CLASS",
                "SLOT-DEFINITION-ALLOCATION",
                "SLOT-DEFINITION-INITARGS",
                "SLOT-DEFINITION-INITFORM",
                "SLOT-DEFINITION-INITFUNCTION",
                "SLOT-DEFINITION-LOCATION",
                "SLOT-DEFINITION-NAME",
                "SLOT-DEFINITION-READERS",
                "SLOT-DEFINITION-TYPE",
                "SLOT-DEFINITION-WRITERS",
                "SLOT-MAKUNBOUND-USING-CLASS",
                "SLOT-VALUE-USING-CLASS",
                "SPECIALIZER-DIRECT-GENERIC-FUNCTIONS",
                "SPECIALIZER-DIRECT-METHODS",
                "STANDARD-INSTANCE-ACCESS",
                "UPDATE-DEPENDENT",
                "VALIDATE-SUPERCLASS",
                "WRITER-METHOD-CLASS",
            ] {
                let sym = self.heap.symbols.intern_in(pkg_id, name);
                self.heap.symbols.export(pkg_id, sym);
                if let Some(cpkg) = closer_pkg {
                    self.heap.symbols.import_in(cpkg, sym);
                    self.heap.symbols.export(cpkg, sym);
                }
            }
            // Ensure every exported SB-MOP function symbol has an fdefinition so Closer-MOP
            // can introspect `#'compute-effective-method`, `#'slot-value-using-class`, etc.
            for name in [
                "ACCESSOR-METHOD-SLOT-DEFINITION",
                "ADD-DEPENDENT",
                "ADD-DIRECT-METHOD",
                "ADD-DIRECT-SUBCLASS",
                "CLASS-DEFAULT-INITARGS",
                "CLASS-DIRECT-DEFAULT-INITARGS",
                "COMPUTE-DEFAULT-INITARGS",
                "COMPUTE-DISCRIMINATING-FUNCTION",
                "COMPUTE-EFFECTIVE-METHOD",
                "COMPUTE-EFFECTIVE-SLOT-DEFINITION",
                "DIRECT-SLOT-DEFINITION-CLASS",
                "EFFECTIVE-SLOT-DEFINITION-CLASS",
                "ENSURE-CLASS",
                "ENSURE-CLASS-USING-CLASS",
                "ENSURE-GENERIC-FUNCTION-USING-CLASS",
                "EQL-SPECIALIZER-OBJECT",
                "EXTRACT-LAMBDA-LIST",
                "EXTRACT-SPECIALIZER-NAMES",
                "FIND-METHOD-COMBINATION",
                "FUNCALLABLE-STANDARD-INSTANCE-ACCESS",
                "GENERIC-FUNCTION-ARGUMENT-PRECEDENCE-ORDER",
                "GENERIC-FUNCTION-DECLARATIONS",
                "GENERIC-FUNCTION-LAMBDA-LIST",
                "GENERIC-FUNCTION-METHOD-CLASS",
                "GENERIC-FUNCTION-METHOD-COMBINATION",
                "GENERIC-FUNCTION-NAME",
                "INTERN-EQL-SPECIALIZER",
                "MAKE-METHOD-LAMBDA",
                "MAP-DEPENDENTS",
                "METHOD-FUNCTION",
                "METHOD-GENERIC-FUNCTION",
                "METHOD-LAMBDA-LIST",
                "METHOD-QUALIFIERS",
                "READER-METHOD-CLASS",
                "REMOVE-DEPENDENT",
                "REMOVE-DIRECT-METHOD",
                "REMOVE-DIRECT-SUBCLASS",
                "SET-FUNCALLABLE-INSTANCE-FUNCTION",
                "SLOT-BOUNDP-USING-CLASS",
                "SLOT-DEFINITION-LOCATION",
                "SLOT-DEFINITION-READERS",
                "SLOT-DEFINITION-WRITERS",
                "SLOT-MAKUNBOUND-USING-CLASS",
                "SLOT-VALUE-USING-CLASS",
                "SPECIALIZER-DIRECT-GENERIC-FUNCTIONS",
                "SPECIALIZER-DIRECT-METHODS",
                "STANDARD-INSTANCE-ACCESS",
                "UPDATE-DEPENDENT",
                "WRITER-METHOD-CLASS",
            ] {
                let sym = self.heap.symbols.intern_in(pkg_id, name);
                if self.heap.symbols.get(sym).function == Value::UNBOUND {
                    self.def_builtin_in_pkg("SB-MOP", name, |_, args| {
                        Ok(args.first().copied().unwrap_or(Value::NIL))
                    });
                }
            }
        }

        // `SB-KERNEL:WITH-ARRAY-DATA` macro used by Babel and other SBCL-optimized libraries.
        let sb_kernel_pkg = self
            .heap
            .symbols
            .find_package("SB-KERNEL")
            .unwrap_or_else(|| self.heap.symbols.make_package("SB-KERNEL", &[], &[]));
        let wad_sym = self.heap.symbols.intern_in(sb_kernel_pkg, "WITH-ARRAY-DATA");
        self.heap.symbols.export(sb_kernel_pkg, wad_sym);
        let _ = self.eval_str(
            "(defmacro sb-kernel:with-array-data (((data-var array) (start-var start-expr) (end-var end-expr) &key check-fill-pointer) &body body)
               (declare (ignore check-fill-pointer))
               `(let* ((,data-var ,array)
                       (,start-var (or ,start-expr 0))
                       (,end-var (or ,end-expr (length ,data-var))))
                  ,@body))",
        );

        // Additional `SB-EXT`, `SB-SYS`, `SB-ALIEN`, and `CFFI` compatibility!
        self.def_builtin_in_pkg("SB-EXT", "RESTRICT-COMPILER-POLICY", |_, _| Ok(Value::NIL));
        self.def_builtin_in_pkg("SB-EXT", "DEFINE-HASH-TABLE-TEST", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::T))
        });
        self.def_builtin_in_pkg("SB-EXT", "EXIT", |_, args| {
            let code = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as i32;
            std::process::exit(code);
        });
        self.def_builtin_in_pkg("SB-EXT", "QUIT", |_, args| {
            let code = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as i32;
            std::process::exit(code);
        });
        self.def_builtin_in_pkg("SB-SYS", "SAP+", |_, args| {
            let base = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0);
            let off = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0);
            Ok(Value::from_fixnum(base.wrapping_add(off)))
        });
        self.def_builtin_in_pkg("SB-SYS", "SAP-REF-8", |vm, args| {
            let addr = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let off = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let b = vm.foreign_read_bytes(addr.wrapping_add(off), 1)?;
            Ok(Value::from_fixnum(i64::from(b[0])))
        });
        self.def_builtin_in_pkg("SB-SYS", "SAP-REF-16", |vm, args| {
            let addr = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let off = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let b = vm.foreign_read_bytes(addr.wrapping_add(off), 2)?;
            Ok(Value::from_fixnum(i64::from(u16::from_le_bytes([
                b[0], b[1],
            ]))))
        });
        self.def_builtin_in_pkg("SB-SYS", "SAP-REF-32", |vm, args| {
            let addr = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let off = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let b = vm.foreign_read_bytes(addr.wrapping_add(off), 4)?;
            Ok(Value::from_fixnum(i64::from(u32::from_le_bytes([
                b[0], b[1], b[2], b[3],
            ]))))
        });
        self.def_builtin_in_pkg("SB-SYS", "SAP-REF-64", |vm, args| {
            let addr = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let off = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let b = vm.foreign_read_bytes(addr.wrapping_add(off), 8)?;
            let v = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
            Ok(Value::from_fixnum(v as i64))
        });
        self.def_builtin_in_pkg("SB-SYS", "SIGNED-SAP-REF-8", |vm, args| {
            let addr = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let off = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let b = vm.foreign_read_bytes(addr.wrapping_add(off), 1)?;
            Ok(Value::from_fixnum(i64::from(b[0] as i8)))
        });
        self.def_builtin_in_pkg("SB-SYS", "SIGNED-SAP-REF-16", |vm, args| {
            let addr = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let off = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let b = vm.foreign_read_bytes(addr.wrapping_add(off), 2)?;
            Ok(Value::from_fixnum(i64::from(i16::from_le_bytes([b[0], b[1]]))))
        });
        self.def_builtin_in_pkg("SB-SYS", "SIGNED-SAP-REF-32", |vm, args| {
            let addr = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let off = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let b = vm.foreign_read_bytes(addr.wrapping_add(off), 4)?;
            Ok(Value::from_fixnum(i64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))))
        });
        self.def_builtin_in_pkg("SB-SYS", "SIGNED-SAP-REF-64", |vm, args| {
            let addr = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let off = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let b = vm.foreign_read_bytes(addr.wrapping_add(off), 8)?;
            Ok(Value::from_fixnum(i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])))
        });
        self.def_builtin_in_pkg("SB-SYS", "%SET-SAP-REF-8", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let addr = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let off = args.get(2).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let n = val.as_fixnum().unwrap_or(0) as u8;
            vm.foreign_write_bytes(addr.wrapping_add(off), &[n])?;
            Ok(val)
        });
        self.def_builtin_in_pkg("SB-SYS", "%SET-SAP-REF-16", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let addr = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let off = args.get(2).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let n = val.as_fixnum().unwrap_or(0) as u16;
            vm.foreign_write_bytes(addr.wrapping_add(off), &n.to_le_bytes())?;
            Ok(val)
        });
        self.def_builtin_in_pkg("SB-SYS", "%SET-SAP-REF-32", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let addr = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let off = args.get(2).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let n = val.as_fixnum().unwrap_or(0) as u32;
            vm.foreign_write_bytes(addr.wrapping_add(off), &n.to_le_bytes())?;
            Ok(val)
        });
        self.def_builtin_in_pkg("SB-SYS", "%SET-SAP-REF-64", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let addr = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let off = args.get(2).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let n = val.as_fixnum().unwrap_or(0);
            vm.foreign_write_bytes(addr.wrapping_add(off), &n.to_le_bytes())?;
            Ok(val)
        });
        self.eval_str(
            "(cl:progn
               (cl:defsetf sb-sys:sap-ref-8 (sb-sys::%s sb-sys::%o) (sb-sys::%v)
                 `(sb-sys::%set-sap-ref-8 ,sb-sys::%v ,sb-sys::%s ,sb-sys::%o))
               (cl:defsetf sb-sys:sap-ref-16 (sb-sys::%s sb-sys::%o) (sb-sys::%v)
                 `(sb-sys::%set-sap-ref-16 ,sb-sys::%v ,sb-sys::%s ,sb-sys::%o))
               (cl:defsetf sb-sys:sap-ref-32 (sb-sys::%s sb-sys::%o) (sb-sys::%v)
                 `(sb-sys::%set-sap-ref-32 ,sb-sys::%v ,sb-sys::%s ,sb-sys::%o))
               (cl:defsetf sb-sys:sap-ref-64 (sb-sys::%s sb-sys::%o) (sb-sys::%v)
                 `(sb-sys::%set-sap-ref-64 ,sb-sys::%v ,sb-sys::%s ,sb-sys::%o))
               (cl:defsetf sb-sys:signed-sap-ref-8 (sb-sys::%s sb-sys::%o) (sb-sys::%v)
                 `(sb-sys::%set-sap-ref-8 ,sb-sys::%v ,sb-sys::%s ,sb-sys::%o))
               (cl:defsetf sb-sys:signed-sap-ref-16 (sb-sys::%s sb-sys::%o) (sb-sys::%v)
                 `(sb-sys::%set-sap-ref-16 ,sb-sys::%v ,sb-sys::%s ,sb-sys::%o))
               (cl:defsetf sb-sys:signed-sap-ref-32 (sb-sys::%s sb-sys::%o) (sb-sys::%v)
                 `(sb-sys::%set-sap-ref-32 ,sb-sys::%v ,sb-sys::%s ,sb-sys::%o))
               (cl:defsetf sb-sys:signed-sap-ref-64 (sb-sys::%s sb-sys::%o) (sb-sys::%v)
                 `(sb-sys::%set-sap-ref-64 ,sb-sys::%v ,sb-sys::%s ,sb-sys::%o))
               (cl:defmacro sb-sys:with-pinned-objects (sb-sys::%objs cl:&rest sb-sys::%body)
                 (cl:declare (cl:ignore sb-sys::%objs))
                 `(cl:progn ,@sb-sys::%body))
               (cl:defmacro sb-sys:without-gcing (cl:&rest sb-sys::%body)
                 `(cl:progn ,@sb-sys::%body)))",
        )
        .expect("SB-SYS macros must compile cleanly");

        let sb_alien_pkg = self.heap.symbols.make_package("SB-ALIEN", &[], &[cl_pkg]);
        for name in [
            "STRUCT", "INT", "UNSIGNED-INT", "LONG", "UNSIGNED-LONG",
            "CHAR", "UNSIGNED-CHAR", "SHORT", "UNSIGNED-SHORT", "FLOAT", "DOUBLE", "C-STRING", "VOID",
            "SAP-ALIEN", "CAST", "ALIEN-SIZE",
        ] {
            let sym = self.heap.symbols.intern_in(sb_alien_pkg, name);
            self.heap.symbols.export(sb_alien_pkg, sym);
        }
        self.def_builtin_in_pkg("SB-ALIEN", "LOAD-SHARED-OBJECT", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::T))
        });
        self.def_builtin_in_pkg("SB-ALIEN", "%SAP-ALIEN", |vm, args| {
            let sap = args.first().copied().unwrap_or(Value::from_fixnum(0));
            let ty = args.get(1).copied().unwrap_or(Value::NIL);
            Ok(vm.make_alien_wrapper(sap.as_fixnum().unwrap_or(0) as u64, ty))
        });
        self.def_builtin_in_pkg("SB-ALIEN", "ALIEN-SAP", |vm, args| {
            Ok(Value::from_fixnum(vm.alien_addr(args.first().copied().unwrap_or(Value::NIL)) as i64))
        });
        self.def_builtin_in_pkg("SB-ALIEN", "NULL-ALIEN", |vm, args| {
            let addr = vm.alien_addr(args.first().copied().unwrap_or(Value::NIL));
            Ok(if addr == 0 { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-ALIEN", "%CAST", |vm, args| {
            let alien = args.first().copied().unwrap_or(Value::NIL);
            let ty = args.get(1).copied().unwrap_or(Value::NIL);
            let addr = vm.alien_addr(alien);
            Ok(vm.make_alien_wrapper(addr, ty))
        });
        self.def_builtin_in_pkg("SB-ALIEN", "ADDR", |vm, args| {
            let alien = args.first().copied().unwrap_or(Value::NIL);
            let addr = vm.alien_addr(alien);
            let inner = vm.alien_type_of(alien);
            let star = vm.heap.symbols.intern_cl("*");
            let ptr_ty = vm.heap.list(&[star, inner]);
            Ok(vm.make_alien_wrapper(addr, ptr_ty))
        });
        self.def_builtin_in_pkg("SB-ALIEN", "%REGISTER-ALIEN-TYPE", |vm, args| {
            let name = vm.designator_str(args.first().copied().unwrap_or(Value::NIL));
            let spec_val = args.get(1).copied().unwrap_or(Value::NIL);
            let parsed = vm.parse_alien_type_spec(spec_val);
            vm.ffi_meta.alien_types.insert(name, parsed);
            Ok(args.first().copied().unwrap_or(Value::NIL))
        });
        self.def_builtin_in_pkg("SB-ALIEN", "%ALIEN-SIZE", |vm, args| {
            let ty = args.first().copied().unwrap_or(Value::NIL);
            let spec = vm.parse_alien_type_spec(ty);
            let bytes = Self::alien_spec_size(&spec);
            let unit = args.get(1).map(|&v| vm.designator_str(v)).unwrap_or_default();
            let sz = if unit == "BYTES" { bytes } else { bytes * 8 };
            Ok(Value::from_fixnum(sz as i64))
        });
        self.def_builtin_in_pkg("SB-ALIEN", "MAKE-ALIEN", |vm, args| {
            let ty = args.first().copied().unwrap_or(Value::NIL);
            let count = args.get(1).copied().and_then(Value::as_fixnum).unwrap_or(1).max(1) as usize;
            let spec = vm.parse_alien_type_spec(ty);
            let sz = Self::alien_spec_size(&spec);
            let addr = vm.foreign_alloc_bytes(sz * count);
            Ok(vm.make_alien_wrapper(addr, ty))
        });
        self.def_builtin_in_pkg("SB-ALIEN", "FREE-ALIEN", |vm, args| {
            let addr = vm.alien_addr(args.first().copied().unwrap_or(Value::NIL));
            vm.foreign_free_addr(addr);
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-ALIEN", "DEREF", |vm, args| {
            let alien = args.first().copied().unwrap_or(Value::NIL);
            let idx = args.get(1).copied().and_then(Value::as_fixnum).unwrap_or(0).max(0) as u64;
            let addr = vm.alien_addr(alien);
            let ty = vm.alien_type_of(alien);
            let spec = vm.parse_alien_type_spec(ty);
            let scalar = match &spec {
                AlienTypeSpec::Pointer(inner) => inner.as_ref().clone(),
                other => other.clone(),
            };
            let cty = Self::alien_spec_cffi_name(&scalar);
            let sz = Self::cffi_type_size(&cty) as u64;
            vm.cffi_read_typed(addr.wrapping_add(idx * sz), &cty)
        });
        self.def_builtin_in_pkg("SB-ALIEN", "%SET-DEREF", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let alien = args.get(1).copied().unwrap_or(Value::NIL);
            let idx = args.get(2).copied().and_then(Value::as_fixnum).unwrap_or(0).max(0) as u64;
            let addr = vm.alien_addr(alien);
            let ty = vm.alien_type_of(alien);
            let spec = vm.parse_alien_type_spec(ty);
            let scalar = match &spec {
                AlienTypeSpec::Pointer(inner) => inner.as_ref().clone(),
                other => other.clone(),
            };
            let cty = Self::alien_spec_cffi_name(&scalar);
            let sz = Self::cffi_type_size(&cty) as u64;
            vm.cffi_write_typed(addr.wrapping_add(idx * sz), &cty, val)
        });
        self.def_builtin_in_pkg("SB-ALIEN", "SLOT", |vm, args| {
            let alien = args.first().copied().unwrap_or(Value::NIL);
            let field = vm.designator_str(args.get(1).copied().unwrap_or(Value::NIL));
            let addr = vm.alien_addr(alien);
            let ty = vm.alien_type_of(alien);
            let (off, cty) = vm.alien_struct_field(ty, &field)?;
            vm.cffi_read_typed(addr.wrapping_add(off as u64), &cty)
        });
        self.def_builtin_in_pkg("SB-ALIEN", "%SET-SLOT", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let alien = args.get(1).copied().unwrap_or(Value::NIL);
            let field = vm.designator_str(args.get(2).copied().unwrap_or(Value::NIL));
            let addr = vm.alien_addr(alien);
            let ty = vm.alien_type_of(alien);
            let (off, cty) = vm.alien_struct_field(ty, &field)?;
            vm.cffi_write_typed(addr.wrapping_add(off as u64), &cty, val)
        });
        self.eval_str(
            "(cl:progn
               (cl:defmacro sb-alien:define-alien-type (sb-alien::%name sb-alien::%spec)
                 `(sb-alien::%register-alien-type ',sb-alien::%name ',sb-alien::%spec))
               (cl:defmacro sb-alien:alien-size (sb-alien::%type cl:&optional (sb-alien::%units :bits))
                 `(sb-alien::%alien-size ',sb-alien::%type ,sb-alien::%units))
               (cl:defmacro sb-alien:sap-alien (sb-alien::%sap sb-alien::%type)
                 `(sb-alien::%sap-alien ,sb-alien::%sap ',sb-alien::%type))
               (cl:defmacro sb-alien:cast (sb-alien::%alien sb-alien::%type)
                 `(sb-alien::%cast ,sb-alien::%alien ',sb-alien::%type))
               (cl:defsetf sb-alien:deref (sb-alien::%a cl:&optional (sb-alien::%i 0)) (sb-alien::%v)
                 `(sb-alien::%set-deref ,sb-alien::%v ,sb-alien::%a ,sb-alien::%i))
               (cl:defsetf sb-alien:slot (sb-alien::%a sb-alien::%f) (sb-alien::%v)
                 `(sb-alien::%set-slot ,sb-alien::%v ,sb-alien::%a ,sb-alien::%f))
               (cl:defmacro sb-alien:with-alien (sb-alien::%bindings cl:&body sb-alien::%body)
                 (cl:let ((sb-alien::%lets
                            (cl:mapcar (cl:lambda (sb-alien::%b)
                                         `(,(cl:car sb-alien::%b) (sb-alien:make-alien ',(cl:cadr sb-alien::%b))))
                                       sb-alien::%bindings))
                          (sb-alien::%frees
                            (cl:mapcar (cl:lambda (sb-alien::%b)
                                         `(sb-alien:free-alien ,(cl:car sb-alien::%b)))
                                       sb-alien::%bindings)))
                   `(cl:let ,sb-alien::%lets
                      (cl:unwind-protect
                           (cl:progn ,@sb-alien::%body)
                        ,@sb-alien::%frees)))))",
        )
        .expect("SB-ALIEN macros must compile cleanly");

        // `CFFI` safe-Rust foreign-memory & type/enum/struct compatibility package!
        let _ = self
            .heap
            .symbols
            .make_package("CFFI", &["CFFI-SYS"], &[cl_pkg]);
        self.def_builtin_in_pkg("CFFI", "NULL-POINTER", |_, _| Ok(Value::from_fixnum(0)));
        self.def_builtin_in_pkg("CFFI", "NULL-POINTER-P", |_, args| {
            let p = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0);
            Ok(if p == 0 { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("CFFI", "POINTERP", |_, args| {
            Ok(if args.first().and_then(|v| v.as_fixnum()).is_some() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin_in_pkg("CFFI", "POINTER-ADDRESS", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::from_fixnum(0)))
        });
        self.def_builtin_in_pkg("CFFI", "MAKE-POINTER", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::from_fixnum(0)))
        });
        self.def_builtin_in_pkg("CFFI", "INC-POINTER", |_, args| {
            let base = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0);
            let off = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0);
            Ok(Value::from_fixnum(base.wrapping_add(off)))
        });
        self.def_builtin_in_pkg("CFFI", "FOREIGN-TYPE-SIZE", |vm, args| {
            let ty_val = args.first().copied().unwrap_or(Value::NIL);
            Ok(Value::from_fixnum(vm.cffi_resolve_type_size(ty_val) as i64))
        });
        self.def_builtin_in_pkg("CFFI", "FOREIGN-ALLOC", |vm, args| {
            let ty_val = args.first().copied().unwrap_or(Value::NIL);
            let elem_sz = vm.cffi_resolve_type_size(ty_val);
            let mut count = 1_usize;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "COUNT" {
                    count = pair[1].as_fixnum().unwrap_or(1).max(1) as usize;
                }
            }
            let addr = vm.foreign_alloc_bytes(elem_sz * count);
            Ok(Value::from_fixnum(addr as i64))
        });
        self.def_builtin_in_pkg("CFFI", "FOREIGN-FREE", |vm, args| {
            let addr = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            vm.foreign_free_addr(addr);
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("CFFI", "MEM-REF", |vm, args| {
            let addr = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let ty = vm.designator_str(args.get(1).copied().unwrap_or(Value::NIL));
            let off = args.get(2).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            vm.cffi_read_typed(addr.wrapping_add(off), &ty)
        });
        self.def_builtin_in_pkg("CFFI", "MEM-AREF", |vm, args| {
            let addr = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let ty = vm.designator_str(args.get(1).copied().unwrap_or(Value::NIL));
            let idx = args.get(2).and_then(|v| v.as_fixnum()).unwrap_or(0).max(0) as u64;
            let sz = Self::cffi_type_size(&ty) as u64;
            vm.cffi_read_typed(addr.wrapping_add(idx * sz), &ty)
        });
        self.def_builtin_in_pkg("CFFI", "%MEM-SET", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let addr = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let ty = vm.designator_str(args.get(2).copied().unwrap_or(Value::NIL));
            let off = args.get(3).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            vm.cffi_write_typed(addr.wrapping_add(off), &ty, val)
        });
        self.def_builtin_in_pkg("CFFI", "%REGISTER-STRUCT", |vm, args| {
            let sname = vm.designator_str(args.first().copied().unwrap_or(Value::NIL));
            let fields_list = vm
                .heap
                .list_to_vec(args.get(1).copied().unwrap_or(Value::NIL))
                .unwrap_or_default();
            let mut offset = 0usize;
            let mut layout = Vec::with_capacity(fields_list.len());
            for f in fields_list {
                let parts = vm.heap.list_to_vec(f).unwrap_or_default();
                if parts.len() >= 2 {
                    let fname = vm.designator_str(parts[0]);
                    let fty = vm.designator_str(parts[1]);
                    let fsz = vm.cffi_resolve_type_size(parts[1]).max(1);
                    let align = fsz.min(8);
                    let rem = offset % align;
                    if rem != 0 {
                        offset += align - rem;
                    }
                    layout.push((fname, fty, offset));
                    offset += fsz;
                }
            }
            vm.ffi_meta.cffi_structs.insert(
                sname,
                CffiStructLayout {
                    fields: layout,
                    size: offset.max(1),
                },
            );
            Ok(args.first().copied().unwrap_or(Value::NIL))
        });
        self.def_builtin_in_pkg("CFFI", "FOREIGN-SLOT-OFFSET", |vm, args| {
            let ty_v = args.first().copied().unwrap_or(Value::NIL);
            let sname = vm.designator_str(args.get(1).copied().unwrap_or(Value::NIL));
            let (off, _) = vm.cffi_struct_field(ty_v, &sname)?;
            Ok(Value::from_fixnum(off as i64))
        });
        self.def_builtin_in_pkg("CFFI", "FOREIGN-SLOT-NAMES", |vm, args| {
            let ty_v = args.first().copied().unwrap_or(Value::NIL);
            let struct_name = vm.cffi_extract_struct_name(ty_v);
            let names: Vec<Value> = vm
                .ffi_meta
                .cffi_structs
                .get(&struct_name)
                .map(|st| st.fields.iter().map(|(n, _, _)| n.clone()).collect::<Vec<_>>())
                .unwrap_or_default()
                .into_iter()
                .map(|n| vm.heap.symbols.intern(&n))
                .collect();
            Ok(vm.heap.list(&names))
        });
        self.def_builtin_in_pkg("CFFI", "FOREIGN-SLOT-VALUE", |vm, args| {
            let addr = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let ty_v = args.get(1).copied().unwrap_or(Value::NIL);
            let sname = vm.designator_str(args.get(2).copied().unwrap_or(Value::NIL));
            let (off, fty) = vm.cffi_struct_field(ty_v, &sname)?;
            vm.cffi_read_typed(addr.wrapping_add(off as u64), &fty)
        });
        self.def_builtin_in_pkg("CFFI", "%SET-FOREIGN-SLOT-VALUE", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let addr = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let ty_v = args.get(2).copied().unwrap_or(Value::NIL);
            let sname = vm.designator_str(args.get(3).copied().unwrap_or(Value::NIL));
            let (off, fty) = vm.cffi_struct_field(ty_v, &sname)?;
            vm.cffi_write_typed(addr.wrapping_add(off as u64), &fty, val)
        });
        self.def_builtin_in_pkg("CFFI", "%REGISTER-ENUM", |vm, args| {
            let ename = vm.designator_str(args.first().copied().unwrap_or(Value::NIL));
            let items = vm
                .heap
                .list_to_vec(args.get(1).copied().unwrap_or(Value::NIL))
                .unwrap_or_default();
            let mut next_v = 0i64;
            let mut entries = Vec::with_capacity(items.len());
            for item in items {
                if item.is_cons() {
                    let parts = vm.heap.list_to_vec(item).unwrap_or_default();
                    if let Some(&k) = parts.first() {
                        let kn = vm.designator_str(k);
                        if let Some(ev) = parts.get(1).copied().and_then(Value::as_fixnum) {
                            next_v = ev;
                        }
                        entries.push((kn, next_v));
                        next_v += 1;
                    }
                } else {
                    entries.push((vm.designator_str(item), next_v));
                    next_v += 1;
                }
            }
            vm.ffi_meta.cffi_enums.insert(ename, entries);
            Ok(args.first().copied().unwrap_or(Value::NIL))
        });
        self.def_builtin_in_pkg("CFFI", "FOREIGN-ENUM-VALUE", |vm, args| {
            let ename = vm.designator_str(args.first().copied().unwrap_or(Value::NIL));
            let kname = vm.designator_str(args.get(1).copied().unwrap_or(Value::NIL));
            let val = vm
                .ffi_meta
                .cffi_enums
                .get(&ename)
                .and_then(|es| es.iter().find(|(k, _)| k == &kname).map(|(_, v)| *v))
                .ok_or_else(|| vm.make_error("ERROR", "Unknown enum keyword", args.get(1).copied().unwrap_or(Value::NIL)))?;
            Ok(Value::from_fixnum(val))
        });
        self.def_builtin_in_pkg("CFFI", "FOREIGN-ENUM-KEYWORD", |vm, args| {
            let ename = vm.designator_str(args.first().copied().unwrap_or(Value::NIL));
            let num = args.get(1).copied().and_then(Value::as_fixnum).unwrap_or(0);
            let kw = vm
                .ffi_meta
                .cffi_enums
                .get(&ename)
                .and_then(|es| es.iter().find(|(_, v)| *v == num).map(|(k, _)| k.clone()))
                .ok_or_else(|| vm.make_error("ERROR", "Unknown enum integer value", args.get(1).copied().unwrap_or(Value::NIL)))?;
            Ok(vm.heap.symbols.intern(&format!(":{kw}")))
        });
        self.def_builtin_in_pkg("CFFI", "FOREIGN-STRING-ALLOC", |vm, args| {
            let s = args
                .first()
                .and_then(|&v| vm.heap.get_str(v))
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected string", Value::NIL))?;
            let mut bytes = s.into_bytes();
            bytes.push(0);
            let addr = vm.foreign_alloc_bytes(bytes.len());
            vm.foreign_write_bytes(addr, &bytes)?;
            Ok(Value::from_fixnum(addr as i64))
        });
        self.def_builtin_in_pkg("CFFI", "LISP-STRING-TO-FOREIGN", |vm, args| {
            let s = args
                .first()
                .and_then(|&v| vm.heap.get_str(v))
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected string", Value::NIL))?;
            let addr = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let buf_sz = args.get(2).and_then(|v| v.as_fixnum()).unwrap_or(s.len() as i64 + 1).max(1) as usize;
            let mut bytes: Vec<u8> = s.bytes().take(buf_sz - 1).collect();
            bytes.push(0);
            vm.foreign_write_bytes(addr, &bytes)?;
            Ok(args.get(1).copied().unwrap_or(Value::from_fixnum(addr as i64)))
        });
        self.def_builtin_in_pkg("CFFI", "FOREIGN-STRING-TO-LISP", |vm, args| {
            let addr = vm.cffi_ptr_to_u64(args.first().copied().unwrap_or(Value::NIL));
            let s = vm
                .native_ffi
                .borrow()
                .read_c_string(addr)
                .map_err(|msg| vm.make_error("ERROR", &msg, Value::from_fixnum(addr as i64)))?;
            Ok(vm.heap.alloc_str(&s))
        });
        self.def_builtin_in_pkg("CFFI", "%REGISTER-TYPEDEF", |vm, args| {
            let name = vm.designator_str(args.first().copied().unwrap_or(Value::NIL));
            let base = vm.designator_str(args.get(1).copied().unwrap_or(Value::NIL));
            vm.ffi_meta.cffi_typedefs.insert(name, base);
            Ok(args.first().copied().unwrap_or(Value::NIL))
        });
        self.def_builtin_in_pkg("CFFI", "%DEFINE-FOREIGN-LIBRARY", |vm, args| {
            let lib_name = vm.designator_str(args.first().copied().unwrap_or(Value::NIL));
            let clauses = vm
                .heap
                .list_to_vec(args.get(1).copied().unwrap_or(Value::NIL))
                .unwrap_or_default();
            let mut candidates = Vec::new();
            for clause in clauses {
                vm.collect_cffi_lib_candidates(clause, &mut candidates);
            }
            vm.ffi_meta.cffi_libraries.insert(lib_name, candidates);
            Ok(args.first().copied().unwrap_or(Value::NIL))
        });
        self.def_builtin_in_pkg("CFFI", "LOAD-FOREIGN-LIBRARY", |vm, args| {
            let spec = args.first().copied().unwrap_or(Value::NIL);
            let mut candidates = Vec::new();
            if let Some(s) = vm.heap.get_str(spec) {
                candidates.push(s);
            } else {
                let key = vm.designator_str(spec);
                if let Some(registered) = vm.ffi_meta.cffi_libraries.get(&key) {
                    candidates.extend(registered.iter().cloned());
                } else {
                    vm.collect_cffi_lib_candidates(spec, &mut candidates);
                }
                if candidates.is_empty() {
                    candidates.push(key.to_ascii_lowercase());
                }
            }
            let mut last_err = String::from("No library candidates matched");
            for cand in &candidates {
                let open_res = vm.native_ffi.borrow_mut().open_library(cand);
                match open_res {
                    Ok(h) => {
                        return Ok(vm.u64_to_lisp_int(h));
                    }
                    Err(e) => last_err = e,
                }
            }
            Err(vm.make_error("ERROR", &last_err, spec))
        });
        self.def_builtin_in_pkg("CFFI", "FOREIGN-SYMBOL-POINTER", |vm, args| {
            let sym_name = args
                .first()
                .map(|&v| vm.heap.princ(v))
                .unwrap_or_default();
            let mut lib_opt: Option<String> = None;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "LIBRARY" && !pair[1].is_nil() {
                    lib_opt = Some(vm.heap.princ(pair[1]));
                }
            }
            let found = vm.native_ffi.borrow().find_symbol(&sym_name, lib_opt.as_deref());
            match found {
                Ok(addr) if addr != 0 => Ok(vm.u64_to_lisp_int(addr)),
                _ => Ok(Value::NIL),
            }
        });
        self.def_builtin_in_pkg("CFFI", "%FOREIGN-FUNCALL-TYPED", |vm, args| {
            let name = args.first().map(|&v| vm.heap.princ(v)).unwrap_or_default();
            let ret_ty_val = args.get(1).copied().unwrap_or(Value::NIL);
            let pairs = args.get(2..).unwrap_or(&[]);
            vm.invoke_cffi_typed(&name, ret_ty_val, pairs)
        });
        self.def_builtin_in_pkg("CFFI", "%FOREIGN-FUNCALL-CALL", |vm, args| {
            let name = args.first().map(|&v| vm.heap.princ(v)).unwrap_or_default();
            let call_args = &args[1..];
            vm.invoke_cffi_untyped_fallback(&name, call_args)
        });
        self.eval_str(
            "(cl:progn
               (cl:defsetf cffi:mem-ref (cffi::%ptr cffi::%type cl:&optional (cffi::%offset 0)) (cffi::%val)
                 `(cffi::%mem-set ,cffi::%val ,cffi::%ptr ,cffi::%type ,cffi::%offset))
               (cl:defsetf cffi:mem-aref (cffi::%ptr cffi::%type cl:&optional (cffi::%index 0)) (cffi::%val)
                 `(cffi::%mem-set ,cffi::%val ,cffi::%ptr ,cffi::%type (cl:* ,cffi::%index (cffi:foreign-type-size ,cffi::%type))))
               (cl:defsetf cffi:foreign-slot-value (cffi::%ptr cffi::%type cffi::%slot) (cffi::%val)
                 `(cffi::%set-foreign-slot-value ,cffi::%val ,cffi::%ptr ,cffi::%type ,cffi::%slot))
               (cl:defmacro cffi:with-foreign-object (cffi::%binding cl:&rest cffi::%body)
                 (cl:let ((cffi::%var (cl:car cffi::%binding))
                          (cffi::%type (cl:cadr cffi::%binding))
                          (cffi::%count (cl:or (cl:caddr cffi::%binding) 1)))
                   `(cl:let ((,cffi::%var (cffi:foreign-alloc ,cffi::%type :count ,cffi::%count)))
                      (cl:unwind-protect
                           (cl:progn ,@cffi::%body)
                        (cffi:foreign-free ,cffi::%var)))))
               (cl:defmacro cffi:with-foreign-string (cffi::%binding cl:&rest cffi::%body)
                 (cl:let ((cffi::%var (cl:car cffi::%binding))
                          (cffi::%str (cl:cadr cffi::%binding)))
                   `(cl:let ((,cffi::%var (cffi:foreign-string-alloc ,cffi::%str)))
                      (cl:unwind-protect
                           (cl:progn ,@cffi::%body)
                        (cffi:foreign-free ,cffi::%var)))))
               (cl:defmacro cffi:defcstruct (cffi::%name cl:&body cffi::%fields)
                 `(cffi::%register-struct ',cffi::%name ',cffi::%fields))
               (cl:defmacro cffi:defcenum (cffi::%name cl:&body cffi::%entries)
                 `(cffi::%register-enum ',cffi::%name ',cffi::%entries))
               (cl:defmacro cffi:with-foreign-slots ((cffi::%vars cffi::%ptr cffi::%type) cl:&body cffi::%body)
                 (cl:let ((cffi::%sm (cl:mapcar (cl:lambda (cffi::%v)
                                                  `(,cffi::%v (cffi:foreign-slot-value ,cffi::%ptr ',cffi::%type ',cffi::%v)))
                                                cffi::%vars)))
                   `(cl:symbol-macrolet ,cffi::%sm
                      ,@cffi::%body)))
               (cl:defmacro cffi:foreign-funcall (cffi::%name cl:&rest cffi::%args)
                 (cl:let* ((cffi::%cname (cl:if (cl:consp cffi::%name) (cl:car cffi::%name) cffi::%name))
                           (cffi::%pairs cl:nil)
                           (cffi::%cur cffi::%args)
                           (cffi::%ret ':void))
                   (cl:loop while (cl:cdr cffi::%cur) do
                     (cl:push `',(cl:car cffi::%cur) cffi::%pairs)
                     (cl:push (cl:cadr cffi::%cur) cffi::%pairs)
                     (cl:setf cffi::%cur (cl:cddr cffi::%cur)))
                   (cl:when cffi::%cur
                     (cl:setf cffi::%ret (cl:car cffi::%cur)))
                   `(cffi::%foreign-funcall-typed ,cffi::%cname ',cffi::%ret ,@(cl:nreverse cffi::%pairs))))
               (cl:defmacro cffi:defcfun (cffi::%name-opt cffi::%ret-type cl:&body cffi::%params)
                 (cl:let* ((cffi::%cname
                             (cl:cond
                               ((cl:consp cffi::%name-opt)
                                (cl:let ((cffi::%f (cl:car cffi::%name-opt)))
                                  (cl:if (cl:stringp cffi::%f) cffi::%f
                                    (cl:substitute #\\_ #\\- (cl:string-downcase (cl:symbol-name cffi::%f))))))
                               ((cl:stringp cffi::%name-opt) cffi::%name-opt)
                               (cl:t (cl:substitute #\\_ #\\- (cl:string-downcase (cl:symbol-name cffi::%name-opt))))))
                           (cffi::%lname
                             (cl:cond
                               ((cl:consp cffi::%name-opt) (cl:cadr cffi::%name-opt))
                               ((cl:stringp cffi::%name-opt)
                                (cl:intern (cl:substitute #\\- #\\_ (cl:string-upcase cffi::%name-opt))))
                               (cl:t cffi::%name-opt)))
                           (cffi::%arg-names (cl:mapcar #'cl:car cffi::%params))
                           (cffi::%typed-args
                             (cl:loop for cffi::%p in cffi::%params
                                      collect `',(cl:cadr cffi::%p)
                                      collect (cl:car cffi::%p))))
                   `(cl:defun ,cffi::%lname ,cffi::%arg-names
                      (cffi::%foreign-funcall-typed ,cffi::%cname ',cffi::%ret-type ,@cffi::%typed-args))))
               (cl:defmacro cffi:defctype (cffi::%name cffi::%base-type cl:&optional cffi::%doc)
                 (cl:declare (cl:ignore cffi::%doc))
                 `(cffi::%register-typedef ',cffi::%name ',cffi::%base-type))
               (cl:defmacro cffi:define-foreign-library (cffi::%name cl:&body cffi::%clauses)
                 `(cffi::%define-foreign-library ',cffi::%name ',cffi::%clauses))
               (cl:defmacro cffi:use-foreign-library (cffi::%name)
                 `(cffi:load-foreign-library ',cffi::%name)))",
        )
        .expect("CFFI macros must compile cleanly");
        if let Some(cffi_pkg) = self.heap.symbols.find_package("CFFI") {
            for sym_name in [
                "DEFCFUN",
                "DEFCTYPE",
                "DEFINE-FOREIGN-LIBRARY",
                "USE-FOREIGN-LIBRARY",
                "FOREIGN-FUNCALL",
                "WITH-FOREIGN-OBJECT",
                "WITH-FOREIGN-STRING",
                "DEFCSTRUCT",
                "DEFCENUM",
                "WITH-FOREIGN-SLOTS",
            ] {
                let sym = self.heap.symbols.intern_in(cffi_pkg, sym_name);
                self.heap.symbols.export(cffi_pkg, sym);
            }
        }
    }

    fn make_alien_wrapper(&mut self, addr: u64, ty: Value) -> Value {
        let tag = self.heap.symbols.intern(":SB-ALIEN");
        self.heap
            .alloc_vector(vec![tag, Value::from_fixnum(addr as i64), ty])
    }

    fn alien_addr(&self, val: Value) -> u64 {
        if let Some((0, v_idx)) = val.as_vector()
            && let Some(SpecializedVector::General(vec)) = self.heap.vectors.get(v_idx as usize)
            && vec.len() >= 2
        {
            return vec[1].as_fixnum().unwrap_or(0) as u64;
        }
        val.as_fixnum().unwrap_or(0) as u64
    }

    fn alien_type_of(&self, val: Value) -> Value {
        if let Some((0, v_idx)) = val.as_vector()
            && let Some(SpecializedVector::General(vec)) = self.heap.vectors.get(v_idx as usize)
            && vec.len() >= 3
        {
            return vec[2];
        }
        Value::NIL
    }

    fn parse_alien_type_spec(&self, ty: Value) -> AlienTypeSpec {
        if let Some(parts) = self.heap.list_to_vec(ty).ok().filter(|p| !p.is_empty()) {
            let head = self.designator_str(parts[0]);
            if head == "*" && parts.len() >= 2 {
                return AlienTypeSpec::Pointer(Box::new(self.parse_alien_type_spec(parts[1])));
            }
            if head == "STRUCT" && parts.len() >= 2 {
                let sname = self.designator_str(parts[1]);
                if let Some(spec) = self.ffi_meta.alien_types.get(&sname) {
                    return spec.clone();
                }
                let mut offset = 0usize;
                let mut fields = Vec::new();
                for f in &parts[2..] {
                    if let Ok(fp) = self.heap.list_to_vec(*f)
                        && fp.len() >= 2
                    {
                        let fname = self.designator_str(fp[0]);
                        let fspec = self.parse_alien_type_spec(fp[1]);
                        let fsz = Self::alien_spec_size(&fspec).max(1);
                        let align = fsz.min(8);
                        let rem = offset % align;
                        if rem != 0 {
                            offset += align - rem;
                        }
                        fields.push((fname, fspec, offset));
                        offset += fsz;
                    }
                }
                return AlienTypeSpec::Struct(fields, offset.max(1));
            }
        }
        let name = self.designator_str(ty);
        if let Some(registered) = self.ffi_meta.alien_types.get(&name) {
            return registered.clone();
        }
        AlienTypeSpec::Scalar(name)
    }

    fn alien_spec_cffi_name(spec: &AlienTypeSpec) -> String {
        match spec {
            AlienTypeSpec::Pointer(_) | AlienTypeSpec::Struct(_, _) => "POINTER".to_string(),
            AlienTypeSpec::Scalar(s) => match s.as_str() {
                "CHAR" | "SIGNED-CHAR" => "INT8".to_string(),
                "UNSIGNED-CHAR" => "UINT8".to_string(),
                "SHORT" => "INT16".to_string(),
                "UNSIGNED-SHORT" => "UINT16".to_string(),
                "INT" => "INT32".to_string(),
                "UNSIGNED-INT" => "UINT32".to_string(),
                "FLOAT" => "FLOAT".to_string(),
                "DOUBLE" | "DOUBLE-FLOAT" => "DOUBLE".to_string(),
                _ => "INT64".to_string(),
            },
        }
    }

    fn alien_spec_size(spec: &AlienTypeSpec) -> usize {
        match spec {
            AlienTypeSpec::Pointer(_) => 8,
            AlienTypeSpec::Struct(_, sz) => *sz,
            AlienTypeSpec::Scalar(_) => Self::cffi_type_size(&Self::alien_spec_cffi_name(spec)),
        }
    }

    fn alien_struct_field(&self, ty: Value, field: &str) -> Result<(usize, String), ControlSignal> {
        let spec = self.parse_alien_type_spec(ty);
        let unwrapped = match spec {
            AlienTypeSpec::Pointer(inner) => *inner,
            other => other,
        };
        if let AlienTypeSpec::Struct(ref fields, _) = unwrapped
            && let Some((_, fspec, off)) = fields.iter().find(|(n, _, _)| n == field)
        {
            return Ok((*off, Self::alien_spec_cffi_name(fspec)));
        }
        Err(self.make_error("ERROR", "Unknown SB-ALIEN struct field", ty))
    }

    fn cffi_extract_struct_name(&self, ty_v: Value) -> String {
        if let Ok(parts) = self.heap.list_to_vec(ty_v)
            && parts.len() >= 2
            && self.designator_str(parts[0]) == "STRUCT"
        {
            return self.designator_str(parts[1]);
        }
        self.designator_str(ty_v)
    }

    fn cffi_resolve_type_size(&self, ty_v: Value) -> usize {
        let sname = self.cffi_extract_struct_name(ty_v);
        if let Some(st) = self.ffi_meta.cffi_structs.get(&sname) {
            return st.size;
        }
        let resolved = self.resolve_cffi_type_str(ty_v);
        Self::cffi_type_size(&resolved)
    }

    fn cffi_struct_field(&self, ty_v: Value, slot: &str) -> Result<(usize, String), ControlSignal> {
        let sname = self.cffi_extract_struct_name(ty_v);
        if let Some(st) = self.ffi_meta.cffi_structs.get(&sname)
            && let Some((_, fty, off)) = st.fields.iter().find(|(n, _, _)| n == slot)
        {
            return Ok((*off, fty.clone()));
        }
        Err(self.make_error("ERROR", "Unknown CFFI struct slot", ty_v))
    }

    fn foreign_alloc_bytes(&mut self, bytes: usize) -> u64 {
        self.native_ffi.borrow_mut().alloc_raw(bytes)
    }

    fn foreign_free_addr(&mut self, addr: u64) {
        let _ = self.native_ffi.borrow_mut().free_raw(addr);
    }

    fn foreign_read_bytes(&self, addr: u64, len: usize) -> Result<Vec<u8>, ControlSignal> {
        self.native_ffi
            .borrow()
            .read_bytes(addr, len)
            .map_err(|msg| self.make_error("ERROR", &msg, Value::from_fixnum(addr as i64)))
    }

    fn foreign_write_bytes(&mut self, addr: u64, data: &[u8]) -> Result<(), ControlSignal> {
        self.native_ffi
            .borrow_mut()
            .write_bytes(addr, data)
            .map_err(|msg| self.make_error("ERROR", &msg, Value::from_fixnum(addr as i64)))
    }

    fn cffi_ptr_to_u64(&self, v: Value) -> u64 {
        if v.is_nil() {
            return 0;
        }
        if let Some(n) = v.as_fixnum() {
            return n as u64;
        }
        if let Some(bi) = self.heap.get_bigint(v) {
            return bi.to_string().parse::<u64>().unwrap_or(0);
        }
        self.alien_addr(v)
    }

    fn u64_to_lisp_int(&mut self, v: u64) -> Value {
        if v <= Value::MOST_POSITIVE_FIXNUM as u64 {
            Value::from_fixnum(v as i64)
        } else {
            self.heap.alloc_bigint(rucl_core::BigInt::from_u64(v))
        }
    }

    fn resolve_cffi_type_str(&self, ty_v: Value) -> String {
        let mut cur = self.designator_str(ty_v);
        for _ in 0..8 {
            if let Some(next) = self.ffi_meta.cffi_typedefs.get(&cur) {
                if next == &cur {
                    break;
                }
                cur = next.clone();
            } else {
                break;
            }
        }
        cur
    }

    fn collect_cffi_lib_candidates(&self, form: Value, out: &mut Vec<String>) {
        if let Some(s) = self.heap.get_str(form) {
            out.push(s);
            return;
        }
        let Ok(items) = self.heap.list_to_vec(form) else {
            return;
        };
        let Some(&head) = items.first() else {
            return;
        };
        let tag = self.designator_str(head);
        let os_match = match tag.as_str() {
            "DARWIN" | "MACOSX" => cfg!(target_os = "macos"),
            "LINUX" => cfg!(target_os = "linux"),
            "UNIX" => cfg!(unix),
            "WINDOWS" | "WIN32" => cfg!(windows),
            "T" | "OR" | "DEFAULT" => true,
            _ => false,
        };
        if os_match {
            for &sub in &items[1..] {
                self.collect_cffi_lib_candidates(sub, out);
            }
        }
    }

    fn lisp_to_ffi_val(
        &self,
        ty: rucl_jit::ffi::FfiType,
        val: Value,
    ) -> Result<rucl_jit::ffi::FfiVal, ControlSignal> {
        use rucl_jit::ffi::{FfiType, FfiVal};
        Ok(match ty {
            FfiType::Void => FfiVal::Void,
            FfiType::CString | FfiType::Pointer => {
                if let Some(s) = self.heap.get_str(val) {
                    FfiVal::CStr(s)
                } else {
                    FfiVal::Ptr(self.cffi_ptr_to_u64(val))
                }
            }
            FfiType::Boolean => FfiVal::Bool(!val.is_nil()),
            FfiType::Float => FfiVal::Float(self.num_to_f64(val)? as f32),
            FfiType::Double => FfiVal::Double(self.num_to_f64(val)?),
            FfiType::Uint8 | FfiType::Uint16 | FfiType::Uint32 | FfiType::Uint64 => {
                if let Some(n) = val.as_fixnum() {
                    FfiVal::UInt(n as u64)
                } else if let Some(bi) = self.heap.get_bigint(val) {
                    FfiVal::UInt(bi.to_string().parse::<u64>().unwrap_or(0))
                } else {
                    FfiVal::UInt(self.cffi_ptr_to_u64(val))
                }
            }
            FfiType::Int8 | FfiType::Int16 | FfiType::Int32 | FfiType::Int64 => {
                if let Some(n) = val.as_fixnum() {
                    FfiVal::Int(n)
                } else if let Some(bi) = self.heap.get_bigint(val) {
                    FfiVal::Int(bi.to_string().parse::<i64>().unwrap_or(0))
                } else {
                    FfiVal::Int(self.cffi_ptr_to_u64(val) as i64)
                }
            }
        })
    }

    fn ffi_val_to_lisp(&mut self, val: rucl_jit::ffi::FfiVal) -> Value {
        use rucl_jit::ffi::FfiVal;
        match val {
            FfiVal::Void => Value::NIL,
            FfiVal::Bool(b) => if b { Value::T } else { Value::NIL },
            FfiVal::CStr(s) => self.heap.alloc_str(&s),
            FfiVal::Ptr(p) | FfiVal::UInt(p) => self.u64_to_lisp_int(p),
            FfiVal::Int(n) => {
                if (Value::MOST_NEGATIVE_FIXNUM..=Value::MOST_POSITIVE_FIXNUM).contains(&n) {
                    Value::from_fixnum(n)
                } else {
                    self.heap.alloc_bigint(rucl_core::BigInt::from_i128(i128::from(n)))
                }
            }
            FfiVal::Float(f) => Value::from_f32(f),
            FfiVal::Double(d) => self.heap.alloc_f64(d),
        }
    }

    fn invoke_cffi_typed(
        &mut self,
        name: &str,
        ret_ty_val: Value,
        pairs: &[Value],
    ) -> Result<Value, ControlSignal> {
        use rucl_jit::ffi::FfiType;
        let ret_ty_str = self.resolve_cffi_type_str(ret_ty_val);
        let ret_ty = FfiType::from_cffi_name(&ret_ty_str);
        let mut ffi_args = Vec::with_capacity(pairs.len() / 2);
        let mut raw_vals = Vec::with_capacity(pairs.len() / 2);
        for chunk in pairs.as_chunks::<2>().0 {
            let ty_str = self.resolve_cffi_type_str(chunk[0]);
            let fty = FfiType::from_cffi_name(&ty_str);
            raw_vals.push(chunk[1]);
            ffi_args.push((fty, self.lisp_to_ffi_val(fty, chunk[1])?));
        }
        let call_res = self
            .native_ffi
            .borrow()
            .call_by_name(name, None, &ffi_args, ret_ty);
        match call_res {
            Ok(res) => Ok(self.ffi_val_to_lisp(res)),
            Err(err) if err.starts_with("Foreign symbol not found") => {
                if self.native_ffi.borrow().find_symbol(name, None).is_err() {
                    return self.invoke_cffi_untyped_fallback(name, &raw_vals);
                }
                Err(self.make_error("ERROR", &err, Value::NIL))
            }
            Err(err) => Err(self.make_error("ERROR", &err, Value::NIL)),
        }
    }

    fn invoke_cffi_untyped_fallback(
        &mut self,
        name: &str,
        call_args: &[Value],
    ) -> Result<Value, ControlSignal> {
        match name {
            "strlen" => {
                let arg = call_args.first().copied().unwrap_or(Value::NIL);
                let len = if let Some(s) = self.heap.get_str(arg) {
                    s.len()
                } else {
                    let a = self.cffi_ptr_to_u64(arg);
                    self.native_ffi.borrow().tracked_c_strlen(a).unwrap_or(0)
                };
                Ok(Value::from_fixnum(len as i64))
            }
            "abs" | "labs" => Ok(Value::from_fixnum(
                call_args
                    .first()
                    .copied()
                    .and_then(Value::as_fixnum)
                    .unwrap_or(0)
                    .abs(),
            )),
            "sqrt" => {
                let x = self.num_to_f64(call_args.first().copied().unwrap_or(Value::from_fixnum(0)))?;
                Ok(self.heap.alloc_f64(x.sqrt()))
            }
            "sin" => {
                let x = self.num_to_f64(call_args.first().copied().unwrap_or(Value::from_fixnum(0)))?;
                Ok(self.heap.alloc_f64(x.sin()))
            }
            "cos" => {
                let x = self.num_to_f64(call_args.first().copied().unwrap_or(Value::from_fixnum(0)))?;
                Ok(self.heap.alloc_f64(x.cos()))
            }
            _ => {
                let upper = name.to_ascii_uppercase();
                if let Some(sym_id) = self.heap.symbols.find_in(self.heap.symbols.cl_pkg, &upper) {
                    let fn_v = self.heap.symbols.get(sym_id).function;
                    if fn_v != Value::UNBOUND {
                        let mut env = LexicalEnv::new();
                        return self.apply_function(fn_v, call_args, &mut env);
                    }
                }
                Err(self.make_error(
                    "ERROR",
                    &format!("Foreign function not found: {name}"),
                    Value::NIL,
                ))
            }
        }
    }

    fn cffi_type_size(ty: &str) -> usize {
        match ty.to_ascii_uppercase().as_str() {
            "CHAR" | "UCHAR" | "UNSIGNED-CHAR" | "INT8" | "UINT8" => 1,
            "SHORT" | "USHORT" | "UNSIGNED-SHORT" | "INT16" | "UINT16" => 2,
            "INT" | "UINT" | "UNSIGNED-INT" | "INT32" | "UINT32" | "FLOAT" => 4,
            _ => 8,
        }
    }

    fn resolve_class_meta(&self, val: Value) -> Option<ClassMeta> {
        if let Some(cid) = self.resolve_class_id(val) {
            return self.classes.get(cid.0 as usize).cloned();
        }
        if let Some((cid, _)) = self.instance_class_and_idx(val) {
            return self.classes.get(cid.0 as usize).cloned();
        }
        None
    }

    fn make_slot_def(
        &mut self,
        s_name: SymbolId,
        initarg: Option<SymbolId>,
        initform: Value,
    ) -> Value {
        let tag = self.heap.symbols.intern(":RUCL-SLOT-DEF");
        let ia = initarg.map_or(Value::NIL, |id| Value::from_symbol_raw(id.0));
        self.heap
            .alloc_vector(vec![tag, Value::from_symbol_raw(s_name.0), ia, initform])
    }

    fn cffi_read_typed(&mut self, addr: u64, ty: &str) -> Result<Value, ControlSignal> {
        let sz = Self::cffi_type_size(ty);
        let b = self.foreign_read_bytes(addr, sz)?;
        Ok(match ty.to_ascii_uppercase().as_str() {
            "CHAR" | "INT8" => Value::from_fixnum(i64::from(b[0] as i8)),
            "UCHAR" | "UNSIGNED-CHAR" | "UINT8" => Value::from_fixnum(i64::from(b[0])),
            "SHORT" | "INT16" => Value::from_fixnum(i64::from(i16::from_le_bytes([b[0], b[1]]))),
            "USHORT" | "UNSIGNED-SHORT" | "UINT16" => {
                Value::from_fixnum(i64::from(u16::from_le_bytes([b[0], b[1]])))
            }
            "INT" | "INT32" => {
                Value::from_fixnum(i64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])))
            }
            "UINT" | "UNSIGNED-INT" | "UINT32" => {
                Value::from_fixnum(i64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])))
            }
            "FLOAT" => {
                let f = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                Value::from_f32(f)
            }
            "DOUBLE" => {
                let d = f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
                self.heap.alloc_f64(d)
            }
            _ => {
                let v = i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
                Value::from_fixnum(v)
            }
        })
    }

    fn cffi_write_typed(
        &mut self,
        addr: u64,
        ty: &str,
        val: Value,
    ) -> Result<Value, ControlSignal> {
        let n = val.as_fixnum().unwrap_or(0);
        match ty.to_ascii_uppercase().as_str() {
            "CHAR" | "INT8" | "UCHAR" | "UNSIGNED-CHAR" | "UINT8" => {
                self.foreign_write_bytes(addr, &[n as u8])?;
            }
            "SHORT" | "INT16" | "USHORT" | "UNSIGNED-SHORT" | "UINT16" => {
                self.foreign_write_bytes(addr, &(n as i16).to_le_bytes())?;
            }
            "INT" | "INT32" | "UINT" | "UNSIGNED-INT" | "UINT32" => {
                self.foreign_write_bytes(addr, &(n as i32).to_le_bytes())?;
            }
            "FLOAT" => {
                let f = self.num_to_f64(val)? as f32;
                self.foreign_write_bytes(addr, &f.to_le_bytes())?;
            }
            "DOUBLE" => {
                let d = self.num_to_f64(val)?;
                self.foreign_write_bytes(addr, &d.to_le_bytes())?;
            }
            _ => {
                self.foreign_write_bytes(addr, &n.to_le_bytes())?;
            }
        }
        Ok(val)
    }
}
