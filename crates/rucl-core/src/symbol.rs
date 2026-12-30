//! Interned Symbol Table and ANSI Common Lisp Package System (`COMMON-LISP`, `COMMON-LISP-USER`, `KEYWORD`).

use crate::value::Value;
use std::collections::HashMap;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct SymbolId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct PackageId(pub u32);

#[repr(C, align(64))]
#[derive(Clone, Debug)]
pub struct SymbolEntry {
    /// Global function or macro binding (`UNBOUND` if not fbound) — offset 0 for direct JIT loads.
    pub function: Value,
    /// Property list (`symbol-plist`).
    pub plist: Value,
    pub name: String,
    pub package: PackageId,
    /// True if `function` holds a macro transformer rather than a regular function.
    pub is_macro: bool,
    /// True if proclaimed `special` (`defvar` / `defparameter`).
    pub is_special: bool,
    /// True if constant (`NIL`, `T`, keywords).
    pub is_constant: bool,
}

const _: () = assert!(std::mem::size_of::<SymbolEntry>() == 64);
const _: () = assert!(std::mem::offset_of!(SymbolEntry, function) == 0);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SymbolStatus {
    Internal,
    External,
    Inherited,
}

#[derive(Clone, Debug)]
pub struct Package {
    pub id: PackageId,
    pub name: String,
    pub nicknames: Vec<String>,
    pub symbols: HashMap<String, SymbolId>,
    pub exported: HashMap<String, SymbolId>,
    pub use_list: Vec<PackageId>,
    pub shadowing_symbols: Vec<SymbolId>,
    pub deleted: bool,
}

/// Global (or per-world-snapshot) Symbol and Package table.
/// Fully `Clone`-able in microseconds for speculative AI agent branching!
#[derive(Clone, Debug)]
pub struct SymbolTable {
    /// Dense SoA column for dynamic/global variable values (8 values per 64-byte cache line).
    values: Vec<Value>,
    symbols: Vec<SymbolEntry>,
    packages: Vec<Package>,
    pkg_by_name: HashMap<String, PackageId>,
    pub cl_pkg: PackageId,
    pub cl_user_pkg: PackageId,
    pub keyword_pkg: PackageId,
    pub current_pkg: PackageId,
}

impl Default for SymbolTable {
    fn default() -> Self {
        Self::new()
    }
}

impl SymbolTable {
    pub fn new() -> Self {
        let mut table = Self {
            values: Vec::with_capacity(1024),
            symbols: Vec::with_capacity(1024),
            packages: Vec::with_capacity(8),
            pkg_by_name: HashMap::new(),
            cl_pkg: PackageId(0),
            cl_user_pkg: PackageId(1),
            keyword_pkg: PackageId(2),
            current_pkg: PackageId(1),
        };

        let cl_pkg = table.make_package("COMMON-LISP", &["CL"], &[]);
        let cl_user_pkg = table.make_package("COMMON-LISP-USER", &["CL-USER"], &[cl_pkg]);
        let keyword_pkg = table.make_package("KEYWORD", &[], &[]);

        table.cl_pkg = cl_pkg;
        table.cl_user_pkg = cl_user_pkg;
        table.keyword_pkg = keyword_pkg;
        table.current_pkg = cl_user_pkg;

        // SymbolId(0) MUST be NIL, SymbolId(1) MUST be T!
        let nil_id = table.intern_in(cl_pkg, "NIL");
        debug_assert_eq!(nil_id.0, 0);
        table.values[0] = Value::NIL;
        table.symbols[0].is_constant = true;
        table.export(cl_pkg, nil_id);

        let t_id = table.intern_in(cl_pkg, "T");
        debug_assert_eq!(t_id.0, 1);
        table.values[1] = Value::T;
        table.symbols[1].is_constant = true;
        table.export(cl_pkg, t_id);

        table
    }

