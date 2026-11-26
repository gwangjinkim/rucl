use super::{
    BuiltinFn, ClassMeta, ControlSignal, HashMap, Heap, LambdaList, LexicalEnv, MethodQualifier,
    ParamPattern, SpecializedVector, SymbolId, Value, Vm,
};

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
            ("SB-MOP", &["CLOSER-MOP"][..]),
            ("SB-BSD-SOCKETS", &[][..]),
            ("UIOP", &["ASDF/INTERFACE"][..]),
        ] {
            self.heap.symbols.make_package(pkg, nicks, &[cl_pkg]);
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

        // `SB-EXT:SAVE-LISP-AND-DIE` -> Save precompiled core image (`RUCLCORE` v1)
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
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2
                    && let Some(sr) = pair[0].as_symbol_raw()
                    && vm.heap.symbols.name(SymbolId(sr)) == "TOPLEVEL"
                    && !pair[1].is_nil()
                {
                    toplevel = Some(pair[1]);
                }
            }
            crate::fasl::save_core_file(vm, std::path::Path::new(&path_str), toplevel)?;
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

        // `SB-THREAD` compatibility suite for `bordeaux-threads` (`bt`)!
        if let Some(sb_thread_pkg) = self.heap.symbols.find_package("SB-THREAD") {
            let cur_th_id = self
                .heap
                .symbols
                .intern_in(sb_thread_pkg, "*CURRENT-THREAD*");
            self.heap.symbols.export(sb_thread_pkg, cur_th_id);
            let tag = self.heap.symbols.intern(":SB-THREAD");
            let main_name = self.heap.alloc_str("main thread");
            let main_th = self.heap.alloc_vector(vec![tag, main_name, Value::T]);
            self.heap.symbols.get_mut(cur_th_id).is_special = true;
            self.heap.symbols.get_mut(cur_th_id).value = main_th;
        }
        self.def_builtin_in_pkg("SB-THREAD", "MAKE-THREAD", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAKE-THREAD requires a function",
                    Value::NIL,
                ));
            }
            let tag = *vm
                .cached_thread_tag
                .get_or_insert_with(|| vm.heap.symbols.intern(":SB-THREAD"));
            let mut name_val = *vm
                .cached_anon_thread_name
                .get_or_insert_with(|| vm.heap.alloc_str("anonymous-thread"));
            if args.len() == 1 {
                let mut env = LexicalEnv::new();
                let res = vm.apply_function(args[0], &[], &mut env)?;
                return Ok(vm.heap.alloc_vector(vec![tag, name_val, res]));
            }
            let mut call_args = Vec::new();
            for pair in args[1..].chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "NAME" => name_val = pair[1],
                        "ARGUMENTS" => {
                            call_args = if pair[1].is_list() {
                                vm.heap.list_to_vec(pair[1]).unwrap_or_default()
                            } else {
                                vec![pair[1]]
                            };
                        }
                        _ => {}
                    }
                }
            }
            let mut env = LexicalEnv::new();
            let res = vm.apply_function(args[0], &call_args, &mut env)?;
            Ok(vm.heap.alloc_vector(vec![tag, name_val, res]))
        });
        self.def_builtin_in_pkg("SB-THREAD", "JOIN-THREAD", |vm, args| {
            let th = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = th.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() == 3
            {
                return Ok(vec[2]);
            }
            Ok(th)
        });
        self.def_builtin_in_pkg("SB-THREAD", "THREAD-NAME", |vm, args| {
            let th = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = th.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 2
            {
                return Ok(vec[1]);
            }
            Ok(vm.heap.alloc_str("main thread"))
        });
        self.def_builtin_in_pkg("SB-THREAD", "THREAD-ALIVE-P", |_, _| Ok(Value::NIL));
        self.def_builtin_in_pkg("SB-THREAD", "THREAD-P", |vm, args| {
            let th = args.first().copied().unwrap_or(Value::NIL);
            let tag = vm.heap.symbols.intern(":SB-THREAD");
            let is_th = if let Some((0, v_idx)) = th.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
            {
                vec.first().copied() == Some(tag)
            } else {
                false
            };
            Ok(if is_th { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-THREAD", "LIST-ALL-THREADS", |vm, _| {
            let tag = vm.heap.symbols.intern(":SB-THREAD");
            let main_name = vm.heap.alloc_str("main thread");
            let main_th = vm.heap.alloc_vector(vec![tag, main_name, Value::T]);
            Ok(vm.heap.list(&[main_th]))
        });
        self.def_builtin_in_pkg("SB-THREAD", "MAKE-MUTEX", |vm, args| {
            let mut name_val = vm.heap.alloc_str("anonymous-mutex");
            for pair in args.chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "NAME" {
                    name_val = pair[1];
                }
            }
            let tag = vm.heap.symbols.intern(":SB-MUTEX");
            Ok(vm
                .heap
                .alloc_vector(vec![tag, name_val, Value::from_fixnum(0)]))
        });
        self.def_builtin_in_pkg("SB-THREAD", "MUTEX-NAME", |vm, args| {
            let m = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = m.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 2
            {
                return Ok(vec[1]);
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-THREAD", "GRAB-MUTEX", |vm, args| {
            let m = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = m.as_vector()
                && let SpecializedVector::General(vec) = &mut vm.heap.vectors[v_idx as usize]
                && vec.len() >= 3
            {
                let cur = vec[2].as_fixnum().unwrap_or(0);
                vec[2] = Value::from_fixnum(cur + 1);
            }
            Ok(Value::T)
        });
        self.def_builtin_in_pkg("SB-THREAD", "RELEASE-MUTEX", |vm, args| {
            let m = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = m.as_vector()
                && let SpecializedVector::General(vec) = &mut vm.heap.vectors[v_idx as usize]
                && vec.len() >= 3
            {
                let cur = vec[2].as_fixnum().unwrap_or(0);
                vec[2] = Value::from_fixnum((cur - 1).max(0));
            }
            Ok(Value::T)
        });
        self.def_builtin_in_pkg("SB-THREAD", "WITH-MUTEX", |_, _| Ok(Value::T));
        self.def_builtin_in_pkg("SB-THREAD", "WITH-RECURSIVE-LOCK", |_, _| Ok(Value::T));
        self.def_builtin_in_pkg("SB-THREAD", "MAKE-WAITQUEUE", |vm, args| {
            let mut name_val = vm.heap.alloc_str("anonymous-waitqueue");
            for pair in args.chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "NAME" {
                    name_val = pair[1];
                }
            }
            let tag = vm.heap.symbols.intern(":SB-WAITQUEUE");
            Ok(vm
                .heap
                .alloc_vector(vec![tag, name_val, Value::from_fixnum(0)]))
        });
        self.def_builtin_in_pkg("SB-THREAD", "WAITQUEUE-NAME", |vm, args| {
            let wq = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = wq.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 2
            {
                return Ok(vec[1]);
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-THREAD", "CONDITION-WAIT", |_, _| Ok(Value::T));
        self.def_builtin_in_pkg("SB-THREAD", "CONDITION-NOTIFY", |_, _| Ok(Value::T));
        self.def_builtin_in_pkg("SB-THREAD", "MAKE-SEMAPHORE", |vm, args| {
            let mut name_val = vm.heap.alloc_str("anonymous-semaphore");
            let mut count_val = Value::from_fixnum(0);
            for pair in args.chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "NAME" => name_val = pair[1],
                        "COUNT" => count_val = pair[1],
                        _ => {}
                    }
                }
            }
            let tag = vm.heap.symbols.intern(":SB-SEMAPHORE");
            Ok(vm.heap.alloc_vector(vec![tag, name_val, count_val]))
        });
        self.def_builtin_in_pkg("SB-THREAD", "SEMAPHORE-NAME", |vm, args| {
            let sem = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = sem.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 2
            {
                return Ok(vec[1]);
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-THREAD", "SEMAPHORE-COUNT", |vm, args| {
            let sem = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = sem.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 3
            {
                return Ok(vec[2]);
            }
            Ok(Value::from_fixnum(0))
        });
        self.def_builtin_in_pkg("SB-THREAD", "SIGNAL-SEMAPHORE", |vm, args| {
            let sem = args.first().copied().unwrap_or(Value::NIL);
            let delta = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(1);
            if let Some((0, v_idx)) = sem.as_vector()
                && let SpecializedVector::General(vec) = &mut vm.heap.vectors[v_idx as usize]
                && vec.len() >= 3
            {
                let cur = vec[2].as_fixnum().unwrap_or(0);
                vec[2] = Value::from_fixnum(cur + delta);
            }
            Ok(Value::T)
        });
        self.def_builtin_in_pkg("SB-THREAD", "WAIT-ON-SEMAPHORE", |vm, args| {
            let sem = args.first().copied().unwrap_or(Value::NIL);
            let mut n = 1_i64;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "N" {
                    n = pair[1].as_fixnum().unwrap_or(1);
                }
            }
            if let Some((0, v_idx)) = sem.as_vector()
                && let SpecializedVector::General(vec) = &mut vm.heap.vectors[v_idx as usize]
                && vec.len() >= 3
            {
                let cur = vec[2].as_fixnum().unwrap_or(0);
                let next = (cur - n).max(0);
                vec[2] = Value::from_fixnum(next);
                return Ok(vec[2]);
            }
            Ok(Value::from_fixnum(0))
        });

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
                        return Ok(m.closure);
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

        self.def_builtin_in_pkg("SB-MOP", "CLASS-SLOTS", |vm, args| {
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
        self.def_builtin_in_pkg("SB-MOP", "CLASS-PRECEDENCE-LIST", |vm, args| {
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
        if let Some(pkg_id) = self.heap.symbols.find_package("SB-MOP") {
            let sym = self.heap.symbols.intern_in(pkg_id, "METHOD-QUALIFIERS");
            self.heap.symbols.export(pkg_id, sym);
        }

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
        self.eval_str(
            "(progn
               (defmacro sb-sys:with-pinned-objects (objs &rest body)
                 (declare (ignore objs))
                 `(progn ,@body))
               (defmacro sb-sys:without-gcing (&rest body)
                 `(progn ,@body)))",
        )
        .expect("SB-SYS macros must compile cleanly");

        let _ = self.heap.symbols.make_package("SB-ALIEN", &[], &[cl_pkg]);
        self.def_builtin_in_pkg("SB-ALIEN", "LOAD-SHARED-OBJECT", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::T))
        });
        self.def_builtin_in_pkg("SB-ALIEN", "SAP-ALIEN", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::from_fixnum(0)))
        });
        self.def_builtin_in_pkg("SB-ALIEN", "ALIEN-SAP", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::from_fixnum(0)))
        });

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
            let ty = args
                .first()
                .map(|&v| vm.designator_str(v))
                .unwrap_or_default();
            Ok(Value::from_fixnum(Self::cffi_type_size(&ty) as i64))
        });
        self.def_builtin_in_pkg("CFFI", "FOREIGN-ALLOC", |vm, args| {
            let ty_val = args.first().copied().unwrap_or(Value::NIL);
            let ty_name = vm.designator_str(ty_val);
            let elem_sz = Self::cffi_type_size(&ty_name);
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
        self.eval_str(
            "(progn
               (defsetf cffi:mem-ref (ptr type &optional (offset 0)) (val)
                 `(cffi::%mem-set ,val ,ptr ,type ,offset))
               (defsetf cffi:mem-aref (ptr type &optional (index 0)) (val)
                 `(cffi::%mem-set ,val ,ptr ,type (* ,index (cffi:foreign-type-size ,type))))
               (defmacro cffi:with-foreign-object (binding &rest body)
                 (let ((var (car binding))
                       (type (cadr binding))
                       (count (or (caddr binding) 1)))
                   `(let ((,var (cffi:foreign-alloc ,type :count ,count)))
                      (unwind-protect
                           (progn ,@body)
                        (cffi:foreign-free ,var)))))
               (defmacro cffi:defctype (name base-type &optional doc)
                 (declare (ignore name base-type doc))
                 nil)
               (defmacro cffi:define-foreign-library (name &rest clauses)
                 (declare (ignore clauses))
                 `',name)
               (defmacro cffi:use-foreign-library (name)
                 `',name))",
        )
        .expect("CFFI macros must compile cleanly");
    }

    fn foreign_alloc_bytes(&mut self, bytes: usize) -> u64 {
        let len = bytes.max(1);
        let addr = self.next_foreign_addr;
        let stride = (len as u64).next_multiple_of(4096).max(4096);
        self.next_foreign_addr = self.next_foreign_addr.saturating_add(stride);
        self.foreign_buffers.push((addr, vec![0_u8; len]));
        addr
    }

    fn foreign_free_addr(&mut self, addr: u64) {
        self.foreign_buffers.retain(|(base, _)| *base != addr);
    }

    fn foreign_read_bytes(&self, addr: u64, len: usize) -> Result<Vec<u8>, ControlSignal> {
        for (base, buf) in &self.foreign_buffers {
            let end = base.saturating_add(buf.len() as u64);
            if addr >= *base && addr.saturating_add(len as u64) <= end {
                let off = (addr - *base) as usize;
                return Ok(buf[off..off + len].to_vec());
            }
        }
        Err(self.make_error(
            "ERROR",
            "Invalid or out-of-bounds foreign memory read",
            Value::from_fixnum(addr as i64),
        ))
    }

    fn foreign_write_bytes(&mut self, addr: u64, data: &[u8]) -> Result<(), ControlSignal> {
        for (base, buf) in &mut self.foreign_buffers {
            let end = base.saturating_add(buf.len() as u64);
            if addr >= *base && addr.saturating_add(data.len() as u64) <= end {
                let off = (addr - *base) as usize;
                buf[off..off + data.len()].copy_from_slice(data);
                return Ok(());
            }
        }
        Err(self.make_error(
            "ERROR",
            "Invalid or out-of-bounds foreign memory write",
            Value::from_fixnum(addr as i64),
        ))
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
