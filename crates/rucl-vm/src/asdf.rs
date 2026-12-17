//! Minimal, ANSI-faithful `ASDF` & `UIOP` multi-system loader (`ASDF3.1+`).
//!
//! Supports `ASDF:*CENTRAL-REGISTRY*`, `ASDF:DEFSYSTEM`, `ASDF:FIND-SYSTEM`,
//! `ASDF:LOAD-SYSTEM`, `ASDF:TEST-SYSTEM`, `ASDF:OOS` / `ASDF:OPERATE`,
//! `ASDF:ASDF-VERSION`, `ASDF:SYSTEM-RELATIVE-PATHNAME`, `UIOP:VERSION<=`,
//! `UIOP:SYMBOL-CALL`, component `:depends-on` / `:serial` / `:module` /
//! `:pathname` / `:static-file` / `:if-feature`, `:in-order-to`, `:perform`,
//! plus CL `PROVIDE` and `REQUIRE`.

use crate::{ControlSignal, LexicalEnv, Vm};
use rucl_core::{BigInt, PackageId, SymbolId, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub(crate) enum AsdfComponentKind {
    File,
    StaticFile,
    Module {
        serial: bool,
        components: Vec<AsdfComponent>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct AsdfComponent {
    pub name: String,
    pub pathname: Option<String>,
    pub depends_on: Vec<String>,
    pub if_feature: Option<Value>,
    pub kind: AsdfComponentKind,
}

#[derive(Clone, Debug)]
pub(crate) struct AsdfSystemDef {
    pub version: String,
    pub base_dir: PathBuf,
    pub pathname: Option<String>,
    pub depends_on: Vec<String>,
    pub serial: bool,
    pub components: Vec<AsdfComponent>,
    pub test_op_targets: Vec<String>,
    pub test_perform: Option<(Vec<SymbolId>, Vec<Value>)>,
}

fn canon_name(vm: &Vm, val: Value) -> String {
    if let Some(s) = vm.heap.get_str(val) {
        return s.to_ascii_lowercase();
    }
    vm.designator_str(val).to_ascii_lowercase()
}

fn path_str_from_value(vm: &Vm, val: Value) -> Option<String> {
    if let Some(s) = vm.pathname_to_namestring(val) {
        return Some(s);
    }
    if let Some(s) = vm.heap.get_str(val) {
        return Some(s);
    }
    None
}

fn join_rel(base: &Path, rel: &str) -> PathBuf {
    let trimmed = rel.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        base.to_path_buf()
    } else {
        base.join(trimmed)
    }
}

fn eval_feature_expr(vm: &Vm, expr: Value) -> bool {
    if expr == Value::T {
        return true;
    }
    if expr == Value::NIL {
        return false;
    }
    if expr.as_symbol_raw().is_some() {
        let target = vm.designator_str(expr);
        let cl_pkg = vm.heap.symbols.cl_pkg;
        if let Some((feat_sym, _)) = vm
            .heap
            .symbols
            .find_symbol_with_status(cl_pkg, "*FEATURES*")
        {
            let feats = vm.heap.symbols.get(feat_sym).value;
            if let Ok(items) = vm.heap.list_to_vec(feats) {
                return items.iter().any(|&it| vm.designator_str(it) == target);
            }
        }
        return false;
    }
    if let Ok(items) = vm.heap.list_to_vec(expr)
        && !items.is_empty()
    {
        return match vm.designator_str(items[0]).as_str() {
            "AND" => items[1..].iter().all(|&it| eval_feature_expr(vm, it)),
            "OR" => items[1..].iter().any(|&it| eval_feature_expr(vm, it)),
            "NOT" => items.get(1).is_none_or(|&it| !eval_feature_expr(vm, it)),
            _ => false,
        };
    }
    false
}

fn parse_depends_list(vm: &Vm, val: Value) -> Vec<String> {
    let Ok(items) = vm.heap.list_to_vec(val) else {
        return Vec::new();
    };
    let mut deps = Vec::new();
    for item in items {
        if item.is_nil() {
            continue;
        }
        if item.as_cons().is_some() {
            if let Ok(parts) = vm.heap.list_to_vec(item)
                && !parts.is_empty()
            {
                let head = vm.designator_str(parts[0]);
                if head == "FEATURE" && parts.len() >= 3 {
                    if eval_feature_expr(vm, parts[1]) {
                        let d = canon_name(vm, parts[2]);
                        if !d.is_empty() {
                            deps.push(d);
                        }
                    }
                } else if head == "VERSION" && parts.len() >= 2 {
                    let d = canon_name(vm, parts[1]);
                    if !d.is_empty() {
                        deps.push(d);
                    }
                }
            }
        } else {
            let d = canon_name(vm, item);
            if !d.is_empty() {
                deps.push(d);
            }
        }
    }
    deps
}

fn parse_plist_slice(vm: &Vm, items: &[Value]) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < items.len() {
        let key = vm.designator_str(items[i]);
        out.push((key, items[i + 1]));
        i += 2;
    }
    out
}

fn parse_components(vm: &Vm, val: Value) -> Result<Vec<AsdfComponent>, ControlSignal> {
    let items = vm
        .heap
        .list_to_vec(val)
        .map_err(|m| vm.make_error("PROGRAM-ERROR", &m, val))?;
    let mut out = Vec::new();
    for item in items {
        if let Some(s) = vm.heap.get_str(item) {
            out.push(AsdfComponent {
                name: s,
                pathname: None,
                depends_on: Vec::new(),
                if_feature: None,
                kind: AsdfComponentKind::File,
            });
            continue;
        }
        let parts = vm
            .heap
            .list_to_vec(item)
            .map_err(|m| vm.make_error("PROGRAM-ERROR", &m, item))?;
        if parts.len() < 2 {
            continue;
        }
        let kind_s = vm.designator_str(parts[0]);
        let name = path_str_from_value(vm, parts[1]).unwrap_or_else(|| canon_name(vm, parts[1]));
        let kvs = parse_plist_slice(vm, &parts[2..]);
        let mut pathname = None;
        let mut depends_on = Vec::new();
        let mut if_feature = None;
        let mut serial = false;
        let mut sub_components = Value::NIL;
        for (k, v) in kvs {
            match k.as_str() {
                "PATHNAME" => pathname = path_str_from_value(vm, v),
                "DEPENDS-ON" => depends_on = parse_depends_list(vm, v),
                "IF-FEATURE" => if_feature = Some(v),
                "SERIAL" => serial = !v.is_nil(),
                "COMPONENTS" => sub_components = v,
                _ => {}
            }
        }
        let kind = match kind_s.as_str() {
            "FILE" | "CL-SOURCE-FILE" => AsdfComponentKind::File,
            "MODULE" => AsdfComponentKind::Module {
                serial,
                components: if sub_components.is_nil() {
                    Vec::new()
                } else {
                    parse_components(vm, sub_components)?
                },
            },
            _ => AsdfComponentKind::StaticFile,
        };
        out.push(AsdfComponent {
            name,
            pathname,
            depends_on,
            if_feature,
            kind,
        });
    }
    Ok(out)
}

fn parse_in_order_to(vm: &Vm, val: Value) -> Vec<String> {
    let mut targets = Vec::new();
    let Ok(clauses) = vm.heap.list_to_vec(val) else {
        return targets;
    };
    for clause in clauses {
        let Ok(parts) = vm.heap.list_to_vec(clause) else {
            continue;
        };
        if parts.is_empty() || vm.designator_str(parts[0]) != "TEST-OP" {
            continue;
        }
        for &dep in &parts[1..] {
            if let Ok(dep_parts) = vm.heap.list_to_vec(dep)
                && dep_parts.len() >= 2
            {
                let dep_op = vm.designator_str(dep_parts[0]);
                if dep_op == "TEST-OP" || dep_op == "LOAD-OP" {
                    for &sys in &dep_parts[1..] {
                        targets.push(canon_name(vm, sys));
                    }
                }
            }
        }
    }
    targets
}

fn parse_perform_test_op(vm: &Vm, val: Value) -> Option<(Vec<SymbolId>, Vec<Value>)> {
    let parts = vm.heap.list_to_vec(val).ok()?;
    if parts.len() < 3 {
        return None;
    }
    if vm.designator_str(parts[0]) != "TEST-OP" {
        return None;
    }
    let param_syms = vm
        .heap
        .list_to_vec(parts[1])
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| v.as_symbol_raw().map(SymbolId))
        .collect();
    Some((param_syms, parts[2..].to_vec()))
}

