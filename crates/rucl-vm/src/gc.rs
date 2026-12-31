//! Root-accurate generational Minor GC, non-moving mark-sweep Major GC,
//! weak pointers (`SB-EXT:WEAK-POINTER`), and finalizers (`SB-EXT:FINALIZE`).

use crate::{
    CachedDispatch, LambdaList, LexicalEnv, NativeClosure, NextMethodStep, ParamPattern, Vm,
};
use rucl_core::{HeapGcStats, HeapMarkState, Value};
use std::collections::HashSet;
use std::rc::Rc;

impl Vm {
    fn visit_lambda_list_mut(ll: &mut LambdaList, f: &mut impl FnMut(&mut Value)) {
        for opt in &mut ll.optional {
            f(&mut opt.default);
            if let ParamPattern::Destructure(sub) = &mut opt.pattern {
                Self::visit_lambda_list_mut(sub, f);
            }
        }
        for kp in &mut ll.keys {
            f(&mut kp.default);
            if let ParamPattern::Destructure(sub) = &mut kp.pattern {
                Self::visit_lambda_list_mut(sub, f);
            }
        }
        for (_, init) in &mut ll.aux {
            f(init);
        }
        for req in &mut ll.required {
            if let ParamPattern::Destructure(sub) = req {
                Self::visit_lambda_list_mut(sub, f);
            }
        }
        if let Some(ParamPattern::Destructure(sub)) = &mut ll.rest {
            Self::visit_lambda_list_mut(sub, f);
        }
    }

    fn visit_lambda_list_ref(ll: &LambdaList, f: &mut impl FnMut(Value)) {
        for opt in &ll.optional {
            f(opt.default);
            if let ParamPattern::Destructure(sub) = &opt.pattern {
                Self::visit_lambda_list_ref(sub, f);
            }
        }
        for kp in &ll.keys {
            f(kp.default);
            if let ParamPattern::Destructure(sub) = &kp.pattern {
                Self::visit_lambda_list_ref(sub, f);
            }
        }
        for &(_, init) in &ll.aux {
            f(init);
        }
        for req in &ll.required {
            if let ParamPattern::Destructure(sub) = req {
                Self::visit_lambda_list_ref(sub, f);
            }
        }
        if let Some(ParamPattern::Destructure(sub)) = &ll.rest {
            Self::visit_lambda_list_ref(sub, f);
        }
    }

    fn visit_env_mut(env: &mut LexicalEnv, f: &mut impl FnMut(&mut Value)) {
        for (_, rc) in env.var_entries() {
            let mut v = *rc.borrow();
            f(&mut v);
            *rc.borrow_mut() = v;
        }
        for (_, fv) in &mut env.funcs {
            f(fv);
        }
        for (_, mv) in &mut env.symbol_macros {
            f(mv);
        }
    }

    fn visit_env_ref(env: &LexicalEnv, f: &mut impl FnMut(Value)) {
        for (_, rc) in env.var_entries() {
            f(*rc.borrow());
        }
        for &(_, fv) in &env.funcs {
            f(fv);
        }
        for &(_, mv) in &env.symbol_macros {
            f(mv);
        }
    }

    fn push_native_closure_refs(nc: &NativeClosure, out: &mut Vec<Value>) {
        match nc {
            NativeClosure::Curry1 { func, arg } | NativeClosure::RCurry1 { func, arg } => {
                out.push(*func);
                out.push(*arg);
            }
            NativeClosure::Curry { func, fixed } | NativeClosure::RCurry { func, fixed } => {
                out.push(*func);
                out.extend_from_slice(fixed);
            }
            NativeClosure::Compose2 { outer, inner } => {
                out.push(*outer);
                out.push(*inner);
            }
            NativeClosure::Compose { funcs } => out.extend_from_slice(funcs),
            NativeClosure::Conjoin2 { p1, p2 } | NativeClosure::Disjoin2 { p1, p2 } => {
                out.push(*p1);
                out.push(*p2);
            }
            NativeClosure::Conjoin { preds } | NativeClosure::Disjoin { preds } => {
                out.extend_from_slice(preds);
            }
            NativeClosure::CompilerMacro { inner } | NativeClosure::MacroExpander { inner } => {
                out.push(*inner);
            }
            NativeClosure::ShortDefsetf { update_fn } => out.push(*update_fn),
            NativeClosure::LongDefsetf {
                params, body, env, ..
            } => {
                Self::visit_lambda_list_ref(params, &mut |v| out.push(v));
                out.extend_from_slice(body);
                Self::visit_env_ref(env, &mut |v| out.push(v));
            }
            NativeClosure::Constantly { val } => out.push(*val),
            NativeClosure::ModifyMacro { params, .. } => {
                Self::visit_lambda_list_ref(params, &mut |v| out.push(v));
            }
            NativeClosure::UnimplementedAnsi(_) | NativeClosure::NextMethodP { .. } => {}
            NativeClosure::CallNextMethod { args, steps, gf_ctx } => {
                out.extend_from_slice(args);
                for st in steps {
                    if let NextMethodStep::Closure(v) | NextMethodStep::MakeMethod(v) = st {
                        out.push(*v);
                    }
                }
                if let Some((_, orig)) = gf_ctx {
                    out.extend_from_slice(orig);
                }
            }
        }
    }

