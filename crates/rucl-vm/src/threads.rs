//! Safe-Rust OS Concurrency, `SB-CLTL2`, and `SB-SPROF` (`#![forbid(unsafe_code)]`):
//! - `SB-THREAD` (`std::thread`, `Mutex`, `Condvar`, `Waitqueue`, `Semaphore`)
//! - `SB-CONCURRENCY` (Mailboxes and FIFO Queues shared across OS threads)
//! - `BORDEAUX-THREADS` / `BT` portable threading API
//! - `SB-CLTL2` lexical/global environment inspection & `MACROEXPAND-ALL`
//! - `SB-SPROF` low-overhead statistical/call profiler (`DEBUG_FLAG_PROFILE`)

use crate::{
    Closure, ControlSignal, DEBUG_FLAG_PROFILE, KeyParam, LambdaList, LexicalEnv, OptionalParam,
    ParamPattern, SpecializedVector, SymbolId, Tag, Value, Vm, classify_special_op,
};
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::rc::Rc;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Portable cross-thread Lisp value & closure transport (`Send`, zero `unsafe`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct PortableSymbol {
    pub pkg: String,
    pub name: String,
    pub uninterned_id: Option<u32>,
}

#[derive(Clone, Debug)]
pub(crate) enum PortableParamPattern {
    Symbol(PortableSymbol),
    Destructure(Box<PortableLambdaList>),
}

#[derive(Clone, Debug)]
pub(crate) struct PortableOptionalParam {
    pub pattern: PortableParamPattern,
    pub default: PortableValue,
    pub supplied_p: Option<PortableSymbol>,
}

#[derive(Clone, Debug)]
pub(crate) struct PortableKeyParam {
    pub keyword: PortableSymbol,
    pub pattern: PortableParamPattern,
    pub default: PortableValue,
    pub supplied_p: Option<PortableSymbol>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PortableLambdaList {
    pub whole: Option<PortableSymbol>,
    pub environment: Option<PortableSymbol>,
    pub required: Vec<PortableParamPattern>,
    pub optional: Vec<PortableOptionalParam>,
    pub rest: Option<PortableParamPattern>,
    pub keys: Vec<PortableKeyParam>,
    pub has_keys: bool,
    pub allow_other_keys: bool,
    pub aux: Vec<(PortableSymbol, PortableValue)>,
}

#[derive(Clone, Debug)]
pub(crate) struct PortableClosure {
    pub name: Option<PortableSymbol>,
    pub params: PortableLambdaList,
    pub body: Vec<PortableValue>,
    pub compiled_chunk: Option<Vec<u8>>,
    pub upvals: Vec<(Option<u64>, PortableValue)>,
    pub env_vars: Vec<(PortableSymbol, Option<u64>, PortableValue)>,
    pub env_funcs: Vec<(PortableSymbol, PortableThunk)>,
    pub env_sym_macros: Vec<(PortableSymbol, PortableValue)>,
    pub env_local_specials: Vec<(PortableSymbol, usize)>,
}

#[derive(Clone, Debug)]
pub(crate) enum PortableThunk {
    Symbol(PortableSymbol),
    Chunk(Vec<u8>),
    Closure(Box<PortableClosure>),
    BuiltinSym(PortableSymbol),
}

#[derive(Clone, Debug)]
pub(crate) enum PortableValue {
    Nil,
    T,
    Fixnum(i64),
    Float(f64),
    Char(char),
    Str(String),
    Bytes(Vec<u8>),
    I32s(Vec<i32>),
    F64s(Vec<f64>),
    Symbol(PortableSymbol),
    Cons(Box<PortableValue>, Box<PortableValue>),
    Vec(Vec<PortableValue>),
    SyncHandle {
        tag: String,
        name: PortableSymbol,
        id: u64,
        flag: Option<bool>,
    },
    Thunk(Box<PortableThunk>),
}

impl PortableValue {
    pub(crate) fn portable_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Nil, Self::Nil) | (Self::T, Self::T) => true,
            (Self::Fixnum(a), Self::Fixnum(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::Char(a), Self::Char(b)) => a == b,
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::Bytes(a), Self::Bytes(b)) => a == b,
            (Self::I32s(a), Self::I32s(b)) => a == b,
            (Self::F64s(a), Self::F64s(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.to_bits() == y.to_bits())
            }
            (Self::Symbol(a), Self::Symbol(b)) => {
                a.pkg == b.pkg && a.name == b.name && a.uninterned_id == b.uninterned_id
            }
            (Self::Cons(a1, a2), Self::Cons(b1, b2)) => a1.portable_eq(b1) && a2.portable_eq(b2),
            (Self::Vec(a), Self::Vec(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.portable_eq(y))
            }
            (
                Self::SyncHandle {
                    tag: t1,
                    id: i1,
                    flag: f1,
                    ..
                },
                Self::SyncHandle {
                    tag: t2,
                    id: i2,
                    flag: f2,
                    ..
                },
            ) => t1 == t2 && i1 == i2 && f1 == f2,
            // Conservatively treat closures and differing variants as unequal.
            _ => false,
        }
    }
}

#[inline]
fn is_immediate_immutable(v: Value) -> bool {
    v.is_nil() || v == Value::T || v.as_fixnum().is_some() || v.as_char().is_some() || v.is_symbol()
}

const MAX_IDLE_WORKERS: usize = 8;
const MAX_WORKER_JOBS: usize = 256;
const WORKER_IDLE_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) struct JobCompletion {
    pub result: Mutex<Option<Result<PortableValue, String>>>,
    pub cv: Condvar,
}

pub(crate) type CachedCoreImage = ((usize, usize, usize, usize, u64), u64, Arc<Vec<u8>>);

pub(crate) struct WorkerJob {
    pub registry: Arc<OsSyncRegistry>,
    pub core_epoch: u64,
    pub core_bytes: Arc<Vec<u8>>,
    pub thunk: PortableThunk,
    pub call_args: Vec<PortableValue>,
    pub thread_name: String,
    pub cur_pkg: String,
    pub tid: u64,
    pub alive: Arc<AtomicBool>,
    pub completion: Arc<JobCompletion>,
}

pub(crate) enum WorkerSlotState {
    Idle,
    Running,
    Job(Box<WorkerJob>),
    Shutdown,
}

pub(crate) struct WorkerSlot {
    pub state: Mutex<WorkerSlotState>,
    pub cv: Condvar,
}

// ---------------------------------------------------------------------------
// Shared OS Synchronization Registry (`Arc<OsSyncRegistry>` across all threads)
// ---------------------------------------------------------------------------

pub(crate) struct OsThreadEntry {
    pub name: String,
    pub alive: Arc<AtomicBool>,
    pub completion: Option<Arc<JobCompletion>>,
    pub cached_result: Option<Result<PortableValue, String>>,
}

pub(crate) struct OsMutexEntry {
    pub recursive: bool,
    pub state: Mutex<(Option<ThreadId>, usize)>,
    pub cv: Condvar,
}

pub(crate) struct OsWaitqueueEntry {
    pub seq: Mutex<u64>,
    pub cv: Condvar,
}

pub(crate) struct OsSemaphoreEntry {
    pub count: Mutex<usize>,
    pub cv: Condvar,
}

pub(crate) struct OsMailboxEntry {
    pub queue: Mutex<VecDeque<PortableValue>>,
    pub cv: Condvar,
}

pub(crate) struct OsQueueEntry {
    pub queue: Mutex<VecDeque<PortableValue>>,
}

#[derive(Default)]
pub(crate) struct OsSyncRegistry {
    pub next_id: AtomicU64,
    pub has_spawned_threads: AtomicBool,
    pub shared_globals_epoch: AtomicU64,
    pub shared_cells_epoch: AtomicU64,
    pub core_epoch_seq: AtomicU64,
    pub threads: Mutex<HashMap<u64, OsThreadEntry>>,
    pub mutexes: Mutex<HashMap<u64, Arc<OsMutexEntry>>>,
    pub waitqueues: Mutex<HashMap<u64, Arc<OsWaitqueueEntry>>>,
    pub semaphores: Mutex<HashMap<u64, Arc<OsSemaphoreEntry>>>,
    pub mailboxes: Mutex<HashMap<u64, Arc<OsMailboxEntry>>>,
    pub queues: Mutex<HashMap<u64, Arc<OsQueueEntry>>>,
    pub shared_globals: Mutex<HashMap<(String, String), PortableValue>>,
    pub shared_cells: Mutex<HashMap<u64, PortableValue>>,
    pub idle_workers: Mutex<Vec<Arc<WorkerSlot>>>,
    pub pool_shutdown: AtomicBool,
}

impl Drop for OsSyncRegistry {
    fn drop(&mut self) {
        self.pool_shutdown.store(true, Ordering::Release);
        let slots: Vec<Arc<WorkerSlot>> = {
            let mut idle = self.idle_workers.lock().unwrap();
            idle.drain(..).collect()
        };
        for slot in slots {
            let mut st = slot.state.lock().unwrap();
            *st = WorkerSlotState::Shutdown;
            slot.cv.notify_one();
        }
    }
}

impl OsSyncRegistry {
    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed) + 1
    }
}

// ---------------------------------------------------------------------------
// `SB-SPROF` Profiler State (0 overhead unless `DEBUG_FLAG_PROFILE` is set)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub(crate) struct ProfileFnStat {
    pub calls: u64,
    pub total_ns: u64,
    pub self_ns: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ProfilerState {
    pub stats: HashMap<String, ProfileFnStat>,
    pub active_stack: Vec<(String, Instant, u64)>,
    pub total_samples: u64,
    pub max_samples: usize,
    pub mode: String,
}

const SYNC_TAGS: [&str; 6] = [
    "SB-THREAD",
    "SB-MUTEX",
    "SB-WAITQUEUE",
    "SB-SEMAPHORE",
    "SB-MAILBOX",
    "SB-QUEUE",
];

// ---------------------------------------------------------------------------
// VM Helpers: Profiling, Portable Transport, Shared Global Sync, & CLTL2
// ---------------------------------------------------------------------------

impl Vm {
    #[inline]
    pub(crate) fn profile_call_enter(&mut self, sym_opt: Option<SymbolId>) -> bool {
        if (self.debug_flags & DEBUG_FLAG_PROFILE) == 0 {
            return false;
        }
        let name = sym_opt.map_or_else(
            || "#<LAMBDA>".to_string(),
            |s| self.heap.symbols.name(s).to_ascii_uppercase(),
        );
        self.profiler
            .borrow_mut()
            .active_stack
            .push((name, Instant::now(), 0));
        true
    }

    #[inline]
    pub(crate) fn profile_call_exit(&mut self, entered: bool) {
        if !entered {
            return;
        }
        let mut prof = self.profiler.borrow_mut();
        let Some((name, start, child_ns)) = prof.active_stack.pop() else {
            return;
        };
        let elapsed = start.elapsed().as_nanos() as u64;
        let self_ns = elapsed.saturating_sub(child_ns);
        if let Some(parent) = prof.active_stack.last_mut() {
            parent.2 = parent.2.saturating_add(elapsed);
        }
        let entry = prof.stats.entry(name).or_default();
        entry.calls += 1;
        entry.total_ns = entry.total_ns.saturating_add(elapsed);
        entry.self_ns = entry.self_ns.saturating_add(self_ns);
        prof.total_samples += 1;
    }

    #[inline]
    pub(crate) fn profile_record_tail_tick(&mut self, sym_opt: Option<SymbolId>) {
        if (self.debug_flags & DEBUG_FLAG_PROFILE) == 0 {
            return;
        }
        let name = sym_opt.map_or_else(
            || "#<LAMBDA>".to_string(),
            |s| self.heap.symbols.name(s).to_ascii_uppercase(),
        );
        let mut prof = self.profiler.borrow_mut();
        let entry = prof.stats.entry(name).or_default();
        entry.calls += 1;
        prof.total_samples += 1;
    }

    fn export_symbol(&self, sym: SymbolId) -> PortableSymbol {
        let info = self.heap.symbols.get(sym);
        if info.package.0 == u32::MAX {
            PortableSymbol {
                pkg: String::new(),
                name: info.name.clone(),
                uninterned_id: Some(sym.0),
            }
        } else {
            let pkg = self.heap.symbols.package_name(info.package).to_string();
            PortableSymbol {
                pkg,
                name: info.name.clone(),
                uninterned_id: None,
            }
        }
    }

    fn import_symbol_with_map(
        &mut self,
        ps: &PortableSymbol,
        uninterned: &mut HashMap<u32, SymbolId>,
    ) -> SymbolId {
        if let Some(uid) = ps.uninterned_id {
            if let Some(&existing) = uninterned.get(&uid) {
                return existing;
            }
            let sym_val = self.heap.symbols.make_uninterned(&ps.name);
            let sid = SymbolId(sym_val.as_symbol_raw().unwrap());
            uninterned.insert(uid, sid);
            return sid;
        }
        if ps.pkg == "KEYWORD" {
            self.heap
                .symbols
                .intern_in(self.heap.symbols.keyword_pkg, &ps.name)
        } else {
            let pkg_id = self
                .heap
                .symbols
                .find_package(&ps.pkg)
                .unwrap_or_else(|| self.heap.symbols.make_package(&ps.pkg, &[], &[self.heap.symbols.cl_pkg]));
            self.heap.symbols.intern_in(pkg_id, &ps.name)
        }
    }

    fn export_param_pattern(&mut self, pat: &ParamPattern, depth: usize) -> PortableParamPattern {
        match pat {
            ParamPattern::Symbol(s) => PortableParamPattern::Symbol(self.export_symbol(*s)),
            ParamPattern::Destructure(ll) => {
                PortableParamPattern::Destructure(Box::new(self.export_lambda_list(ll, depth)))
            }
        }
    }