    pub fn make_package(
        &mut self,
        name: &str,
        nicknames: &[&str],
        use_list: &[PackageId],
    ) -> PackageId {
        let up_name = name.to_ascii_uppercase();
        if let Some(&id) = self.pkg_by_name.get(&up_name) {
            return id;
        }
        let id = PackageId(self.packages.len() as u32);
        let nicks: Vec<String> = nicknames.iter().map(|s| s.to_ascii_uppercase()).collect();
        self.pkg_by_name.insert(up_name.clone(), id);
        for n in &nicks {
            self.pkg_by_name.insert(n.clone(), id);
        }
        self.packages.push(Package {
            id,
            name: up_name,
            nicknames: nicks,
            symbols: HashMap::new(),
            exported: HashMap::new(),
            use_list: use_list.to_vec(),
            shadowing_symbols: Vec::new(),
            deleted: false,
        });
        id
    }

    pub fn find_package(&self, name: &str) -> Option<PackageId> {
        self.pkg_by_name.get(&name.to_ascii_uppercase()).copied()
    }

    pub fn add_nicknames(&mut self, pkg_id: PackageId, nicknames: &[String]) {
        for n in nicknames {
            let up = n.to_ascii_uppercase();
            self.pkg_by_name.insert(up.clone(), pkg_id);
            if !self.packages[pkg_id.0 as usize].nicknames.contains(&up) {
                self.packages[pkg_id.0 as usize].nicknames.push(up);
            }
        }
    }

    pub fn use_package(&mut self, pkg_id: PackageId, used_id: PackageId) {
        if !self.packages[pkg_id.0 as usize].use_list.contains(&used_id) {
            self.packages[pkg_id.0 as usize].use_list.push(used_id);
        }
    }

    pub fn unuse_package(&mut self, pkg_id: PackageId, unused_id: PackageId) {
        self.packages[pkg_id.0 as usize]
            .use_list
            .retain(|&id| id != unused_id);
    }

    pub fn set_use_list(&mut self, pkg_id: PackageId, uses: Vec<PackageId>) {
        self.packages[pkg_id.0 as usize].use_list = uses;
    }

    #[inline]
    pub fn package_name(&self, pkg_id: PackageId) -> &str {
        self.packages
            .get(pkg_id.0 as usize)
            .map_or("#:", |p| p.name.as_str())
    }

    /// Create a fresh uninterned symbol (`#:SYM`) without adding it to any package's symbol map.
    pub fn make_uninterned(&mut self, raw_name: &str) -> Value {
        Value::from_symbol_raw(self.make_symbol(raw_name).0)
    }

    pub fn export(&mut self, pkg_id: PackageId, sym_id: SymbolId) {
        let name = self.symbols[sym_id.0 as usize].name.clone();
        let pkg = &mut self.packages[pkg_id.0 as usize];
        pkg.symbols.entry(name.clone()).or_insert(sym_id);
        pkg.exported.insert(name, sym_id);
    }

    /// Look up a symbol directly present in `pkg_id` without interning it.
    pub fn find_in(&self, pkg_id: PackageId, name: &str) -> Option<SymbolId> {
        self.packages[pkg_id.0 as usize].symbols.get(name).copied()
    }

    /// Look up a symbol accessible in `pkg_id` (exported, internal, or inherited), returning its status.
    pub fn find_symbol_with_status(
        &self,
        pkg_id: PackageId,
        name: &str,
    ) -> Option<(SymbolId, SymbolStatus)> {
        let pkg = &self.packages[pkg_id.0 as usize];
        if let Some(&id) = pkg.exported.get(name) {
            return Some((id, SymbolStatus::External));
        }
        if let Some(&id) = pkg.symbols.get(name) {
            return Some((id, SymbolStatus::Internal));
        }
        for &used in &pkg.use_list {
            if let Some(&id) = self.packages[used.0 as usize].exported.get(name) {
                return Some((id, SymbolStatus::Inherited));
            }
        }
        None
    }

    /// Shadow `name` in `pkg_id`, ensuring a direct symbol is present in `pkg_id`.
    pub fn shadow_in(&mut self, pkg_id: PackageId, name: &str) -> SymbolId {
        if let Some(&existing) = self.packages[pkg_id.0 as usize].symbols.get(name) {
            let shadows = &mut self.packages[pkg_id.0 as usize].shadowing_symbols;
            if !shadows.contains(&existing) {
                shadows.push(existing);
            }
            return existing;
        }
        let id = SymbolId(self.symbols.len() as u32);
        let name_str = name.to_string();
        self.values.push(Value::UNBOUND);
        self.symbols.push(SymbolEntry {
            name: name_str.clone(),
            package: pkg_id,
            function: Value::UNBOUND,
            is_macro: false,
            is_special: false,
            is_constant: false,
            plist: Value::NIL,
        });
        let pkg = &mut self.packages[pkg_id.0 as usize];
        pkg.symbols.insert(name_str, id);
        pkg.shadowing_symbols.push(id);
        id
    }