    fn write_native_closure_refs(
        nc: &mut NativeClosure,
        root_vals: &[Value],
        cursor: &mut usize,
    ) {
        fn take_slice(slice: &mut Rc<[Value]>, root_vals: &[Value], cursor: &mut usize) {
            let len = slice.len();
            let next = &root_vals[*cursor..*cursor + len];
            if slice.as_ref() != next {
                *slice = Rc::from(next);
            }
            *cursor += len;
        }
        match nc {
            NativeClosure::Curry1 { func, arg } | NativeClosure::RCurry1 { func, arg } => {
                *func = root_vals[*cursor];
                *arg = root_vals[*cursor + 1];
                *cursor += 2;
            }
            NativeClosure::Curry { func, fixed } | NativeClosure::RCurry { func, fixed } => {
                *func = root_vals[*cursor];
                *cursor += 1;
                take_slice(fixed, root_vals, cursor);
            }
            NativeClosure::Compose2 { outer, inner } => {
                *outer = root_vals[*cursor];
                *inner = root_vals[*cursor + 1];
                *cursor += 2;
            }
            NativeClosure::Compose { funcs } => take_slice(funcs, root_vals, cursor),
            NativeClosure::Conjoin2 { p1, p2 } | NativeClosure::Disjoin2 { p1, p2 } => {
                *p1 = root_vals[*cursor];
                *p2 = root_vals[*cursor + 1];
                *cursor += 2;
            }
            NativeClosure::Conjoin { preds } | NativeClosure::Disjoin { preds } => {
                take_slice(preds, root_vals, cursor);
            }
            NativeClosure::CompilerMacro { inner } | NativeClosure::MacroExpander { inner } => {
                *inner = root_vals[*cursor];
                *cursor += 1;
            }
            NativeClosure::ShortDefsetf { update_fn } => {
                *update_fn = root_vals[*cursor];
                *cursor += 1;
            }
            NativeClosure::LongDefsetf {
                params, body, env, ..
            } => {
                Self::visit_lambda_list_mut(Rc::make_mut(params), &mut |v| {
                    *v = root_vals[*cursor];
                    *cursor += 1;
                });
                take_slice(body, root_vals, cursor);
                Self::visit_env_mut(env, &mut |v| {
                    *v = root_vals[*cursor];
                    *cursor += 1;
                });
            }
            NativeClosure::Constantly { val } => {
                *val = root_vals[*cursor];
                *cursor += 1;
            }
            NativeClosure::ModifyMacro { params, .. } => {
                Self::visit_lambda_list_mut(Rc::make_mut(params), &mut |v| {
                    *v = root_vals[*cursor];
                    *cursor += 1;
                });
            }
            NativeClosure::UnimplementedAnsi(_) | NativeClosure::NextMethodP { .. } => {}
            NativeClosure::CallNextMethod { args, steps, gf_ctx } => {
                for v in args.iter_mut() {
                    *v = root_vals[*cursor];
                    *cursor += 1;
                }
                for st in steps.iter_mut() {
                    if let NextMethodStep::Closure(v) | NextMethodStep::MakeMethod(v) = st {
                        *v = root_vals[*cursor];
                        *cursor += 1;
                    }
                }
                if let Some((_, orig)) = gf_ctx {
                    for v in orig.iter_mut() {
                        *v = root_vals[*cursor];
                        *cursor += 1;
                    }
                }
            }
        }
    }

    /// Run a root-accurate Minor GC on the cons nursery, promoting all live
    /// reachable nursery conses into `old` and updating every VM & heap reference.
    pub fn collect_minor_gc(&mut self) -> usize {
        self.collect_minor_gc_with_extra(&mut [])
    }