    fn import_param_pattern(
        &mut self,
        pat: &PortableParamPattern,
        uninterned: &mut HashMap<u32, SymbolId>,
    ) -> ParamPattern {
        match pat {
            PortableParamPattern::Symbol(s) => {
                ParamPattern::Symbol(self.import_symbol_with_map(s, uninterned))
            }
            PortableParamPattern::Destructure(ll) => {
                ParamPattern::Destructure(Box::new(self.import_lambda_list(ll, uninterned)))
            }
        }
    }

    fn export_lambda_list(&mut self, ll: &LambdaList, depth: usize) -> PortableLambdaList {
        PortableLambdaList {
            whole: ll.whole.map(|s| self.export_symbol(s)),
            environment: ll.environment.map(|s| self.export_symbol(s)),
            required: ll
                .required
                .iter()
                .map(|p| self.export_param_pattern(p, depth))
                .collect(),
            optional: ll
                .optional
                .iter()
                .map(|o| PortableOptionalParam {
                    pattern: self.export_param_pattern(&o.pattern, depth),
                    default: self.export_portable_depth(o.default, depth + 1),
                    supplied_p: o.supplied_p.map(|s| self.export_symbol(s)),
                })
                .collect(),
            rest: ll.rest.as_ref().map(|p| self.export_param_pattern(p, depth)),
            keys: ll
                .keys
                .iter()
                .map(|k| PortableKeyParam {
                    keyword: self.export_symbol(k.keyword),
                    pattern: self.export_param_pattern(&k.pattern, depth),
                    default: self.export_portable_depth(k.default, depth + 1),
                    supplied_p: k.supplied_p.map(|s| self.export_symbol(s)),
                })
                .collect(),
            has_keys: ll.has_keys,
            allow_other_keys: ll.allow_other_keys,
            aux: ll
                .aux
                .iter()
                .map(|(s, v)| (self.export_symbol(*s), self.export_portable_depth(*v, depth + 1)))
                .collect(),
        }
    }

    fn import_lambda_list(
        &mut self,
        ll: &PortableLambdaList,
        uninterned: &mut HashMap<u32, SymbolId>,
    ) -> LambdaList {
        LambdaList {
            whole: ll.whole.as_ref().map(|s| self.import_symbol_with_map(s, uninterned)),
            whole_pattern: None,
            environment: ll
                .environment
                .as_ref()
                .map(|s| self.import_symbol_with_map(s, uninterned)),
            required: ll
                .required
                .iter()
                .map(|p| self.import_param_pattern(p, uninterned))
                .collect(),
            optional: ll
                .optional
                .iter()
                .map(|o| OptionalParam {
                    pattern: self.import_param_pattern(&o.pattern, uninterned),
                    default: self.import_portable_with_map(&o.default, uninterned),
                    supplied_p: o
                        .supplied_p
                        .as_ref()
                        .map(|s| self.import_symbol_with_map(s, uninterned)),
                })
                .collect(),
            rest: ll.rest.as_ref().map(|p| self.import_param_pattern(p, uninterned)),
            keys: ll
                .keys
                .iter()
                .map(|k| KeyParam {
                    keyword: self.import_symbol_with_map(&k.keyword, uninterned),
                    pattern: self.import_param_pattern(&k.pattern, uninterned),
                    default: self.import_portable_with_map(&k.default, uninterned),
                    supplied_p: k
                        .supplied_p
                        .as_ref()
                        .map(|s| self.import_symbol_with_map(s, uninterned)),
                })
                .collect(),
            has_keys: ll.has_keys,
            allow_other_keys: ll.allow_other_keys,
            aux: ll
                .aux
                .iter()
                .map(|(s, v)| {
                    (
                        self.import_symbol_with_map(s, uninterned),
                        self.import_portable_with_map(v, uninterned),
                    )
                })
                .collect(),
        }
    }

    fn sync_handle_info(&self, v: Value) -> Option<(&'static str, String, u64, Option<bool>)> {
        let (0, v_idx) = v.as_vector()? else {
            return None;
        };
        let SpecializedVector::General(vec) = self.heap.vectors.get(v_idx as usize)? else {
            return None;
        };
        let tag_sr = vec.first()?.as_symbol_raw()?;
        let tag_name = self.heap.symbols.name(SymbolId(tag_sr));
        let matched = SYNC_TAGS.iter().copied().find(|&t| t == tag_name)?;
        let name = vec.get(1).map_or_else(String::new, |nv| self.heap.princ(*nv));
        let id = vec.get(2).and_then(|x| x.as_fixnum()).filter(|&n| n > 0)? as u64;
        let flag = vec.get(3).copied().map(Value::is_truthy);
        Some((matched, name, id, flag))
    }

    fn alloc_sync_handle(&mut self, tag: &str, name: &str, id: u64, flag: Option<bool>) -> Value {
        let tag_sym = self.heap.symbols.intern(&format!(":{tag}"));
        let name_val = self.heap.alloc_str(name);
        let id_val = Value::from_fixnum(id as i64);
        match flag {
            Some(f) => self
                .heap
                .alloc_vector(vec![tag_sym, name_val, id_val, if f { Value::T } else { Value::NIL }]),
            None => self.heap.alloc_vector(vec![tag_sym, name_val, id_val]),
        }
    }

    fn ensure_shared_lexical_cell(&mut self, ci: u32, depth: usize) -> (u64, PortableValue) {
        let bridged_rc = self.env_cell_bridges.get(&ci).cloned();
        let val = match bridged_rc.as_ref() {
            Some(rc) => *rc.borrow(),
            None => self
                .lexical_cells
                .get(ci as usize)
                .copied()
                .unwrap_or(Value::NIL),
        };
        let pv = self.export_portable_depth(val, depth);
        let (sid, is_new) = if let Some(&existing) = self.shared_lexical_cells.get(&ci) {
            (existing, false)
        } else if let Some(rc) = bridged_rc.as_ref() {
            let ptr = Rc::as_ptr(rc) as usize;
            if let Some(&(_, existing)) = self.shared_env_cells.get(&ptr) {
                self.shared_lexical_cells.insert(ci, existing);
                (existing, false)
            } else {
                let fresh = self.sync_registry.alloc_id();
                self.shared_lexical_cells.insert(ci, fresh);
                self.shared_env_cells.insert(ptr, (Rc::clone(rc), fresh));
                (fresh, true)
            }
        } else {
            let fresh = self.sync_registry.alloc_id();
            self.shared_lexical_cells.insert(ci, fresh);
            (fresh, true)
        };
        if let Some(rc) = bridged_rc {
            self.shared_env_cells
                .entry(Rc::as_ptr(&rc) as usize)
                .or_insert_with(|| (rc, sid));
        }
        if is_new || !self.last_synced_cells.contains_key(&sid) {
            self.sync_registry
                .shared_cells
                .lock()
                .unwrap()
                .insert(sid, pv.clone());
            self.sync_registry
                .shared_cells_epoch
                .fetch_add(1, Ordering::Release);
            self.last_synced_cells.insert(sid, (val, pv.clone()));
        }
        (sid, pv)
    }

    fn ensure_shared_env_cell(
        &mut self,
        rc: &Rc<RefCell<Value>>,
        depth: usize,
    ) -> (u64, PortableValue) {
        let ptr = Rc::as_ptr(rc) as usize;
        let val = *rc.borrow();
        let pv = self.export_portable_depth(val, depth);
        let bridged_ci = self.rc_to_cell_id.get(&ptr).copied();
        let (sid, is_new) = if let Some(&(_, existing)) = self.shared_env_cells.get(&ptr) {
            (existing, false)
        } else if let Some(ci) = bridged_ci
            && let Some(&existing) = self.shared_lexical_cells.get(&ci)
        {
            self.shared_env_cells
                .insert(ptr, (Rc::clone(rc), existing));
            (existing, false)
        } else {
            let fresh = self.sync_registry.alloc_id();
            self.shared_env_cells.insert(ptr, (Rc::clone(rc), fresh));
            (fresh, true)
        };
        if let Some(ci) = bridged_ci {
            self.shared_lexical_cells.entry(ci).or_insert(sid);
        }
        if is_new || !self.last_synced_cells.contains_key(&sid) {
            self.sync_registry
                .shared_cells
                .lock()
                .unwrap()
                .insert(sid, pv.clone());
            self.sync_registry
                .shared_cells_epoch
                .fetch_add(1, Ordering::Release);
            self.last_synced_cells.insert(sid, (val, pv.clone()));
        }
        (sid, pv)
    }

    fn export_portable_thunk(&mut self, func: Value, depth: usize) -> Result<PortableThunk, String> {
        if let Some(sr) = func.as_symbol_raw() {
            return Ok(PortableThunk::Symbol(self.export_symbol(SymbolId(sr))));
        }
        let Some((kind, idx)) = func.as_function() else {
            return Err(format!("Cannot send non-callable value {} across thread", self.heap.prin1(func)));
        };
        match kind {
            2 => {
                let chunk = self
                    .bytecode_chunks
                    .get(idx as usize)
                    .ok_or_else(|| "Missing bytecode chunk".to_string())?;
                let bytes = crate::fasl::encode_standalone_chunk_bytes(self, chunk)?;
                Ok(PortableThunk::Chunk(bytes))
            }
            0 => {
                let cl = self
                    .closures
                    .get(idx as usize)
                    .ok_or_else(|| "Missing closure".to_string())?
                    .clone();
                let compiled_chunk = if let Some(bc_idx) = cl.compiled_bc {
                    let ch = self
                        .bytecode_chunks
                        .get(bc_idx as usize)
                        .ok_or_else(|| "Missing compiled closure chunk".to_string())?;
                    Some(crate::fasl::encode_standalone_chunk_bytes(self, ch)?)
                } else {
                    None
                };
                let upvals = cl
                    .upval_cells
                    .iter()
                    .map(|&ci| {
                        let (sid, pv) = self.ensure_shared_lexical_cell(ci, depth + 1);
                        (Some(sid), pv)
                    })
                    .collect();
                let env_vars = cl
                    .env
                    .var_entries()
                    .iter()
                    .map(|(s, rc)| {
                        let (sid, pv) = self.ensure_shared_env_cell(rc, depth + 1);
                        (self.export_symbol(*s), Some(sid), pv)
                    })
                    .collect();
                let mut env_funcs = Vec::new();
                for (s, fv) in &cl.env.funcs {
                    if let Ok(pt) = self.export_portable_thunk(*fv, depth + 1) {
                        env_funcs.push((self.export_symbol(*s), pt));
                    }
                }
                let env_sym_macros = cl
                    .env
                    .symbol_macros
                    .iter()
                    .map(|(s, v)| (self.export_symbol(*s), self.export_portable_depth(*v, depth + 1)))
                    .collect();
                let env_local_specials = cl
                    .env
                    .local_specials
                    .iter()
                    .map(|(s, th)| (self.export_symbol(*s), *th))
                    .collect();
                let params = self.export_lambda_list(&cl.params, depth + 1);
                let body = cl
                    .body
                    .iter()
                    .map(|&b| self.export_portable_depth(b, depth + 1))
                    .collect();
                Ok(PortableThunk::Closure(Box::new(PortableClosure {
                    name: cl.name.map(|s| self.export_symbol(s)),
                    params,
                    body,
                    compiled_chunk,
                    upvals,
                    env_vars,
                    env_funcs,
                    env_sym_macros,
                    env_local_specials,
                })))
            }
            1 => {
                // Find the builtin's symbol name in `self.heap.symbols`.
                for sid in 0..self.heap.symbols.symbol_count() {
                    let s = SymbolId(sid as u32);
                    if self.heap.symbols.get(s).function == func {
                        return Ok(PortableThunk::BuiltinSym(self.export_symbol(s)));
                    }
                }
                Err("Anonymous builtin function cannot be transferred across threads".to_string())
            }
            _ => Err("Unsupported function kind for thread spawn".to_string()),
        }
    }

    fn import_portable_thunk_with_map(
        &mut self,
        pt: &PortableThunk,
        uninterned: &mut HashMap<u32, SymbolId>,
    ) -> Result<Value, String> {
        match pt {
            PortableThunk::Symbol(ps) | PortableThunk::BuiltinSym(ps) => {
                let sid = self.import_symbol_with_map(ps, uninterned);
                let fn_v = self.heap.symbols.get(sid).function;
                if fn_v == Value::UNBOUND {
                    Ok(Value::from_symbol_raw(sid.0))
                } else {
                    Ok(fn_v)
                }
            }
            PortableThunk::Chunk(bytes) => {
                let bc_idx = crate::fasl::decode_standalone_chunk_bytes(self, bytes)?;
                Ok(Value::from_function(2, bc_idx))
            }
            PortableThunk::Closure(pc) => {
                let compiled_bc = if let Some(ref bytes) = pc.compiled_chunk {
                    Some(crate::fasl::decode_standalone_chunk_bytes(self, bytes)?)
                } else {
                    None
                };
                let mut upval_cells = Vec::with_capacity(pc.upvals.len());
                for (sid_opt, pv) in &pc.upvals {
                    let latest_pv = if let Some(sid) = sid_opt {
                        self.sync_registry
                            .shared_cells
                            .lock()
                            .unwrap()
                            .get(sid)
                            .cloned()
                            .unwrap_or_else(|| pv.clone())
                    } else {
                        pv.clone()
                    };
                    let val = self.import_portable_with_map(&latest_pv, uninterned);
                    let cid = self.lexical_cells.len() as u32;
                    self.lexical_cells.push(val);
                    if let Some(sid) = sid_opt {
                        self.shared_lexical_cells.insert(cid, *sid);
                        self.last_synced_cells.insert(*sid, (val, latest_pv));
                    }
                    upval_cells.push(cid);
                }
                let mut env = LexicalEnv::new();
                for (ps, sid_opt, pv) in &pc.env_vars {
                    let s = self.import_symbol_with_map(ps, uninterned);
                    let latest_pv = if let Some(sid) = sid_opt {
                        self.sync_registry
                            .shared_cells
                            .lock()
                            .unwrap()
                            .get(sid)
                            .cloned()
                            .unwrap_or_else(|| pv.clone())
                    } else {
                        pv.clone()
                    };
                    let v = self.import_portable_with_map(&latest_pv, uninterned);
                    env.bind_var(s, v);
                    if let Some(sid) = sid_opt
                        && let Some(rc) = env.lookup_var_cell(s)
                    {
                        self.shared_env_cells
                            .insert(Rc::as_ptr(rc) as usize, (Rc::clone(rc), *sid));
                        self.last_synced_cells.insert(*sid, (v, latest_pv));
                    }
                }
                for (ps, pfn) in &pc.env_funcs {
                    let s = self.import_symbol_with_map(ps, uninterned);
                    if let Ok(fv) = self.import_portable_thunk_with_map(pfn, uninterned) {
                        env.bind_func(s, fv);
                    }
                }
                for (ps, pv) in &pc.env_sym_macros {
                    let s = self.import_symbol_with_map(ps, uninterned);
                    let v = self.import_portable_with_map(pv, uninterned);
                    env.bind_symbol_macro(s, v);
                }
                for (ps, th) in &pc.env_local_specials {
                    let s = self.import_symbol_with_map(ps, uninterned);
                    env.push_local_special(s, *th);
                }
                let name = pc.name.as_ref().map(|s| self.import_symbol_with_map(s, uninterned));
                let params = self.import_lambda_list(&pc.params, uninterned);
                let body: Vec<Value> = pc
                    .body
                    .iter()
                    .map(|pv| self.import_portable_with_map(pv, uninterned))
                    .collect();
                let idx = self.closures.len() as u32;
                self.closures.push(Closure {
                    name,
                    params: std::rc::Rc::new(params),
                    body: std::rc::Rc::new(body),
                    env,
                    docstring: None,
                    call_count: 0,
                    compiled_bc,
                    upval_cells: upval_cells.into(),
                });
                Ok(Value::from_function(0, idx))
            }
        }
    }

