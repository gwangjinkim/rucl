//! Interned Symbol Table and ANSI Common Lisp Package System (`COMMON-LISP`, `COMMON-LISP-USER`, `KEYWORD`).

use crate::value::Value;
use std::collections::HashMap;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct SymbolId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct PackageId(pub u32);

#[derive(Clone, Debug)]
pub struct SymbolEntry {
    pub name: String,
    pub package: PackageId,
    /// Dynamic / global variable value (`UNBOUND` if not bound).
    pub value: Value,
    /// Global function or macro binding (`UNBOUND` if not fbound).
    pub function: Value,
    /// True if `function` holds a macro transformer rather than a regular function.
    pub is_macro: bool,
    /// True if proclaimed `special` (`defvar` / `defparameter`).
    pub is_special: bool,
    /// True if constant (`NIL`, `T`, keywords).
    pub is_constant: bool,
    /// Property list (`symbol-plist`).
    pub plist: Value,
}

#[derive(Clone, Debug)]
pub struct Package {
    pub id: PackageId,
    pub name: String,
    pub nicknames: Vec<String>,
    pub symbols: HashMap<String, SymbolId>,
    pub exported: HashMap<String, SymbolId>,
    pub use_list: Vec<PackageId>,
}

/// Global (or per-world-snapshot) Symbol and Package table.
/// Fully `Clone`-able in microseconds for speculative AI agent branching!
#[derive(Clone, Debug)]
pub struct SymbolTable {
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
        table.symbols[0].value = Value::NIL;
        table.symbols[0].is_constant = true;
        table.export(cl_pkg, nil_id);

        let t_id = table.intern_in(cl_pkg, "T");
        debug_assert_eq!(t_id.0, 1);
        table.symbols[1].value = Value::T;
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

    /// Create a fresh uninterned symbol (`#:SYM`) without adding it to any package's symbol map.
    pub fn make_uninterned(&mut self, raw_name: &str) -> Value {
        let id = SymbolId(self.symbols.len() as u32);
        self.symbols.push(SymbolEntry {
            name: raw_name.to_ascii_uppercase(),
            package: self.current_pkg,
            value: Value::UNBOUND,
            function: Value::UNBOUND,
            is_macro: false,
            is_special: false,
            is_constant: false,
            plist: Value::NIL,
        });
        Value::from_symbol_raw(id.0)
    }

    pub fn export(&mut self, pkg_id: PackageId, sym_id: SymbolId) {
        let name = self.symbols[sym_id.0 as usize].name.clone();
        self.packages[pkg_id.0 as usize]
            .exported
            .insert(name, sym_id);
    }

    /// Intern a symbol in the specified package (auto-exporting if `COMMON-LISP` or `KEYWORD`).
    pub fn intern_in(&mut self, pkg_id: PackageId, raw_name: &str) -> SymbolId {
        let name = raw_name.to_string();
        if let Some(&id) = self.packages[pkg_id.0 as usize].symbols.get(&name) {
            return id;
        }
        // Check inherited packages
        let use_list = self.packages[pkg_id.0 as usize].use_list.clone();
        for used_pkg in use_list {
            if let Some(&id) = self.packages[used_pkg.0 as usize].exported.get(&name) {
                return id;
            }
        }

        let id = SymbolId(self.symbols.len() as u32);
        let is_keyword = pkg_id == self.keyword_pkg;
        let val = if is_keyword {
            Value::from_symbol_raw(id.0)
        } else {
            Value::UNBOUND
        };

        self.symbols.push(SymbolEntry {
            name: name.clone(),
            package: pkg_id,
            value: val,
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
        id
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

    pub fn symbol_count(&self) -> usize {
        self.symbols.len()
    }
}
