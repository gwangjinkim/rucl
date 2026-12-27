//! Native C shared-library dynamic FFI (`dlopen`/`dlsym`, native heap, C ABI trampoline).
//!
//! All `unsafe` dynamic linking, raw memory management, and `extern "C"` ABI calls
//! are isolated in this module inside `rucl-jit`; all other workspace crates remain
//! `#![forbid(unsafe_code)]`.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FfiType {
    Void,
    Int8,
    Uint8,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Int64,
    Uint64,
    Float,
    Double,
    Pointer,
    CString,
    Boolean,
}

impl FfiType {
    pub fn from_cffi_name(name: &str) -> Self {
        match name.trim().to_ascii_uppercase().as_str() {
            "VOID" | ":VOID" => Self::Void,
            "CHAR" | ":CHAR" | "INT8" | ":INT8" | "SIGNED-CHAR" | ":SIGNED-CHAR" => Self::Int8,
            "UCHAR" | ":UCHAR" | "UNSIGNED-CHAR" | ":UNSIGNED-CHAR" | "UINT8" | ":UINT8" => {
                Self::Uint8
            }
            "SHORT" | ":SHORT" | "INT16" | ":INT16" => Self::Int16,
            "USHORT" | ":USHORT" | "UNSIGNED-SHORT" | ":UNSIGNED-SHORT" | "UINT16" | ":UINT16" => {
                Self::Uint16
            }
            "INT" | ":INT" | "INT32" | ":INT32" => Self::Int32,
            "UINT" | ":UINT" | "UNSIGNED-INT" | ":UNSIGNED-INT" | "UINT32" | ":UINT32" => {
                Self::Uint32
            }
            "LONG" | ":LONG" | "LLONG" | ":LLONG" | "LONG-LONG" | ":LONG-LONG" | "INT64"
            | ":INT64" | "SSIZE" | ":SSIZE" | "INTPTR" | ":INTPTR" => Self::Int64,
            "ULONG" | ":ULONG" | "ULLONG" | ":ULLONG" | "UNSIGNED-LONG" | ":UNSIGNED-LONG"
            | "UINT64" | ":UINT64" | "SIZE" | ":SIZE" | "UINTPTR" | ":UINTPTR" => Self::Uint64,
            "FLOAT" | ":FLOAT" => Self::Float,
            "DOUBLE" | ":DOUBLE" | "DOUBLE-FLOAT" => Self::Double,
            "STRING" | ":STRING" => Self::CString,
            "BOOLEAN" | ":BOOLEAN" | "BOOL" | ":BOOL" => Self::Boolean,
            _ => Self::Pointer,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FfiVal {
    Void,
    Int(i64),
    UInt(u64),
    Float(f32),
    Double(f64),
    Ptr(u64),
    CStr(String),
    Bool(bool),
}

#[cfg(unix)]
unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
    fn dlerror() -> *const c_char;
}

#[cfg(unix)]
const RTLD_LAZY: c_int = 0x1;

#[cfg(target_os = "macos")]
const RTLD_GLOBAL: c_int = 0x8;
#[cfg(all(unix, not(target_os = "macos")))]
const RTLD_GLOBAL: c_int = 0x100;

#[cfg(target_os = "macos")]
const fn rtld_default() -> *mut c_void {
    (-2isize) as *mut c_void
}
#[cfg(all(unix, not(target_os = "macos")))]
const fn rtld_default() -> *mut c_void {
    std::ptr::null_mut()
}

#[cfg(unix)]
fn take_dlerror() -> String {
    let err = unsafe { dlerror() };
    if err.is_null() {
        "unknown dlopen/dlsym error".to_string()
    } else {
        unsafe { CStr::from_ptr(err) }
            .to_string_lossy()
            .into_owned()
    }
}

fn push_unique(out: &mut Vec<String>, s: String) {
    if !s.is_empty() && !out.iter().any(|x| x == &s) {
        out.push(s);
    }
}

fn library_candidates(name: &str) -> Vec<String> {
    let trimmed = name.trim().trim_start_matches(':');
    let mut cands = Vec::new();
    push_unique(&mut cands, trimmed.to_string());

    let lower = trimmed.to_ascii_lowercase();
    let stem = lower
        .strip_prefix("lib")
        .unwrap_or(&lower)
        .trim_end_matches(".dylib")
        .trim_end_matches(".so");

    if cfg!(target_os = "macos") {
        if matches!(stem, "c" | "m" | "system" | "system.b") {
            push_unique(&mut cands, "/usr/lib/libSystem.B.dylib".to_string());
            push_unique(&mut cands, "libSystem.B.dylib".to_string());
        }
        let dylib_names = [
            format!("{trimmed}.dylib"),
            format!("lib{stem}.dylib"),
            format!("{lower}.dylib"),
        ];
        for d in &dylib_names {
            push_unique(&mut cands, d.clone());
            push_unique(&mut cands, format!("/usr/lib/{d}"));
            push_unique(&mut cands, format!("/opt/homebrew/lib/{d}"));
            push_unique(&mut cands, format!("/usr/local/lib/{d}"));
        }
    } else {
        match stem {
            "c" => push_unique(&mut cands, "libc.so.6".to_string()),
            "m" => push_unique(&mut cands, "libm.so.6".to_string()),
            "z" => {
                push_unique(&mut cands, "libz.so.1".to_string());
                push_unique(&mut cands, "libz.so".to_string());
            }
            "sqlite3" => {
                push_unique(&mut cands, "libsqlite3.so.0".to_string());
                push_unique(&mut cands, "libsqlite3.so".to_string());
            }
            _ => {}
        }
        push_unique(&mut cands, format!("{trimmed}.so"));
        push_unique(&mut cands, format!("lib{stem}.so"));
        push_unique(&mut cands, format!("lib{stem}.so.0"));
        push_unique(&mut cands, format!("lib{stem}.so.1"));
    }
    cands
}

/// Manages dynamically opened C shared libraries and tracked 8-byte-aligned native heap buffers.
pub struct NativeFfiState {
    handles: Vec<*mut c_void>,
    named_handles: HashMap<String, usize>,
    allocations: HashMap<u64, Layout>,
}

impl Default for NativeFfiState {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for NativeFfiState {
    fn drop(&mut self) {
        let mut allocs = std::mem::take(&mut self.allocations);
        for (addr, layout) in allocs.drain() {
            if addr != 0 {
                unsafe { dealloc(addr as *mut u8, layout) };
            }
        }
        #[cfg(unix)]
        {
            for h in self.handles.drain(..) {
                if !h.is_null() {
                    unsafe {
                        let _ = dlclose(h);
                    }
                }
            }
        }
    }
}

impl NativeFfiState {
    pub fn new() -> Self {
        Self {
            handles: Vec::new(),
            named_handles: HashMap::new(),
            allocations: HashMap::new(),
        }
    }

    /// Open a shared library via `dlopen(RTLD_LAZY | RTLD_GLOBAL)`, searching OS candidates.
    pub fn open_library(&mut self, name: &str) -> Result<u64, String> {
        let key = name.trim().to_ascii_uppercase();
        if key.is_empty() || key == "DEFAULT" || key == ":DEFAULT" || key == "RTLD_DEFAULT" {
            return Ok(0);
        }
        if let Some(&h) = self.named_handles.get(&key) {
            return Ok(h as u64);
        }
        #[cfg(unix)]
        {
            let mut last_err = String::new();
            for cand in library_candidates(name) {
                let Ok(cstr) = CString::new(cand.as_str()) else {
                    continue;
                };
                let _ = take_dlerror();
                let handle = unsafe { dlopen(cstr.as_ptr(), RTLD_LAZY | RTLD_GLOBAL) };
                if !handle.is_null() {
                    let h_u64 = handle as usize as u64;
                    self.handles.push(handle);
                    self.named_handles.insert(key, handle as usize);
                    return Ok(h_u64);
                }
                last_err = take_dlerror();
            }
            Err(format!("Failed to load foreign library '{name}': {last_err}"))
        }
        #[cfg(not(unix))]
        {
            let _ = name;
            Err("Dynamic dlopen is only supported on Unix targets".to_string())
        }
    }

    /// Look up a native symbol address across loaded libraries or `RTLD_DEFAULT`.
    pub fn find_symbol(&self, sym_name: &str, lib_name: Option<&str>) -> Result<u64, String> {
        #[cfg(unix)]
        {
            let cstr = CString::new(sym_name)
                .map_err(|_| format!("Invalid foreign symbol name: {sym_name}"))?;
            if let Some(lib) = lib_name {
                let key = lib.trim().to_ascii_uppercase();
                if let Some(&h_raw) = self.named_handles.get(&key) {
                    let ptr = unsafe { dlsym(h_raw as *mut c_void, cstr.as_ptr()) };
                    if !ptr.is_null() {
                        return Ok(ptr as usize as u64);
                    }
                }
            }
            for &h in self.handles.iter().rev() {
                let ptr = unsafe { dlsym(h, cstr.as_ptr()) };
                if !ptr.is_null() {
                    return Ok(ptr as usize as u64);
                }
            }
            let ptr = unsafe { dlsym(rtld_default(), cstr.as_ptr()) };
            if !ptr.is_null() {
                return Ok(ptr as usize as u64);
            }
            Err(format!("Foreign symbol not found: {sym_name}"))
        }
        #[cfg(not(unix))]
        {
            let _ = (sym_name, lib_name);
            Err("Dynamic dlsym is only supported on Unix targets".to_string())
        }
    }

    /// Allocate a zero-initialized, 8-byte aligned block in native process memory.
    pub fn alloc_raw(&mut self, bytes: usize) -> u64 {
        let len = bytes.max(1);
        let layout = Layout::from_size_align(len, 8).expect("valid native allocation layout");
        let ptr = unsafe { alloc_zeroed(layout) };
        assert!(!ptr.is_null(), "native foreign allocation failed");
        let addr = ptr as usize as u64;
        self.allocations.insert(addr, layout);
        addr
    }

    /// Free a previously `alloc_raw`-allocated native block.
    pub fn free_raw(&mut self, addr: u64) -> bool {
        if let Some(layout) = self.allocations.remove(&addr) {
            if addr != 0 {
                unsafe { dealloc(addr as *mut u8, layout) };
            }
            true
        } else {
            false
        }
    }

    fn find_range(&self, addr: u64, len: usize) -> Option<(u64, usize)> {
        let end = addr.checked_add(len as u64)?;
        for (&base, layout) in &self.allocations {
            let block_end = base.saturating_add(layout.size() as u64);
            if addr >= base && end <= block_end {
                return Some((base, layout.size()));
            }
        }
        None
    }

    /// Read `len` bytes from a tracked native allocation.
    pub fn read_bytes(&self, addr: u64, len: usize) -> Result<Vec<u8>, String> {
        if self.find_range(addr, len).is_some() {
            let slice = unsafe { std::slice::from_raw_parts(addr as *const u8, len) };
            Ok(slice.to_vec())
        } else {
            Err(format!("Invalid or out-of-bounds foreign memory read at 0x{addr:x}"))
        }
    }

    /// Write `data` into a tracked native allocation.
    pub fn write_bytes(&mut self, addr: u64, data: &[u8]) -> Result<(), String> {
        if self.find_range(addr, data.len()).is_some() {
            let slice = unsafe { std::slice::from_raw_parts_mut(addr as *mut u8, data.len()) };
            slice.copy_from_slice(data);
            Ok(())
        } else {
            Err(format!("Invalid or out-of-bounds foreign memory write at 0x{addr:x}"))
        }
    }

    /// Return byte length up to NUL inside a tracked allocation.
    pub fn tracked_c_strlen(&self, addr: u64) -> Option<usize> {
        for (&base, layout) in &self.allocations {
            let end = base.saturating_add(layout.size() as u64);
            if addr >= base && addr < end {
                let off = (addr - base) as usize;
                let rem = layout.size() - off;
                let slice = unsafe { std::slice::from_raw_parts(addr as *const u8, rem) };
                return Some(slice.iter().position(|&b| b == 0).unwrap_or(rem));
            }
        }
        None
    }

    /// Read a NUL-terminated C string from either a tracked buffer or a C-returned `const char*`.
    pub fn read_c_string(&self, addr: u64) -> Result<String, String> {
        for (&base, layout) in &self.allocations {
            let end = base.saturating_add(layout.size() as u64);
            if addr >= base && addr < end {
                let off = (addr - base) as usize;
                let rem = layout.size() - off;
                let slice = unsafe { std::slice::from_raw_parts(addr as *const u8, rem) };
                let nul = slice.iter().position(|&b| b == 0).unwrap_or(rem);
                return Ok(String::from_utf8_lossy(&slice[..nul]).into_owned());
            }
        }
        if addr == 0 {
            return Err("Invalid null foreign string pointer".to_string());
        }
        let cstr = unsafe { CStr::from_ptr(addr as *const c_char) };
        Ok(cstr.to_string_lossy().into_owned())
    }

    /// Look up `sym_name` (in `lib_name` or any loaded library / `RTLD_DEFAULT`) and call it safely.
    pub fn call_by_name(
        &self,
        sym_name: &str,
        lib_name: Option<&str>,
        args: &[(FfiType, FfiVal)],
        ret_ty: FfiType,
    ) -> Result<FfiVal, String> {
        let ptr = self.find_symbol(sym_name, lib_name)?;
        unsafe { call_c_fn(ptr, args, ret_ty) }
    }
}

fn ffi_arg_to_u64(
    ty: FfiType,
    val: &FfiVal,
    cstrings: &mut Vec<CString>,
) -> Result<u64, String> {
    match ty {
        FfiType::CString => match val {
            FfiVal::CStr(s) => {
                let c = CString::new(s.as_str())
                    .map_err(|_| "NUL byte inside foreign string argument".to_string())?;
                let ptr = c.as_ptr() as usize as u64;
                cstrings.push(c);
                Ok(ptr)
            }
            FfiVal::Ptr(p) => Ok(*p),
            FfiVal::Int(n) => Ok(*n as u64),
            FfiVal::UInt(u) => Ok(*u),
            _ => Err("Expected string or pointer for :string CFFI argument".to_string()),
        },
        FfiType::Pointer => match val {
            FfiVal::Ptr(p) => Ok(*p),
            FfiVal::Int(n) => Ok(*n as u64),
            FfiVal::UInt(u) => Ok(*u),
            FfiVal::CStr(s) => {
                let c = CString::new(s.as_str())
                    .map_err(|_| "NUL byte inside foreign string pointer".to_string())?;
                let ptr = c.as_ptr() as usize as u64;
                cstrings.push(c);
                Ok(ptr)
            }
            _ => Err("Expected pointer address for :pointer CFFI argument".to_string()),
        },
        FfiType::Boolean => Ok(u64::from(match val {
            FfiVal::Bool(b) => *b,
            FfiVal::Int(n) => *n != 0,
            FfiVal::UInt(u) => *u != 0,
            FfiVal::Ptr(p) => *p != 0,
            _ => false,
        })),
        FfiType::Int8 => Ok(scalar_i64(val)? as i8 as i64 as u64),
        FfiType::Uint8 => Ok(u64::from(scalar_u64(val)? as u8)),
        FfiType::Int16 => Ok(scalar_i64(val)? as i16 as i64 as u64),
        FfiType::Uint16 => Ok(u64::from(scalar_u64(val)? as u16)),
        FfiType::Int32 => Ok(scalar_i64(val)? as i32 as i64 as u64),
        FfiType::Uint32 => Ok(u64::from(scalar_u64(val)? as u32)),
        FfiType::Int64 => Ok(scalar_i64(val)? as u64),
        FfiType::Uint64 => Ok(scalar_u64(val)?),
        FfiType::Float | FfiType::Double | FfiType::Void => Ok(0),
    }
}

fn scalar_i64(val: &FfiVal) -> Result<i64, String> {
    match val {
        FfiVal::Int(n) => Ok(*n),
        FfiVal::UInt(u) => Ok(*u as i64),
        FfiVal::Ptr(p) => Ok(*p as i64),
        FfiVal::Float(f) => Ok(*f as i64),
        FfiVal::Double(d) => Ok(*d as i64),
        FfiVal::Bool(b) => Ok(i64::from(*b)),
        _ => Err("Expected integer value for CFFI argument".to_string()),
    }
}

fn scalar_u64(val: &FfiVal) -> Result<u64, String> {
    match val {
        FfiVal::UInt(u) => Ok(*u),
        FfiVal::Int(n) => Ok(*n as u64),
        FfiVal::Ptr(p) => Ok(*p),
        FfiVal::Float(f) => Ok(*f as u64),
        FfiVal::Double(d) => Ok(*d as u64),
        FfiVal::Bool(b) => Ok(u64::from(*b)),
        _ => Err("Expected unsigned integer value for CFFI argument".to_string()),
    }
}

fn scalar_f64(val: &FfiVal) -> Result<f64, String> {
    match val {
        FfiVal::Double(d) => Ok(*d),
        FfiVal::Float(f) => Ok(f64::from(*f)),
        FfiVal::Int(n) => Ok(*n as f64),
        FfiVal::UInt(u) => Ok(*u as f64),
        _ => Err("Expected floating-point value for CFFI argument".to_string()),
    }
}

macro_rules! dispatch_c_ret_sigs {
    ($raw:expr, $ret_ty:expr, [$($gp_e:expr),+], [$($fp_e:expr),+], [$($gp_t:ty),+], [$($fp_t:ty),+]) => {{
        match $ret_ty {
            FfiType::Void => {
                type F = extern "C" fn($($gp_t),+, $($fp_t),+) -> ();
                let f: F = unsafe { std::mem::transmute($raw) };
                f($($gp_e),+, $($fp_e),+);
                FfiVal::Void
            }
            FfiType::Int8 => {
                type F = extern "C" fn($($gp_t),+, $($fp_t),+) -> i8;
                let f: F = unsafe { std::mem::transmute($raw) };
                FfiVal::Int(i64::from(f($($gp_e),+, $($fp_e),+)))
            }
            FfiType::Uint8 => {
                type F = extern "C" fn($($gp_t),+, $($fp_t),+) -> u8;
                let f: F = unsafe { std::mem::transmute($raw) };
                FfiVal::UInt(u64::from(f($($gp_e),+, $($fp_e),+)))
            }
            FfiType::Int16 => {
                type F = extern "C" fn($($gp_t),+, $($fp_t),+) -> i16;
                let f: F = unsafe { std::mem::transmute($raw) };
                FfiVal::Int(i64::from(f($($gp_e),+, $($fp_e),+)))
            }
            FfiType::Uint16 => {
                type F = extern "C" fn($($gp_t),+, $($fp_t),+) -> u16;
                let f: F = unsafe { std::mem::transmute($raw) };
                FfiVal::UInt(u64::from(f($($gp_e),+, $($fp_e),+)))
            }
            FfiType::Int32 => {
                type F = extern "C" fn($($gp_t),+, $($fp_t),+) -> i32;
                let f: F = unsafe { std::mem::transmute($raw) };
                FfiVal::Int(i64::from(f($($gp_e),+, $($fp_e),+)))
            }
            FfiType::Uint32 => {
                type F = extern "C" fn($($gp_t),+, $($fp_t),+) -> u32;
                let f: F = unsafe { std::mem::transmute($raw) };
                FfiVal::UInt(u64::from(f($($gp_e),+, $($fp_e),+)))
            }
            FfiType::Int64 => {
                type F = extern "C" fn($($gp_t),+, $($fp_t),+) -> i64;
                let f: F = unsafe { std::mem::transmute($raw) };
                FfiVal::Int(f($($gp_e),+, $($fp_e),+))
            }
            FfiType::Uint64 => {
                type F = extern "C" fn($($gp_t),+, $($fp_t),+) -> u64;
                let f: F = unsafe { std::mem::transmute($raw) };
                FfiVal::UInt(f($($gp_e),+, $($fp_e),+))
            }
            FfiType::Float => {
                type F = extern "C" fn($($gp_t),+, $($fp_t),+) -> f32;
                let f: F = unsafe { std::mem::transmute($raw) };
                FfiVal::Float(f($($gp_e),+, $($fp_e),+))
            }
            FfiType::Double => {
                type F = extern "C" fn($($gp_t),+, $($fp_t),+) -> f64;
                let f: F = unsafe { std::mem::transmute($raw) };
                FfiVal::Double(f($($gp_e),+, $($fp_e),+))
            }
            FfiType::Pointer => {
                type F = extern "C" fn($($gp_t),+, $($fp_t),+) -> *const c_void;
                let f: F = unsafe { std::mem::transmute($raw) };
                let p = f($($gp_e),+, $($fp_e),+);
                FfiVal::Ptr(p as usize as u64)
            }
            FfiType::CString => {
                type F = extern "C" fn($($gp_t),+, $($fp_t),+) -> *const c_char;
                let f: F = unsafe { std::mem::transmute($raw) };
                let p = f($($gp_e),+, $($fp_e),+);
                if p.is_null() {
                    FfiVal::Ptr(0)
                } else {
                    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
                    FfiVal::CStr(s)
                }
            }
            FfiType::Boolean => {
                type F = extern "C" fn($($gp_t),+, $($fp_t),+) -> c_int;
                let f: F = unsafe { std::mem::transmute($raw) };
                FfiVal::Bool(f($($gp_e),+, $($fp_e),+) != 0)
            }
        }
    }};
}

macro_rules! dispatch_c_ret {
    ($fn_ptr:expr, $gp:expr, $gp_len:expr, $fp:expr, $fp_len:expr, $ret_ty:expr, $ft:ty) => {{
        let raw = $fn_ptr as *const ();
        match ($gp_len > 8, $fp_len > 8) {
            (false, false) => dispatch_c_ret_sigs!(
                raw,
                $ret_ty,
                [$gp[0], $gp[1], $gp[2], $gp[3], $gp[4], $gp[5], $gp[6], $gp[7]],
                [$fp[0], $fp[1], $fp[2], $fp[3], $fp[4], $fp[5], $fp[6], $fp[7]],
                [u64, u64, u64, u64, u64, u64, u64, u64],
                [$ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft]
            ),
            (true, false) => dispatch_c_ret_sigs!(
                raw,
                $ret_ty,
                [
                    $gp[0], $gp[1], $gp[2], $gp[3], $gp[4], $gp[5], $gp[6], $gp[7],
                    $gp[8], $gp[9], $gp[10], $gp[11], $gp[12], $gp[13], $gp[14], $gp[15]
                ],
                [$fp[0], $fp[1], $fp[2], $fp[3], $fp[4], $fp[5], $fp[6], $fp[7]],
                [u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64],
                [$ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft]
            ),
            (false, true) => dispatch_c_ret_sigs!(
                raw,
                $ret_ty,
                [$gp[0], $gp[1], $gp[2], $gp[3], $gp[4], $gp[5], $gp[6], $gp[7]],
                [
                    $fp[0], $fp[1], $fp[2], $fp[3], $fp[4], $fp[5], $fp[6], $fp[7],
                    $fp[8], $fp[9], $fp[10], $fp[11], $fp[12], $fp[13], $fp[14], $fp[15]
                ],
                [u64, u64, u64, u64, u64, u64, u64, u64],
                [$ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft]
            ),
            (true, true) => dispatch_c_ret_sigs!(
                raw,
                $ret_ty,
                [
                    $gp[0], $gp[1], $gp[2], $gp[3], $gp[4], $gp[5], $gp[6], $gp[7],
                    $gp[8], $gp[9], $gp[10], $gp[11], $gp[12], $gp[13], $gp[14], $gp[15]
                ],
                [
                    $fp[0], $fp[1], $fp[2], $fp[3], $fp[4], $fp[5], $fp[6], $fp[7],
                    $fp[8], $fp[9], $fp[10], $fp[11], $fp[12], $fp[13], $fp[14], $fp[15]
                ],
                [u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64],
                [$ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft, $ft]
            ),
        }
    }};
}

/// Invoke a native C ABI function pointer supporting up to 16 integer/pointer arguments
/// and up to 16 floating-point arguments (register banks + stack spill) on AAPCS64 and SysV x86-64.
///
/// # Safety
/// The caller must supply a valid C function address matching the argument and return types.
pub unsafe fn call_c_fn(
    fn_ptr: u64,
    args: &[(FfiType, FfiVal)],
    ret_ty: FfiType,
) -> Result<FfiVal, String> {
    if fn_ptr == 0 {
        return Err("Cannot call null foreign function pointer".to_string());
    }
    let mut gp = [0_u64; 16];
    let mut gp_len = 0usize;
    let mut fp_f64 = [0.0_f64; 16];
    let mut fp_f32 = [0.0_f32; 16];
    let mut fp_len = 0usize;
    let mut any_f32 = false;
    let mut any_f64 = false;
    let mut cstrings: Vec<CString> = Vec::new();

    for (ty, val) in args {
        match ty {
            FfiType::Float => {
                if fp_len >= 16 {
                    return Err("Too many floating-point CFFI arguments (max 16)".to_string());
                }
                any_f32 = true;
                let f = scalar_f64(val)? as f32;
                fp_f32[fp_len] = f;
                fp_f64[fp_len] = f64::from(f);
                fp_len += 1;
            }
            FfiType::Double => {
                if fp_len >= 16 {
                    return Err("Too many floating-point CFFI arguments (max 16)".to_string());
                }
                any_f64 = true;
                let d = scalar_f64(val)?;
                fp_f64[fp_len] = d;
                fp_f32[fp_len] = d as f32;
                fp_len += 1;
            }
            FfiType::Void => {}
            _ => {
                if gp_len >= 16 {
                    return Err("Too many integer/pointer CFFI arguments (max 16)".to_string());
                }
                gp[gp_len] = ffi_arg_to_u64(*ty, val, &mut cstrings)?;
                gp_len += 1;
            }
        }
    }

    if any_f32 && !any_f64 {
        Ok(dispatch_c_ret!(fn_ptr, gp, gp_len, fp_f32, fp_len, ret_ty, f32))
    } else {
        Ok(dispatch_c_ret!(fn_ptr, gp, gp_len, fp_f64, fp_len, ret_ty, f64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_ffi_dlopen_dlsym_and_heap_roundtrip() {
        let mut st = NativeFfiState::new();
        let addr = st.alloc_raw(16);
        assert_ne!(addr, 0);
        st.write_bytes(addr, b"hello\0").unwrap();
        assert_eq!(st.read_c_string(addr).unwrap(), "hello");
        assert!(st.free_raw(addr));

        #[cfg(unix)]
        {
            st.open_library("libc").unwrap();
            let atoi_ptr = st.find_symbol("atoi", None).unwrap();
            let out = unsafe {
                call_c_fn(
                    atoi_ptr,
                    &[(FfiType::CString, FfiVal::CStr("42".to_string()))],
                    FfiType::Int32,
                )
            }
            .unwrap();
            assert_eq!(out, FfiVal::Int(42));

            let hypot_ptr = st.find_symbol("hypot", None).unwrap();
            let dist = unsafe {
                call_c_fn(
                    hypot_ptr,
                    &[
                        (FfiType::Double, FfiVal::Double(3.0)),
                        (FfiType::Double, FfiVal::Double(4.0)),
                    ],
                    FfiType::Double,
                )
            }
            .unwrap();
            assert_eq!(dist, FfiVal::Double(5.0));
        }

        extern "C" fn sum8_gp(a0: i64, a1: i64, a2: i64, a3: i64, a4: i64, a5: i64, a6: i64, a7: i64) -> i64 {
            a0 + a1 + a2 + a3 + a4 + a5 + a6 + a7
        }
        extern "C" fn sum8_fp(a0: f64, a1: f64, a2: f64, a3: f64, a4: f64, a5: f64, a6: f64, a7: f64) -> f64 {
            a0 + a1 + a2 + a3 + a4 + a5 + a6 + a7
        }
        let gp_args: Vec<(FfiType, FfiVal)> = (1..=8)
            .map(|i| (FfiType::Int64, FfiVal::Int(i)))
            .collect();
        let gp_sum = unsafe { call_c_fn(sum8_gp as *const () as usize as u64, &gp_args, FfiType::Int64) }.unwrap();
        assert_eq!(gp_sum, FfiVal::Int(36));

        let fp_args: Vec<(FfiType, FfiVal)> = (1..=8)
            .map(|i| (FfiType::Double, FfiVal::Double(i as f64 * 0.5)))
            .collect();
        let fp_sum = unsafe { call_c_fn(sum8_fp as *const () as usize as u64, &fp_args, FfiType::Double) }.unwrap();
        assert_eq!(fp_sum, FfiVal::Double(18.0));

        extern "C" fn sum12_gp(
            a0: i64, a1: i64, a2: i64, a3: i64, a4: i64, a5: i64,
            a6: i64, a7: i64, a8: i64, a9: i64, a10: i64, a11: i64,
        ) -> i64 {
            a0 + a1 + a2 + a3 + a4 + a5 + a6 + a7 + a8 + a9 + a10 + a11
        }
        extern "C" fn sum12_fp(
            a0: f64, a1: f64, a2: f64, a3: f64, a4: f64, a5: f64,
            a6: f64, a7: f64, a8: f64, a9: f64, a10: f64, a11: f64,
        ) -> f64 {
            a0 + a1 + a2 + a3 + a4 + a5 + a6 + a7 + a8 + a9 + a10 + a11
        }
        let gp12_args: Vec<(FfiType, FfiVal)> = (1..=12)
            .map(|i| (FfiType::Int64, FfiVal::Int(i)))
            .collect();
        let gp12_sum = unsafe { call_c_fn(sum12_gp as *const () as usize as u64, &gp12_args, FfiType::Int64) }.unwrap();
        assert_eq!(gp12_sum, FfiVal::Int(78));

        let fp12_args: Vec<(FfiType, FfiVal)> = (1..=12)
            .map(|i| (FfiType::Double, FfiVal::Double(i as f64 * 0.5)))
            .collect();
        let fp12_sum = unsafe { call_c_fn(sum12_fp as *const () as usize as u64, &fp12_args, FfiType::Double) }.unwrap();
        assert_eq!(fp12_sum, FfiVal::Double(39.0));
    }
}