    fn import_portable_thunk(&mut self, pt: &PortableThunk) -> Result<Value, String> {
        let mut uninterned = HashMap::new();
        self.import_portable_thunk_with_map(pt, &mut uninterned)
    }

    pub(crate) fn export_portable(&mut self, val: Value) -> PortableValue {
        self.export_portable_depth(val, 0)
    }

    fn export_portable_depth(&mut self, val: Value, depth: usize) -> PortableValue {
        if depth > 256 || val.is_nil() {
            return PortableValue::Nil;
        }
        if val == Value::T {
            return PortableValue::T;
        }
        if let Some(n) = val.as_fixnum() {
            return PortableValue::Fixnum(n);
        }
        if let Some(ch) = val.as_char() {
            return PortableValue::Char(ch);
        }
        if let Some(f) = self.heap.get_f64(val) {
            return PortableValue::Float(f);
        }
        if let Some(s) = self.heap.get_str(val) {
            return PortableValue::Str(s);
        }
        if let Some((tag, name, id, flag)) = self.sync_handle_info(val) {
            return PortableValue::SyncHandle {
                tag: tag.to_string(),
                name: PortableSymbol {
                    pkg: String::new(),
                    name,
                    uninterned_id: None,
                },
                id,
                flag,
            };
        }
        match val.tag() {
            Tag::Symbol => PortableValue::Symbol(self.export_symbol(SymbolId(val.as_symbol_raw().unwrap()))),
            Tag::Cons => {
                let cid = val.as_cons().unwrap();
                let car_v = self.heap.conses.car(cid);
                let cdr_v = self.heap.conses.cdr(cid);
                let car = self.export_portable_depth(car_v, depth + 1);
                let cdr = self.export_portable_depth(cdr_v, depth + 1);
                PortableValue::Cons(Box::new(car), Box::new(cdr))
            }
            Tag::Vector => {
                let (_, v_idx) = val.as_vector().unwrap();
                enum VecSnap {
                    General(Vec<Value>),
                    Bytes(Vec<u8>),
                    I32s(Vec<i32>),
                    F64s(Vec<f64>),
                    Str(String),
                }
                let snap = match &self.heap.vectors[v_idx as usize] {
                    SpecializedVector::General(items) => VecSnap::General(items.clone()),
                    SpecializedVector::GeneralSlice { .. } => VecSnap::General(
                        self.heap
                            .vectors
                            .general_at(v_idx as usize)
                            .unwrap_or(&[])
                            .to_vec(),
                    ),
                    SpecializedVector::U8(b) => VecSnap::Bytes(b.clone()),
                    SpecializedVector::I32(v) => VecSnap::I32s(v.clone()),
                    SpecializedVector::F64(v) => VecSnap::F64s(v.clone()),
                    SpecializedVector::String(s) => VecSnap::Str(s.clone()),
                    SpecializedVector::StringSlice {
                        base_idx,
                        start,
                        len,
                    } => {
                        let st = *start as usize;
                        let en = st + (*len as usize);
                        VecSnap::Str(
                            self.heap.vectors[*base_idx as usize]
                                .as_str()
                                .unwrap_or("")[st..en]
                                .to_owned(),
                        )
                    }
                };
                match snap {
                    VecSnap::General(items) => PortableValue::Vec(
                        items
                            .into_iter()
                            .map(|v| self.export_portable_depth(v, depth + 1))
                            .collect(),
                    ),
                    VecSnap::Bytes(b) => PortableValue::Bytes(b),
                    VecSnap::I32s(v) => PortableValue::I32s(v),
                    VecSnap::F64s(v) => PortableValue::F64s(v),
                    VecSnap::Str(s) => PortableValue::Str(s),
                }
            }
            Tag::Function => {
                if let Ok(pt) = self.export_portable_thunk(val, depth + 1) {
                    PortableValue::Thunk(Box::new(pt))
                } else {
                    PortableValue::Nil
                }
            }
            _ => PortableValue::Nil,
        }
    }

    pub(crate) fn import_portable(&mut self, pv: &PortableValue) -> Value {
        let mut uninterned = HashMap::new();
        self.import_portable_with_map(pv, &mut uninterned)
    }

    fn import_portable_with_map(
        &mut self,
        pv: &PortableValue,
        uninterned: &mut HashMap<u32, SymbolId>,
    ) -> Value {
        match pv {
            PortableValue::Nil => Value::NIL,
            PortableValue::T => Value::T,
            PortableValue::Fixnum(n) => Value::from_fixnum(*n),
            PortableValue::Float(f) => self.heap.alloc_f64(*f),
            PortableValue::Char(c) => Value::from_char(*c),
            PortableValue::Str(s) => self.heap.alloc_str(s),
            PortableValue::Bytes(b) => self.alloc_u8_vector(b.clone()),
            PortableValue::I32s(v) => {
                let idx = self.heap.vectors.alloc(SpecializedVector::I32(v.clone()));
                Value::from_vector(3, idx)
            }
            PortableValue::F64s(v) => self.heap.alloc_f64_vector(v.clone()),
            PortableValue::Symbol(ps) => {
                Value::from_symbol_raw(self.import_symbol_with_map(ps, uninterned).0)
            }
            PortableValue::Cons(a, b) => {
                let ca = self.import_portable_with_map(a, uninterned);
                let cb = self.import_portable_with_map(b, uninterned);
                self.heap.cons(ca, cb)
            }
            PortableValue::Vec(items) => {
                let vs: Vec<Value> = items
                    .iter()
                    .map(|x| self.import_portable_with_map(x, uninterned))
                    .collect();
                self.heap.alloc_vector(vs)
            }
            PortableValue::SyncHandle { tag, name, id, flag } => {
                self.alloc_sync_handle(tag, &name.name, *id, *flag)
            }
            PortableValue::Thunk(pt) => self
                .import_portable_thunk_with_map(pt, uninterned)
                .unwrap_or(Value::NIL),
        }
    }

    pub(crate) fn push_shared_globals(&mut self) {
        if !self
            .sync_registry
            .has_spawned_threads
            .load(Ordering::Relaxed)
        {
            return;
        }
        let mut candidates = Vec::new();
        let sym_count = self.heap.symbols.symbol_count();
        for idx in self.base_sym_count..sym_count {
            let sid = SymbolId(idx as u32);
            let info = self.heap.symbols.get(sid);
            let val = self.heap.symbols.val(sid);
            if info.package.0 != u32::MAX
                && info.is_special
                && !info.is_constant
                && val != Value::UNBOUND
            {
                if let Some((prev_v, _)) = self.last_synced_globals.get(&sid)
                    && *prev_v == val
                    && is_immediate_immutable(val)
                {
                    continue;
                }
                let pkg = self.heap.symbols.package_name(info.package).to_string();
                let name = info.name.clone();
                candidates.push((sid, pkg, name, val));
            }
        }
        let mut updates = Vec::new();
        for (sid, pkg, name, val) in candidates {
            let pv = self.export_portable(val);
            if let Some((_, prev_pv)) = self.last_synced_globals.get(&sid)
                && prev_pv.portable_eq(&pv)
            {
                self.last_synced_globals.insert(sid, (val, pv));
                continue;
            }
            self.last_synced_globals.insert(sid, (val, pv.clone()));
            updates.push(((pkg, name), pv));
        }
        if !updates.is_empty() {
            {
                let mut sg = self.sync_registry.shared_globals.lock().unwrap();
                for (k, v) in updates {
                    sg.insert(k, v);
                }
            }
            self.sync_registry
                .shared_globals_epoch
                .fetch_add(1, Ordering::Release);
        }
        self.push_shared_cells();
    }

    fn push_shared_cells(&mut self) {
        if self.shared_lexical_cells.is_empty() && self.shared_env_cells.is_empty() {
            return;
        }
        let mut candidates: Vec<(u64, Value)> = Vec::new();
        for (&ci, &sid) in &self.shared_lexical_cells {
            let val = match self.env_cell_bridges.get(&ci) {
                Some(rc) => *rc.borrow(),
                None => self
                    .lexical_cells
                    .get(ci as usize)
                    .copied()
                    .unwrap_or(Value::NIL),
            };
            if let Some((prev_v, _)) = self.last_synced_cells.get(&sid)
                && *prev_v == val
                && is_immediate_immutable(val)
            {
                continue;
            }
            candidates.push((sid, val));
        }
        for (rc, sid) in self.shared_env_cells.values() {
            let val = *rc.borrow();
            if let Some((prev_v, _)) = self.last_synced_cells.get(sid)
                && *prev_v == val
                && is_immediate_immutable(val)
            {
                continue;
            }
            candidates.push((*sid, val));
        }
        if candidates.is_empty() {
            return;
        }
        let mut updates = Vec::new();
        for (sid, val) in candidates {
            let pv = self.export_portable(val);
            if let Some((_, prev_pv)) = self.last_synced_cells.get(&sid)
                && prev_pv.portable_eq(&pv)
            {
                self.last_synced_cells.insert(sid, (val, pv));
                continue;
            }
            self.last_synced_cells.insert(sid, (val, pv.clone()));
            updates.push((sid, pv));
        }
        if !updates.is_empty() {
            {
                let mut sc = self.sync_registry.shared_cells.lock().unwrap();
                for (sid, pv) in updates {
                    sc.insert(sid, pv);
                }
            }
            self.sync_registry
                .shared_cells_epoch
                .fetch_add(1, Ordering::Release);
        }
    }

    pub(crate) fn pull_shared_globals(&mut self) {
        if !self
            .sync_registry
            .has_spawned_threads
            .load(Ordering::Relaxed)
        {
            return;
        }
        let g_epoch = self
            .sync_registry
            .shared_globals_epoch
            .load(Ordering::Acquire);
        if g_epoch != self.seen_globals_epoch {
            let snapshot: Vec<((String, String), PortableValue)> = {
                let sg = self.sync_registry.shared_globals.lock().unwrap();
                sg.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            };
            for ((pkg, name), pv) in snapshot {
                if pkg.is_empty() || pkg == "KEYWORD" {
                    continue;
                }
                let pid = self
                    .heap
                    .symbols
                    .find_package(&pkg)
                    .unwrap_or_else(|| self.heap.symbols.make_package(&pkg, &[], &[self.heap.symbols.cl_pkg]));
                let sid = self.heap.symbols.intern_in(pid, &name);
                let val = self.import_portable(&pv);
                self.heap.symbols.set_val(sid, val);
                let entry = self.heap.symbols.get_mut(sid);
                entry.is_special = true;
                self.last_synced_globals.insert(sid, (val, pv));
            }
            self.seen_globals_epoch = g_epoch;
        }
        self.pull_shared_cells();
    }

    fn pull_shared_cells(&mut self) {
        if self.shared_lexical_cells.is_empty() && self.shared_env_cells.is_empty() {
            return;
        }
        let c_epoch = self
            .sync_registry
            .shared_cells_epoch
            .load(Ordering::Acquire);
        if c_epoch == self.seen_cells_epoch {
            return;
        }
        let mut sids: Vec<u64> = self.shared_lexical_cells.values().copied().collect();
        for (_, sid) in self.shared_env_cells.values() {
            sids.push(*sid);
        }
        let fetched: HashMap<u64, PortableValue> = {
            let sc = self.sync_registry.shared_cells.lock().unwrap();
            let mut m = HashMap::new();
            for sid in sids {
                if let Some(pv) = sc.get(&sid) {
                    m.insert(sid, pv.clone());
                }
            }
            m
        };
        let mut imported: HashMap<u64, (Value, PortableValue)> = HashMap::with_capacity(fetched.len());
        for (sid, pv) in fetched {
            let val = self.import_portable(&pv);
            imported.insert(sid, (val, pv));
        }
        for (&ci, &sid) in &self.shared_lexical_cells {
            if let Some(&(val, _)) = imported.get(&sid) {
                if (ci as usize) < self.lexical_cells.len() {
                    self.lexical_cells[ci as usize] = val;
                }
                if let Some(rc) = self.env_cell_bridges.get(&ci) {
                    *rc.borrow_mut() = val;
                }
            }
        }
        for (&ptr, (rc, sid)) in &self.shared_env_cells {
            if let Some(&(val, _)) = imported.get(sid) {
                *rc.borrow_mut() = val;
                if let Some(&ci) = self.rc_to_cell_id.get(&ptr)
                    && (ci as usize) < self.lexical_cells.len()
                {
                    self.lexical_cells[ci as usize] = val;
                }
            }
        }
        for (sid, (val, pv)) in imported {
            self.last_synced_cells.insert(sid, (val, pv));
        }
        self.seen_cells_epoch = c_epoch;
    }