    pub fn collect_minor_gc_with_extra(&mut self, extra: &mut [&mut Value]) -> usize {
        if self.heap.conses.nursery_len() == 0 {
            return 0;
        }

        let mut root_vals: Vec<Value> = Vec::with_capacity(extra.len() + 4096);
        for r in extra.iter() {
            root_vals.push(**r);
        }

        // 1. Symbols
        let sym_count = self.heap.symbols.symbol_count();
        for i in 0..sym_count {
            let sid = rucl_core::SymbolId(i as u32);
            let e = self.heap.symbols.get(sid);
            root_vals.push(self.heap.symbols.val(sid));
            root_vals.push(e.function);
            root_vals.push(e.plist);
        }

        // 2. Closures
        let mut closure_spans = Vec::with_capacity(self.closures.len());
        for c in &self.closures {
            let start = root_vals.len();
            root_vals.extend_from_slice(&c.body);
            Self::visit_lambda_list_ref(&c.params, &mut |v| root_vals.push(v));
            Self::visit_env_ref(&c.env, &mut |v| root_vals.push(v));
            closure_spans.push((start, root_vals.len() - start));
        }

        // 3. Bytecode chunks
        let mut chunk_const_starts = Vec::with_capacity(self.bytecode_chunks.len());
        for chunk in &self.bytecode_chunks {
            let start = root_vals.len();
            root_vals.extend_from_slice(&chunk.consts);
            for &(_, exp_val) in &chunk.jit_callees {
                root_vals.push(exp_val);
            }
            chunk_const_starts.push((start, chunk.consts.len(), chunk.jit_callees.len()));
        }

        // 4. Lexical cells & active eval_body roots
        root_vals.extend_from_slice(&self.lexical_cells);
        root_vals.extend_from_slice(&self.eval_roots);

        // 5. Classes
        for cls in &self.classes {
            root_vals.push(cls.class_object);
            for &(_, _, v) in &cls.slots {
                root_vals.push(v);
            }
            for &v in cls.class_slot_values.values() {
                root_vals.push(v);
            }
            for &opt_fn in &cls.slot_initfuncs {
                if let Some(fv) = opt_fn {
                    root_vals.push(fv);
                }
            }
            root_vals.extend_from_slice(&cls.struct_initforms);
            for &(_, tv) in &cls.default_initargs {
                root_vals.push(tv);
            }
        }

        // 6. Generics
        for gf in &self.generics {
            for m in &gf.methods {
                root_vals.push(m.closure);
                for &eq_v in &m.eql_specializers {
                    if let Some(v) = eq_v {
                        root_vals.push(v);
                    }
                }
            }
            for ce in &gf.dispatch_cache {
                match &ce.plan {
                    CachedDispatch::SinglePrimary(v) => root_vals.push(*v),
                    CachedDispatch::Steps(steps) => {
                        for st in steps.iter() {
                            match st {
                                NextMethodStep::Closure(v) | NextMethodStep::MakeMethod(v) => root_vals.push(*v),
                                NextMethodStep::CoreCombination {
                                    before,
                                    primary,
                                    after,
                                } => {
                                    root_vals.extend_from_slice(before);
                                    root_vals.extend_from_slice(primary);
                                    root_vals.extend_from_slice(after);
                                }
                                NextMethodStep::OperatorCombination { methods, .. } => {
                                    root_vals.extend_from_slice(methods);
                                }
                                NextMethodStep::LongCombination { .. } => {}
                            }
                        }
                    }
                }
            }
        }

        // 7. VM tables, stacks, caches, and finalizers (both target & callback!)
        for &v in self.deftypes.values() {
            root_vals.push(v);
        }
        for &v in self.setf_functions.values() {
            root_vals.push(v);
        }
        for &v in self.setf_expanders.values() {
            root_vals.push(v);
        }
        for &v in self.compiler_macros.values() {
            root_vals.push(v);
        }
        root_vals.extend_from_slice(&self.package_values);
        for (args, steps) in &self.next_method_stack {
            root_vals.extend_from_slice(args);
            for st in steps {
                match st {
                    NextMethodStep::Closure(v) | NextMethodStep::MakeMethod(v) => root_vals.push(*v),
                    NextMethodStep::CoreCombination {
                        before,
                        primary,
                        after,
                    } => {
                        root_vals.extend_from_slice(before);
                        root_vals.extend_from_slice(primary);
                        root_vals.extend_from_slice(after);
                    }
                    NextMethodStep::OperatorCombination { methods, .. } => {
                        root_vals.extend_from_slice(methods);
                    }
                    NextMethodStep::LongCombination { .. } => {}
                }
            }
        }
        for &v in self.reader_macros.values() {
            root_vals.push(v);
        }
        for &v in self.dispatch_reader_macros.values() {
            root_vals.push(v);
        }
        root_vals.extend_from_slice(&self.multiple_values);
        for r in &self.restart_stack {
            root_vals.push(r.func);
            if let Some(v) = r.test_fn {
                root_vals.push(v);
            }
        }
        for h in &self.handler_stack {
            root_vals.push(h.type_spec);
            root_vals.push(h.func);
        }
        root_vals.extend_from_slice(&self.active_catch_tags);
        root_vals.extend_from_slice(&self.active_go_tags);
        for &v in self.file_stream_pathnames.values() {
            root_vals.push(v);
        }
        for nc in &self.native_closures {
            Self::push_native_closure_refs(nc, &mut root_vals);
        }
        if let Some(v) = self.cached_anon_thread_name {
            root_vals.push(v);
        }
        if let Some(v) = self.cached_thread_tag {
            root_vals.push(v);
        }
        root_vals.push(self.builtin_macro_stub);
        root_vals.push(self.kw_auto);
        root_vals.push(self.kw_interpret);
        root_vals.push(self.kw_compile);
        root_vals.push(self.kw_allow_other_keys);
        for &(target, cb) in &self.finalizers {
            root_vals.push(target);
            root_vals.push(cb);
        }
        for st in &self.active_bc_stacks {
            root_vals.extend_from_slice(st);
        }
        for rc in &self.tier0_root_cells {
            root_vals.push(*rc.borrow());
        }
        root_vals.extend_from_slice(&self.tier0_root_vals);
        for save in &self.jit_dyn_saves {
            root_vals.push(Value(save.val));
        }
        root_vals.extend_from_slice(&self.jit_mv_stash);
        root_vals.push(self.jit_mv_pair_stash);
        for &(k, v) in &self.maphash_scratch {
            root_vals.push(k);
            root_vals.push(v);
        }
        // Debugger & REPL live roots
        let dbg_roots_start = root_vals.len();
        root_vals.extend_from_slice(&self.active_handler_case_types);
        root_vals.extend_from_slice(&self.presentations);
        for st in &self.debug_bc_stacks {
            root_vals.extend_from_slice(&st.stack);
            root_vals.extend_from_slice(&st.cur_args);
            for (_, fargs) in &st.dbg_frames {
                root_vals.extend_from_slice(fargs);
            }
        }
        for lf in &self.live_frames {
            if let crate::LiveFrame::Tier0 { args, env_vars, .. } = lf {
                root_vals.extend_from_slice(args);
                for (_, rc) in env_vars {
                    root_vals.push(*rc.borrow());
                }
            }
        }
        for cfg in self
            .traced_functions
            .values()
            .chain(self.traced_setf_functions.values())
        {
            if let Some(v) = cfg.condition {
                root_vals.push(v);
            }
            if let Some(v) = cfg.break_cond {
                root_vals.push(v);
            }
        }
        for ev in &self.trace_history {
            root_vals.extend_from_slice(&ev.args);
            if let Some(vs) = &ev.values {
                root_vals.extend_from_slice(vs);
            }
        }
        for sk in &self.stickers {
            root_vals.extend_from_slice(&sk.values);
        }
        for bp in &self.breakpoints {
            if let Some(v) = bp.condition {
                root_vals.push(v);
            }
        }
        for sys in self.asdf_systems.values() {
            if let Some((_, body)) = &sys.test_perform {
                root_vals.extend_from_slice(body);
            }
        }

        // Run promotion across all external roots + heap containers
        let mut refs: Vec<&mut Value> = root_vals.iter_mut().collect();
        let promoted = self.heap.promote_nursery_all(&mut refs);

        if promoted > 0 {
            let mut cursor = 0usize;
            for r in extra.iter_mut() {
                **r = root_vals[cursor];
                cursor += 1;
            }
            for i in 0..sym_count {
                let sid = rucl_core::SymbolId(i as u32);
                self.heap.symbols.set_val(sid, root_vals[cursor]);
                let e = self.heap.symbols.get_mut(sid);
                e.function = root_vals[cursor + 1];
                e.plist = root_vals[cursor + 2];
                cursor += 3;
            }
            for (c_idx, (start, len)) in closure_spans.into_iter().enumerate() {
                if len == 0 {
                    continue;
                }
                let slice = &root_vals[start..start + len];
                let mut pos = 0usize;
                let c = &mut self.closures[c_idx];
                let body_has_nursery = c
                    .body
                    .iter()
                    .any(|v| v.as_cons().is_some_and(|id| id.is_nursery));
                if body_has_nursery {
                    let body_vec = Rc::make_mut(&mut c.body);
                    for slot in body_vec.iter_mut() {
                        *slot = slice[pos];
                        pos += 1;
                    }
                } else {
                    pos += c.body.len();
                }
                let params_mut = Rc::make_mut(&mut c.params);
                Self::visit_lambda_list_mut(params_mut, &mut |v| {
                    *v = slice[pos];
                    pos += 1;
                });
                Self::visit_env_mut(&mut c.env, &mut |v| {
                    *v = slice[pos];
                    pos += 1;
                });
                cursor = start + len;
            }
            for (bc_idx, (start, c_len, j_len)) in chunk_const_starts.into_iter().enumerate() {
                let chunk = &mut self.bytecode_chunks[bc_idx];
                let mut changed = false;
                for (i, slot) in chunk.consts.iter_mut().enumerate() {
                    let nv = root_vals[start + i];
                    if *slot != nv {
                        *slot = nv;
                        changed = true;
                    }
                }
                for (j, (_, exp)) in chunk.jit_callees.iter_mut().enumerate() {
                    let nv = root_vals[start + c_len + j];
                    if *exp != nv {
                        *exp = nv;
                        changed = true;
                    }
                }
                if changed {
                    chunk.jit_code = None;
                    chunk.jit_attempted = false;
                    if bc_idx < self.jit_entries.len() {
                        self.jit_entries[bc_idx] = 0;
                    }
                }
                cursor = start + c_len + j_len;
            }
            for slot in &mut self.lexical_cells {
                *slot = root_vals[cursor];
                cursor += 1;
            }
            for slot in &mut self.eval_roots {
                *slot = root_vals[cursor];
                cursor += 1;
            }
            for (cid_idx, rc) in &self.env_cell_bridges {
                if let Some(&v) = self.lexical_cells.get(*cid_idx as usize) {
                    *rc.borrow_mut() = v;
                }
            }
            for cls in &mut self.classes {
                cls.class_object = root_vals[cursor];
                cursor += 1;
                for (_, _, v) in &mut cls.slots {
                    *v = root_vals[cursor];
                    cursor += 1;
                }
                for v in cls.class_slot_values.values_mut() {
                    *v = root_vals[cursor];
                    cursor += 1;
                }
                for fv in cls.slot_initfuncs.iter_mut().flatten() {
                    *fv = root_vals[cursor];
                    cursor += 1;
                }
                for v in &mut cls.struct_initforms {
                    *v = root_vals[cursor];
                    cursor += 1;
                }
                for (_, tv) in &mut cls.default_initargs {
                    *tv = root_vals[cursor];
                    cursor += 1;
                }
            }
            for gf in &mut self.generics {
                for m in &mut gf.methods {
                    m.closure = root_vals[cursor];
                    cursor += 1;
                    for v in m.eql_specializers.iter_mut().flatten() {
                        *v = root_vals[cursor];
                        cursor += 1;
                    }
                }
                for ce in &mut gf.dispatch_cache {
                    match &mut ce.plan {
                        CachedDispatch::SinglePrimary(v) => {
                            *v = root_vals[cursor];
                            cursor += 1;
                        }
                        CachedDispatch::Steps(steps_rc) => {
                            let mut steps_vec = steps_rc.to_vec();
                            for st in &mut steps_vec {
                                match st {
                                    NextMethodStep::Closure(v) | NextMethodStep::MakeMethod(v) => {
                                        *v = root_vals[cursor];
                                        cursor += 1;
                                    }
                                    NextMethodStep::CoreCombination {
                                        before,
                                        primary,
                                        after,
                                    } => {
                                        for v in before.iter_mut() {
                                            *v = root_vals[cursor];
                                            cursor += 1;
                                        }
                                        for v in primary.iter_mut() {
                                            *v = root_vals[cursor];
                                            cursor += 1;
                                        }
                                        for v in after.iter_mut() {
                                            *v = root_vals[cursor];
                                            cursor += 1;
                                        }
                                    }
                                    NextMethodStep::OperatorCombination { methods, .. } => {
                                        for v in methods.iter_mut() {
                                            *v = root_vals[cursor];
                                            cursor += 1;
                                        }
                                    }
                                    NextMethodStep::LongCombination { .. } => {}
                                }
                            }
                            *steps_rc = Rc::from(steps_vec);
                        }
                    }
                }
            }
            for v in self.deftypes.values_mut() {
                *v = root_vals[cursor];
                cursor += 1;
            }
            for v in self.setf_functions.values_mut() {
                *v = root_vals[cursor];
                cursor += 1;
            }
            for v in self.setf_expanders.values_mut() {
                *v = root_vals[cursor];
                cursor += 1;
            }
            for v in self.compiler_macros.values_mut() {
                *v = root_vals[cursor];
                cursor += 1;
            }
            for v in &mut self.package_values {
                *v = root_vals[cursor];
                cursor += 1;
            }
            for (args, steps) in &mut self.next_method_stack {
                for v in args.iter_mut() {
                    *v = root_vals[cursor];
                    cursor += 1;
                }
                for st in steps.iter_mut() {
                    match st {
                        NextMethodStep::Closure(v) | NextMethodStep::MakeMethod(v) => {
                            *v = root_vals[cursor];
                            cursor += 1;
                        }
                        NextMethodStep::CoreCombination {
                            before,
                            primary,
                            after,
                        } => {
                            for v in before.iter_mut() {
                                *v = root_vals[cursor];
                                cursor += 1;
                            }
                            for v in primary.iter_mut() {
                                *v = root_vals[cursor];
                                cursor += 1;
                            }
                            for v in after.iter_mut() {
                                *v = root_vals[cursor];
                                cursor += 1;
                            }
                        }
                        NextMethodStep::OperatorCombination { methods, .. } => {
                            for v in methods.iter_mut() {
                                *v = root_vals[cursor];
                                cursor += 1;
                            }
                        }
                        NextMethodStep::LongCombination { .. } => {}
                    }
                }
            }
            for v in self.reader_macros.values_mut() {
                *v = root_vals[cursor];
                cursor += 1;
            }
            for v in self.dispatch_reader_macros.values_mut() {
                *v = root_vals[cursor];
                cursor += 1;
            }
            for v in &mut self.multiple_values {
                *v = root_vals[cursor];
                cursor += 1;
            }
            for r in &mut self.restart_stack {
                r.func = root_vals[cursor];
                cursor += 1;
                if let Some(v) = &mut r.test_fn {
                    *v = root_vals[cursor];
                    cursor += 1;
                }
            }
            for h in &mut self.handler_stack {
                h.type_spec = root_vals[cursor];
                h.func = root_vals[cursor + 1];
                cursor += 2;
            }
            for v in &mut self.active_catch_tags {
                *v = root_vals[cursor];
                cursor += 1;
            }
            for v in &mut self.active_go_tags {
                *v = root_vals[cursor];
                cursor += 1;
            }
            for v in self.file_stream_pathnames.values_mut() {
                *v = root_vals[cursor];
                cursor += 1;
            }
            for nc in &mut self.native_closures {
                Self::write_native_closure_refs(nc, &root_vals, &mut cursor);
            }
            if let Some(v) = &mut self.cached_anon_thread_name {
                *v = root_vals[cursor];
                cursor += 1;
            }
            if let Some(v) = &mut self.cached_thread_tag {
                *v = root_vals[cursor];
                cursor += 1;
            }
            self.builtin_macro_stub = root_vals[cursor];
            self.kw_auto = root_vals[cursor + 1];
            self.kw_interpret = root_vals[cursor + 2];
            self.kw_compile = root_vals[cursor + 3];
            self.kw_allow_other_keys = root_vals[cursor + 4];
            cursor += 5;
            for (target, cb) in &mut self.finalizers {
                *target = root_vals[cursor];
                *cb = root_vals[cursor + 1];
                cursor += 2;
            }
            for st in &mut self.active_bc_stacks {
                for v in st.iter_mut() {
                    *v = root_vals[cursor];
                    cursor += 1;
                }
            }
            for rc in &self.tier0_root_cells {
                *rc.borrow_mut() = root_vals[cursor];
                cursor += 1;
            }
            for v in &mut self.tier0_root_vals {
                *v = root_vals[cursor];
                cursor += 1;
            }
            for save in &mut self.jit_dyn_saves {
                save.val = root_vals[cursor].0;
                cursor += 1;
            }
            for v in &mut self.jit_mv_stash {
                *v = root_vals[cursor];
                cursor += 1;
            }
            self.jit_mv_pair_stash = root_vals[cursor];
            cursor += 1;
            for (k, v) in &mut self.maphash_scratch {
                *k = root_vals[cursor];
                *v = root_vals[cursor + 1];
                cursor += 2;
            }
            debug_assert_eq!(cursor, dbg_roots_start);
            for v in &mut self.active_handler_case_types {
                *v = root_vals[cursor];
                cursor += 1;
            }
            for v in &mut self.presentations {
                *v = root_vals[cursor];
                cursor += 1;
            }
            for st in &mut self.debug_bc_stacks {
                for v in &mut st.stack {
                    *v = root_vals[cursor];
                    cursor += 1;
                }
                for v in &mut st.cur_args {
                    *v = root_vals[cursor];
                    cursor += 1;
                }
                for (_, fargs) in &mut st.dbg_frames {
                    for v in fargs {
                        *v = root_vals[cursor];
                        cursor += 1;
                    }
                }
            }
            for lf in &mut self.live_frames {
                if let crate::LiveFrame::Tier0 { args, env_vars, .. } = lf {
                    for v in args {
                        *v = root_vals[cursor];
                        cursor += 1;
                    }
                    for (_, rc) in env_vars {
                        *rc.borrow_mut() = root_vals[cursor];
                        cursor += 1;
                    }
                }
            }
            for cfg in self
                .traced_functions
                .values_mut()
                .chain(self.traced_setf_functions.values_mut())
            {
                if let Some(ref mut v) = cfg.condition {
                    *v = root_vals[cursor];
                    cursor += 1;
                }
                if let Some(ref mut v) = cfg.break_cond {
                    *v = root_vals[cursor];
                    cursor += 1;
                }
            }
            for ev in &mut self.trace_history {
                for v in &mut ev.args {
                    *v = root_vals[cursor];
                    cursor += 1;
                }
                if let Some(ref mut vs) = ev.values {
                    for v in vs {
                        *v = root_vals[cursor];
                        cursor += 1;
                    }
                }
            }
            for sk in &mut self.stickers {
                for v in &mut sk.values {
                    *v = root_vals[cursor];
                    cursor += 1;
                }
            }
            for bp in &mut self.breakpoints {
                if let Some(ref mut v) = bp.condition {
                    *v = root_vals[cursor];
                    cursor += 1;
                }
            }
            for sys in self.asdf_systems.values_mut() {
                if let Some((_, body)) = &mut sys.test_perform {
                    for v in body.iter_mut() {
                        *v = root_vals[cursor];
                        cursor += 1;
                    }
                }
            }
            debug_assert_eq!(cursor, root_vals.len());
        }

        // Remap or prune `cons_spans` so live promoted conses keep their source spans!
        let old_spans = std::mem::take(&mut self.source_table.cons_spans);
        for (cid, sp) in old_spans {
            if !cid.is_nursery {
                self.source_table.cons_spans.insert(cid, sp);
            } else if let Some(old_idx) = self.heap.conses.forwarded_old_index(cid.index) {
                self.source_table.cons_spans.insert(
                    rucl_core::ConsId {
                        index: old_idx,
                        is_nursery: false,
                    },
                    sp,
                );
            }
        }

        for v in &mut self.jit_closure_flat_data {
            if let Some(cid) = v.as_cons()
                && cid.is_nursery
                && let Some(old_idx) = self.heap.conses.forwarded_old_index(cid.index)
            {
                *v = Value::from_cons(rucl_core::ConsId {
                    index: old_idx,
                    is_nursery: false,
                });
            }
        }

        promoted
    }