fn compare_versions_le(a: &str, b: &str) -> bool {
    let parse_nums = |s: &str| -> Vec<u64> {
        s.split('.')
            .map(|seg| seg.trim().parse::<u64>().unwrap_or(0))
            .collect()
    };
    let va = parse_nums(a);
    let vb = parse_nums(b);
    let len = va.len().max(vb.len());
    for i in 0..len {
        let x = *va.get(i).unwrap_or(&0);
        let y = *vb.get(i).unwrap_or(&0);
        if x < y {
            return true;
        }
        if x > y {
            return false;
        }
    }
    true
}

impl Vm {
    pub(crate) fn resolve_default_pathname(&self, path: &Path) -> std::path::PathBuf {
        let cl_pkg = self.heap.symbols.cl_pkg;
        let dpd_val = self
            .heap
            .symbols
            .find_symbol_with_status(cl_pkg, "*DEFAULT-PATHNAME-DEFAULTS*")
            .map(|(sym, _)| self.heap.symbols.get(sym).value);
        let dpd_has_file = dpd_val
            .and_then(|v| self.pathname_slots(v))
            .is_some_and(|[_, _, _, name, ty, _]| !name.is_nil() || !ty.is_nil());
        let dpd_opt = dpd_val
            .and_then(|v| self.pathspec_raw_str(v).ok())
            .map(|s| {
                if dpd_has_file {
                    std::path::Path::new(&s)
                        .parent()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default()
                } else {
                    s
                }
            })
            .filter(|s| !s.is_empty());

        if path.is_absolute() {
            if path.exists() {
                return path.to_path_buf();
            }
            if let Some(ref dpd) = dpd_opt {
                let base = std::path::Path::new(dpd);
                if let Ok(rel) = path.strip_prefix(base) {
                    let sb = base.join("sandbox").join(rel);
                    if sb.exists() {
                        return sb;
                    }
                    if let Some(parent_sb) = base.parent().map(|p| p.join("sandbox").join(rel))
                        && parent_sb.exists()
                    {
                        return parent_sb;
                    }
                }
            }
            return path.to_path_buf();
        }
        if let Some(ref dpd) = dpd_opt {
            let base = std::path::Path::new(dpd);
            let direct = base.join(path);
            if direct.exists() {
                return direct;
            }
            let sandboxed = base.join("sandbox").join(path);
            if sandboxed.exists() {
                return sandboxed;
            }
            if let Some(parent_sb) = base.parent().map(|p| p.join("sandbox").join(path))
                && parent_sb.exists()
            {
                return parent_sb;
            }
            return direct;
        }
        if !path.exists() {
            let sandboxed = std::path::Path::new("sandbox").join(path);
            if sandboxed.exists() {
                return sandboxed;
            }
        }
        path.to_path_buf()
    }