    pub(crate) fn core_image_fingerprint(&self) -> (usize, usize, usize, usize, u64) {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        #[inline]
        fn mix(h: &mut u64, x: u64) {
            *h ^= x;
            *h = h.wrapping_mul(0x0100_0000_01b3);
        }
        let pkgs = self.heap.symbols.packages_slice();
        let pkg_count = pkgs.len();
        mix(&mut h, pkg_count as u64);
        for p in pkgs.iter().skip(self.base_pkg_count) {
            mix(&mut h, p.exported.len() as u64);
        }
        let sym_count = self.heap.symbols.symbol_count();
        mix(&mut h, sym_count as u64);
        for idx in 0..sym_count {
            let sid = SymbolId(idx as u32);
            let info = self.heap.symbols.get(sid);
            mix(&mut h, info.function.0);
            let flags = (info.is_macro as u64)
                | ((info.is_special as u64) << 1)
                | ((info.is_constant as u64) << 2);
            mix(&mut h, flags);
            if idx >= self.base_sym_count && !info.is_special {
                mix(&mut h, self.heap.symbols.val(sid).0);
            }
        }
        let class_count = self.classes.len();
        let gf_count = self.generics.len();
        mix(&mut h, class_count as u64);
        mix(&mut h, gf_count as u64);
        for gf in &self.generics {
            mix(&mut h, gf.gf_epoch);
            mix(&mut h, gf.methods.len() as u64);
        }
        mix(&mut h, self.setf_functions.len() as u64);
        for (&sid, &fv) in &self.setf_functions {
            mix(&mut h, sid.0 as u64);
            mix(&mut h, fv.0);
        }
        mix(&mut h, self.setf_expanders.len() as u64);
        mix(&mut h, self.compiler_macros.len() as u64);
        mix(&mut h, self.struct_accessors.len() as u64);
        mix(&mut h, self.deftypes.len() as u64);
        mix(&mut h, self.reader_macros.len() as u64);
        mix(&mut h, self.dispatch_reader_macros.len() as u64);
        (pkg_count, sym_count, class_count, gf_count, h)
    }

    /// Definition-only fingerprint for worker VM reusability (ignores uninterned gensyms).
    fn worker_def_fingerprint(&self) -> (usize, usize, usize, u64) {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        #[inline]
        fn mix(h: &mut u64, x: u64) {
            *h ^= x;
            *h = h.wrapping_mul(0x0100_0000_01b3);
        }
        let pkg_count = self.heap.symbols.packages_slice().len();
        mix(&mut h, pkg_count as u64);
        for idx in 0..self.heap.symbols.symbol_count() {
            let info = self.heap.symbols.get(SymbolId(idx as u32));
            if info.package.0 == u32::MAX {
                continue;
            }
            if info.function != Value::UNBOUND || info.is_macro {
                mix(&mut h, idx as u64);
                mix(&mut h, info.function.0);
                mix(&mut h, info.is_macro as u64);
            }
        }
        let class_count = self.classes.len();
        let gf_count = self.generics.len();
        mix(&mut h, class_count as u64);
        mix(&mut h, gf_count as u64);
        for gf in &self.generics {
            mix(&mut h, gf.gf_epoch);
            mix(&mut h, gf.methods.len() as u64);
        }
        mix(&mut h, self.setf_functions.len() as u64);
        mix(&mut h, self.setf_expanders.len() as u64);
        mix(&mut h, self.compiler_macros.len() as u64);
        mix(&mut h, self.struct_accessors.len() as u64);
        mix(&mut h, self.deftypes.len() as u64);
        mix(&mut h, self.reader_macros.len() as u64);
        mix(&mut h, self.dispatch_reader_macros.len() as u64);
        (pkg_count, class_count, gf_count, h)
    }

    pub(crate) fn get_or_build_core_image(&mut self) -> Result<(u64, Arc<Vec<u8>>), crate::ControlSignal> {
        let fp = self.core_image_fingerprint();
        if let Some((cached_fp, epoch, ref bytes)) = self.cached_core_image
            && cached_fp == fp
        {
            return Ok((epoch, Arc::clone(bytes)));
        }
        let bytes = Arc::new(crate::fasl::save_core_bytes(self, None)?);
        let epoch = self.sync_registry.core_epoch_seq.fetch_add(1, Ordering::Relaxed) + 1;
        self.cached_core_image = Some((fp, epoch, Arc::clone(&bytes)));
        Ok((epoch, bytes))
    }

    fn clean_for_pool_reuse(&mut self) {
        self.multiple_values.clear();
        self.stdout_capture.clear();
        self.shared_lexical_cells.clear();
        self.shared_env_cells.clear();
        self.last_synced_cells.clear();
        self.last_synced_globals.clear();
        self.seen_globals_epoch = 0;
        self.seen_cells_epoch = 0;
        self.cached_core_image = None;
        self.handler_stack.clear();
        self.restart_stack.clear();
        self.active_catch_tags.clear();
        self.active_go_tags.clear();
        self.next_method_stack.clear();
        self.active_handler_case_types.clear();
        self.pending_restart_assoc = None;
        self.debug_unwinding = false;
        // Detach from parent `OsSyncRegistry` before parking so parent drop never leaks workers.
        self.sync_registry = Arc::new(OsSyncRegistry::default());
    }

    fn grab_os_mutex(&mut self, id: u64, wait_p: bool) -> bool {
        let entry = {
            let guard = self.sync_registry.mutexes.lock().unwrap();
            guard.get(&id).cloned()
        };
        let Some(mtx) = entry else {
            return true;
        };
        let cur = thread::current().id();
        {
            let mut st = mtx.state.lock().unwrap();
            if st.0 == Some(cur) && mtx.recursive {
                st.1 += 1;
                drop(st);
                self.pull_shared_globals();
                return true;
            }
            if !wait_p && st.0.is_some() {
                return false;
            }
            while st.0.is_some() {
                st = mtx.cv.wait(st).unwrap();
            }
            *st = (Some(cur), 1);
        }
        self.pull_shared_globals();
        true
    }

    fn release_os_mutex(&mut self, id: u64) {
        self.push_shared_globals();
        let entry = {
            let guard = self.sync_registry.mutexes.lock().unwrap();
            guard.get(&id).cloned()
        };
        if let Some(mtx) = entry {
            let mut st = mtx.state.lock().unwrap();
            if st.1 > 1 {
                st.1 -= 1;
            } else {
                *st = (None, 0);
                mtx.cv.notify_one();
            }
        }
    }

    fn macroexpand_all_impl(
        &mut self,
        form: Value,
        lex_macros: &HashMap<SymbolId, Value>,
        lex_sym_macros: &HashMap<SymbolId, Value>,
    ) -> Result<Value, ControlSignal> {
        if let Some(sr) = form.as_symbol_raw() {
            let sym = SymbolId(sr);
            if let Some(&rep) = lex_sym_macros.get(&sym) {
                return self.macroexpand_all_impl(rep, lex_macros, lex_sym_macros);
            }
            return Ok(form);
        }
        let Some(cid) = form.as_cons() else {
            return Ok(form);
        };
        let head = self.heap.conses.car(cid);
        let tail = self.heap.conses.cdr(cid);
        let Some(hsr) = head.as_symbol_raw() else {
            return self.macroexpand_all_list(form, lex_macros, lex_sym_macros);
        };
        let hsym = SymbolId(hsr);
        let hname = self.heap.symbols.name(hsym).to_string();

        if let Some(&local_mac) = lex_macros.get(&hsym) {
            let mut env = LexicalEnv::new();
            let expanded = self.apply_function(local_mac, &[form, Value::NIL], &mut env)?;
            return self.macroexpand_all_impl(expanded, lex_macros, lex_sym_macros);
        }

        match hname.as_str() {
            "QUOTE" => Ok(form),
            "FUNCTION" => {
                let items = self.heap.list_to_vec(tail).unwrap_or_default();
                if items.len() == 1 && items[0].is_cons() {
                    let inner = self.macroexpand_all_impl(items[0], lex_macros, lex_sym_macros)?;
                    return Ok(self.heap.list(&[head, inner]));
                }
                Ok(form)
            }
            "LET" | "LET*" => {
                let items = self
                    .heap
                    .list_to_vec(tail)
                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                if items.is_empty() {
                    return Ok(form);
                }
                let mut new_bindings = Vec::new();
                let mut inner_sm = lex_sym_macros.clone();
                for b in self.heap.list_to_vec(items[0]).unwrap_or_default() {
                    if let Some(bc) = b.as_cons() {
                        let var = self.heap.conses.car(bc);
                        let rest = self.heap.conses.cdr(bc);
                        let val_list = self.heap.list_to_vec(rest).unwrap_or_default();
                        if !val_list.is_empty() {
                            let ev = self.macroexpand_all_impl(val_list[0], lex_macros, lex_sym_macros)?;
                            new_bindings.push(self.heap.list(&[var, ev]));
                        } else {
                            new_bindings.push(b);
                        }
                        if let Some(vsr) = var.as_symbol_raw() {
                            inner_sm.remove(&SymbolId(vsr));
                        }
                    } else {
                        if let Some(vsr) = b.as_symbol_raw() {
                            inner_sm.remove(&SymbolId(vsr));
                        }
                        new_bindings.push(b);
                    }
                }
                let b_list = self.heap.list(&new_bindings);
                let mut out = vec![head, b_list];
                for &bf in &items[1..] {
                    out.push(self.macroexpand_all_impl(bf, lex_macros, &inner_sm)?);
                }
                Ok(self.heap.list(&out))
            }
            "FLET" | "LABELS" => {
                let items = self
                    .heap
                    .list_to_vec(tail)
                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                if items.is_empty() {
                    return Ok(form);
                }
                let defs = self.heap.list_to_vec(items[0]).unwrap_or_default();
                let mut outer_mac = lex_macros.clone();
                for d in &defs {
                    if let Some(dc) = d.as_cons()
                        && let Some(fsr) = self.heap.conses.car(dc).as_symbol_raw()
                    {
                        outer_mac.remove(&SymbolId(fsr));
                    }
                }
                let def_mac = if hname == "LABELS" { &outer_mac } else { lex_macros };
                let mut new_defs = Vec::with_capacity(defs.len());
                for d in defs {
                    let ditems = self.heap.list_to_vec(d).unwrap_or_default();
                    if ditems.len() >= 2 {
                        let mut nd = vec![ditems[0], ditems[1]];
                        for &bf in &ditems[2..] {
                            nd.push(self.macroexpand_all_impl(bf, def_mac, lex_sym_macros)?);
                        }
                        new_defs.push(self.heap.list(&nd));
                    } else {
                        new_defs.push(d);
                    }
                }
                let d_list = self.heap.list(&new_defs);
                let mut out = vec![head, d_list];
                for &bf in &items[1..] {
                    out.push(self.macroexpand_all_impl(bf, &outer_mac, lex_sym_macros)?);
                }
                Ok(self.heap.list(&out))
            }
            "MACROLET" => {
                let items = self
                    .heap
                    .list_to_vec(tail)
                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                if items.is_empty() {
                    return Ok(form);
                }
                let mut inner_mac = lex_macros.clone();
                for d in self.heap.list_to_vec(items[0]).unwrap_or_default() {
                    let ditems = self.heap.list_to_vec(d).unwrap_or_default();
                    if ditems.len() >= 2
                        && let Some(ms) = ditems[0].as_symbol_raw()
                    {
                        let lam_sym = self.heap.symbols.intern_cl("LAMBDA");
                        let form_sym = self.heap.symbols.intern_cl("G-FORM");
                        let env_sym = self.heap.symbols.intern_cl("G-ENV");
                        let db_sym = self.heap.symbols.intern_cl("DESTRUCTURING-BIND");
                        let cdr_sym = self.heap.symbols.intern_cl("CDR");
                        let cdr_call = self.heap.list(&[cdr_sym, form_sym]);
                        let mut db_form = vec![db_sym, ditems[1], cdr_call];
                        db_form.extend_from_slice(&ditems[2..]);
                        let db_val = self.heap.list(&db_form);
                        let ign_sym = self.heap.symbols.intern_cl("IGNORE");
                        let decl_sym = self.heap.symbols.intern_cl("DECLARE");
                        let ign = self.heap.list(&[ign_sym, env_sym]);
                        let decl = self.heap.list(&[decl_sym, ign]);
                        let args_ll = self.heap.list(&[form_sym, env_sym]);
                        let lam_form = self.heap.list(&[lam_sym, args_ll, decl, db_val]);
                        let mut eval_env = LexicalEnv::new();
                        if let Ok(mfn) = self.eval(lam_form, &mut eval_env) {
                            inner_mac.insert(SymbolId(ms), mfn);
                        }
                    }
                }
                let mut expanded_body = Vec::new();
                for &bf in &items[1..] {
                    expanded_body.push(self.macroexpand_all_impl(bf, &inner_mac, lex_sym_macros)?);
                }
                if expanded_body.len() == 1 {
                    Ok(expanded_body[0])
                } else {
                    let progn = self.heap.symbols.intern_cl("PROGN");
                    let mut all = vec![progn];
                    all.extend(expanded_body);
                    Ok(self.heap.list(&all))
                }
            }
            "SYMBOL-MACROLET" => {
                let items = self
                    .heap
                    .list_to_vec(tail)
                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                if items.is_empty() {
                    return Ok(form);
                }
                let mut inner_sm = lex_sym_macros.clone();
                for b in self.heap.list_to_vec(items[0]).unwrap_or_default() {
                    let bi = self.heap.list_to_vec(b).unwrap_or_default();
                    if bi.len() >= 2
                        && let Some(vs) = bi[0].as_symbol_raw()
                    {
                        inner_sm.insert(SymbolId(vs), bi[1]);
                    }
                }
                let mut expanded_body = Vec::new();
                for &bf in &items[1..] {
                    expanded_body.push(self.macroexpand_all_impl(bf, lex_macros, &inner_sm)?);
                }
                if expanded_body.len() == 1 {
                    Ok(expanded_body[0])
                } else {
                    let progn = self.heap.symbols.intern_cl("PROGN");
                    let mut all = vec![progn];
                    all.extend(expanded_body);
                    Ok(self.heap.list(&all))
                }
            }
            "LAMBDA" => {
                let items = self.heap.list_to_vec(tail).unwrap_or_default();
                if items.is_empty() {
                    return Ok(form);
                }
                let mut out = vec![head, items[0]];
                for &bf in &items[1..] {
                    out.push(self.macroexpand_all_impl(bf, lex_macros, lex_sym_macros)?);
                }
                Ok(self.heap.list(&out))
            }
            "DEFUN" | "DEFMACRO" | "BLOCK" | "RETURN-FROM" | "THE" => {
                let items = self.heap.list_to_vec(tail).unwrap_or_default();
                if items.len() < 2 {
                    return Ok(form);
                }
                let keep = if matches!(hname.as_str(), "DEFUN" | "DEFMACRO") {
                    2
                } else {
                    1
                };
                let mut out = vec![head];
                out.extend_from_slice(&items[..keep]);
                for &bf in &items[keep..] {
                    out.push(self.macroexpand_all_impl(bf, lex_macros, lex_sym_macros)?);
                }
                Ok(self.heap.list(&out))
            }
            "SETQ" => {
                let items = self.heap.list_to_vec(tail).unwrap_or_default();
                let mut out = vec![head];
                for pair in items.chunks(2) {
                    if pair.len() == 2 {
                        out.push(pair[0]);
                        out.push(self.macroexpand_all_impl(pair[1], lex_macros, lex_sym_macros)?);
                    } else {
                        out.push(pair[0]);
                    }
                }
                Ok(self.heap.list(&out))
            }
            _ => {
                let info = self.heap.symbols.get(hsym);
                if info.is_macro && info.function != Value::UNBOUND {
                    let mut m_env = LexicalEnv::new();
                    let (expanded, did_expand) = self.macroexpand_1_step(form, &mut m_env)?;
                    if did_expand {
                        return self.macroexpand_all_impl(expanded, lex_macros, lex_sym_macros);
                    }
                }
                self.macroexpand_all_list(form, lex_macros, lex_sym_macros)
            }
        }
    }