    fn push_strong_roots_for_major_gc(&self, extra: &[&mut Value], roots: &mut Vec<Value>) {
        for r in extra {
            roots.push(**r);
        }
        let sym_count = self.heap.symbols.symbol_count();
        for i in 0..sym_count {
            let sid = rucl_core::SymbolId(i as u32);
            let e = self.heap.symbols.get(sid);
            roots.push(self.heap.symbols.val(sid));
            roots.push(e.function);
            roots.push(e.plist);
        }
        for c in &self.closures {
            roots.extend_from_slice(&c.body);
            Self::visit_lambda_list_ref(&c.params, &mut |v| roots.push(v));
            Self::visit_env_ref(&c.env, &mut |v| roots.push(v));
        }
        for chunk in &self.bytecode_chunks {
            roots.extend_from_slice(&chunk.consts);
            for &(_, exp_val) in &chunk.jit_callees {
                roots.push(exp_val);
            }
        }
        roots.extend_from_slice(&self.lexical_cells);
        roots.extend_from_slice(&self.eval_roots);
        for rc in self.env_cell_bridges.values() {
            roots.push(*rc.borrow());
        }
        for cls in &self.classes {
            roots.push(cls.class_object);
            for &(_, _, v) in &cls.slots {
                roots.push(v);
            }
            for &v in cls.class_slot_values.values() {
                roots.push(v);
            }
            for &opt_fn in &cls.slot_initfuncs {
                if let Some(fv) = opt_fn {
                    roots.push(fv);
                }
            }
            roots.extend_from_slice(&cls.struct_initforms);
            for &(_, tv) in &cls.default_initargs {
                roots.push(tv);
            }
        }
        for gf in &self.generics {
            for m in &gf.methods {
                roots.push(m.closure);
                for &eq_v in &m.eql_specializers {
                    if let Some(v) = eq_v {
                        roots.push(v);
                    }
                }
            }
            for ce in &gf.dispatch_cache {
                match &ce.plan {
                    CachedDispatch::SinglePrimary(v) => roots.push(*v),
                    CachedDispatch::Steps(steps) => {
                        for st in steps.iter() {
                            match st {
                                NextMethodStep::Closure(v) | NextMethodStep::MakeMethod(v) => roots.push(*v),
                                NextMethodStep::CoreCombination {
                                    before,
                                    primary,
                                    after,
                                } => {
                                    roots.extend_from_slice(before);
                                    roots.extend_from_slice(primary);
                                    roots.extend_from_slice(after);
                                }
                                NextMethodStep::OperatorCombination { methods, .. } => {
                                    roots.extend_from_slice(methods);
                                }
                                NextMethodStep::LongCombination { .. } => {}
                            }
                        }
                    }
                }
            }
        }
        for &v in self.deftypes.values() {
            roots.push(v);
        }
        for &v in self.setf_functions.values() {
            roots.push(v);
        }
        for &v in self.setf_expanders.values() {
            roots.push(v);
        }
        for &v in self.compiler_macros.values() {
            roots.push(v);
        }
        roots.extend_from_slice(&self.package_values);
        for (args, steps) in &self.next_method_stack {
            roots.extend_from_slice(args);
            for st in steps {
                match st {
                    NextMethodStep::Closure(v) | NextMethodStep::MakeMethod(v) => roots.push(*v),
                    NextMethodStep::CoreCombination {
                        before,
                        primary,
                        after,
                    } => {
                        roots.extend_from_slice(before);
                        roots.extend_from_slice(primary);
                        roots.extend_from_slice(after);
                    }
                    NextMethodStep::OperatorCombination { methods, .. } => {
                        roots.extend_from_slice(methods);
                    }
                    NextMethodStep::LongCombination { .. } => {}
                }
            }
        }
        for &v in self.reader_macros.values() {
            roots.push(v);
        }
        for &v in self.dispatch_reader_macros.values() {
            roots.push(v);
        }
        roots.extend_from_slice(&self.multiple_values);
        for r in &self.restart_stack {
            roots.push(r.func);
            if let Some(v) = r.test_fn {
                roots.push(v);
            }
        }
        for h in &self.handler_stack {
            roots.push(h.type_spec);
            roots.push(h.func);
        }
        roots.extend_from_slice(&self.active_catch_tags);
        roots.extend_from_slice(&self.active_go_tags);
        for &v in self.file_stream_pathnames.values() {
            roots.push(v);
        }
        for nc in &self.native_closures {
            Self::push_native_closure_refs(nc, roots);
        }
        if let Some(v) = self.cached_anon_thread_name {
            roots.push(v);
        }
        if let Some(v) = self.cached_thread_tag {
            roots.push(v);
        }
        roots.push(self.builtin_macro_stub);
        roots.push(self.kw_auto);
        roots.push(self.kw_interpret);
        roots.push(self.kw_compile);
        roots.push(self.kw_allow_other_keys);
        // Finalizer callbacks are strong roots; targets are NOT!
        for &(_, cb) in &self.finalizers {
            roots.push(cb);
        }
        for st in &self.active_bc_stacks {
            roots.extend_from_slice(st);
        }
        for rc in &self.tier0_root_cells {
            roots.push(*rc.borrow());
        }
        roots.extend_from_slice(&self.tier0_root_vals);
        for save in &self.jit_dyn_saves {
            roots.push(Value(save.val));
        }
        roots.extend_from_slice(&self.jit_mv_stash);
        roots.push(self.jit_mv_pair_stash);
        for &(k, v) in &self.maphash_scratch {
            roots.push(k);
            roots.push(v);
        }
        roots.extend_from_slice(&self.active_handler_case_types);
        roots.extend_from_slice(&self.presentations);
        for st in &self.debug_bc_stacks {
            roots.extend_from_slice(&st.stack);
            roots.extend_from_slice(&st.cur_args);
            for (_, fargs) in &st.dbg_frames {
                roots.extend_from_slice(fargs);
            }
        }
        for lf in &self.live_frames {
            if let crate::LiveFrame::Tier0 { args, env_vars, .. } = lf {
                roots.extend_from_slice(args);
                for (_, rc) in env_vars {
                    roots.push(*rc.borrow());
                }
            }
        }
        for cfg in self
            .traced_functions
            .values()
            .chain(self.traced_setf_functions.values())
        {
            if let Some(v) = cfg.condition {
                roots.push(v);
            }
            if let Some(v) = cfg.break_cond {
                roots.push(v);
            }
        }
        for ev in &self.trace_history {
            roots.extend_from_slice(&ev.args);
            if let Some(vs) = &ev.values {
                roots.extend_from_slice(vs);
            }
        }
        for sk in &self.stickers {
            roots.extend_from_slice(&sk.values);
        }
        for bp in &self.breakpoints {
            if let Some(v) = bp.condition {
                roots.push(v);
            }
        }
        for sys in self.asdf_systems.values() {
            if let Some((_, body)) = &sys.test_perform {
                roots.extend_from_slice(body);
            }
        }
    }