    pub(crate) fn load_file_with_context(
        &mut self,
        path: &Path,
        initial_pkg: Option<PackageId>,
    ) -> Result<(), ControlSignal> {
        let resolved = self.resolve_default_pathname(path);
        let path = resolved.as_path();
        let bytes = std::fs::read(path).map_err(|e| {
            let p_val = self.heap.alloc_str(&path.display().to_string());
            self.make_error("FILE-ERROR", &e.to_string(), p_val)
        })?;
        let abs_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let parent_dir = abs_path
            .parent()
            .map(Path::to_path_buf)
            .or_else(|| path.parent().map(Path::to_path_buf));

        let saved_pkg_id = self.current_package_id();
        let saved_asdf_dir = self.asdf_current_dir.clone();

        let cl_pkg = self.heap.symbols.cl_pkg;
        let rt_sym = self
            .heap
            .symbols
            .find_symbol_with_status(cl_pkg, "*READTABLE*")
            .map(|(s, _)| s);
        let saved_rt = rt_sym.map(|s| self.heap.symbols.get(s).value);
        let load_path_sym = self
            .heap
            .symbols
            .find_symbol_with_status(cl_pkg, "*LOAD-PATHNAME*")
            .map(|(s, _)| s);
        let load_true_sym = self
            .heap
            .symbols
            .find_symbol_with_status(cl_pkg, "*LOAD-TRUENAME*")
            .map(|(s, _)| s);
        let saved_load_path = load_path_sym.map(|s| self.heap.symbols.get(s).value);
        let saved_load_true = load_true_sym.map(|s| self.heap.symbols.get(s).value);

        let raw_path_val = self.parse_pathname_str(&path.display().to_string());
        let path_val = self
            .merge_pathnames_val(raw_path_val, None, None)
            .unwrap_or(raw_path_val);
        let true_val = self.parse_pathname_str(&abs_path.display().to_string());
        if let Some(s) = load_path_sym {
            self.heap.symbols.get_mut(s).value = path_val;
        }
        if let Some(s) = load_true_sym {
            self.heap.symbols.get_mut(s).value = true_val;
        }
        if let Some(dir) = parent_dir {
            self.asdf_current_dir = Some(dir);
        }
        if let Some(pkg) = initial_pkg {
            self.heap.symbols.current_pkg = pkg;
            let pkg_val = self.package_value(pkg);
            if let Some(sp_sym) = self.star_package_sym {
                self.heap.symbols.get_mut(sp_sym).value = pkg_val;
            }
        }

        let res = if bytes.starts_with(b"RUCLFASL") {
            crate::fasl::load_fasl_bytes(self, &bytes).map(|()| Value::T)
        } else {
            let src = String::from_utf8(bytes).map_err(|e| {
                let p_val = self.heap.alloc_str(&path.display().to_string());
                self.make_error("FILE-ERROR", &e.to_string(), p_val)
            })?;
            self.eval_str_in_source(&path.display().to_string(), &src)
        };

        self.asdf_current_dir = saved_asdf_dir;
        if let (Some(s), Some(v)) = (load_path_sym, saved_load_path) {
            self.heap.symbols.get_mut(s).value = v;
        }
        if let (Some(s), Some(v)) = (load_true_sym, saved_load_true) {
            self.heap.symbols.get_mut(s).value = v;
        }
        if let (Some(s), Some(v)) = (rt_sym, saved_rt) {
            self.heap.symbols.get_mut(s).value = v;
        }
        self.heap.symbols.current_pkg = saved_pkg_id;
        let restored_pkg_val = self.package_value(saved_pkg_id);
        if let Some(sp_sym) = self.star_package_sym {
            self.heap.symbols.get_mut(sp_sym).value = restored_pkg_val;
        }

        res.map(|_| ())
    }

    fn asdf_find_system_file(&self, sys_name: &str) -> Option<PathBuf> {
        let primary = sys_name.split('/').next().unwrap_or(sys_name);
        let asd_filename = format!("{primary}.asd");
        let reg_sym = self.asdf_central_registry_sym?;
        let reg_val = self.heap.symbols.get(reg_sym).value;
        let entries = self.heap.list_to_vec(reg_val).ok()?;
        for entry in entries {
            let Some(dir_str) = path_str_from_value(self, entry) else {
                continue;
            };
            let dir = Path::new(&dir_str);
            let direct = dir.join(&asd_filename);
            if direct.is_file() {
                return Some(direct);
            }
            let nested = dir.join(primary).join(&asd_filename);
            if nested.is_file() {
                return Some(nested);
            }
        }
        None
    }

    pub(crate) fn asdf_find_system(
        &mut self,
        name: &str,
        error_p: bool,
    ) -> Result<bool, ControlSignal> {
        let canon = name.to_ascii_lowercase();
        if self.asdf_systems.contains_key(&canon) {
            return Ok(true);
        }
        if let Some(asd_path) = self.asdf_find_system_file(&canon) {
            let asdf_user = self
                .heap
                .symbols
                .find_package("ASDF-USER")
                .unwrap_or(self.heap.symbols.cl_pkg);
            self.load_file_with_context(&asd_path, Some(asdf_user))?;
            if self.asdf_systems.contains_key(&canon) {
                return Ok(true);
            }
        }
        if error_p {
            let name_val = self.heap.alloc_str(&canon);
            return Err(self.make_error(
                "ERROR",
                &format!("ASDF component {canon} not found"),
                name_val,
            ));
        }
        Ok(false)
    }

    pub(crate) fn asdf_cached_fasl_pathname(&self, candidate: &Path) -> PathBuf {
        if let Some(cache_root) = &self.asdf_fasl_cache_dir {
            let abs = std::fs::canonicalize(candidate).unwrap_or_else(|_| {
                if candidate.is_absolute() {
                    candidate.to_path_buf()
                } else if let Ok(cwd) = std::env::current_dir() {
                    cwd.join(candidate)
                } else {
                    candidate.to_path_buf()
                }
            });
            let mut out = cache_root.clone();
            for comp in abs.components() {
                if let std::path::Component::Normal(part) = comp {
                    out.push(part);
                }
            }
            out.set_extension("fasl");
            out
        } else {
            crate::fasl::default_fasl_pathname(candidate)
        }
    }