    fn macroexpand_all_list(
        &mut self,
        form: Value,
        lex_macros: &HashMap<SymbolId, Value>,
        lex_sym_macros: &HashMap<SymbolId, Value>,
    ) -> Result<Value, ControlSignal> {
        let items = self
            .heap
            .list_to_vec(form)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        let mut out = Vec::with_capacity(items.len());
        if let Some((&first, rest)) = items.split_first() {
            if first.is_cons() {
                out.push(self.macroexpand_all_impl(first, lex_macros, lex_sym_macros)?);
            } else {
                out.push(first);
            }
            for &arg in rest {
                out.push(self.macroexpand_all_impl(arg, lex_macros, lex_sym_macros)?);
            }
        }
        Ok(self.heap.list(&out))
    }

    // -----------------------------------------------------------------------
    // Package Registration: `SB-THREAD`, `SB-CONCURRENCY`, `BORDEAUX-THREADS`,
    // `SB-CLTL2`, `SB-SPROF`
    // -----------------------------------------------------------------------

    pub(crate) fn register_threads_cltl2_sprof(&mut self) {
        let cl_pkg = self.heap.symbols.cl_pkg;
        let _ = self.heap.symbols.make_package("SB-THREAD", &[], &[cl_pkg]);
        let _ = self.heap.symbols.make_package("SB-CONCURRENCY", &[], &[cl_pkg]);
        let _ = self
            .heap
            .symbols
            .make_package("BORDEAUX-THREADS", &["BT"], &[cl_pkg]);
        let _ = self.heap.symbols.make_package("SB-CLTL2", &[], &[cl_pkg]);
        let _ = self.heap.symbols.make_package("SB-SPROF", &[], &[cl_pkg]);

        self.register_sb_thread_and_bordeaux();
        self.register_sb_concurrency();
        self.register_sb_cltl2();
        self.register_sb_sprof();
    }