    /// Import `sym_id` directly into `pkg_id` (`IMPORT`).
    pub fn import_in(&mut self, pkg_id: PackageId, sym_id: SymbolId) {
        if self.symbols[sym_id.0 as usize].package.0 == u32::MAX {
            self.symbols[sym_id.0 as usize].package = pkg_id;
        }
        let name = self.symbols[sym_id.0 as usize].name.clone();
        self.packages[pkg_id.0 as usize]
            .symbols
            .insert(name, sym_id);
    }

    /// Shadowing-import `sym_id` into `pkg_id` (`SHADOWING-IMPORT`).
    pub fn shadowing_import_in(&mut self, pkg_id: PackageId, sym_id: SymbolId) {
        self.import_in(pkg_id, sym_id);
        let shadows = &mut self.packages[pkg_id.0 as usize].shadowing_symbols;
        if !shadows.contains(&sym_id) {
            shadows.push(sym_id);
        }
    }

    /// Intern `raw_name` in `pkg_id`, returning both its `SymbolId` and prior status (if already present).
    pub fn intern_in_with_status(
        &mut self,
        pkg_id: PackageId,
        raw_name: &str,
    ) -> (SymbolId, Option<SymbolStatus>) {
        if let Some((id, st)) = self.find_symbol_with_status(pkg_id, raw_name) {
            return (id, Some(st));
        }
        let name = raw_name.to_string();
        let id = SymbolId(self.symbols.len() as u32);
        let is_keyword = pkg_id == self.keyword_pkg;
        let val = if is_keyword {
            Value::from_symbol_raw(id.0)
        } else {
            Value::UNBOUND
        };

        self.values.push(val);
        self.symbols.push(SymbolEntry {
            name: name.clone(),
            package: pkg_id,
            function: Value::UNBOUND,
            is_macro: false,
            is_special: is_keyword,
            is_constant: is_keyword,
            plist: Value::NIL,
        });

        self.packages[pkg_id.0 as usize]
            .symbols
            .insert(name.clone(), id);
        if pkg_id == self.cl_pkg || is_keyword {
            self.packages[pkg_id.0 as usize].exported.insert(name, id);
        }
        (id, None)
    }

    /// Intern a symbol in the specified package (auto-exporting if `COMMON-LISP` or `KEYWORD`).
    pub fn intern_in(&mut self, pkg_id: PackageId, raw_name: &str) -> SymbolId {
        self.intern_in_with_status(pkg_id, raw_name).0
    }

    /// Intern in the current package (or `KEYWORD` if prefixed with `:`).
    pub fn intern(&mut self, name: &str) -> Value {
        if let Some(kw) = name.strip_prefix(':') {
            let id = self.intern_in(self.keyword_pkg, kw);
            Value::from_symbol_raw(id.0)
        } else if let Some((pkg_part, sym_part)) = name.split_once("::") {
            let pkg = self.find_package(pkg_part).unwrap_or(self.current_pkg);
            let id = self.intern_in(pkg, sym_part);
            Value::from_symbol_raw(id.0)
        } else if let Some((pkg_part, sym_part)) = name.split_once(':') {
            let pkg = self.find_package(pkg_part).unwrap_or(self.current_pkg);
            let id = self.intern_in(pkg, sym_part);
            Value::from_symbol_raw(id.0)
        } else {
            let id = self.intern_in(self.current_pkg, name);
            Value::from_symbol_raw(id.0)
        }
    }

    /// Intern a standard Common Lisp symbol in `COMMON-LISP` and export it.
    pub fn intern_cl(&mut self, name: &str) -> Value {
        let id = self.intern_in(self.cl_pkg, &name.to_ascii_uppercase());
        Value::from_symbol_raw(id.0)
    }