    fn asdf_load_or_compile_file(
        &mut self,
        candidate: &Path,
        force_compile: bool,
    ) -> Result<(), ControlSignal> {
        let fasl_path = self.asdf_cached_fasl_pathname(candidate);
        let adj_fasl = crate::fasl::default_fasl_pathname(candidate);
        let check_fresh = |p: &Path| -> bool {
            if !p.is_file() {
                return false;
            }
            if candidate.is_file() {
                let lisp_mtime = std::fs::metadata(candidate).and_then(|m| m.modified()).ok();
                let fasl_mtime = std::fs::metadata(p).and_then(|m| m.modified()).ok();
                matches!((lisp_mtime, fasl_mtime), (Some(lm), Some(fm)) if fm >= lm)
            } else {
                true
            }
        };
        if !force_compile && check_fresh(&fasl_path) {
            return self.load_file_with_context(&fasl_path, None);
        }
        if !force_compile && adj_fasl != fasl_path && check_fresh(&adj_fasl) {
            return self.load_file_with_context(&adj_fasl, None);
        }
        if candidate.is_file() {
            let saved_pkg = self.current_package_id();
            let compile_res = crate::fasl::compile_file_to_fasl(self, candidate, Some(&fasl_path));
            self.heap.symbols.current_pkg = saved_pkg;
            if let Some(sp_sym) = self.star_package_sym {
                let pkg_val = self.package_value(saved_pkg);
                self.heap.symbols.get_mut(sp_sym).value = pkg_val;
            }
            if let Ok((_, _, false)) = compile_res
                && fasl_path.is_file()
            {
                return self.load_file_with_context(&fasl_path, None);
            }
            return self.load_file_with_context(candidate, None);
        }
        if fasl_path.is_file() {
            return self.load_file_with_context(&fasl_path, None);
        }
        if adj_fasl.is_file() {
            return self.load_file_with_context(&adj_fasl, None);
        }
        self.load_file_with_context(candidate, None)
    }