    fn register_sb_thread_and_bordeaux(&mut self) {
        // `*CURRENT-THREAD*`
        let main_id = self.sync_registry.alloc_id();
        {
            let mut ths = self.sync_registry.threads.lock().unwrap();
            ths.insert(
                main_id,
                OsThreadEntry {
                    name: "main thread".to_string(),
                    alive: Arc::new(AtomicBool::new(true)),
                    completion: None,
                    cached_result: None,
                },
            );
        }
        let main_th = self.alloc_sync_handle("SB-THREAD", "main thread", main_id, Some(true));
        if let Some(pkg) = self.heap.symbols.find_package("SB-THREAD") {
            let sym = self.heap.symbols.intern_in(pkg, "*CURRENT-THREAD*");
            self.heap.symbols.export(pkg, sym);
            self.heap.symbols.get_mut(sym).is_special = true;
            self.heap.symbols.set_val(sym, main_th);
        }

        // `MAKE-THREAD`
        let make_thread_fn: crate::BuiltinFn = |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "MAKE-THREAD requires a function", Value::NIL));
            }
            let func = args[0];
            let mut name_str = "anonymous-thread".to_string();
            let mut call_args_vals = Vec::new();
            for pair in args[1..].chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "NAME" => name_str = vm.heap.princ(pair[1]),
                        "ARGUMENTS" => {
                            if !pair[1].is_nil() {
                                call_args_vals = if pair[1].is_list() {
                                    vm.heap.list_to_vec(pair[1]).unwrap_or_default()
                                } else {
                                    vec![pair[1]]
                                };
                            }
                        }
                        _ => {}
                    }
                }
            }

            vm.sync_registry
                .has_spawned_threads
                .store(true, Ordering::Release);
            vm.push_shared_globals();
            let (core_epoch, core_bytes) = vm.get_or_build_core_image()?;
            let thunk = vm
                .export_portable_thunk(func, 0)
                .map_err(|m| vm.make_error("ERROR", &m, func))?;
            let call_args: Vec<PortableValue> = call_args_vals
                .iter()
                .map(|&v| vm.export_portable(v))
                .collect();
            let cur_pkg = vm
                .heap
                .symbols
                .package_name(vm.current_package_id())
                .to_string();

            let tid = vm.sync_registry.alloc_id();
            let alive = Arc::new(AtomicBool::new(true));
            let completion = Arc::new(JobCompletion {
                result: Mutex::new(None),
                cv: Condvar::new(),
            });
            let registry = Arc::clone(&vm.sync_registry);
            let th_name = name_str.clone();

            let mut job_opt = Some(Box::new(WorkerJob {
                registry: Arc::clone(&registry),
                core_epoch,
                core_bytes,
                thunk,
                call_args,
                thread_name: name_str.clone(),
                cur_pkg,
                tid,
                alive: Arc::clone(&alive),
                completion: Arc::clone(&completion),
            }));

            // Try dispatching onto an already-bootstrapped idle OS worker thread.
            loop {
                let cand = {
                    let mut idle = registry.idle_workers.lock().unwrap();
                    idle.pop()
                };
                let Some(slot) = cand else {
                    break;
                };
                let mut st = slot.state.lock().unwrap();
                if matches!(*st, WorkerSlotState::Idle)
                    && let Some(job) = job_opt.take()
                {
                    *st = WorkerSlotState::Job(job);
                    slot.cv.notify_one();
                    break;
                }
            }

            if let Some(job) = job_opt.take() {
                let slot = Arc::new(WorkerSlot {
                    state: Mutex::new(WorkerSlotState::Running),
                    cv: Condvar::new(),
                });
                let slot_worker = Arc::clone(&slot);
                thread::Builder::new()
                    .name(name_str)
                    .stack_size(8 * 1024 * 1024)
                    .spawn(move || {
                        worker_loop(&slot_worker, Some(job));
                    })
                    .map_err(|e| {
                        vm.make_error("ERROR", &format!("Failed to spawn OS thread: {e}"), func)
                    })?;
            }

            vm.sync_registry.threads.lock().unwrap().insert(
                tid,
                OsThreadEntry {
                    name: th_name.clone(),
                    alive,
                    completion: Some(completion),
                    cached_result: None,
                },
            );
            Ok(vm.alloc_sync_handle("SB-THREAD", &th_name, tid, Some(false)))
        };
        self.def_builtin_in_pkg("SB-THREAD", "MAKE-THREAD", make_thread_fn);
        self.def_builtin_in_pkg("BORDEAUX-THREADS", "MAKE-THREAD", make_thread_fn);

        // `JOIN-THREAD`
        let join_thread_fn: crate::BuiltinFn = |vm, args| {
            let th = args.first().copied().unwrap_or(Value::NIL);
            let Some(("SB-THREAD", _, tid, _)) = vm.sync_handle_info(th) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected THREAD", th));
            };
            let comp_opt = {
                let mut ths = vm.sync_registry.threads.lock().unwrap();
                if let Some(entry) = ths.get_mut(&tid) {
                    if let Some(ref cached) = entry.cached_result {
                        let out = match cached {
                            Ok(pv) => Ok(pv.clone()),
                            Err(msg) => Err(msg.clone()),
                        };
                        drop(ths);
                        vm.pull_shared_globals();
                        return out
                            .map(|pv| vm.import_portable(&pv))
                            .map_err(|m| vm.make_error("ERROR", &m, th));
                    }
                    entry.completion.take()
                } else {
                    None
                }
            };
            if let Some(comp) = comp_opt {
                let res = {
                    let mut guard = comp.result.lock().unwrap();
                    while guard.is_none() {
                        guard = comp.cv.wait(guard).unwrap();
                    }
                    guard.clone().unwrap()
                };
                {
                    let mut ths = vm.sync_registry.threads.lock().unwrap();
                    if let Some(entry) = ths.get_mut(&tid) {
                        entry.cached_result = Some(res.clone());
                    }
                }
                vm.pull_shared_globals();
                return res
                    .map(|pv| vm.import_portable(&pv))
                    .map_err(|m| vm.make_error("ERROR", &m, th));
            }
            vm.pull_shared_globals();
            Ok(th)
        };
        self.def_builtin_in_pkg("SB-THREAD", "JOIN-THREAD", join_thread_fn);
        self.def_builtin_in_pkg("BORDEAUX-THREADS", "JOIN-THREAD", join_thread_fn);

        // Thread introspection
        let thread_name_fn: crate::BuiltinFn = |vm, args| {
            let th = args.first().copied().unwrap_or(Value::NIL);
            if let Some(("SB-THREAD", name, _, _)) = vm.sync_handle_info(th) {
                return Ok(vm.heap.alloc_str(&name));
            }
            Err(vm.make_error("TYPE-ERROR", "Expected THREAD", th))
        };
        self.def_builtin_in_pkg("SB-THREAD", "THREAD-NAME", thread_name_fn);
        self.def_builtin_in_pkg("BORDEAUX-THREADS", "THREAD-NAME", thread_name_fn);

        let thread_alive_fn: crate::BuiltinFn = |vm, args| {
            let th = args.first().copied().unwrap_or(Value::NIL);
            let alive = vm
                .sync_handle_info(th)
                .filter(|(tag, _, _, _)| *tag == "SB-THREAD")
                .is_some_and(|(_, _, tid, _)| {
                    vm.sync_registry
                        .threads
                        .lock()
                        .unwrap()
                        .get(&tid)
                        .is_some_and(|e| e.alive.load(Ordering::Acquire))
                });
            Ok(if alive { Value::T } else { Value::NIL })
        };
        self.def_builtin_in_pkg("SB-THREAD", "THREAD-ALIVE-P", thread_alive_fn);
        self.def_builtin_in_pkg("BORDEAUX-THREADS", "THREAD-ALIVE-P", thread_alive_fn);

        let threadp_fn: crate::BuiltinFn = |vm, args| {
            let is_th = args
                .first()
                .copied()
                .and_then(|v| vm.sync_handle_info(v))
                .is_some_and(|(tag, _, _, _)| tag == "SB-THREAD");
            Ok(if is_th { Value::T } else { Value::NIL })
        };
        self.def_builtin_in_pkg("SB-THREAD", "THREAD-P", threadp_fn);
        self.def_builtin_in_pkg("SB-THREAD", "THREADP", threadp_fn);
        self.def_builtin_in_pkg("BORDEAUX-THREADS", "THREADP", threadp_fn);

        let list_threads_fn: crate::BuiltinFn = |vm, _| {
            let items: Vec<(u64, String)> = {
                let ths = vm.sync_registry.threads.lock().unwrap();
                ths.iter()
                    .filter(|(_, e)| e.alive.load(Ordering::Acquire))
                    .map(|(&id, e)| (id, e.name.clone()))
                    .collect()
            };
            let handles: Vec<Value> = items
                .into_iter()
                .map(|(id, name)| vm.alloc_sync_handle("SB-THREAD", &name, id, None))
                .collect();
            Ok(vm.heap.list(&handles))
        };
        self.def_builtin_in_pkg("SB-THREAD", "LIST-ALL-THREADS", list_threads_fn);
        self.def_builtin_in_pkg("BORDEAUX-THREADS", "ALL-THREADS", list_threads_fn);

        self.def_builtin_in_pkg("BORDEAUX-THREADS", "CURRENT-THREAD", |vm, _| {
            if let Some(pkg) = vm.heap.symbols.find_package("SB-THREAD") {
                let cur = vm.heap.symbols.intern_in(pkg, "*CURRENT-THREAD*");
                return Ok(vm.heap.symbols.val(cur));
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("BORDEAUX-THREADS", "THREAD-YIELD", |_, _| {
            thread::yield_now();
            Ok(Value::NIL)
        });

        // Mutexes (`MAKE-MUTEX` / `BT:MAKE-LOCK` / `BT:MAKE-RECURSIVE-LOCK`)
        fn make_mutex_impl<const REC: bool>(vm: &mut Vm, args: &[Value]) -> Value {
            let mut name = "anonymous-mutex".to_string();
            if let Some(&first) = args.first()
                && args.len() == 1
            {
                name = vm.heap.princ(first);
            } else {
                for pair in args.chunks(2) {
                    if pair.len() == 2 && vm.designator_str(pair[0]) == "NAME" {
                        name = vm.heap.princ(pair[1]);
                    }
                }
            }
            let id = vm.sync_registry.alloc_id();
            vm.sync_registry.mutexes.lock().unwrap().insert(
                id,
                Arc::new(OsMutexEntry {
                    recursive: REC,
                    state: Mutex::new((None, 0)),
                    cv: Condvar::new(),
                }),
            );
            vm.alloc_sync_handle("SB-MUTEX", &name, id, Some(REC))
        }
        self.def_builtin_in_pkg("SB-THREAD", "MAKE-MUTEX", |vm, args| {
            Ok(make_mutex_impl::<false>(vm, args))
        });
        self.def_builtin_in_pkg("BORDEAUX-THREADS", "MAKE-LOCK", |vm, args| {
            Ok(make_mutex_impl::<false>(vm, args))
        });
        self.def_builtin_in_pkg("BORDEAUX-THREADS", "MAKE-RECURSIVE-LOCK", |vm, args| {
            Ok(make_mutex_impl::<true>(vm, args))
        });
        self.def_builtin_in_pkg("SB-THREAD", "MUTEX-NAME", |vm, args| {
            let m = args.first().copied().unwrap_or(Value::NIL);
            if let Some(("SB-MUTEX", name, _, _)) = vm.sync_handle_info(m) {
                return Ok(vm.heap.alloc_str(&name));
            }
            Ok(Value::NIL)
        });
        let grab_fn: crate::BuiltinFn = |vm, args| {
            let m = args.first().copied().unwrap_or(Value::NIL);
            let mut wait_p = true;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "WAIT-P" {
                    wait_p = pair[1].is_truthy();
                }
            }
            if let Some(("SB-MUTEX", _, id, _)) = vm.sync_handle_info(m) {
                let got = vm.grab_os_mutex(id, wait_p);
                return Ok(if got { Value::T } else { Value::NIL });
            }
            Ok(Value::T)
        };
        self.def_builtin_in_pkg("SB-THREAD", "GRAB-MUTEX", grab_fn);
        self.def_builtin_in_pkg("BORDEAUX-THREADS", "ACQUIRE-LOCK", grab_fn);

        let release_fn: crate::BuiltinFn = |vm, args| {
            let m = args.first().copied().unwrap_or(Value::NIL);
            if let Some(("SB-MUTEX", _, id, _)) = vm.sync_handle_info(m) {
                vm.release_os_mutex(id);
            }
            Ok(Value::T)
        };
        self.def_builtin_in_pkg("SB-THREAD", "RELEASE-MUTEX", release_fn);
        self.def_builtin_in_pkg("BORDEAUX-THREADS", "RELEASE-LOCK", release_fn);

        // Waitqueues / Condition Variables (`MAKE-WAITQUEUE`, `CONDITION-WAIT`, `CONDITION-NOTIFY`)
        let make_wq_fn: crate::BuiltinFn = |vm, args| {
            let mut name = "anonymous-waitqueue".to_string();
            for pair in args.chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "NAME" {
                    name = vm.heap.princ(pair[1]);
                }
            }
            let id = vm.sync_registry.alloc_id();
            vm.sync_registry.waitqueues.lock().unwrap().insert(
                id,
                Arc::new(OsWaitqueueEntry {
                    seq: Mutex::new(0),
                    cv: Condvar::new(),
                }),
            );
            Ok(vm.alloc_sync_handle("SB-WAITQUEUE", &name, id, None))
        };
        self.def_builtin_in_pkg("SB-THREAD", "MAKE-WAITQUEUE", make_wq_fn);
        self.def_builtin_in_pkg("BORDEAUX-THREADS", "MAKE-CONDITION-VARIABLE", make_wq_fn);

        self.def_builtin_in_pkg("SB-THREAD", "WAITQUEUE-NAME", |vm, args| {
            let wq = args.first().copied().unwrap_or(Value::NIL);
            if let Some(("SB-WAITQUEUE", name, _, _)) = vm.sync_handle_info(wq) {
                return Ok(vm.heap.alloc_str(&name));
            }
            Ok(Value::NIL)
        });

        let cond_wait_fn: crate::BuiltinFn = |vm, args| {
            let wq_v = args.first().copied().unwrap_or(Value::NIL);
            let mtx_v = args.get(1).copied().unwrap_or(Value::NIL);
            let Some(("SB-WAITQUEUE", _, wq_id, _)) = vm.sync_handle_info(wq_v) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected WAITQUEUE", wq_v));
            };
            let Some(("SB-MUTEX", _, mtx_id, _)) = vm.sync_handle_info(mtx_v) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected MUTEX", mtx_v));
            };
            let wq = vm.sync_registry.waitqueues.lock().unwrap().get(&wq_id).cloned();
            let mtx = vm.sync_registry.mutexes.lock().unwrap().get(&mtx_id).cloned();
            let (Some(wq), Some(mtx)) = (wq, mtx) else {
                return Ok(Value::T);
            };
            let mut seq_guard = wq.seq.lock().unwrap();
            let seen = *seq_guard;
            vm.push_shared_globals();
            let saved_depth = {
                let mut st = mtx.state.lock().unwrap();
                let d = st.1.max(1);
                *st = (None, 0);
                mtx.cv.notify_one();
                d
            };
            while *seq_guard == seen {
                seq_guard = wq.cv.wait(seq_guard).unwrap();
            }
            drop(seq_guard);
            let cur = thread::current().id();
            {
                let mut st = mtx.state.lock().unwrap();
                while st.0.is_some() {
                    st = mtx.cv.wait(st).unwrap();
                }
                *st = (Some(cur), saved_depth);
            }
            vm.pull_shared_globals();
            Ok(Value::T)
        };
        self.def_builtin_in_pkg("SB-THREAD", "CONDITION-WAIT", cond_wait_fn);
        self.def_builtin_in_pkg("BORDEAUX-THREADS", "CONDITION-WAIT", cond_wait_fn);

        let cond_notify_fn: crate::BuiltinFn = |vm, args| {
            let wq_v = args.first().copied().unwrap_or(Value::NIL);
            if let Some(("SB-WAITQUEUE", _, wq_id, _)) = vm.sync_handle_info(wq_v) {
                vm.push_shared_globals();
                let wq = vm.sync_registry.waitqueues.lock().unwrap().get(&wq_id).cloned();
                if let Some(wq) = wq {
                    let mut seq = wq.seq.lock().unwrap();
                    *seq = seq.wrapping_add(1);
                    wq.cv.notify_one();
                }
            }
            Ok(Value::NIL)
        };
        self.def_builtin_in_pkg("SB-THREAD", "CONDITION-NOTIFY", cond_notify_fn);
        self.def_builtin_in_pkg("BORDEAUX-THREADS", "CONDITION-NOTIFY", cond_notify_fn);

        self.def_builtin_in_pkg("SB-THREAD", "CONDITION-BROADCAST", |vm, args| {
            let wq_v = args.first().copied().unwrap_or(Value::NIL);
            if let Some(("SB-WAITQUEUE", _, wq_id, _)) = vm.sync_handle_info(wq_v) {
                vm.push_shared_globals();
                let wq = vm.sync_registry.waitqueues.lock().unwrap().get(&wq_id).cloned();
                if let Some(wq) = wq {
                    let mut seq = wq.seq.lock().unwrap();
                    *seq = seq.wrapping_add(1);
                    wq.cv.notify_all();
                }
            }
            Ok(Value::NIL)
        });

        // Semaphores (`MAKE-SEMAPHORE`, `SIGNAL-SEMAPHORE`, `WAIT-ON-SEMAPHORE`, ...)
        self.def_builtin_in_pkg("SB-THREAD", "MAKE-SEMAPHORE", |vm, args| {
            let mut name = "anonymous-semaphore".to_string();
            let mut count = 0_usize;
            for pair in args.chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "NAME" => name = vm.heap.princ(pair[1]),
                        "COUNT" => count = pair[1].as_fixnum().unwrap_or(0).max(0) as usize,
                        _ => {}
                    }
                }
            }
            let id = vm.sync_registry.alloc_id();
            vm.sync_registry.semaphores.lock().unwrap().insert(
                id,
                Arc::new(OsSemaphoreEntry {
                    count: Mutex::new(count),
                    cv: Condvar::new(),
                }),
            );
            Ok(vm.alloc_sync_handle("SB-SEMAPHORE", &name, id, None))
        });
        self.def_builtin_in_pkg("SB-THREAD", "SEMAPHORE-NAME", |vm, args| {
            let sem = args.first().copied().unwrap_or(Value::NIL);
            if let Some(("SB-SEMAPHORE", name, _, _)) = vm.sync_handle_info(sem) {
                return Ok(vm.heap.alloc_str(&name));
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-THREAD", "SEMAPHORE-COUNT", |vm, args| {
            let sem = args.first().copied().unwrap_or(Value::NIL);
            if let Some(("SB-SEMAPHORE", _, id, _)) = vm.sync_handle_info(sem) {
                let s = vm.sync_registry.semaphores.lock().unwrap().get(&id).cloned();
                if let Some(s) = s {
                    let c = *s.count.lock().unwrap();
                    return Ok(Value::from_fixnum(c as i64));
                }
            }
            Ok(Value::from_fixnum(0))
        });
        self.def_builtin_in_pkg("SB-THREAD", "SIGNAL-SEMAPHORE", |vm, args| {
            let sem = args.first().copied().unwrap_or(Value::NIL);
            let n = args.get(1).copied().and_then(Value::as_fixnum).unwrap_or(1).max(0) as usize;
            if let Some(("SB-SEMAPHORE", _, id, _)) = vm.sync_handle_info(sem) {
                vm.push_shared_globals();
                let s = vm.sync_registry.semaphores.lock().unwrap().get(&id).cloned();
                if let Some(s) = s {
                    let mut c = s.count.lock().unwrap();
                    *c = c.saturating_add(n);
                    s.cv.notify_all();
                }
            }
            Ok(Value::T)
        });
        self.def_builtin_in_pkg("SB-THREAD", "WAIT-ON-SEMAPHORE", |vm, args| {
            let sem = args.first().copied().unwrap_or(Value::NIL);
            let mut n = 1_usize;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "N" {
                    n = pair[1].as_fixnum().unwrap_or(1).max(1) as usize;
                }
            }
            if let Some(("SB-SEMAPHORE", _, id, _)) = vm.sync_handle_info(sem) {
                let s = vm.sync_registry.semaphores.lock().unwrap().get(&id).cloned();
                if let Some(s) = s {
                    let rem = {
                        let mut c = s.count.lock().unwrap();
                        while *c < n {
                            c = s.cv.wait(c).unwrap();
                        }
                        *c -= n;
                        *c
                    };
                    vm.pull_shared_globals();
                    return Ok(Value::from_fixnum(rem as i64));
                }
            }
            Ok(Value::from_fixnum(0))
        });

        // Macros (`SB-THREAD:WITH-MUTEX`, `SB-THREAD:WITH-RECURSIVE-LOCK`, `BT:WITH-LOCK-HELD`, `BT:WITH-RECURSIVE-LOCK-HELD`)
        let saved_pkg = self.heap.symbols.current_pkg;
        if let Some(th_pkg) = self.heap.symbols.find_package("SB-THREAD") {
            self.heap.symbols.current_pkg = th_pkg;
        }
        self.eval_str(
            "(cl:progn
               (cl:defmacro sb-thread:with-mutex (sb-thread::%spec cl:&body sb-thread::%body)
                 (cl:let ((sb-thread::%m (cl:gensym \"MUTEX\"))
                          (sb-thread::%expr (cl:if (cl:consp sb-thread::%spec)
                                                   (cl:car sb-thread::%spec)
                                                   sb-thread::%spec)))
                   `(cl:let ((,sb-thread::%m ,sb-thread::%expr))
                      (sb-thread:grab-mutex ,sb-thread::%m)
                      (cl:unwind-protect
                           (cl:progn ,@sb-thread::%body)
                        (sb-thread:release-mutex ,sb-thread::%m)))))
               (cl:defmacro sb-thread:with-recursive-lock (sb-thread::%spec cl:&body sb-thread::%body)
                 `(sb-thread:with-mutex ,sb-thread::%spec ,@sb-thread::%body))
               (cl:defmacro bordeaux-threads:with-lock-held (sb-thread::%spec cl:&body sb-thread::%body)
                 `(sb-thread:with-mutex ,sb-thread::%spec ,@sb-thread::%body))
               (cl:defmacro bordeaux-threads:with-recursive-lock-held (sb-thread::%spec cl:&body sb-thread::%body)
                 `(sb-thread:with-mutex ,sb-thread::%spec ,@sb-thread::%body)))",
        )
        .expect("SB-THREAD and BT lock macros must compile cleanly");
        self.heap.symbols.current_pkg = saved_pkg;
    }

    fn register_sb_concurrency(&mut self) {
        self.def_builtin_in_pkg("SB-CONCURRENCY", "MAKE-MAILBOX", |vm, args| {
            let mut name = "anonymous-mailbox".to_string();
            for pair in args.chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "NAME" {
                    name = vm.heap.princ(pair[1]);
                }
            }
            let id = vm.sync_registry.alloc_id();
            vm.sync_registry.mailboxes.lock().unwrap().insert(
                id,
                Arc::new(OsMailboxEntry {
                    queue: Mutex::new(VecDeque::new()),
                    cv: Condvar::new(),
                }),
            );
            Ok(vm.alloc_sync_handle("SB-MAILBOX", &name, id, None))
        });
        self.def_builtin_in_pkg("SB-CONCURRENCY", "MAILBOX-NAME", |vm, args| {
            let mb = args.first().copied().unwrap_or(Value::NIL);
            if let Some(("SB-MAILBOX", name, _, _)) = vm.sync_handle_info(mb) {
                return Ok(vm.heap.alloc_str(&name));
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-CONCURRENCY", "SEND-MESSAGE", |vm, args| {
            let mb = args.first().copied().unwrap_or(Value::NIL);
            let msg = args.get(1).copied().unwrap_or(Value::NIL);
            if let Some(("SB-MAILBOX", _, id, _)) = vm.sync_handle_info(mb) {
                let pv = vm.export_portable(msg);
                let m = vm.sync_registry.mailboxes.lock().unwrap().get(&id).cloned();
                if let Some(m) = m {
                    let mut q = m.queue.lock().unwrap();
                    q.push_back(pv);
                    m.cv.notify_one();
                }
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-CONCURRENCY", "RECEIVE-MESSAGE", |vm, args| {
            let mb = args.first().copied().unwrap_or(Value::NIL);
            if let Some(("SB-MAILBOX", _, id, _)) = vm.sync_handle_info(mb) {
                let m = vm.sync_registry.mailboxes.lock().unwrap().get(&id).cloned();
                if let Some(m) = m {
                    let pv = {
                        let mut q = m.queue.lock().unwrap();
                        loop {
                            if let Some(item) = q.pop_front() {
                                break item;
                            }
                            q = m.cv.wait(q).unwrap();
                        }
                    };
                    return Ok(vm.import_portable(&pv));
                }
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-CONCURRENCY", "RECEIVE-MESSAGE-NO-HANG", |vm, args| {
            let mb = args.first().copied().unwrap_or(Value::NIL);
            if let Some(("SB-MAILBOX", _, id, _)) = vm.sync_handle_info(mb) {
                let m = vm.sync_registry.mailboxes.lock().unwrap().get(&id).cloned();
                if let Some(m) = m {
                    let item_opt = m.queue.lock().unwrap().pop_front();
                    if let Some(pv) = item_opt {
                        let val = vm.import_portable(&pv);
                        vm.multiple_values = vec![val, Value::T];
                        return Ok(val);
                    }
                }
            }
            vm.multiple_values = vec![Value::NIL, Value::NIL];
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-CONCURRENCY", "MAILBOX-EMPTY-P", |vm, args| {
            let mb = args.first().copied().unwrap_or(Value::NIL);
            let empty = vm
                .sync_handle_info(mb)
                .and_then(|(_, _, id, _)| vm.sync_registry.mailboxes.lock().unwrap().get(&id).cloned())
                .is_none_or(|m| m.queue.lock().unwrap().is_empty());
            Ok(if empty { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-CONCURRENCY", "MAILBOX-COUNT", |vm, args| {
            let mb = args.first().copied().unwrap_or(Value::NIL);
            let count = vm
                .sync_handle_info(mb)
                .and_then(|(_, _, id, _)| vm.sync_registry.mailboxes.lock().unwrap().get(&id).cloned())
                .map_or(0, |m| m.queue.lock().unwrap().len());
            Ok(Value::from_fixnum(count as i64))
        });
        self.def_builtin_in_pkg("SB-CONCURRENCY", "LIST-MAILBOX-MESSAGES", |vm, args| {
            let mb = args.first().copied().unwrap_or(Value::NIL);
            let items: Vec<PortableValue> = vm
                .sync_handle_info(mb)
                .and_then(|(_, _, id, _)| vm.sync_registry.mailboxes.lock().unwrap().get(&id).cloned())
                .map(|m| m.queue.lock().unwrap().iter().cloned().collect())
                .unwrap_or_default();
            let vals: Vec<Value> = items.iter().map(|pv| vm.import_portable(pv)).collect();
            Ok(vm.heap.list(&vals))
        });

        // Queues
        self.def_builtin_in_pkg("SB-CONCURRENCY", "MAKE-QUEUE", |vm, args| {
            let mut name = "anonymous-queue".to_string();
            let mut initial = VecDeque::new();
            for pair in args.chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "NAME" => name = vm.heap.princ(pair[1]),
                        "INITIAL-CONTENTS" => {
                            for v in vm.heap.list_to_vec(pair[1]).unwrap_or_default() {
                                initial.push_back(vm.export_portable(v));
                            }
                        }
                        _ => {}
                    }
                }
            }
            let id = vm.sync_registry.alloc_id();
            vm.sync_registry.queues.lock().unwrap().insert(
                id,
                Arc::new(OsQueueEntry {
                    queue: Mutex::new(initial),
                }),
            );
            Ok(vm.alloc_sync_handle("SB-QUEUE", &name, id, None))
        });
        self.def_builtin_in_pkg("SB-CONCURRENCY", "QUEUE-NAME", |vm, args| {
            let qv = args.first().copied().unwrap_or(Value::NIL);
            if let Some(("SB-QUEUE", name, _, _)) = vm.sync_handle_info(qv) {
                return Ok(vm.heap.alloc_str(&name));
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-CONCURRENCY", "ENQUEUE", |vm, args| {
            let item = args.first().copied().unwrap_or(Value::NIL);
            let qv = args.get(1).copied().unwrap_or(Value::NIL);
            if let Some(("SB-QUEUE", _, id, _)) = vm.sync_handle_info(qv) {
                let pv = vm.export_portable(item);
                if let Some(q) = vm.sync_registry.queues.lock().unwrap().get(&id).cloned() {
                    q.queue.lock().unwrap().push_back(pv);
                }
            }
            Ok(item)
        });
        self.def_builtin_in_pkg("SB-CONCURRENCY", "DEQUEUE", |vm, args| {
            let qv = args.first().copied().unwrap_or(Value::NIL);
            let q_opt = vm
                .sync_registry
                .queues
                .lock()
                .unwrap()
                .get(&vm.sync_handle_info(qv).map_or(0, |(_, _, id, _)| id))
                .cloned();
            if let Some(("SB-QUEUE", _, _, _)) = vm.sync_handle_info(qv)
                && let Some(q) = q_opt
            {
                let item_opt = q.queue.lock().unwrap().pop_front();
                if let Some(pv) = item_opt {
                    let val = vm.import_portable(&pv);
                    vm.multiple_values = vec![val, Value::T];
                    return Ok(val);
                }
            }
            vm.multiple_values = vec![Value::NIL, Value::NIL];
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-CONCURRENCY", "QUEUE-EMPTY-P", |vm, args| {
            let qv = args.first().copied().unwrap_or(Value::NIL);
            let empty = vm
                .sync_handle_info(qv)
                .and_then(|(_, _, id, _)| vm.sync_registry.queues.lock().unwrap().get(&id).cloned())
                .is_none_or(|q| q.queue.lock().unwrap().is_empty());
            Ok(if empty { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-CONCURRENCY", "QUEUE-COUNT", |vm, args| {
            let qv = args.first().copied().unwrap_or(Value::NIL);
            let count = vm
                .sync_handle_info(qv)
                .and_then(|(_, _, id, _)| vm.sync_registry.queues.lock().unwrap().get(&id).cloned())
                .map_or(0, |q| q.queue.lock().unwrap().len());
            Ok(Value::from_fixnum(count as i64))
        });
        self.def_builtin_in_pkg("SB-CONCURRENCY", "LIST-QUEUE-CONTENTS", |vm, args| {
            let qv = args.first().copied().unwrap_or(Value::NIL);
            let items: Vec<PortableValue> = vm
                .sync_handle_info(qv)
                .and_then(|(_, _, id, _)| vm.sync_registry.queues.lock().unwrap().get(&id).cloned())
                .map(|q| q.queue.lock().unwrap().iter().cloned().collect())
                .unwrap_or_default();
            let vals: Vec<Value> = items.iter().map(|pv| vm.import_portable(pv)).collect();
            Ok(vm.heap.list(&vals))
        });
    }

    fn register_sb_cltl2(&mut self) {
        self.def_builtin_in_pkg("SB-CLTL2", "VARIABLE-INFORMATION", |vm, args| {
            let var = args.first().copied().unwrap_or(Value::NIL);
            let env = args.get(1).copied().unwrap_or(Value::NIL);
            if let Some((0, e_idx)) = env.as_vector()
                && let Some(SpecializedVector::General(items)) = vm.heap.vectors.get(e_idx as usize)
                && let Some(tag) = items.first().and_then(|v| v.as_symbol_raw())
                && vm.heap.symbols.name(SymbolId(tag)) == "SB-CLTL2-ENV"
            {
                let sym_macros = items.get(4).copied().unwrap_or(Value::NIL);
                for s in vm.heap.list_to_vec(sym_macros).unwrap_or_default() {
                    if let Some(sc) = s.as_cons()
                        && vm.heap.conses.car(sc) == var
                    {
                        let sm_kw = vm.heap.symbols.intern(":SYMBOL-MACRO");
                        vm.multiple_values = vec![sm_kw, Value::T, Value::NIL];
                        return Ok(sm_kw);
                    }
                }
                let lex_vars = items.get(1).copied().unwrap_or(Value::NIL);
                if vm.heap.list_to_vec(lex_vars).unwrap_or_default().contains(&var) {
                    let kw = vm.heap.symbols.intern(":LEXICAL");
                    vm.multiple_values = vec![kw, Value::T, Value::NIL];
                    return Ok(kw);
                }
            }
            if let Some(sr) = var.as_symbol_raw() {
                let info = vm.heap.symbols.get(SymbolId(sr));
                let kind = if info.is_constant {
                    vm.heap.symbols.intern(":CONSTANT")
                } else if info.is_special {
                    vm.heap.symbols.intern(":SPECIAL")
                } else {
                    Value::NIL
                };
                vm.multiple_values = vec![kind, Value::NIL, Value::NIL];
                return Ok(kind);
            }
            vm.multiple_values = vec![Value::NIL, Value::NIL, Value::NIL];
            Ok(Value::NIL)
        });

        self.def_builtin_in_pkg("SB-CLTL2", "FUNCTION-INFORMATION", |vm, args| {
            let fname = args.first().copied().unwrap_or(Value::NIL);
            let env = args.get(1).copied().unwrap_or(Value::NIL);
            if let Some((0, e_idx)) = env.as_vector()
                && let Some(SpecializedVector::General(items)) = vm.heap.vectors.get(e_idx as usize)
                && let Some(tag) = items.first().and_then(|v| v.as_symbol_raw())
                && vm.heap.symbols.name(SymbolId(tag)) == "SB-CLTL2-ENV"
            {
                let macros = items.get(3).copied().unwrap_or(Value::NIL);
                if vm.heap.list_to_vec(macros).unwrap_or_default().contains(&fname) {
                    let kw = vm.heap.symbols.intern(":MACRO");
                    vm.multiple_values = vec![kw, Value::T, Value::NIL];
                    return Ok(kw);
                }
                let fns = items.get(2).copied().unwrap_or(Value::NIL);
                if vm.heap.list_to_vec(fns).unwrap_or_default().contains(&fname) {
                    let kw = vm.heap.symbols.intern(":FUNCTION");
                    vm.multiple_values = vec![kw, Value::T, Value::NIL];
                    return Ok(kw);
                }
            }
            if let Some(sr) = fname.as_symbol_raw() {
                let sym = SymbolId(sr);
                let info = vm.heap.symbols.get(sym);
                let name = info.name.as_str();
                let kind = if classify_special_op(name).is_some()
                    || matches!(name, "MACROLET" | "SYMBOL-MACROLET" | "LOCALLY" | "THE")
                {
                    vm.heap.symbols.intern(":SPECIAL-FORM")
                } else if info.is_macro && info.function != Value::UNBOUND {
                    vm.heap.symbols.intern(":MACRO")
                } else if info.function != Value::UNBOUND {
                    vm.heap.symbols.intern(":FUNCTION")
                } else {
                    Value::NIL
                };
                vm.multiple_values = vec![kind, Value::NIL, Value::NIL];
                return Ok(kind);
            }
            vm.multiple_values = vec![Value::NIL, Value::NIL, Value::NIL];
            Ok(Value::NIL)
        });

        self.def_builtin_in_pkg("SB-CLTL2", "DECLARATION-INFORMATION", |vm, args| {
            let dname = args
                .first()
                .map(|&v| vm.designator_str(v))
                .unwrap_or_default();
            match dname.as_str() {
                "OPTIMIZE" => {
                    let entries = [("SPEED", 1), ("SAFETY", 1), ("SPACE", 1), ("DEBUG", 1), ("COMPILATION-SPEED", 1)];
                    let list_items: Vec<Value> = entries
                        .iter()
                        .map(|&(k, val)| {
                            let s = vm.heap.symbols.intern_cl(k);
                            vm.heap.list(&[s, Value::from_fixnum(val)])
                        })
                        .collect();
                    Ok(vm.heap.list(&list_items))
                }
                "DECLARATION" => {
                    let items: Vec<Value> = [
                        "OPTIMIZE",
                        "SPECIAL",
                        "TYPE",
                        "FTYPE",
                        "INLINE",
                        "NOTINLINE",
                        "IGNORE",
                        "IGNORABLE",
                        "DYNAMIC-EXTENT",
                    ]
                    .iter()
                    .map(|n| vm.heap.symbols.intern_cl(n))
                    .collect();
                    Ok(vm.heap.list(&items))
                }
                _ => Ok(Value::NIL),
            }
        });

        self.def_builtin_in_pkg("SB-CLTL2", "AUGMENT-ENVIRONMENT", |vm, args| {
            let base = args.first().copied().unwrap_or(Value::NIL);
            let mut vars = Value::NIL;
            let mut fns = Value::NIL;
            let mut macs = Value::NIL;
            let mut sym_macs = Value::NIL;
            if let Some((0, e_idx)) = base.as_vector()
                && let Some(SpecializedVector::General(items)) = vm.heap.vectors.get(e_idx as usize)
                && items.len() >= 5
            {
                vars = items[1];
                fns = items[2];
                macs = items[3];
                sym_macs = items[4];
            }
            let mut new_vars = vm.heap.list_to_vec(vars).unwrap_or_default();
            let mut new_fns = vm.heap.list_to_vec(fns).unwrap_or_default();
            let mut new_macs = vm.heap.list_to_vec(macs).unwrap_or_default();
            let mut new_sm = vm.heap.list_to_vec(sym_macs).unwrap_or_default();
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "VARIABLE" => new_vars.extend(vm.heap.list_to_vec(pair[1]).unwrap_or_default()),
                        "FUNCTION" => new_fns.extend(vm.heap.list_to_vec(pair[1]).unwrap_or_default()),
                        "MACRO" => new_macs.extend(vm.heap.list_to_vec(pair[1]).unwrap_or_default()),
                        "SYMBOL-MACRO" => new_sm.extend(vm.heap.list_to_vec(pair[1]).unwrap_or_default()),
                        _ => {}
                    }
                }
            }
            let tag = vm.heap.symbols.intern(":SB-CLTL2-ENV");
            let v1 = vm.heap.list(&new_vars);
            let v2 = vm.heap.list(&new_fns);
            let v3 = vm.heap.list(&new_macs);
            let v4 = vm.heap.list(&new_sm);
            Ok(vm.heap.alloc_vector(vec![tag, v1, v2, v3, v4]))
        });

        self.def_builtin_in_pkg("SB-CLTL2", "PARSE-MACRO", |vm, args| {
            let _name = args.first().copied().unwrap_or(Value::NIL);
            let ll = args.get(1).copied().unwrap_or(Value::NIL);
            let body = args.get(2).copied().unwrap_or(Value::NIL);
            let lam_sym = vm.heap.symbols.intern_cl("LAMBDA");
            let form_sym = vm.heap.symbols.intern_cl("FORM");
            let env_sym = vm.heap.symbols.intern_cl("ENV");
            let decl_sym = vm.heap.symbols.intern_cl("DECLARE");
            let ign_sym = vm.heap.symbols.intern_cl("IGNORE");
            let db_sym = vm.heap.symbols.intern_cl("DESTRUCTURING-BIND");
            let cdr_sym = vm.heap.symbols.intern_cl("CDR");
            let ign = vm.heap.list(&[ign_sym, env_sym]);
            let decl = self_list(vm, &[decl_sym, ign]);
            let cdr_form = vm.heap.list(&[cdr_sym, form_sym]);
            let mut db_items = vec![db_sym, ll, cdr_form];
            db_items.extend(vm.heap.list_to_vec(body).unwrap_or_default());
            let db = vm.heap.list(&db_items);
            let arg_list = vm.heap.list(&[form_sym, env_sym]);
            Ok(vm.heap.list(&[lam_sym, arg_list, decl, db]))
        });

        self.def_builtin_in_pkg("SB-CLTL2", "MACROEXPAND-ALL", |vm, args| {
            let form = args.first().copied().unwrap_or(Value::NIL);
            let mut sym_macs = HashMap::new();
            if let Some(env) = args.get(1).copied()
                && let Some((0, e_idx)) = env.as_vector()
                && let Some(SpecializedVector::General(items)) = vm.heap.vectors.get(e_idx as usize)
                && items.len() >= 5
            {
                for pair in vm.heap.list_to_vec(items[4]).unwrap_or_default() {
                    if let Some(pc) = pair.as_cons()
                        && let Some(sr) = vm.heap.conses.car(pc).as_symbol_raw()
                    {
                        let rhs = vm.heap.conses.cdr(pc);
                        let exp = if let Some(rc) = rhs.as_cons() {
                            vm.heap.conses.car(rc)
                        } else {
                            rhs
                        };
                        sym_macs.insert(SymbolId(sr), exp);
                    }
                }
            }
            let macs = HashMap::new();
            vm.macroexpand_all_impl(form, &macs, &sym_macs)
        });

        let saved_pkg = self.heap.symbols.current_pkg;
        if let Some(cltl_pkg) = self.heap.symbols.find_package("SB-CLTL2") {
            self.heap.symbols.current_pkg = cltl_pkg;
        }
        self.eval_str(
            "(cl:defmacro sb-cltl2:compiler-let (sb-cltl2::%bindings cl:&body sb-cltl2::%body)
               (cl:let ((sb-cltl2::%vars (cl:mapcar (cl:lambda (b) (cl:if (cl:consp b) (cl:car b) b)) sb-cltl2::%bindings))
                        (sb-cltl2::%vals (cl:mapcar (cl:lambda (b) (cl:if (cl:consp b) (cl:cadr b) cl:nil)) sb-cltl2::%bindings)))
                 `(cl:progv ',sb-cltl2::%vars (cl:list ,@sb-cltl2::%vals)
                    ,@sb-cltl2::%body)))",
        )
        .expect("SB-CLTL2:COMPILER-LET must compile cleanly");
        self.heap.symbols.current_pkg = saved_pkg;
    }

    fn register_sb_sprof(&mut self) {
        self.def_builtin_in_pkg("SB-SPROF", "START-PROFILING", |vm, args| {
            let mut do_reset = false;
            let mut mode = "CPU".to_string();
            let mut max_samples = 20_000_usize;
            for pair in args.chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "RESET" => do_reset = pair[1].is_truthy(),
                        "MODE" => mode = vm.designator_str(pair[1]),
                        "MAX-SAMPLES" => {
                            max_samples = pair[1].as_fixnum().unwrap_or(20_000).max(1) as usize;
                        }
                        _ => {}
                    }
                }
            }
            {
                let mut prof = vm.profiler.borrow_mut();
                if do_reset {
                    prof.stats.clear();
                    prof.active_stack.clear();
                    prof.total_samples = 0;
                }
                prof.mode = mode;
                prof.max_samples = max_samples;
            }
            vm.debug_flags |= DEBUG_FLAG_PROFILE;
            Ok(Value::T)
        });

        self.def_builtin_in_pkg("SB-SPROF", "STOP-PROFILING", |vm, _| {
            vm.debug_flags &= !DEBUG_FLAG_PROFILE;
            Ok(Value::NIL)
        });

        self.def_builtin_in_pkg("SB-SPROF", "RESET", |vm, _| {
            let mut prof = vm.profiler.borrow_mut();
            prof.stats.clear();
            prof.active_stack.clear();
            prof.total_samples = 0;
            Ok(Value::NIL)
        });

        self.def_builtin_in_pkg("SB-SPROF", "REPORT", |vm, args| {
            let mut stream_opt: Option<Value> = None;
            for pair in args.chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "STREAM" && !pair[1].is_nil() {
                    stream_opt = Some(pair[1]);
                }
            }
            let report = {
                let prof = vm.profiler.borrow();
                let mut rows: Vec<(&String, &ProfileFnStat)> = prof.stats.iter().collect();
                rows.sort_by(|a, b| b.1.total_ns.cmp(&a.1.total_ns).then(b.1.calls.cmp(&a.1.calls)));
                let total_samples = prof.total_samples.max(1);
                let mut out = format!(
                    "Number of samples: {}\n  Self      Total    Calls  Function\n--------------------------------------------------\n",
                    prof.total_samples
                );
                for (name, st) in rows {
                    let pct = (st.calls as f64 * 100.0) / (total_samples as f64);
                    let self_ms = (st.self_ns as f64) / 1_000_000.0;
                    let tot_ms = (st.total_ns as f64) / 1_000_000.0;
                    let _ = writeln!(
                        out,
                        "{self_ms:6.2}ms  {tot_ms:6.2}ms  {:5} ({pct:4.1}%)  {name}",
                        st.calls
                    );
                }
                out
            };
            vm.write_str_to_stream(stream_opt, &report);
            Ok(Value::NIL)
        });

        let saved_pkg = self.heap.symbols.current_pkg;
        if let Some(sprof_pkg) = self.heap.symbols.find_package("SB-SPROF") {
            self.heap.symbols.current_pkg = sprof_pkg;
        }
        self.eval_str(
            "(cl:defmacro sb-sprof:with-profiling ((cl:&rest sb-sprof::%opts) cl:&body sb-sprof::%body)
               (cl:let ((sb-sprof::%rep (cl:getf sb-sprof::%opts :report :flat)))
                 `(cl:progn
                    (sb-sprof:start-profiling ,@sb-sprof::%opts)
                    (cl:unwind-protect
                         (cl:multiple-value-prog1
                             (cl:progn ,@sb-sprof::%body)
                           (cl:when ,sb-sprof::%rep
                             (sb-sprof:report)))
                      (sb-sprof:stop-profiling)))))",
        )
        .expect("SB-SPROF:WITH-PROFILING must compile cleanly");
        self.heap.symbols.current_pkg = saved_pkg;
    }
}