    /// Allocate a fresh uninterned symbol (for `MAKE-SYMBOL` and `GENSYM`).
    pub fn make_symbol(&mut self, name: &str) -> SymbolId {
        let id = SymbolId(self.symbols.len() as u32);
        self.values.push(Value::UNBOUND);
        self.symbols.push(SymbolEntry {
            name: name.to_string(),
            package: PackageId(u32::MAX),
            function: Value::UNBOUND,
            is_macro: false,
            is_special: false,
            is_constant: false,
            plist: Value::NIL,
        });
        id
    }

    #[inline]
    pub fn val(&self, id: SymbolId) -> Value {
        self.values[id.0 as usize]
    }

    #[inline]
    pub fn set_val(&mut self, id: SymbolId, v: Value) {
        self.values[id.0 as usize] = v;
    }

    #[inline]
    pub fn values_slice(&self) -> &[Value] {
        &self.values
    }

    #[inline]
    pub fn values_slice_mut(&mut self) -> &mut [Value] {
        &mut self.values
    }

    #[inline]
    pub fn get(&self, id: SymbolId) -> &SymbolEntry {
        &self.symbols[id.0 as usize]
    }

    #[inline]
    pub fn get_mut(&mut self, id: SymbolId) -> &mut SymbolEntry {
        &mut self.symbols[id.0 as usize]
    }

    #[inline]
    pub fn name(&self, id: SymbolId) -> &str {
        &self.symbols[id.0 as usize].name
    }

    #[inline]
    pub fn is_keyword(&self, id: SymbolId) -> bool {
        self.symbols[id.0 as usize].package == self.keyword_pkg
    }

    #[inline]
    pub fn is_uninterned(&self, id: SymbolId) -> bool {
        self.symbols[id.0 as usize].package.0 == u32::MAX
    }

    #[inline]
    pub fn symbol_count(&self) -> usize {
        self.symbols.len()
    }

    #[inline]
    pub fn entries_slice_mut(&mut self) -> &mut [SymbolEntry] {
        &mut self.symbols
    }

    pub fn package_external_symbols(&self, pkg_id: PackageId) -> Vec<SymbolId> {
        self.packages[pkg_id.0 as usize]
            .exported
            .values()
            .copied()
            .collect()
    }

    pub fn package_present_symbols(&self, pkg_id: PackageId) -> Vec<SymbolId> {
        self.packages[pkg_id.0 as usize]
            .symbols
            .values()
            .copied()
            .collect()
    }

    pub fn package_symbols(&self, pkg_id: PackageId) -> Vec<SymbolId> {
        let pkg = &self.packages[pkg_id.0 as usize];
        let mut out: Vec<SymbolId> = pkg.symbols.values().copied().collect();
        for &used in &pkg.use_list {
            for (name, &sym_id) in &self.packages[used.0 as usize].exported {
                if !pkg.symbols.contains_key(name) {
                    out.push(sym_id);
                }
            }
        }
        out
    }

    pub fn all_interned_symbols(&self) -> Vec<SymbolId> {
        self.symbols
            .iter()
            .enumerate()
            .filter_map(|(i, s)| (s.package.0 != u32::MAX).then_some(SymbolId(i as u32)))
            .collect()
    }

    pub fn packages_slice(&self) -> &[Package] {
        &self.packages
    }

    #[inline]
    pub fn is_package_deleted(&self, pkg_id: PackageId) -> bool {
        self.packages
            .get(pkg_id.0 as usize)
            .is_none_or(|p| p.deleted)
    }

    pub fn package_nicknames(&self, pkg_id: PackageId) -> &[String] {
        &self.packages[pkg_id.0 as usize].nicknames
    }

    pub fn package_use_list(&self, pkg_id: PackageId) -> &[PackageId] {
        &self.packages[pkg_id.0 as usize].use_list
    }

    pub fn package_used_by_list(&self, pkg_id: PackageId) -> Vec<PackageId> {
        self.packages
            .iter()
            .filter(|p| !p.deleted && p.use_list.contains(&pkg_id))
            .map(|p| p.id)
            .collect()
    }

    pub fn package_shadowing_symbols(&self, pkg_id: PackageId) -> &[SymbolId] {
        &self.packages[pkg_id.0 as usize].shadowing_symbols
    }

    pub fn list_all_packages(&self) -> Vec<PackageId> {
        self.packages
            .iter()
            .filter(|p| !p.deleted)
            .map(|p| p.id)
            .collect()
    }