    fn asdf_load_components(
        &mut self,
        dir: &Path,
        serial: bool,
        components: &[AsdfComponent],
        force_compile: bool,
    ) -> Result<(), ControlSignal> {
        let n = components.len();
        let name_to_idx: HashMap<&str, usize> = components
            .iter()
            .enumerate()
            .map(|(i, c)| (c.name.as_str(), i))
            .collect();
        let mut prereqs: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (i, comp) in components.iter().enumerate() {
            if serial && i > 0 {
                prereqs[i].push(i - 1);
            }
            for dep in &comp.depends_on {
                if let Some(&dep_idx) = name_to_idx.get(dep.as_str()) {
                    prereqs[i].push(dep_idx);
                } else if let Some(&dep_idx) = name_to_idx.get(dep.to_ascii_lowercase().as_str()) {
                    prereqs[i].push(dep_idx);
                }
            }
        }

        let mut order = Vec::with_capacity(n);
        let mut state = vec![0_u8; n]; // 0 = unvisited, 1 = visiting, 2 = done
        fn visit(idx: usize, prereqs: &[Vec<usize>], state: &mut [u8], order: &mut Vec<usize>) {
            if state[idx] != 0 {
                return;
            }
            state[idx] = 1;
            for &dep in &prereqs[idx] {
                visit(dep, prereqs, state, order);
            }
            state[idx] = 2;
            order.push(idx);
        }
        for i in 0..n {
            visit(i, &prereqs, &mut state, &mut order);
        }

        for idx in order {
            let comp = &components[idx];
            if let Some(feat) = comp.if_feature
                && !eval_feature_expr(self, feat)
            {
                continue;
            }
            match &comp.kind {
                AsdfComponentKind::StaticFile => {}
                AsdfComponentKind::File => {
                    let rel = comp.pathname.as_deref().unwrap_or(&comp.name);
                    let ext_is_lisp = Path::new(rel).extension().is_some_and(|e| {
                        e.eq_ignore_ascii_case("lisp") || e.eq_ignore_ascii_case("lsp")
                    });
                    let candidate = if ext_is_lisp {
                        dir.join(rel)
                    } else {
                        let with_lisp = dir.join(format!("{rel}.lisp"));
                        if with_lisp.is_file() {
                            with_lisp
                        } else {
                            dir.join(format!("{rel}.lisp"))
                        }
                    };
                    self.asdf_load_or_compile_file(&candidate, force_compile)?;
                }
                AsdfComponentKind::Module {
                    serial: mod_serial,
                    components: sub,
                } => {
                    let sub_dir = if let Some(p) = &comp.pathname {
                        join_rel(dir, p)
                    } else {
                        dir.join(&comp.name)
                    };
                    self.asdf_load_components(&sub_dir, *mod_serial, sub, force_compile)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn asdf_load_system(&mut self, name: &str) -> Result<(), ControlSignal> {
        self.asdf_load_system_opts(name, false, false)
    }

    pub(crate) fn asdf_load_system_opts(
        &mut self,
        name: &str,
        force: bool,
        force_compile: bool,
    ) -> Result<(), ControlSignal> {
        let canon = name.to_ascii_lowercase();
        if force {
            self.asdf_loaded.remove(&canon);
        }
        if self.asdf_loaded.contains(&canon) {
            return Ok(());
        }
        if self.asdf_loading.contains(&canon) {
            return Ok(());
        }
        self.asdf_find_system(&canon, true)?;
        if canon == "cl-ppcre"
            && let Some(pkg) = self.heap.symbols.find_package("CL-PPCRE")
        {
            self.accelerated_pkgs.retain(|&p| p != pkg);
            let syms = self.heap.symbols.package_present_symbols(pkg);
            for sym in syms {
                let entry = self.heap.symbols.get_mut(sym);
                if entry.function.as_function().is_some_and(|(k, _)| k == 1) {
                    entry.function = Value::UNBOUND;
                }
            }
        }
        let sys = self.asdf_systems.get(&canon).cloned().ok_or_else(|| {
            let v = self.heap.alloc_str(&canon);
            self.make_error("ERROR", &format!("System {canon} not defined"), v)
        })?;

        self.asdf_loading.insert(canon.clone());
        let res = (|| {
            for dep in &sys.depends_on {
                self.asdf_load_system_opts(dep, false, false)?;
            }
            let comp_dir = if let Some(p) = &sys.pathname {
                join_rel(&sys.base_dir, p)
            } else {
                sys.base_dir.clone()
            };
            self.asdf_load_components(&comp_dir, sys.serial, &sys.components, force_compile)?;
            Ok(())
        })();
        self.asdf_loading.remove(&canon);
        res?;
        self.asdf_loaded.insert(canon);
        Ok(())
    }

    pub(crate) fn asdf_test_system(&mut self, name: &str) -> Result<Value, ControlSignal> {
        let canon = name.to_ascii_lowercase();
        self.asdf_load_system(&canon)?;
        let sys = self.asdf_systems.get(&canon).cloned().ok_or_else(|| {
            let v = self.heap.alloc_str(&canon);
            self.make_error("ERROR", &format!("System {canon} not defined"), v)
        })?;

        let mut last = Value::T;
        for target in &sys.test_op_targets {
            last = self.asdf_test_system(target)?;
        }
        if let Some((param_syms, body)) = &sys.test_perform {
            let mut env = LexicalEnv::new();
            let sys_val = self.heap.alloc_str(&canon);
            if let Some(&op_sym) = param_syms.first() {
                env.bind_var(op_sym, Value::NIL);
            }
            if let Some(&comp_sym) = param_syms.get(1) {
                env.bind_var(comp_sym, sys_val);
            }
            for &form in body {
                last = self.eval(form, &mut env)?;
            }
        }
        Ok(last)
    }

    pub(crate) fn register_asdf_and_uiop(&mut self) {
        let cl_pkg = self.heap.symbols.cl_pkg;
        let uiop_pkg = self.heap.symbols.find_package("UIOP").unwrap_or_else(|| {
            self.heap
                .symbols
                .make_package("UIOP", &["ASDF/INTERFACE"], &[cl_pkg])
        });
        let asdf_pkg = self
            .heap
            .symbols
            .find_package("ASDF")
            .unwrap_or_else(|| self.heap.symbols.make_package("ASDF", &[], &[cl_pkg]));
        if self.heap.symbols.find_package("ASDF-USER").is_none() {
            self.heap
                .symbols
                .make_package("ASDF-USER", &[], &[cl_pkg, asdf_pkg, uiop_pkg]);
        }

        // Add ASDF feature keywords to `*FEATURES*`.
        if let Some((feat_sym, _)) = self
            .heap
            .symbols
            .find_symbol_with_status(cl_pkg, "*FEATURES*")
        {
            let mut cur = self.heap.symbols.get(feat_sym).value;
            for kw in [":ASDF", ":ASDF3", ":ASDF3.1", ":ASDF3.2", ":ASDF3.3"] {
                let sym = self.heap.symbols.intern(kw);
                let items = self.heap.list_to_vec(cur).unwrap_or_default();
                if !items.contains(&sym) {
                    cur = self.heap.cons(sym, cur);
                }
            }
            self.heap.symbols.get_mut(feat_sym).value = cur;
        }

        // `ASDF:*CENTRAL-REGISTRY*`
        let reg_sym = self.heap.symbols.intern_in(asdf_pkg, "*CENTRAL-REGISTRY*");
        self.heap.symbols.export(asdf_pkg, reg_sym);
        self.heap.symbols.get_mut(reg_sym).is_special = true;
        self.heap.symbols.get_mut(reg_sym).value = Value::NIL;
        self.asdf_central_registry_sym = Some(reg_sym);

        for sym_name in ["DEFSYSTEM", "LOAD-OP", "TEST-OP", "COMPILE-OP"] {
            let sym = self.heap.symbols.intern_in(asdf_pkg, sym_name);
            self.heap.symbols.export(asdf_pkg, sym);
        }

        // `UIOP` helpers (+ shared exports in `ASDF`)
        self.def_builtin_in_pkg("UIOP", "VERSION<=", |vm, args| {
            let strs: Vec<String> = args
                .iter()
                .map(|&v| vm.heap.get_str(v).unwrap_or_else(|| vm.designator_str(v)))
                .collect();
            for win in strs.windows(2) {
                if !compare_versions_le(&win[0], &win[1]) {
                    return Ok(Value::NIL);
                }
            }
            Ok(Value::T)
        });
        self.def_builtin_in_pkg("UIOP", "SYMBOL-CALL", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "UIOP:SYMBOL-CALL requires package and symbol",
                    Value::NIL,
                ));
            }
            let pkg_id = vm.resolve_package_id(args[0]).ok_or_else(|| {
                vm.make_error("PACKAGE-ERROR", "Unknown package in SYMBOL-CALL", args[0])
            })?;
            let sym_name = vm.designator_str(args[1]);
            let (sym, _) = vm
                .heap
                .symbols
                .find_symbol_with_status(pkg_id, &sym_name)
                .ok_or_else(|| {
                    vm.make_error(
                        "UNDEFINED-FUNCTION",
                        "Symbol not found in SYMBOL-CALL",
                        args[1],
                    )
                })?;
            let fn_val = vm.heap.symbols.get(sym).function;
            if fn_val == Value::UNBOUND {
                return Err(vm.make_error(
                    "UNDEFINED-FUNCTION",
                    "Function unbound in SYMBOL-CALL",
                    Value::from_symbol_raw(sym.0),
                ));
            }
            let mut env = LexicalEnv::new();
            vm.apply_function(fn_val, &args[2..], &mut env)
        });
        self.def_builtin_in_pkg("UIOP", "ENSURE-LIST", |vm, args| {
            let v = args.first().copied().unwrap_or(Value::NIL);
            if v.is_list() {
                Ok(v)
            } else {
                Ok(vm.heap.cons(v, Value::NIL))
            }
        });
        self.def_builtin_in_pkg("UIOP", "FEATUREP", |vm, args| {
            let expr = args.first().copied().unwrap_or(Value::NIL);
            Ok(if eval_feature_expr(vm, expr) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin_in_pkg("UIOP", "SPLIT-STRING", |vm, args| {
            let s = args
                .first()
                .and_then(|&v| vm.heap.get_str(v))
                .unwrap_or_default();
            let mut sep_buf = String::new();
            if args.len() > 2 {
                for pair in args[1..].chunks(2) {
                    if pair.len() == 2 && vm.designator_str(pair[0]) == "SEPARATOR" {
                        let items = vm
                            .heap
                            .list_to_vec(pair[1])
                            .unwrap_or_else(|_| vec![pair[1]]);
                        for it in items {
                            if let Some(c) = it.as_char() {
                                sep_buf.push(c);
                            } else if let Some(st) = vm.heap.get_str(it) {
                                sep_buf.push_str(&st);
                            }
                        }
                    }
                }
            }
            let sep: &str = if sep_buf.is_empty() {
                " \t\n"
            } else {
                &sep_buf
            };
            let parts: Vec<Value> = s
                .split(|c| sep.contains(c))
                .map(|p| vm.heap.alloc_str(p))
                .collect();
            Ok(vm.heap.list(&parts))
        });
        self.def_builtin_in_pkg("UIOP", "SUBPATHNAME", |vm, args| {
            let base = args
                .first()
                .and_then(|&v| path_str_from_value(vm, v))
                .unwrap_or_default();
            let sub = args
                .get(1)
                .and_then(|&v| path_str_from_value(vm, v))
                .unwrap_or_default();
            let joined = join_rel(Path::new(&base), &sub);
            Ok(vm.heap.alloc_str(&joined.display().to_string()))
        });

        for shared in [
            "VERSION<=",
            "SYMBOL-CALL",
            "ENSURE-LIST",
            "FEATUREP",
            "GETENV",
        ] {
            if let Some(sym) = self.heap.symbols.find_in(uiop_pkg, shared) {
                self.heap.symbols.export(asdf_pkg, sym);
            }
        }

        // `ASDF` core functions
        self.def_builtin_in_pkg("ASDF", "ASDF-VERSION", |vm, _| {
            Ok(vm.heap.alloc_str("3.3.5"))
        });
        self.def_builtin_in_pkg("ASDF", "%REGISTER-SYSTEM", |vm, args| {
            let sys_name = canon_name(vm, args.first().copied().unwrap_or(Value::NIL));
            let opt_list = args.get(1).copied().unwrap_or(Value::NIL);
            let opts = vm
                .heap
                .list_to_vec(opt_list)
                .map_err(|m| vm.make_error("PROGRAM-ERROR", &m, opt_list))?;
            let kvs = parse_plist_slice(vm, &opts);
            let base_dir = vm
                .asdf_current_dir
                .clone()
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            let mut version = String::new();
            let mut pathname = None;
            let mut depends_on = Vec::new();
            let mut serial = false;
            let mut components = Vec::new();
            let mut test_op_targets = Vec::new();
            let mut test_perform = None;

            for (k, v) in kvs {
                match k.as_str() {
                    "VERSION" => {
                        if let Some(s) = vm.heap.get_str(v) {
                            version = s;
                        } else if let Ok(parts) = vm.heap.list_to_vec(v)
                            && parts.len() >= 2
                            && vm.designator_str(parts[0]) == "READ-FILE-FORM"
                            && let Some(rel) = vm.heap.get_str(parts[1])
                            && let Ok(txt) = std::fs::read_to_string(base_dir.join(rel))
                        {
                            version = txt.trim().trim_matches('"').to_string();
                        }
                    }
                    "PATHNAME" => pathname = path_str_from_value(vm, v),
                    "DEPENDS-ON" => depends_on = parse_depends_list(vm, v),
                    "SERIAL" => serial = !v.is_nil(),
                    "COMPONENTS" => components = parse_components(vm, v)?,
                    "IN-ORDER-TO" => test_op_targets = parse_in_order_to(vm, v),
                    "PERFORM" => test_perform = parse_perform_test_op(vm, v),
                    _ => {}
                }
            }

            let def = AsdfSystemDef {
                version,
                base_dir,
                pathname,
                depends_on,
                serial,
                components,
                test_op_targets,
                test_perform,
            };
            let ret = vm.heap.alloc_str(&sys_name);
            vm.asdf_systems.insert(sys_name, def);
            Ok(ret)
        });
        self.def_builtin_in_pkg("ASDF", "FIND-SYSTEM", |vm, args| {
            let sys_name = canon_name(vm, args.first().copied().unwrap_or(Value::NIL));
            let error_p = args.get(1).is_none_or(|v| !v.is_nil());
            if vm.asdf_find_system(&sys_name, error_p)? {
                Ok(vm.heap.alloc_str(&sys_name))
            } else {
                Ok(Value::NIL)
            }
        });
        self.def_builtin_in_pkg("ASDF", "LOAD-SYSTEM", |vm, args| {
            let sys_name = canon_name(vm, args.first().copied().unwrap_or(Value::NIL));
            let mut force = false;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2
                    && let Some(sr) = pair[0].as_symbol_raw()
                    && vm.heap.symbols.name(SymbolId(sr)) == "FORCE"
                {
                    force = !pair[1].is_nil();
                }
            }
            vm.asdf_load_system_opts(&sys_name, force, false)?;
            Ok(Value::T)
        });
        self.def_builtin_in_pkg("ASDF", "COMPILE-SYSTEM", |vm, args| {
            let sys_name = canon_name(vm, args.first().copied().unwrap_or(Value::NIL));
            let mut force = true;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2
                    && let Some(sr) = pair[0].as_symbol_raw()
                    && vm.heap.symbols.name(SymbolId(sr)) == "FORCE"
                {
                    force = !pair[1].is_nil();
                }
            }
            vm.asdf_load_system_opts(&sys_name, force, true)?;
            Ok(Value::T)
        });
        self.def_builtin_in_pkg("ASDF", "TEST-SYSTEM", |vm, args| {
            let sys_name = canon_name(vm, args.first().copied().unwrap_or(Value::NIL));
            vm.asdf_test_system(&sys_name)
        });
        self.def_builtin_in_pkg("UIOP", "COMPILE-FILE-PATHNAME*", |vm, args| {
            let p = args
                .first()
                .and_then(|&v| path_str_from_value(vm, v))
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected path string", Value::NIL))?;
            let out = vm.asdf_cached_fasl_pathname(Path::new(&p));
            Ok(vm.heap.alloc_str(&out.to_string_lossy()))
        });
        let operate_fn: crate::BuiltinFn = |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "ASDF:OPERATE requires operation and system",
                    Value::NIL,
                ));
            }
            let op_name = vm.designator_str(args[0]);
            let sys_name = canon_name(vm, args[1]);
            if op_name == "TEST-OP" {
                vm.asdf_test_system(&sys_name)
            } else if op_name == "COMPILE-OP" {
                vm.asdf_load_system_opts(&sys_name, true, true)?;
                Ok(Value::T)
            } else {
                vm.asdf_load_system(&sys_name)?;
                Ok(Value::T)
            }
        };
        self.def_builtin_in_pkg("ASDF", "OPERATE", operate_fn);
        self.def_builtin_in_pkg("ASDF", "OOS", operate_fn);
        self.def_builtin_in_pkg("ASDF", "SYSTEM-RELATIVE-PATHNAME", |vm, args| {
            let sys_name = canon_name(vm, args.first().copied().unwrap_or(Value::NIL));
            vm.asdf_find_system(&sys_name, true)?;
            let base = vm
                .asdf_systems
                .get(&sys_name)
                .map(|s| s.base_dir.clone())
                .unwrap_or_default();
            let rel = args
                .get(1)
                .and_then(|&v| path_str_from_value(vm, v))
                .unwrap_or_default();
            let joined = join_rel(&base, &rel);
            Ok(vm.heap.alloc_str(&joined.display().to_string()))
        });
        self.def_builtin_in_pkg("ASDF", "SYSTEM-SOURCE-DIRECTORY", |vm, args| {
            let sys_name = canon_name(vm, args.first().copied().unwrap_or(Value::NIL));
            vm.asdf_find_system(&sys_name, true)?;
            let base = vm
                .asdf_systems
                .get(&sys_name)
                .map(|s| s.base_dir.display().to_string())
                .unwrap_or_default();
            Ok(vm.heap.alloc_str(&base))
        });
        self.def_builtin_in_pkg("ASDF", "CLEAR-SYSTEM", |vm, args| {
            let sys_name = canon_name(vm, args.first().copied().unwrap_or(Value::NIL));
            vm.asdf_loaded.remove(&sys_name);
            let existed = vm.asdf_systems.remove(&sys_name).is_some();
            Ok(if existed { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("ASDF", "COMPONENT-VERSION", |vm, args| {
            let sys_name = canon_name(vm, args.first().copied().unwrap_or(Value::NIL));
            vm.asdf_find_system(&sys_name, true)?;
            let ver = vm
                .asdf_systems
                .get(&sys_name)
                .map(|s| s.version.clone())
                .unwrap_or_default();
            Ok(vm.heap.alloc_str(&ver))
        });
        self.def_builtin_in_pkg("ASDF", "REGISTERED-SYSTEMS", |vm, _| {
            let vals: Vec<Value> = vm
                .asdf_systems
                .keys()
                .map(|k| vm.heap.alloc_str(k))
                .collect();
            Ok(vm.heap.list(&vals))
        });

        // `SB-ROTATE-BYTE` extension (matching SBCL)
        if self.heap.symbols.find_package("SB-ROTATE-BYTE").is_none() {
            self.heap
                .symbols
                .make_package("SB-ROTATE-BYTE", &[], &[cl_pkg]);
        }
        self.def_builtin_in_pkg("SB-ROTATE-BYTE", "ROTATE-BYTE", |vm, args| {
            if args.len() < 3 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "ROTATE-BYTE requires (count bytespec integer)",
                    Value::NIL,
                ));
            }
            let count = args[0].as_fixnum().unwrap_or(0);
            let spec = args[1];
            let size = vm
                .heap
                .car(spec)
                .ok()
                .and_then(Value::as_fixnum)
                .unwrap_or(0)
                .max(0) as u32;
            let pos = vm
                .heap
                .cdr(spec)
                .ok()
                .and_then(Value::as_fixnum)
                .unwrap_or(0)
                .max(0) as u32;
            let integer = vm
                .heap
                .get_bigint(args[2])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected INTEGER", args[2]))?;
            if size == 0 {
                return Ok(args[2]);
            }
            let rem = (count.rem_euclid(i64::from(size))) as u32;
            if rem == 0 {
                return Ok(args[2]);
            }
            let mask = BigInt::one().shl_bits(size).sub(&BigInt::one());
            let field = integer.shr_bits(pos).bitand(&mask);
            let rotated = field
                .shl_bits(rem)
                .bitand(&mask)
                .bitor(&field.shr_bits(size - rem));
            let cleared = integer.bitand(&mask.shl_bits(pos).bitnot());
            Ok(vm.heap.alloc_bigint(cleared.bitor(&rotated.shl_bits(pos))))
        });

        self.def_builtin("PROVIDE", |vm, args| {
            let name = vm.designator_str(args.first().copied().unwrap_or(Value::NIL));
            let name_val = vm.heap.alloc_str(&name);
            let cl_pkg = vm.heap.symbols.cl_pkg;
            if let Some((mod_sym, _)) = vm.heap.symbols.find_symbol_with_status(cl_pkg, "*MODULES*")
            {
                let cur = vm.heap.symbols.get(mod_sym).value;
                let items = vm.heap.list_to_vec(cur).unwrap_or_default();
                if !items.iter().any(|&v| vm.designator_str(v) == name) {
                    let next = vm.heap.cons(name_val, cur);
                    vm.heap.symbols.get_mut(mod_sym).value = next;
                }
            }
            Ok(Value::T)
        });
        self.def_builtin("REQUIRE", |vm, args| {
            let name = vm.designator_str(args.first().copied().unwrap_or(Value::NIL));
            let cl_pkg = vm.heap.symbols.cl_pkg;
            if let Some((mod_sym, _)) = vm.heap.symbols.find_symbol_with_status(cl_pkg, "*MODULES*")
            {
                let cur = vm.heap.symbols.get(mod_sym).value;
                let items = vm.heap.list_to_vec(cur).unwrap_or_default();
                if items.iter().any(|&v| vm.designator_str(v) == name) {
                    return Ok(vm.heap.alloc_str(&name));
                }
            }
            if name == "SB-ROTATE-BYTE" {
                let name_val = vm.heap.alloc_str(&name);
                if let Some((mod_sym, _)) =
                    vm.heap.symbols.find_symbol_with_status(cl_pkg, "*MODULES*")
                {
                    let cur = vm.heap.symbols.get(mod_sym).value;
                    let next = vm.heap.cons(name_val, cur);
                    vm.heap.symbols.get_mut(mod_sym).value = next;
                }
                return Ok(name_val);
            }
            if let Some(&paths) = args.get(1)
                && !paths.is_nil()
            {
                let path_items = vm.heap.list_to_vec(paths).unwrap_or_else(|_| vec![paths]);
                for p_val in path_items {
                    if let Some(p_str) = path_str_from_value(vm, p_val) {
                        vm.load_file_with_context(Path::new(&p_str), None)?;
                    }
                }
                return Ok(vm.heap.alloc_str(&name));
            }
            if vm.asdf_find_system(&name, false)? {
                vm.asdf_load_system(&name)?;
                return Ok(vm.heap.alloc_str(&name));
            }
            Err(vm.make_error(
                "ERROR",
                &format!("Don't know how to REQUIRE {name}."),
                args.first().copied().unwrap_or(Value::NIL),
            ))
        });

        self.eval_str(
            "(defmacro asdf:defsystem (name &rest options)
               `(asdf::%register-system ',name ',options))",
        )
        .expect("ASDF:DEFSYSTEM macro must compile cleanly");

        // Register `QL` (`QUICKLISP`, `QUICKLISP-CLIENT`) with automatic network fetch/extract!
        let _ = self.heap.symbols.make_package(
            "QL",
            &["QUICKLISP", "QUICKLISP-CLIENT"],
            &[cl_pkg],
        );
        self.def_builtin_in_pkg("QL", "QUICKLOAD", |vm, args| {
            let sys_arg = args.first().copied().unwrap_or(Value::NIL);
            let sys_vals = if sys_arg.is_nil() {
                Vec::new()
            } else if sys_arg.is_cons() {
                vm.heap.list_to_vec(sys_arg).unwrap_or_else(|_| vec![sys_arg])
            } else {
                vec![sys_arg]
            };

            let mut loaded_names = Vec::new();
            for sv in sys_vals {
                let name = canon_name(vm, sv);
                if !vm.asdf_find_system(&name, false)? {
                    let dirs = crate::quicklisp::ensure_quicklisp_system(&name)
                        .map_err(|e| vm.make_error("ERROR", &e, sv))?;
                    if let Some(reg_sym) = vm.asdf_central_registry_sym {
                        let mut cur = vm.heap.symbols.get(reg_sym).value;
                        for dir in dirs {
                            let dir_str = format!("{}/", dir.display());
                            let dir_val = vm.heap.alloc_str(&dir_str);
                            cur = vm.heap.cons(dir_val, cur);
                        }
                        vm.heap.symbols.get_mut(reg_sym).value = cur;
                    }
                }
                vm.asdf_load_system(&name)?;
                loaded_names.push(sv);
            }
            if sys_arg.is_cons() {
                Ok(vm.heap.list(&loaded_names))
            } else {
                Ok(sys_arg)
            }
        });
        self.def_builtin_in_pkg("QL", "UPDATE-ALL-DISTS", |vm, _| {
            let info = crate::quicklisp::update_quicklisp_dist()
                .map_err(|e| vm.make_error("ERROR", &e, Value::NIL))?;
            Ok(vm.heap.alloc_str(&info.version))
        });
        self.def_builtin_in_pkg("QL", "SYSTEM-APROPOS", |vm, args| {
            let term = args
                .first()
                .map(|&v| canon_name(vm, v))
                .unwrap_or_default();
            let home = crate::quicklisp::ruclo_home_dir();
            let dist = crate::quicklisp::QuicklispDist::load_or_fetch(&home, false)
                .map_err(|e| vm.make_error("ERROR", &e, Value::NIL))?;
            let mut matches: Vec<String> = dist
                .systems
                .keys()
                .filter(|k| k.contains(&term))
                .cloned()
                .collect();
            matches.sort();
            let vals: Vec<Value> = matches.iter().map(|m| vm.heap.alloc_str(m)).collect();
            Ok(vm.heap.list(&vals))
        });
    }
}