fn run_worker_job(
    slot: &Arc<WorkerSlot>,
    job: &WorkerJob,
    cached_vm: &mut Option<(Vm, u64, usize)>,
) -> bool {
    let need_rebuild = !matches!(cached_vm, Some((_, ep, _)) if *ep == job.core_epoch);
    if need_rebuild {
        *cached_vm = None;
        let mut fresh = Vm::new_with_registry(Arc::clone(&job.registry));
        if let Err(sig) = crate::fasl::load_core_bytes(&mut fresh, &job.core_bytes) {
            job.alive.store(false, Ordering::Release);
            let mut guard = job.completion.result.lock().unwrap();
            *guard = Some(Err(format!("Thread image restore error: {sig}")));
            job.completion.cv.notify_all();
            return false;
        }
        *cached_vm = Some((fresh, job.core_epoch, 0));
    }

    let (worker, _, jobs_run) = cached_vm.as_mut().expect("worker VM initialized");
    worker.sync_registry = Arc::clone(&job.registry);
    let pre_fp = worker.worker_def_fingerprint();
    worker.pull_shared_globals();

    if let Some(pid) = worker.heap.symbols.find_package(&job.cur_pkg) {
        worker.heap.symbols.current_pkg = pid;
        if let Some(sp) = worker.star_package_sym {
            let pv = worker.package_value(pid);
            worker.heap.symbols.set_val(sp, pv);
        }
    }
    let th_handle = worker.alloc_sync_handle("SB-THREAD", &job.thread_name, job.tid, Some(false));
    if let Some(pkg) = worker.heap.symbols.find_package("SB-THREAD") {
        let cur_sym = worker.heap.symbols.intern_in(pkg, "*CURRENT-THREAD*");
        worker.heap.symbols.set_val(cur_sym, th_handle);
    }

    let c_epoch_before = job.registry.shared_cells_epoch.load(Ordering::Acquire);
    let w_fn = match worker.import_portable_thunk(&job.thunk) {
        Ok(f) => f,
        Err(e) => {
            job.alive.store(false, Ordering::Release);
            let mut guard = job.completion.result.lock().unwrap();
            *guard = Some(Err(e));
            job.completion.cv.notify_all();
            *cached_vm = None;
            return false;
        }
    };
    let w_args: Vec<Value> = job
        .call_args
        .iter()
        .map(|pv| worker.import_portable(pv))
        .collect();
    worker.seen_cells_epoch = c_epoch_before;

    let mut env = LexicalEnv::new();
    let run_res = worker.apply_function(w_fn, &w_args, &mut env);
    worker.push_shared_globals();
    let run_ok = run_res.is_ok();
    let out = match run_res {
        Ok(v) => Ok(worker.export_portable(v)),
        Err(sig) => Err(format!("Thread condition: {sig}")),
    };
    job.alive.store(false, Ordering::Release);
    {
        let mut guard = job.completion.result.lock().unwrap();
        *guard = Some(out);
        job.completion.cv.notify_all();
    }

    let reusable = run_ok
        && worker.worker_def_fingerprint() == pre_fp
        && *jobs_run + 1 < MAX_WORKER_JOBS
        && (worker.heap.conses.nursery_len() + worker.heap.conses.old_len()) < 65_536;
    if !reusable {
        *cached_vm = None;
        return false;
    }

    *jobs_run += 1;
    worker.clean_for_pool_reuse();

    if job.registry.pool_shutdown.load(Ordering::Acquire) {
        *cached_vm = None;
        return false;
    }
    let mut idle = job.registry.idle_workers.lock().unwrap();
    if job.registry.pool_shutdown.load(Ordering::Acquire) || idle.len() >= MAX_IDLE_WORKERS {
        drop(idle);
        *cached_vm = None;
        return false;
    }
    let mut st = slot.state.lock().unwrap();
    *st = WorkerSlotState::Idle;
    idle.push(Arc::clone(slot));
    true
}