    pub fn find_all_symbols(&self, name: &str) -> Vec<SymbolId> {
        let mut out = Vec::new();
        for p in &self.packages {
            if p.deleted {
                continue;
            }
            if let Some(&id) = p.symbols.get(name) {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        out
    }

    pub fn delete_package(&mut self, pkg_id: PackageId) -> bool {
        let idx = pkg_id.0 as usize;
        if idx >= self.packages.len() || self.packages[idx].deleted {
            return false;
        }
        let name = self.packages[idx].name.clone();
        let nicks = self.packages[idx].nicknames.clone();
        self.pkg_by_name.remove(&name);
        for n in &nicks {
            self.pkg_by_name.remove(n);
        }
        self.packages[idx].deleted = true;
        self.packages[idx].nicknames.clear();
        self.packages[idx].use_list.clear();
        self.packages[idx].symbols.clear();
        self.packages[idx].exported.clear();
        self.packages[idx].shadowing_symbols.clear();
        for p in &mut self.packages {
            p.use_list.retain(|&u| u != pkg_id);
        }
        for sym in &mut self.symbols {
            if sym.package == pkg_id {
                sym.package = PackageId(u32::MAX);
            }
        }
        true
    }

    pub fn rename_package(
        &mut self,
        pkg_id: PackageId,
        new_name: &str,
        new_nicknames: &[String],
    ) -> Result<(), String> {
        let idx = pkg_id.0 as usize;
        if idx >= self.packages.len() || self.packages[idx].deleted {
            return Err("Cannot rename deleted package".to_string());
        }
        let up_new = new_name.to_ascii_uppercase();
        if let Some(&existing) = self.pkg_by_name.get(&up_new) {
            if existing != pkg_id {
                return Err(format!("Package named {up_new} already exists"));
            }
        }
        let up_nicks: Vec<String> = new_nicknames
            .iter()
            .map(|n| n.to_ascii_uppercase())
            .filter(|n| n != &up_new)
            .collect();
        for n in &up_nicks {
            if let Some(&existing) = self.pkg_by_name.get(n) {
                if existing != pkg_id {
                    return Err(format!("Package nickname {n} already exists"));
                }
            }
        }
        let old_name = self.packages[idx].name.clone();
        let old_nicks = self.packages[idx].nicknames.clone();
        self.pkg_by_name.remove(&old_name);
        for n in &old_nicks {
            self.pkg_by_name.remove(n);
        }
        self.packages[idx].name.clone_from(&up_new);
        self.packages[idx].nicknames.clone_from(&up_nicks);
        self.pkg_by_name.insert(up_new, pkg_id);
        for n in up_nicks {
            self.pkg_by_name.insert(n, pkg_id);
        }
        Ok(())
    }

    pub fn unintern(&mut self, pkg_id: PackageId, sym_id: SymbolId) -> bool {
        let idx = pkg_id.0 as usize;
        if idx >= self.packages.len() || self.packages[idx].deleted {
            return false;
        }
        let name = self.symbols[sym_id.0 as usize].name.clone();
        let was_present = self.packages[idx]
            .symbols
            .get(&name)
            .is_some_and(|&id| id == sym_id);
        if !was_present {
            return false;
        }
        self.packages[idx].symbols.remove(&name);
        if self.packages[idx]
            .exported
            .get(&name)
            .is_some_and(|&id| id == sym_id)
        {
            self.packages[idx].exported.remove(&name);
        }
        self.packages[idx]
            .shadowing_symbols
            .retain(|&id| id != sym_id);
        if self.symbols[sym_id.0 as usize].package == pkg_id {
            self.symbols[sym_id.0 as usize].package = PackageId(u32::MAX);
        }
        true
    }

    pub fn unexport(&mut self, pkg_id: PackageId, sym_id: SymbolId) {
        let idx = pkg_id.0 as usize;
        if idx >= self.packages.len() || self.packages[idx].deleted {
            return;
        }
        let name = self.symbols[sym_id.0 as usize].name.clone();
        if self.packages[idx]
            .exported
            .get(&name)
            .is_some_and(|&id| id == sym_id)
        {
            self.packages[idx].exported.remove(&name);
        }
    }
}