    /// Run a full non-moving mark-sweep Major GC across all heap arenas,
    /// clearing dead weak pointers and running finalizers for collected objects.
    pub fn collect_major_gc(&mut self) -> HeapGcStats {
        self.collect_major_gc_with_extra(&mut [])
    }

    pub fn collect_major_gc_with_extra(&mut self, extra: &mut [&mut Value]) -> HeapGcStats {
        self.collect_minor_gc_with_extra(extra);

        let mut marks: HeapMarkState = self.heap.new_mark_state();
        let mut wave: Vec<Value> = Vec::with_capacity(4096);
        self.push_strong_roots_for_major_gc(extra, &mut wave);
        let mut seen_fns: HashSet<
            u64,
            std::hash::BuildHasherDefault<rucl_core::arena::U32FxHasher>,
        > = HashSet::default();

        while !wave.is_empty() {
            let mut found_fns = Vec::new();
            self.heap.mark_and_trace(
                &wave,
                self.weak_pointer_cid.0,
                &mut marks,
                &mut found_fns,
            );
            wave.clear();
            for fn_val in found_fns {
                if !seen_fns.insert(fn_val.0) {
                    continue;
                }
                if let Some((kind, idx)) = fn_val.as_function() {
                    match kind {
                        0 => {
                            if let Some(c) = self.closures.get(idx as usize) {
                                wave.extend_from_slice(&c.body);
                                Self::visit_lambda_list_ref(&c.params, &mut |v| wave.push(v));
                                Self::visit_env_ref(&c.env, &mut |v| wave.push(v));
                                for &cid in &c.upval_cells {
                                    if let Some(&cv) = self.lexical_cells.get(cid as usize) {
                                        wave.push(cv);
                                    }
                                }
                            }
                        }
                        2 => {
                            if let Some(ch) = self.bytecode_chunks.get(idx as usize) {
                                wave.extend_from_slice(&ch.consts);
                            }
                        }
                        4 => {
                            if let Some(nc) = self.native_closures.get(idx as usize) {
                                Self::push_native_closure_refs(nc, &mut wave);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        let mut surviving_finalizers = Vec::with_capacity(self.finalizers.len());
        let mut triggered_callbacks = Vec::new();
        for (target, cb) in std::mem::take(&mut self.finalizers) {
            if self.heap.is_marked(target, &marks) {
                surviving_finalizers.push((target, cb));
            } else {
                triggered_callbacks.push(cb);
            }
        }
        self.finalizers = surviving_finalizers;

        for i in 0..16 {
            self.jit_vec_pools[i].clear();
            self.jit_vec_pool_buckets[i] = rucl_jit::JitVecPoolBucket::default();
        }
        self.jit_str_slice_pool.clear();
        self.jit_str_slice_log.clear();
        let stats = self.heap.sweep_unmarked(&marks);
        self.source_table
            .cons_spans
            .retain(|cid, _| self.heap.is_marked(Value::from_cons(*cid), &marks));
        self.closed_streams
            .retain(|&raw| self.heap.is_marked(Value(raw), &marks));
        self.string_stream_modes
            .retain(|&idx, _| self.heap.is_marked(Value::from_vector(1, idx), &marks));
        self.file_streams
            .retain(|&idx, _| self.heap.is_marked(Value::from_vector(1, idx), &marks));
        self.file_stream_pathnames
            .retain(|&idx, _| self.heap.is_marked(Value::from_vector(1, idx), &marks));
        self.changed_instance_classes.retain(|&idx, _| {
            self.heap
                .is_marked(Value::from_instance(rucl_core::ClassId(0), idx), &marks)
        });
        self.jit_vec_descs.clear();
        self.jit_inst_descs.clear();
        self.jit_ht_descs.clear();
        self.next_major_gc_threshold = (self.heap.conses.old_len() * 2).max(65_536);
        self.next_vector_gc_threshold = (self.heap.vectors.live_len() * 2).max(40_000);

        for cb in triggered_callbacks {
            let mut env = LexicalEnv::new();
            let _ = self.apply_function(cb, &[], &mut env);
        }

        stats
    }

    pub fn format_room_report(&self) -> String {
        use std::fmt::Write as _;
        let c = self.heap.live_counts();
        let mut out = String::new();
        let _ = writeln!(out, "RUCL Memory & Arena Usage (ROOM):");
        let _ = writeln!(
            out,
            "  Cons cells      : {} nursery, {} old ({} total allocated)",
            c.cons_nursery, c.cons_old, c.total_cons_allocated
        );
        let _ = writeln!(out, "  Vectors/Strings : {} live", c.vectors);
        let _ = writeln!(
            out,
            "  Heap Numbers    : {} f64, {} bignums, {} ratios, {} complexes",
            c.floats, c.bignums, c.ratios, c.complexes
        );
        let _ = writeln!(out, "  Instances/CLOS  : {} live", c.instances);
        let _ = writeln!(out, "  Hash Tables     : {} live", c.hash_tables);
        let _ = writeln!(out, "  Weak Pointers   : {} live", c.weak_pointers);
        let _ = writeln!(
            out,
            "  Collections     : {} minor GCs, {} major GCs",
            c.minor_gc_count, c.major_gc_count
        );
        out
    }
}