fn worker_loop(slot: &Arc<WorkerSlot>, mut next_job: Option<Box<WorkerJob>>) {
    let mut cached_vm: Option<(Vm, u64, usize)> = None;
    loop {
        if let Some(job) = next_job.take() {
            let reuse = run_worker_job(slot, &job, &mut cached_vm);
            drop(job);
            if !reuse {
                break;
            }
        }
        let mut st = slot.state.lock().unwrap();
        let mut timed_out = false;
        while matches!(*st, WorkerSlotState::Idle) {
            let (guard, res) = slot.cv.wait_timeout(st, WORKER_IDLE_TIMEOUT).unwrap();
            st = guard;
            if res.timed_out() && matches!(*st, WorkerSlotState::Idle) {
                *st = WorkerSlotState::Shutdown;
                timed_out = true;
                break;
            }
        }
        if timed_out {
            break;
        }
        match std::mem::replace(&mut *st, WorkerSlotState::Running) {
            WorkerSlotState::Job(job) => {
                next_job = Some(job);
            }
            WorkerSlotState::Shutdown => break,
            WorkerSlotState::Idle | WorkerSlotState::Running => {}
        }
    }
}

fn self_list(vm: &mut Vm, items: &[Value]) -> Value {
    vm.heap.list(items)
}
