//! OS Integration (`#![forbid(unsafe_code)]`):
//! - `SB-EXT:RUN-PROGRAM` & `UIOP:RUN-PROGRAM` (`std::process::Command`)
//! - `SB-POSIX` filesystem, stat, symlink, opendir/readdir, & `SYSCALL-ERROR`
//! - `SB-BSD-SOCKETS` TCP/UDP sockets (`std::net`) & `SB-SYS:FD-STREAM`
//! - `SB-GRAY` Fundamental Gray Streams (`CL:STREAM` CLOS subclasses & `STREAM-*` generics)

use crate::{ClassMeta, ControlSignal, LexicalEnv, SpecializedVector, SymbolId, Value, Vm};
use rucl_core::ClassId;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};

/// Stream backing implementation for `SB-SYS:FD-STREAM`.
pub(crate) enum FdBackend {
    Memory { buf: Vec<u8>, pos: usize },
    PipeOut(BufReader<ChildStdout>),
    PipeErr(BufReader<ChildStderr>),
    PipeIn(ChildStdin),
    Tcp(TcpStream),
    Closed,
}

/// Direction of an `SB-SYS:FD-STREAM`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum FdDirection {
    Input,
    Output,
    Bidirectional,
}

impl FdDirection {
    fn from_flags(readable: bool, writable: bool) -> Self {
        match (readable, writable) {
            (true, true) => Self::Bidirectional,
            (false, true) => Self::Output,
            _ => Self::Input,
        }
    }

    #[inline]
    fn is_readable(self) -> bool {
        matches!(self, Self::Input | Self::Bidirectional)
    }

    #[inline]
    fn is_writable(self) -> bool {
        matches!(self, Self::Output | Self::Bidirectional)
    }
}

/// Safe-Rust file/pipe/socket descriptor stream state.
pub(crate) struct OsFdStream {
    pub backend: FdBackend,
    pub unread_bytes: Vec<u8>,
    pub direction: FdDirection,
    pub binary: bool,
    pub at_line_start: bool,
    pub closed: bool,
}

impl OsFdStream {
    pub fn read_byte(&mut self) -> Result<Option<u8>, String> {
        if let Some(b) = self.unread_bytes.pop() {
            return Ok(Some(b));
        }
        match &mut self.backend {
            FdBackend::Memory { buf, pos } => {
                if *pos < buf.len() {
                    let b = buf[*pos];
                    *pos += 1;
                    Ok(Some(b))
                } else {
                    Ok(None)
                }
            }
            FdBackend::PipeOut(r) => {
                let mut b = [0u8; 1];
                match r.read(&mut b) {
                    Ok(0) => Ok(None),
                    Ok(_) => Ok(Some(b[0])),
                    Err(e) => Err(e.to_string()),
                }
            }
            FdBackend::PipeErr(r) => {
                let mut b = [0u8; 1];
                match r.read(&mut b) {
                    Ok(0) => Ok(None),
                    Ok(_) => Ok(Some(b[0])),
                    Err(e) => Err(e.to_string()),
                }
            }
            FdBackend::Tcp(s) => {
                let mut b = [0u8; 1];
                match s.read(&mut b) {
                    Ok(0) => Ok(None),
                    Ok(_) => Ok(Some(b[0])),
                    Err(e) => Err(e.to_string()),
                }
            }
            FdBackend::PipeIn(_) | FdBackend::Closed => Ok(None),
        }
    }

    pub fn read_char(&mut self) -> Result<Option<char>, String> {
        let Some(first) = self.read_byte()? else {
            return Ok(None);
        };
        if first < 0x80 {
            return Ok(Some(first as char));
        }
        let width = if (first & 0b1110_0000) == 0b1100_0000 {
            2
        } else if (first & 0b1111_0000) == 0b1110_0000 {
            3
        } else {
            4
        };
        let mut bytes = vec![first];
        for _ in 1..width {
            if let Some(b) = self.read_byte()? {
                bytes.push(b);
            } else {
                break;
            }
        }
        let s = String::from_utf8_lossy(&bytes);
        Ok(s.chars().next())
    }

    pub fn unread_char(&mut self, ch: char) {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        for &b in s.as_bytes().iter().rev() {
            self.unread_bytes.push(b);
        }
    }

    pub fn read_line(&mut self) -> Result<Option<(String, bool)>, String> {
        let mut bytes = Vec::new();
        let mut saw_nl = false;
        while let Some(b) = self.read_byte()? {
            if b == b'\n' {
                saw_nl = true;
                break;
            }
            bytes.push(b);
        }
        if !saw_nl && bytes.is_empty() {
            return Ok(None);
        }
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        let s = String::from_utf8_lossy(&bytes).into_owned();
        Ok(Some((s, !saw_nl)))
    }

    pub fn listen(&mut self) -> bool {
        if !self.unread_bytes.is_empty() {
            return true;
        }
        match &mut self.backend {
            FdBackend::Memory { buf, pos } => *pos < buf.len(),
            FdBackend::PipeOut(r) => r.fill_buf().is_ok_and(|b| !b.is_empty()),
            FdBackend::PipeErr(r) => r.fill_buf().is_ok_and(|b| !b.is_empty()),
            FdBackend::Tcp(_) => true,
            FdBackend::PipeIn(_) | FdBackend::Closed => false,
        }
    }

    pub fn write_bytes(&mut self, data: &[u8]) -> Result<(), String> {
        if let Some(&last) = data.last() {
            self.at_line_start = last == b'\n';
        }
        match &mut self.backend {
            FdBackend::Memory { buf, .. } => {
                buf.extend_from_slice(data);
                Ok(())
            }
            FdBackend::PipeIn(w) => w.write_all(data).map_err(|e| e.to_string()),
            FdBackend::Tcp(s) => s.write_all(data).map_err(|e| e.to_string()),
            FdBackend::PipeOut(_) | FdBackend::PipeErr(_) | FdBackend::Closed => {
                Err("Stream is not writable".to_string())
            }
        }
    }

    pub fn flush(&mut self) -> Result<(), String> {
        match &mut self.backend {
            FdBackend::PipeIn(w) => w.flush().map_err(|e| e.to_string()),
            FdBackend::Tcp(s) => s.flush().map_err(|e| e.to_string()),
            _ => Ok(()),
        }
    }

    pub fn close(&mut self) {
        self.closed = true;
        self.backend = FdBackend::Closed;
    }
}

pub(crate) struct OsProcessEntry {
    pub pid: u32,
    pub child: Option<Child>,
    pub exit_code: Option<i32>,
    pub stdin_stream: Value,
    pub stdout_stream: Value,
    pub stderr_stream: Value,
}

pub(crate) enum SocketKind {
    UnboundTcp,
    UnboundUdp,
    TcpListener(TcpListener),
    TcpStream(TcpStream),
    Udp(UdpSocket),
    Closed,
}

pub(crate) struct OsSocketEntry {
    pub kind: SocketKind,
    pub reuse_addr: bool,
    pub non_blocking: bool,
}

/// Non-`Clone` OS handles wrapped in `Rc<RefCell<_>>` so `Vm: Clone` & `VmSnapshot` stay cheap.
#[derive(Default)]
pub(crate) struct OsRuntimeState {
    pub next_id: u64,
    pub processes: HashMap<u64, OsProcessEntry>,
    pub sockets: HashMap<u64, OsSocketEntry>,
    pub fd_streams: HashMap<u64, OsFdStream>,
    pub dir_handles: HashMap<u64, Vec<String>>,
}

impl OsRuntimeState {
    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }
}

/// Cached `ClassId`s for OS/Gray stream & socket types so dispatch stays zero-alloc.
#[derive(Clone, Debug)]
pub(crate) struct OsCompatIds {
    pub fd_stream: ClassId,
    pub process: ClassId,
    pub stat: ClassId,
    pub socket: ClassId,
    pub inet_socket: ClassId,
    pub host_ent: ClassId,
    pub fundamental_stream: ClassId,
    pub fundamental_input: ClassId,
    pub fundamental_output: ClassId,
    pub syscall_error: ClassId,
    pub socket_error: ClassId,
}

impl Default for OsCompatIds {
    fn default() -> Self {
        let z = ClassId(0);
        Self {
            fd_stream: z,
            process: z,
            stat: z,
            socket: z,
            inet_socket: z,
            host_ent: z,
            fundamental_stream: z,
            fundamental_input: z,
            fundamental_output: z,
            syscall_error: z,
            socket_error: z,
        }
    }
}

fn register_subclass(
    vm: &mut Vm,
    pkg_name: &str,
    name: &str,
    parent_cids: &[ClassId],
    slots: &[&str],
) -> ClassId {
    let pkg = vm
        .heap
        .symbols
        .find_package(pkg_name)
        .unwrap_or(vm.heap.symbols.cl_pkg);
    let sym = vm.heap.symbols.intern_in(pkg, name);
    vm.heap.symbols.export(pkg, sym);

    let cid = ClassId(vm.classes.len() as u32);
    let mut cpl = vec![cid];
    for &pc in parent_cids {
        for &anc in &vm.classes[pc.0 as usize].cpl {
            if !cpl.contains(&anc) {
                cpl.push(anc);
            }
        }
    }

    let mut slot_defs = Vec::with_capacity(slots.len());
    let mut slot_initargs = Vec::with_capacity(slots.len());
    let mut slot_owners = Vec::with_capacity(slots.len());
    let mut slot_initfuncs = Vec::with_capacity(slots.len());
    let mut struct_inits = Vec::with_capacity(slots.len());
    let mut ro_slots = Vec::with_capacity(slots.len());

    for &sname in slots {
        let s_sym = vm.heap.symbols.intern_in(pkg, sname);
        vm.heap.symbols.export(pkg, s_sym);
        let kw_raw = vm.heap.symbols.intern(&format!(":{sname}")).as_symbol_raw().unwrap();
        let kw = SymbolId(kw_raw);
        slot_defs.push((s_sym, Some(kw), Value::NIL));
        slot_initargs.push(vec![kw]);
        slot_owners.push(None);
        slot_initfuncs.push(None);
        struct_inits.push(Value::NIL);
        ro_slots.push(false);
    }

    vm.classes.push(ClassMeta {
        id: cid,
        name: sym,
        class_object: Value::NIL,
        cpl,
        slots: slot_defs,
        slot_initargs,
        slot_class_owner: slot_owners,
        class_slot_values: HashMap::new(),
        slot_initfuncs,
        struct_initforms: struct_inits,
        read_only_slots: ro_slots,
        default_initargs: Vec::new(),
    });
    vm.class_by_name.insert(sym, cid);
    let std_cls_cid = vm
        .heap
        .symbols
        .find_in(vm.heap.symbols.cl_pkg, "STANDARD-CLASS")
        .and_then(|s| vm.class_by_name.get(&s).copied())
        .unwrap_or(ClassId(0));
    let cls_obj = vm
        .heap
        .alloc_instance(std_cls_cid, vec![Value::from_symbol_raw(sym.0)]);
    vm.classes[cid.0 as usize].class_object = cls_obj;
    vm.class_id_by_object
        .insert(cls_obj.as_instance().unwrap().1, cid);
    cid
}

impl Vm {
    fn os_handle_of(&self, val: Value, expected_cid: ClassId) -> Option<u64> {
        let (cid, _) = self.instance_class_and_idx(val)?;
        if cid != expected_cid && !self.classes[cid.0 as usize].cpl.contains(&expected_cid) {
            return None;
        }
        self.heap
            .instance_slot(val, 0)
            .and_then(Value::as_fixnum)
            .filter(|&n| n >= 0)
            .map(|n| n as u64)
    }

    #[inline]
    pub(crate) fn is_fd_stream(&self, v: Value) -> bool {
        v.as_instance()
            .is_some_and(|(cid, _)| cid == self.os_ids.fd_stream)
    }

    #[inline]
    pub(crate) fn fd_stream_id(&self, v: Value) -> Option<u64> {
        if let Some((cid, _)) = v.as_instance()
            && cid == self.os_ids.fd_stream
        {
            return self
                .heap
                .instance_slot(v, 0)
                .and_then(Value::as_fixnum)
                .map(|n| n as u64);
        }
        None
    }

    #[inline]
    pub(crate) fn is_gray_stream(&self, v: Value) -> bool {
        if let Some((cid, _)) = self.instance_class_and_idx(v) {
            let fund = self.os_ids.fundamental_stream;
            return cid == fund || self.classes[cid.0 as usize].cpl.contains(&fund);
        }
        false
    }

    #[inline]
    pub(crate) fn is_gray_input_stream(&self, v: Value) -> bool {
        if let Some((cid, _)) = self.instance_class_and_idx(v) {
            let inp = self.os_ids.fundamental_input;
            return cid == inp || self.classes[cid.0 as usize].cpl.contains(&inp);
        }
        false
    }

    #[inline]
    pub(crate) fn is_gray_output_stream(&self, v: Value) -> bool {
        if let Some((cid, _)) = self.instance_class_and_idx(v) {
            let outp = self.os_ids.fundamental_output;
            return cid == outp || self.classes[cid.0 as usize].cpl.contains(&outp);
        }
        false
    }

    #[inline]
    pub(crate) fn is_fd_input_stream(&self, v: Value) -> bool {
        self.fd_stream_id(v).is_some_and(|id| {
            self.os_state
                .borrow()
                .fd_streams
                .get(&id)
                .is_some_and(|s| s.direction.is_readable())
        })
    }

    #[inline]
    pub(crate) fn is_fd_output_stream(&self, v: Value) -> bool {
        self.fd_stream_id(v).is_some_and(|id| {
            self.os_state
                .borrow()
                .fd_streams
                .get(&id)
                .is_some_and(|s| s.direction.is_writable())
        })
    }

    pub(crate) fn is_fd_stream_open(&self, v: Value) -> bool {
        self.fd_stream_id(v).is_some_and(|id| {
            self.os_state
                .borrow()
                .fd_streams
                .get(&id)
                .is_some_and(|s| !s.closed)
        })
    }

    pub(crate) fn is_fd_stream_at_line_start(&self, v: Value) -> bool {
        self.fd_stream_id(v).is_some_and(|id| {
            self.os_state
                .borrow()
                .fd_streams
                .get(&id)
                .is_some_and(|s| s.at_line_start)
        })
    }

    pub(crate) fn fd_stream_close(&self, v: Value) -> Option<bool> {
        let id = self.fd_stream_id(v)?;
        let mut st = self.os_state.borrow_mut();
        let entry = st.fd_streams.get_mut(&id)?;
        let was_open = !entry.closed;
        entry.close();
        Some(was_open)
    }

    pub(crate) fn fd_stream_write_str(&mut self, stream: Value, s: &str) -> Result<bool, ControlSignal> {
        let Some(id) = self.fd_stream_id(stream) else {
            return Ok(false);
        };
        let res = {
            let mut st = self.os_state.borrow_mut();
            let Some(fd) = st.fd_streams.get_mut(&id) else {
                return Err(self.make_error("STREAM-ERROR", "Invalid FD-STREAM", stream));
            };
            if fd.closed || !fd.direction.is_writable() {
                Err("Attempted write to closed or non-writable FD-STREAM".to_string())
            } else {
                fd.write_bytes(s.as_bytes())
            }
        };
        res.map_err(|m| self.make_error("STREAM-ERROR", &m, stream))?;
        Ok(true)
    }

    pub(crate) fn fd_stream_flush(&mut self, stream: Value) -> Result<bool, ControlSignal> {
        let Some(id) = self.fd_stream_id(stream) else {
            return Ok(false);
        };
        let res = {
            let mut st = self.os_state.borrow_mut();
            let Some(fd) = st.fd_streams.get_mut(&id) else {
                return Ok(true);
            };
            fd.flush()
        };
        res.map_err(|m| self.make_error("STREAM-ERROR", &m, stream))?;
        Ok(true)
    }

    pub(crate) fn fd_stream_read_char(&mut self, stream: Value) -> Result<Option<char>, ControlSignal> {
        let Some(id) = self.fd_stream_id(stream) else {
            return Ok(None);
        };
        let res = {
            let mut st = self.os_state.borrow_mut();
            let Some(fd) = st.fd_streams.get_mut(&id) else {
                return Err(self.make_error("STREAM-ERROR", "Invalid FD-STREAM", stream));
            };
            if fd.closed {
                return Err(self.make_error("STREAM-ERROR", "FD-STREAM is closed", stream));
            }
            fd.read_char()
        };
        res.map_err(|m| self.make_error("STREAM-ERROR", &m, stream))
    }

    pub(crate) fn fd_stream_unread_char(&mut self, stream: Value, ch: char) -> bool {
        let Some(id) = self.fd_stream_id(stream) else {
            return false;
        };
        if let Some(fd) = self.os_state.borrow_mut().fd_streams.get_mut(&id) {
            fd.unread_char(ch);
        }
        true
    }

    pub(crate) fn fd_stream_read_line(
        &mut self,
        stream: Value,
    ) -> Result<Option<(String, bool)>, ControlSignal> {
        let Some(id) = self.fd_stream_id(stream) else {
            return Ok(None);
        };
        let res = {
            let mut st = self.os_state.borrow_mut();
            let Some(fd) = st.fd_streams.get_mut(&id) else {
                return Err(self.make_error("STREAM-ERROR", "Invalid FD-STREAM", stream));
            };
            if fd.closed {
                return Err(self.make_error("STREAM-ERROR", "FD-STREAM is closed", stream));
            }
            fd.read_line()
        };
        res.map_err(|m| self.make_error("STREAM-ERROR", &m, stream))
    }

    pub(crate) fn fd_stream_read_byte(&mut self, stream: Value) -> Result<Option<u8>, ControlSignal> {
        let Some(id) = self.fd_stream_id(stream) else {
            return Ok(None);
        };
        let res = {
            let mut st = self.os_state.borrow_mut();
            let Some(fd) = st.fd_streams.get_mut(&id) else {
                return Err(self.make_error("STREAM-ERROR", "Invalid FD-STREAM", stream));
            };
            if fd.closed {
                return Err(self.make_error("STREAM-ERROR", "FD-STREAM is closed", stream));
            }
            fd.read_byte()
        };
        res.map_err(|m| self.make_error("STREAM-ERROR", &m, stream))
    }

    pub(crate) fn fd_stream_write_byte(&mut self, stream: Value, b: u8) -> Result<bool, ControlSignal> {
        let Some(id) = self.fd_stream_id(stream) else {
            return Ok(false);
        };
        let res = {
            let mut st = self.os_state.borrow_mut();
            let Some(fd) = st.fd_streams.get_mut(&id) else {
                return Err(self.make_error("STREAM-ERROR", "Invalid FD-STREAM", stream));
            };
            if fd.closed || !fd.direction.is_writable() {
                Err("Attempted write to closed or non-writable FD-STREAM".to_string())
            } else {
                fd.write_bytes(&[b])
            }
        };
        res.map_err(|m| self.make_error("STREAM-ERROR", &m, stream))?;
        Ok(true)
    }

    pub(crate) fn fd_stream_listen(&self, stream: Value) -> Option<bool> {
        let id = self.fd_stream_id(stream)?;
        Some(
            self.os_state
                .borrow_mut()
                .fd_streams
                .get_mut(&id)
                .is_some_and(OsFdStream::listen),
        )
    }

    fn call_gray_gf(&mut self, gf_name: &str, args: &[Value]) -> Result<Value, ControlSignal> {
        let Some(pkg) = self.heap.symbols.find_package("SB-GRAY") else {
            return Err(self.make_error("ERROR", "SB-GRAY package missing", Value::NIL));
        };
        let sym = self.heap.symbols.intern_in(pkg, gf_name);
        let mut env = LexicalEnv::new();
        self.apply_function(Value::from_symbol_raw(sym.0), args, &mut env)
    }

    pub(crate) fn gray_write_string(&mut self, stream: Value, s: &str) -> Result<(), ControlSignal> {
        let str_val = self.heap.alloc_str(s);
        let _ = self.call_gray_gf("STREAM-WRITE-STRING", &[stream, str_val])?;
        Ok(())
    }

    pub(crate) fn gray_fresh_line(&mut self, stream: Value) -> Result<bool, ControlSignal> {
        let v = self.call_gray_gf("STREAM-FRESH-LINE", &[stream])?;
        Ok(v.is_truthy())
    }

    pub(crate) fn gray_read_char(&mut self, stream: Value) -> Result<Option<char>, ControlSignal> {
        let v = self.call_gray_gf("STREAM-READ-CHAR", &[stream])?;
        if let Some(ch) = v.as_char() {
            Ok(Some(ch))
        } else {
            Ok(None)
        }
    }

    pub(crate) fn gray_read_char_no_hang(&mut self, stream: Value) -> Result<Option<char>, ControlSignal> {
        let v = self.call_gray_gf("STREAM-READ-CHAR-NO-HANG", &[stream])?;
        Ok(v.as_char())
    }

    pub(crate) fn gray_peek_char(
        &mut self,
        stream: Value,
        peek_type: Value,
    ) -> Result<Option<char>, ControlSignal> {
        if peek_type.is_nil() {
            let v = self.call_gray_gf("STREAM-PEEK-CHAR", &[stream])?;
            return Ok(v.as_char());
        }
        loop {
            let Some(ch) = self.gray_read_char(stream)? else {
                return Ok(None);
            };
            if peek_type == Value::T {
                if !ch.is_whitespace() {
                    self.gray_unread_char(stream, ch)?;
                    return Ok(Some(ch));
                }
            } else if let Some(target) = peek_type.as_char() {
                if ch == target {
                    self.gray_unread_char(stream, ch)?;
                    return Ok(Some(ch));
                }
            } else {
                self.gray_unread_char(stream, ch)?;
                return Ok(Some(ch));
            }
        }
    }

    pub(crate) fn gray_unread_char(&mut self, stream: Value, ch: char) -> Result<(), ControlSignal> {
        let _ = self.call_gray_gf("STREAM-UNREAD-CHAR", &[stream, Value::from_char(ch)])?;
        Ok(())
    }

    pub(crate) fn gray_listen(&mut self, stream: Value) -> Result<bool, ControlSignal> {
        let v = self.call_gray_gf("STREAM-LISTEN", &[stream])?;
        Ok(v.is_truthy())
    }

    pub(crate) fn gray_read_line(
        &mut self,
        stream: Value,
    ) -> Result<Option<(String, bool)>, ControlSignal> {
        let primary = self.call_gray_gf("STREAM-READ-LINE", &[stream])?;
        let eof_p = self.multiple_values.get(1).is_some_and(|v| !v.is_nil());
        if let Some(s) = self.heap.get_str(primary) {
            if s.is_empty() && eof_p {
                Ok(None)
            } else {
                Ok(Some((s, eof_p)))
            }
        } else {
            Ok(None)
        }
    }

    pub(crate) fn alloc_u8_vector(&mut self, bytes: Vec<u8>) -> Value {
        let idx = self.heap.vectors.alloc(SpecializedVector::U8(bytes));
        Value::from_vector(2, idx)
    }

    pub(crate) fn coerce_pathname_string(&self, val: Value) -> Result<String, ControlSignal> {
        if let Some(s) = self.heap.get_str(val) {
            return Ok(s);
        }
        if let Some(s) = self.pathname_to_namestring(val) {
            return Ok(s);
        }
        Err(self.make_error("TYPE-ERROR", "Expected pathname designator", val))
    }

    pub(crate) fn gray_read_byte(&mut self, stream: Value) -> Result<Option<i64>, ControlSignal> {
        let v = self.call_gray_gf("STREAM-READ-BYTE", &[stream])?;
        Ok(v.as_fixnum())
    }

    pub(crate) fn gray_write_byte(&mut self, stream: Value, byte: i64) -> Result<(), ControlSignal> {
        let _ = self.call_gray_gf("STREAM-WRITE-BYTE", &[stream, Value::from_fixnum(byte)])?;
        Ok(())
    }

    pub(crate) fn gray_force_output(&mut self, stream: Value) -> Result<(), ControlSignal> {
        let _ = self.call_gray_gf("STREAM-FORCE-OUTPUT", &[stream])?;
        Ok(())
    }

    pub(crate) fn gray_finish_output(&mut self, stream: Value) -> Result<(), ControlSignal> {
        let _ = self.call_gray_gf("STREAM-FINISH-OUTPUT", &[stream])?;
        Ok(())
    }

    pub(crate) fn gray_clear_input(&mut self, stream: Value) -> Result<(), ControlSignal> {
        let _ = self.call_gray_gf("STREAM-CLEAR-INPUT", &[stream])?;
        Ok(())
    }

    pub(crate) fn gray_clear_output(&mut self, stream: Value) -> Result<(), ControlSignal> {
        let _ = self.call_gray_gf("STREAM-CLEAR-OUTPUT", &[stream])?;
        Ok(())
    }

    fn alloc_fd_stream_instance(&mut self, backend: FdBackend, readable: bool, writable: bool, binary: bool) -> Value {
        let id = self.os_state.borrow_mut().alloc_id();
        self.os_state.borrow_mut().fd_streams.insert(
            id,
            OsFdStream {
                backend,
                unread_bytes: Vec::new(),
                direction: FdDirection::from_flags(readable, writable),
                binary,
                at_line_start: true,
                closed: false,
            },
        );
        self.heap
            .alloc_instance(self.os_ids.fd_stream, vec![Value::from_fixnum(id as i64)])
    }

    fn raise_posix_error_mut(&mut self, err: &std::io::Error, context: &str) -> ControlSignal {
        let errno = err.raw_os_error().unwrap_or(-1) as i64;
        let msg = format!("{context}: {err}");
        let msg_v = self.heap.alloc_str(&msg);
        let err_v = Value::from_fixnum(errno);
        let cid = self.os_ids.syscall_error;
        let inst = self.heap.alloc_instance(cid, vec![msg_v, err_v]);
        ControlSignal::Condition(crate::ConditionReport {
            condition_type: "SYSCALL-ERROR".to_string(),
            message: msg,
            form: String::new(),
            restarts: self.active_restarts.clone(),
            instance: inst,
            handlers_invoked: false,
            datum_raw: err_v.0,
        })
    }

    fn raise_socket_error_mut(&mut self, err: &std::io::Error, context: &str) -> ControlSignal {
        let errno = err.raw_os_error().unwrap_or(-1) as i64;
        let msg = format!("{context}: {err}");
        let msg_v = self.heap.alloc_str(&msg);
        let err_v = Value::from_fixnum(errno);
        let cid = self.os_ids.socket_error;
        let inst = self.heap.alloc_instance(cid, vec![msg_v, err_v]);
        ControlSignal::Condition(crate::ConditionReport {
            condition_type: "SOCKET-ERROR".to_string(),
            message: msg,
            form: String::new(),
            restarts: self.active_restarts.clone(),
            instance: inst,
            handlers_invoked: false,
            datum_raw: err_v.0,
        })
    }

    pub(crate) fn register_os_compat_packages(&mut self) {
        let cl_pkg = self.heap.symbols.cl_pkg;
        for pkg in ["SB-POSIX", "SB-GRAY"] {
            let _ = self.heap.symbols.make_package(pkg, &[], &[cl_pkg]);
        }

        let stream_cid = self
            .heap
            .symbols
            .find_in(cl_pkg, "STREAM")
            .and_then(|s| self.class_by_name.get(&s).copied())
            .unwrap_or(ClassId(0));
        let err_cid = self
            .heap
            .symbols
            .find_in(cl_pkg, "ERROR")
            .and_then(|s| self.class_by_name.get(&s).copied())
            .unwrap_or(ClassId(0));
        let std_obj_cid = self
            .heap
            .symbols
            .find_in(cl_pkg, "STANDARD-OBJECT")
            .and_then(|s| self.class_by_name.get(&s).copied())
            .unwrap_or(ClassId(0));
        let t_cid = self
            .heap
            .symbols
            .find_in(cl_pkg, "T")
            .and_then(|s| self.class_by_name.get(&s).copied())
            .unwrap_or(ClassId(0));

        // 1. OS Stream, Process, Stat, POSIX/Socket Condition Classes
        let fd_stream_cid =
            register_subclass(self, "SB-SYS", "FD-STREAM", &[stream_cid, std_obj_cid], &["HANDLE-ID"]);
        let process_cid =
            register_subclass(self, "SB-EXT", "PROCESS", &[std_obj_cid, t_cid], &["HANDLE-ID"]);
        let stat_cid = register_subclass(
            self,
            "SB-POSIX",
            "STAT",
            &[std_obj_cid, t_cid],
            &["MODE", "SIZE", "MTIME", "ATIME", "CTIME", "INO", "NLINK", "UID", "GID"],
        );
        let syscall_err_cid = register_subclass(
            self,
            "SB-POSIX",
            "SYSCALL-ERROR",
            &[err_cid],
            &["FORMAT-CONTROL", "ERRNO"],
        );
        let socket_err_cid = register_subclass(
            self,
            "SB-BSD-SOCKETS",
            "SOCKET-ERROR",
            &[err_cid],
            &["FORMAT-CONTROL", "ERRNO"],
        );
        let socket_cid = register_subclass(
            self,
            "SB-BSD-SOCKETS",
            "SOCKET",
            &[std_obj_cid, t_cid],
            &["HANDLE-ID", "TYPE", "PROTOCOL"],
        );
        let inet_socket_cid = register_subclass(
            self,
            "SB-BSD-SOCKETS",
            "INET-SOCKET",
            &[socket_cid],
            &["HANDLE-ID", "TYPE", "PROTOCOL"],
        );
        let _ = register_subclass(
            self,
            "SB-BSD-SOCKETS",
            "LOCAL-SOCKET",
            &[socket_cid],
            &["HANDLE-ID", "TYPE", "PROTOCOL"],
        );
        let host_ent_cid = register_subclass(
            self,
            "SB-BSD-SOCKETS",
            "HOST-ENT",
            &[std_obj_cid, t_cid],
            &["NAME", "ALIASES", "ADDRESS-TYPE", "ADDRESSES"],
        );

        // 2. Gray Streams Standard Class Hierarchy (`SB-GRAY`)
        let fund_stream = register_subclass(
            self,
            "SB-GRAY",
            "FUNDAMENTAL-STREAM",
            &[stream_cid, std_obj_cid],
            &[],
        );
        let fund_in = register_subclass(self, "SB-GRAY", "FUNDAMENTAL-INPUT-STREAM", &[fund_stream], &[]);
        let fund_out = register_subclass(self, "SB-GRAY", "FUNDAMENTAL-OUTPUT-STREAM", &[fund_stream], &[]);
        let fund_char = register_subclass(self, "SB-GRAY", "FUNDAMENTAL-CHARACTER-STREAM", &[fund_stream], &[]);
        let fund_bin = register_subclass(self, "SB-GRAY", "FUNDAMENTAL-BINARY-STREAM", &[fund_stream], &[]);
        let _ = register_subclass(
            self,
            "SB-GRAY",
            "FUNDAMENTAL-CHARACTER-INPUT-STREAM",
            &[fund_in, fund_char],
            &[],
        );
        let _ = register_subclass(
            self,
            "SB-GRAY",
            "FUNDAMENTAL-CHARACTER-OUTPUT-STREAM",
            &[fund_out, fund_char],
            &[],
        );
        let _ = register_subclass(
            self,
            "SB-GRAY",
            "FUNDAMENTAL-BINARY-INPUT-STREAM",
            &[fund_in, fund_bin],
            &[],
        );
        let _ = register_subclass(
            self,
            "SB-GRAY",
            "FUNDAMENTAL-BINARY-OUTPUT-STREAM",
            &[fund_out, fund_bin],
            &[],
        );

        self.os_ids = OsCompatIds {
            fd_stream: fd_stream_cid,
            process: process_cid,
            stat: stat_cid,
            socket: socket_cid,
            inet_socket: inet_socket_cid,
            host_ent: host_ent_cid,
            fundamental_stream: fund_stream,
            fundamental_input: fund_in,
            fundamental_output: fund_out,
            syscall_error: syscall_err_cid,
            socket_error: socket_err_cid,
        };

        self.register_sb_ext_and_uiop_os();
        self.register_sb_posix();
        self.register_sb_bsd_sockets();
        self.register_sb_gray();
    }

    fn register_sb_ext_and_uiop_os(&mut self) {
        if let Some(pkg) = self.heap.symbols.find_package("SB-EXT") {
            let argv_sym = self.heap.symbols.intern_in(pkg, "*POSIX-ARGV*");
            self.heap.symbols.export(pkg, argv_sym);
            let args: Vec<Value> = std::env::args()
                .map(|s| self.heap.alloc_str(&s))
                .collect();
            self.heap.symbols.get_mut(argv_sym).is_special = true;
            let list_val = self.heap.list(&args);
            self.heap.symbols.set_val(argv_sym, list_val);
        }

        self.def_builtin_in_pkg("UIOP", "COMMAND-LINE-ARGUMENTS", |vm, _| {
            let args: Vec<Value> = std::env::args()
                .skip(1)
                .map(|s| vm.heap.alloc_str(&s))
                .collect();
            Ok(vm.heap.list(&args))
        });

        let native_name_fn: crate::BuiltinFn = |vm, args| {
            let path = args
                .first()
                .map(|&v| vm.coerce_pathname_string(v))
                .transpose()?
                .unwrap_or_default();
            Ok(vm.heap.alloc_str(&path))
        };
        self.def_builtin_in_pkg("SB-EXT", "NATIVE-NAMESTRING", native_name_fn);
        self.def_builtin_in_pkg("UIOP", "NATIVE-NAMESTRING", native_name_fn);

        let parse_native_fn: crate::BuiltinFn = |vm, args| {
            let raw = args
                .first()
                .and_then(|&v| vm.heap.get_str(v))
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected namestring", Value::NIL))?;
            Ok(vm.parse_pathname_str(&raw))
        };
        self.def_builtin_in_pkg("SB-EXT", "PARSE-NATIVE-NAMESTRING", parse_native_fn);
        self.def_builtin_in_pkg("UIOP", "PARSE-NATIVE-NAMESTRING", parse_native_fn);

        self.def_builtin_in_pkg("SB-EXT", "STRING-TO-OCTETS", |vm, args| {
            let s = args
                .first()
                .and_then(|&v| vm.heap.get_str(v))
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected STRING", Value::NIL))?;
            let mut start = 0usize;
            let mut end_opt = None;
            let mut null_term = false;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "START" => start = pair[1].as_fixnum().unwrap_or(0).max(0) as usize,
                        "END" if !pair[1].is_nil() => {
                            end_opt = pair[1].as_fixnum().map(|n| n.max(0) as usize);
                        }
                        "NULL-TERMINATE" => null_term = pair[1].is_truthy(),
                        _ => {}
                    }
                }
            }
            let chars: Vec<char> = s.chars().collect();
            let s_idx = start.min(chars.len());
            let e_idx = end_opt.map_or(chars.len(), |e| e.min(chars.len())).max(s_idx);
            let sub: String = chars[s_idx..e_idx].iter().collect();
            let mut bytes = sub.into_bytes();
            if null_term {
                bytes.push(0);
            }
            Ok(vm.alloc_u8_vector(bytes))
        });

        self.def_builtin_in_pkg("SB-EXT", "OCTETS-TO-STRING", |vm, args| {
            let vec_val = args.first().copied().unwrap_or(Value::NIL);
            let mut start = 0usize;
            let mut end_opt = None;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "START" => start = pair[1].as_fixnum().unwrap_or(0).max(0) as usize,
                        "END" if !pair[1].is_nil() => {
                            end_opt = pair[1].as_fixnum().map(|n| n.max(0) as usize);
                        }
                        _ => {}
                    }
                }
            }
            let mut bytes = Vec::new();
            if let Some((_, v_idx)) = vec_val.as_vector() {
                match &vm.heap.vectors[v_idx as usize] {
                    SpecializedVector::U8(b) => bytes.extend_from_slice(b),
                    SpecializedVector::I32(b) => bytes.extend(b.iter().map(|&x| x as u8)),
                    SpecializedVector::General(vals) => {
                        for v in vals {
                            bytes.push(v.as_fixnum().unwrap_or(0) as u8);
                        }
                    }
                    _ => {}
                }
            } else if vec_val.is_list() {
                for v in vm.heap.list_to_vec(vec_val).unwrap_or_default() {
                    bytes.push(v.as_fixnum().unwrap_or(0) as u8);
                }
            } else {
                return Err(vm.make_error("TYPE-ERROR", "Expected octet vector or list", vec_val));
            }
            let s_idx = start.min(bytes.len());
            let e_idx = end_opt.map_or(bytes.len(), |e| e.min(bytes.len())).max(s_idx);
            let s = String::from_utf8_lossy(&bytes[s_idx..e_idx]).into_owned();
            Ok(vm.heap.alloc_str(&s))
        });

        self.def_builtin_in_pkg("SB-EXT", "RUN-PROGRAM", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "RUN-PROGRAM requires program name", Value::NIL));
            }
            let prog = vm.coerce_pathname_string(args[0])?;
            let argv_list = args.get(1).copied().unwrap_or(Value::NIL);
            let mut prog_args = Vec::new();
            if !argv_list.is_nil() {
                for v in vm.heap.list_to_vec(argv_list).map_err(|m| vm.make_error("TYPE-ERROR", &m, argv_list))? {
                    prog_args.push(vm.heap.princ(v));
                }
            }
            let mut wait = true;
            let mut output_kw = vm.heap.symbols.intern("NIL");
            let mut error_kw = vm.heap.symbols.intern("NIL");
            let mut input_val = Value::NIL;
            let mut dir_opt: Option<String> = None;

            for pair in args.get(2..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "WAIT" => wait = pair[1].is_truthy(),
                        "OUTPUT" => output_kw = pair[1],
                        "ERROR" => error_kw = pair[1],
                        "INPUT" => input_val = pair[1],
                        "DIRECTORY" if !pair[1].is_nil() => {
                            dir_opt = vm.coerce_pathname_string(pair[1]).ok();
                        }
                        _ => {}
                    }
                }
            }

            // Collect optional `:input` bytes from string stream / FD stream / string / pathname
            let mut input_bytes: Option<Vec<u8>> = None;
            if let Some(s) = vm.heap.get_str(input_val) {
                input_bytes = Some(s.into_bytes());
            } else if let Some(s_idx) = vm.resolve_input_stream_idx(input_val).ok().flatten() {
                if let SpecializedVector::String(buf) = &mut vm.heap.vectors[s_idx] {
                    input_bytes = Some(std::mem::take(buf).into_bytes());
                }
            } else if vm.is_fd_stream(input_val) {
                let mut tmp = Vec::new();
                while let Ok(Some(b)) = vm.fd_stream_read_byte(input_val) {
                    tmp.push(b);
                }
                input_bytes = Some(tmp);
            }

            let mut cmd = Command::new(&prog);
            cmd.args(&prog_args);
            if let Some(ref d) = dir_opt {
                cmd.current_dir(d);
            }
            if input_bytes.is_some() || vm.designator_str(input_val) == "STREAM" {
                cmd.stdin(Stdio::piped());
            } else if input_val.is_nil() {
                cmd.stdin(Stdio::null());
            }
            let capture_out = vm.designator_str(output_kw) == "STREAM" || output_kw == Value::T;
            let capture_err = vm.designator_str(error_kw) == "STREAM" || error_kw == Value::T;
            cmd.stdout(if capture_out { Stdio::piped() } else { Stdio::null() });
            cmd.stderr(if capture_err { Stdio::piped() } else { Stdio::null() });

            let mut child = cmd
                .spawn()
                .map_err(|e| vm.raise_posix_error_mut(&e, &format!("RUN-PROGRAM {prog}")))?;
            let pid = child.id();

            if let Some(bytes) = input_bytes
                && let Some(mut stdin_pipe) = child.stdin.take()
            {
                let _ = stdin_pipe.write_all(&bytes);
                drop(stdin_pipe);
            }

            if wait {
                let output = child
                    .wait_with_output()
                    .map_err(|e| vm.raise_posix_error_mut(&e, &format!("RUN-PROGRAM wait {prog}")))?;
                let exit_code = output.status.code().unwrap_or(1);
                let out_stream = if capture_out {
                    if output_kw == Value::T {
                        let txt = String::from_utf8_lossy(&output.stdout);
                        vm.write_str_to_stream(None, &txt);
                        Value::NIL
                    } else {
                        vm.alloc_fd_stream_instance(
                            FdBackend::Memory { buf: output.stdout, pos: 0 },
                            true,
                            false,
                            false,
                        )
                    }
                } else {
                    Value::NIL
                };
                let err_stream = if capture_err {
                    if error_kw == Value::T {
                        let txt = String::from_utf8_lossy(&output.stderr);
                        vm.write_str_to_stream(None, &txt);
                        Value::NIL
                    } else {
                        vm.alloc_fd_stream_instance(
                            FdBackend::Memory { buf: output.stderr, pos: 0 },
                            true,
                            false,
                            false,
                        )
                    }
                } else {
                    Value::NIL
                };
                let proc_id = vm.os_state.borrow_mut().alloc_id();
                vm.os_state.borrow_mut().processes.insert(
                    proc_id,
                    OsProcessEntry {
                        pid,
                        child: None,
                        exit_code: Some(exit_code),
                        stdin_stream: Value::NIL,
                        stdout_stream: out_stream,
                        stderr_stream: err_stream,
                    },
                );
                Ok(vm.heap.alloc_instance(
                    vm.os_ids.process,
                    vec![Value::from_fixnum(proc_id as i64)],
                ))
            } else {
                let stdin_stream = child.stdin.take().map_or(Value::NIL, |s| {
                    vm.alloc_fd_stream_instance(FdBackend::PipeIn(s), false, true, false)
                });
                let out_stream = child.stdout.take().map_or(Value::NIL, |s| {
                    vm.alloc_fd_stream_instance(
                        FdBackend::PipeOut(BufReader::new(s)),
                        true,
                        false,
                        false,
                    )
                });
                let err_stream = child.stderr.take().map_or(Value::NIL, |s| {
                    vm.alloc_fd_stream_instance(
                        FdBackend::PipeErr(BufReader::new(s)),
                        true,
                        false,
                        false,
                    )
                });
                let proc_id = vm.os_state.borrow_mut().alloc_id();
                vm.os_state.borrow_mut().processes.insert(
                    proc_id,
                    OsProcessEntry {
                        pid,
                        child: Some(child),
                        exit_code: None,
                        stdin_stream,
                        stdout_stream: out_stream,
                        stderr_stream: err_stream,
                    },
                );
                Ok(vm.heap.alloc_instance(
                    vm.os_ids.process,
                    vec![Value::from_fixnum(proc_id as i64)],
                ))
            }
        });

        self.def_builtin_in_pkg("SB-EXT", "PROCESS-P", |vm, args| {
            let is_p = args
                .first()
                .and_then(|&v| vm.os_handle_of(v, vm.os_ids.process))
                .is_some();
            Ok(if is_p { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-EXT", "PROCESS-PID", |vm, args| {
            let pid = args
                .first()
                .and_then(|&v| vm.os_handle_of(v, vm.os_ids.process))
                .and_then(|id| vm.os_state.borrow().processes.get(&id).map(|p| p.pid))
                .unwrap_or(0);
            Ok(Value::from_fixnum(i64::from(pid)))
        });
        self.def_builtin_in_pkg("SB-EXT", "PROCESS-WAIT", |vm, args| {
            let proc = args.first().copied().unwrap_or(Value::NIL);
            let Some(id) = vm.os_handle_of(proc, vm.os_ids.process) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected SB-EXT:PROCESS", proc));
            };
            let child_opt = vm
                .os_state
                .borrow_mut()
                .processes
                .get_mut(&id)
                .and_then(|p| p.child.take());
            if let Some(mut c) = child_opt {
                let status = c
                    .wait()
                    .map_err(|e| vm.raise_posix_error_mut(&e, "PROCESS-WAIT"))?;
                if let Some(p) = vm.os_state.borrow_mut().processes.get_mut(&id) {
                    p.exit_code = Some(status.code().unwrap_or(1));
                }
            }
            Ok(proc)
        });
        self.def_builtin_in_pkg("SB-EXT", "PROCESS-STATUS", |vm, args| {
            let proc = args.first().copied().unwrap_or(Value::NIL);
            let Some(id) = vm.os_handle_of(proc, vm.os_ids.process) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected SB-EXT:PROCESS", proc));
            };
            let mut st = vm.os_state.borrow_mut();
            let running = if let Some(p) = st.processes.get_mut(&id) {
                if let Some(ref mut c) = p.child {
                    match c.try_wait() {
                        Ok(Some(status)) => {
                            p.exit_code = Some(status.code().unwrap_or(1));
                            p.child = None;
                            false
                        }
                        Ok(None) => true,
                        Err(_) => false,
                    }
                } else {
                    false
                }
            } else {
                false
            };
            drop(st);
            Ok(vm
                .heap
                .symbols
                .intern(if running { ":RUNNING" } else { ":EXITED" }))
        });
        self.def_builtin_in_pkg("SB-EXT", "PROCESS-ALIVE-P", |vm, args| {
            let proc = args.first().copied().unwrap_or(Value::NIL);
            let Some(id) = vm.os_handle_of(proc, vm.os_ids.process) else {
                return Ok(Value::NIL);
            };
            let alive = vm
                .os_state
                .borrow_mut()
                .processes
                .get_mut(&id)
                .is_some_and(|p| {
                    if let Some(ref mut c) = p.child {
                        match c.try_wait() {
                            Ok(Some(status)) => {
                                p.exit_code = Some(status.code().unwrap_or(1));
                                p.child = None;
                                false
                            }
                            Ok(None) => true,
                            Err(_) => false,
                        }
                    } else {
                        false
                    }
                });
            Ok(if alive { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-EXT", "PROCESS-EXIT-CODE", |vm, args| {
            let proc = args.first().copied().unwrap_or(Value::NIL);
            let Some(id) = vm.os_handle_of(proc, vm.os_ids.process) else {
                return Ok(Value::NIL);
            };
            let code = vm
                .os_state
                .borrow()
                .processes
                .get(&id)
                .and_then(|p| p.exit_code);
            Ok(code.map_or(Value::NIL, |c| Value::from_fixnum(i64::from(c))))
        });
        self.def_builtin_in_pkg("SB-EXT", "PROCESS-INPUT", |vm, args| {
            let proc = args.first().copied().unwrap_or(Value::NIL);
            let val = vm
                .os_handle_of(proc, vm.os_ids.process)
                .and_then(|id| vm.os_state.borrow().processes.get(&id).map(|p| p.stdin_stream))
                .unwrap_or(Value::NIL);
            Ok(val)
        });
        self.def_builtin_in_pkg("SB-EXT", "PROCESS-OUTPUT", |vm, args| {
            let proc = args.first().copied().unwrap_or(Value::NIL);
            let val = vm
                .os_handle_of(proc, vm.os_ids.process)
                .and_then(|id| vm.os_state.borrow().processes.get(&id).map(|p| p.stdout_stream))
                .unwrap_or(Value::NIL);
            Ok(val)
        });
        self.def_builtin_in_pkg("SB-EXT", "PROCESS-ERROR", |vm, args| {
            let proc = args.first().copied().unwrap_or(Value::NIL);
            let val = vm
                .os_handle_of(proc, vm.os_ids.process)
                .and_then(|id| vm.os_state.borrow().processes.get(&id).map(|p| p.stderr_stream))
                .unwrap_or(Value::NIL);
            Ok(val)
        });
        self.def_builtin_in_pkg("SB-EXT", "PROCESS-KILL", |vm, args| {
            let proc = args.first().copied().unwrap_or(Value::NIL);
            let Some(id) = vm.os_handle_of(proc, vm.os_ids.process) else {
                return Ok(Value::NIL);
            };
            if let Some(p) = vm.os_state.borrow_mut().processes.get_mut(&id)
                && let Some(ref mut c) = p.child
            {
                let _ = c.kill();
            }
            Ok(Value::T)
        });
        self.def_builtin_in_pkg("SB-EXT", "PROCESS-CLOSE", |vm, args| {
            let proc = args.first().copied().unwrap_or(Value::NIL);
            let Some(id) = vm.os_handle_of(proc, vm.os_ids.process) else {
                return Ok(Value::NIL);
            };
            let streams = {
                let mut st = vm.os_state.borrow_mut();
                if let Some(p) = st.processes.get_mut(&id) {
                    if let Some(mut c) = p.child.take() {
                        if let Ok(status) = c.wait() {
                            p.exit_code = Some(status.code().unwrap_or(1));
                        }
                    }
                    Some([p.stdin_stream, p.stdout_stream, p.stderr_stream])
                } else {
                    None
                }
            };
            if let Some(arr) = streams {
                for s in arr {
                    if !s.is_nil() {
                        let _ = vm.fd_stream_close(s);
                    }
                }
            }
            Ok(proc)
        });

        // `UIOP` high-level OS helpers & `RUN-PROGRAM`
        self.def_builtin_in_pkg("UIOP", "GETCWD", |vm, _| {
            let cwd = std::env::current_dir()
                .map_err(|e| vm.raise_posix_error_mut(&e, "UIOP:GETCWD"))?;
            Ok(vm.parse_pathname_str(&format!("{}/", cwd.to_string_lossy())))
        });
        self.def_builtin_in_pkg("UIOP", "CHDIR", |vm, args| {
            let dir = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            std::env::set_current_dir(&dir)
                .map_err(|e| vm.raise_posix_error_mut(&e, "UIOP:CHDIR"))?;
            Ok(Value::T)
        });
        self.def_builtin_in_pkg("UIOP", "FILE-EXISTS-P", |vm, args| {
            let p = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            Ok(if Path::new(&p).exists() {
                args[0]
            } else {
                Value::NIL
            })
        });
        self.def_builtin_in_pkg("UIOP", "DIRECTORY-EXISTS-P", |vm, args| {
            let p = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            Ok(if Path::new(&p).is_dir() {
                args[0]
            } else {
                Value::NIL
            })
        });
        self.def_builtin_in_pkg("UIOP", "ENSURE-DIRECTORY-PATHNAME", |vm, args| {
            let mut p = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            if !p.ends_with('/') {
                p.push('/');
            }
            Ok(vm.parse_pathname_str(&p))
        });
        self.def_builtin_in_pkg("UIOP", "SUBPATHNAME", |vm, args| {
            let base = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            let sub = args
                .get(1)
                .map(|&v| vm.coerce_pathname_string(v))
                .transpose()?
                .unwrap_or_default();
            let joined = Path::new(&base).join(&sub);
            Ok(vm.parse_pathname_str(&joined.to_string_lossy()))
        });
        self.def_builtin_in_pkg("UIOP", "RUN-PROGRAM", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error("PROGRAM-ERROR", "UIOP:RUN-PROGRAM requires command", Value::NIL));
            }
            let (prog, argv) = if args[0].is_list() {
                let items = vm.heap.list_to_vec(args[0]).unwrap_or_default();
                let mut strs: Vec<String> = items.into_iter().map(|v| vm.heap.princ(v)).collect();
                if strs.is_empty() {
                    return Err(vm.make_error("PROGRAM-ERROR", "Empty command list", args[0]));
                }
                let p = strs.remove(0);
                (p, strs)
            } else {
                let cmd_s = vm.heap.princ(args[0]);
                ("sh".to_string(), vec!["-c".to_string(), cmd_s])
            };

            let mut out_mode = String::new();
            let mut err_mode = String::new();
            let mut ignore_err = false;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "OUTPUT" => out_mode = vm.designator_str(pair[1]),
                        "ERROR-OUTPUT" => err_mode = vm.designator_str(pair[1]),
                        "IGNORE-ERROR-STATUS" => ignore_err = pair[1].is_truthy(),
                        _ => {}
                    }
                }
            }

            let output = Command::new(&prog)
                .args(&argv)
                .output()
                .map_err(|e| vm.raise_posix_error_mut(&e, &format!("UIOP:RUN-PROGRAM {prog}")))?;
            let code = output.status.code().unwrap_or(1);
            if !output.status.success() && !ignore_err {
                return Err(vm.make_error(
                    "ERROR",
                    &format!("Subprocess {prog} exited with code {code}"),
                    args[0],
                ));
            }

            let out_s = String::from_utf8_lossy(&output.stdout).into_owned();
            let err_s = String::from_utf8_lossy(&output.stderr).into_owned();
            let out_val = if out_mode == "STRING" || out_mode == "LINES" {
                if out_mode == "LINES" {
                    let lines: Vec<Value> = out_s.lines().map(|l| vm.heap.alloc_str(l)).collect();
                    vm.heap.list(&lines)
                } else {
                    vm.heap.alloc_str(&out_s)
                }
            } else {
                if out_mode != "NIL" && !out_mode.is_empty() {
                    vm.write_str_to_stream(None, &out_s);
                }
                Value::NIL
            };
            let err_val = if err_mode == "STRING" {
                vm.heap.alloc_str(&err_s)
            } else {
                Value::NIL
            };
            let code_val = Value::from_fixnum(i64::from(code));
            vm.multiple_values = vec![out_val, err_val, code_val];
            Ok(out_val)
        });

        self.eval_str(
            "(progn
               (defmacro sb-ext:defglobal (var val &optional doc)
                 (declare (ignore doc))
                 `(defparameter ,var ,val))
               (defmacro sb-ext:define-load-time-global (var val &optional doc)
                 (declare (ignore doc))
                 `(defvar ,var ,val))
               (defmacro sb-ext:truly-the (type form)
                 (declare (ignore type))
                 form)
               (defmacro sb-ext:with-timeout (seconds &rest body)
                 (declare (ignore seconds))
                 `(progn ,@body))
               (defmacro sb-ext:compare-and-swap (place old new)
                 (let ((ov (gensym \"CAS-OLD\"))
                       (nv (gensym \"CAS-NEW\"))
                       (cv (gensym \"CAS-CUR\")))
                   (if (and (consp place) (eq (car place) 'symbol-value))
                       `(let* ((,ov ,old) (,nv ,new) (,cv ,place))
                          (when (eql ,cv ,ov)
                            (set ,(cadr place) ,nv))
                          ,cv)
                       `(let* ((,ov ,old) (,nv ,new) (,cv ,place))
                          (when (eql ,cv ,ov)
                            (setf ,place ,nv))
                          ,cv))))
               (defmacro sb-ext:atomic-incf (place &optional (delta 1))
                 `(incf ,place ,delta))
               (defmacro sb-ext:atomic-decf (place &optional (delta 1))
                 `(decf ,place ,delta))
               (defmacro sb-ext:atomic-push (item place)
                 `(push ,item ,place))
               (defmacro sb-ext:atomic-pop (place)
                 `(pop ,place)))",
        )
        .expect("SB-EXT macros must compile cleanly");
    }

    fn stat_instance_from_meta(&mut self, meta: &fs::Metadata) -> Value {
        #[cfg(unix)]
        let (mode, size, mtime, atime, ctime, ino, nlink, uid, gid) = {
            use std::os::unix::fs::MetadataExt;
            (
                meta.mode() as i64,
                meta.len() as i64,
                meta.mtime(),
                meta.atime(),
                meta.ctime(),
                meta.ino() as i64,
                meta.nlink() as i64,
                i64::from(meta.uid()),
                i64::from(meta.gid()),
            )
        };
        #[cfg(not(unix))]
        let (mode, size, mtime, atime, ctime, ino, nlink, uid, gid) = {
            let m = if meta.is_dir() { 0o040755 } else { 0o100644 };
            (m, meta.len() as i64, 0, 0, 0, 0, 1, 0, 0)
        };
        self.heap.alloc_instance(
            self.os_ids.stat,
            vec![
                Value::from_fixnum(mode),
                Value::from_fixnum(size),
                Value::from_fixnum(mtime),
                Value::from_fixnum(atime),
                Value::from_fixnum(ctime),
                Value::from_fixnum(ino),
                Value::from_fixnum(nlink),
                Value::from_fixnum(uid),
                Value::from_fixnum(gid),
            ],
        )
    }

    fn register_sb_posix(&mut self) {
        macro_rules! stat_acc {
            ($name:expr, $slot:expr) => {
                self.def_builtin_in_pkg("SB-POSIX", $name, |vm, args| {
                    let st = args.first().copied().unwrap_or(Value::NIL);
                    if let Some((cid, _)) = vm.instance_class_and_idx(st)
                        && cid == vm.os_ids.stat
                    {
                        return Ok(vm.heap.instance_slot(st, $slot).unwrap_or(Value::NIL));
                    }
                    Err(vm.make_error("TYPE-ERROR", "Expected SB-POSIX:STAT", st))
                });
            };
        }
        stat_acc!("STAT-MODE", 0);
        stat_acc!("STAT-SIZE", 1);
        stat_acc!("STAT-MTIME", 2);
        stat_acc!("STAT-ATIME", 3);
        stat_acc!("STAT-CTIME", 4);
        stat_acc!("STAT-INO", 5);
        stat_acc!("STAT-NLINK", 6);
        stat_acc!("STAT-UID", 7);
        stat_acc!("STAT-GID", 8);

        self.def_builtin_in_pkg("SB-POSIX", "SYSCALL-ERRNO", |vm, args| {
            let cond = args.first().copied().unwrap_or(Value::NIL);
            if let Some((cid, _)) = vm.instance_class_and_idx(cond)
                && (cid == vm.os_ids.syscall_error || cid == vm.os_ids.socket_error)
            {
                return Ok(vm.heap.instance_slot(cond, 1).unwrap_or(Value::from_fixnum(-1)));
            }
            Ok(Value::from_fixnum(-1))
        });

        self.def_builtin_in_pkg("SB-POSIX", "GETENV", |vm, args| {
            let k = args
                .first()
                .and_then(|&v| vm.heap.get_str(v))
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected string", Value::NIL))?;
            Ok(std::env::var(&k).map_or(Value::NIL, |v| vm.heap.alloc_str(&v)))
        });
        self.def_builtin_in_pkg("SB-POSIX", "GETPID", |_, _| {
            Ok(Value::from_fixnum(i64::from(std::process::id())))
        });
        self.def_builtin_in_pkg("SB-POSIX", "GETCWD", |vm, _| {
            let d = std::env::current_dir().map_err(|e| vm.raise_posix_error_mut(&e, "getcwd"))?;
            Ok(vm.heap.alloc_str(&d.to_string_lossy()))
        });
        self.def_builtin_in_pkg("SB-POSIX", "CHDIR", |vm, args| {
            let p = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            std::env::set_current_dir(&p)
                .map_err(|e| vm.raise_posix_error_mut(&e, "chdir"))?;
            Ok(Value::from_fixnum(0))
        });
        self.def_builtin_in_pkg("SB-POSIX", "MKDIR", |vm, args| {
            let p = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            let mode = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0o755) as u32;
            fs::create_dir(&p).map_err(|e| vm.raise_posix_error_mut(&e, "mkdir"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&p, fs::Permissions::from_mode(mode));
            }
            let _ = mode;
            Ok(Value::from_fixnum(0))
        });
        self.def_builtin_in_pkg("SB-POSIX", "RMDIR", |vm, args| {
            let p = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            fs::remove_dir(&p).map_err(|e| vm.raise_posix_error_mut(&e, "rmdir"))?;
            Ok(Value::from_fixnum(0))
        });
        self.def_builtin_in_pkg("SB-POSIX", "UNLINK", |vm, args| {
            let p = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            fs::remove_file(&p).map_err(|e| vm.raise_posix_error_mut(&e, "unlink"))?;
            Ok(Value::from_fixnum(0))
        });
        self.def_builtin_in_pkg("SB-POSIX", "RENAME", |vm, args| {
            let old = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            let new = vm.coerce_pathname_string(args.get(1).copied().unwrap_or(Value::NIL))?;
            fs::rename(&old, &new).map_err(|e| vm.raise_posix_error_mut(&e, "rename"))?;
            Ok(Value::from_fixnum(0))
        });
        self.def_builtin_in_pkg("SB-POSIX", "CHMOD", |vm, args| {
            let p = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            let mode = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(0o644) as u32;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&p, fs::Permissions::from_mode(mode))
                    .map_err(|e| vm.raise_posix_error_mut(&e, "chmod"))?;
            }
            let _ = (p, mode);
            Ok(Value::from_fixnum(0))
        });
        self.def_builtin_in_pkg("SB-POSIX", "STAT", |vm, args| {
            let p = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            let meta = fs::metadata(&p).map_err(|e| vm.raise_posix_error_mut(&e, "stat"))?;
            Ok(vm.stat_instance_from_meta(&meta))
        });
        self.def_builtin_in_pkg("SB-POSIX", "LSTAT", |vm, args| {
            let p = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            let meta =
                fs::symlink_metadata(&p).map_err(|e| vm.raise_posix_error_mut(&e, "lstat"))?;
            Ok(vm.stat_instance_from_meta(&meta))
        });
        self.def_builtin_in_pkg("SB-POSIX", "S-ISDIR", |_, args| {
            let m = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0);
            Ok(if (m & 0o170_000) == 0o040_000 { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-POSIX", "S-ISREG", |_, args| {
            let m = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0);
            Ok(if (m & 0o170_000) == 0o100_000 { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-POSIX", "S-ISLNK", |_, args| {
            let m = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0);
            Ok(if (m & 0o170_000) == 0o120_000 { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-POSIX", "SYMLINK", |vm, args| {
            let target = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            let linkpath = vm.coerce_pathname_string(args.get(1).copied().unwrap_or(Value::NIL))?;
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&target, &linkpath)
                    .map_err(|e| vm.raise_posix_error_mut(&e, "symlink"))?;
            }
            let _ = (target, linkpath);
            Ok(Value::from_fixnum(0))
        });
        self.def_builtin_in_pkg("SB-POSIX", "READLINK", |vm, args| {
            let linkpath = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            let target =
                fs::read_link(&linkpath).map_err(|e| vm.raise_posix_error_mut(&e, "readlink"))?;
            Ok(vm.heap.alloc_str(&target.to_string_lossy()))
        });
        self.def_builtin_in_pkg("SB-POSIX", "OPENDIR", |vm, args| {
            let path = vm.coerce_pathname_string(args.first().copied().unwrap_or(Value::NIL))?;
            let rd = fs::read_dir(&path).map_err(|e| vm.raise_posix_error_mut(&e, "opendir"))?;
            let mut entries = vec![".".to_string(), "..".to_string()];
            for e in rd.flatten() {
                entries.push(e.file_name().to_string_lossy().into_owned());
            }
            entries.reverse();
            let id = vm.os_state.borrow_mut().alloc_id();
            vm.os_state.borrow_mut().dir_handles.insert(id, entries);
            Ok(Value::from_fixnum(id as i64))
        });
        self.def_builtin_in_pkg("SB-POSIX", "READDIR", |vm, args| {
            let id = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            let next = vm
                .os_state
                .borrow_mut()
                .dir_handles
                .get_mut(&id)
                .and_then(Vec::pop);
            Ok(next.map_or(Value::NIL, |s| vm.heap.alloc_str(&s)))
        });
        self.def_builtin_in_pkg("SB-POSIX", "CLOSEDIR", |vm, args| {
            let id = args.first().and_then(|v| v.as_fixnum()).unwrap_or(0) as u64;
            vm.os_state.borrow_mut().dir_handles.remove(&id);
            Ok(Value::from_fixnum(0))
        });
    }

    fn parse_ipv4_arg(&self, val: Value) -> Result<Ipv4Addr, ControlSignal> {
        if let Some((_, v_idx)) = val.as_vector() {
            match &self.heap.vectors[v_idx as usize] {
                SpecializedVector::U8(b) if b.len() >= 4 => {
                    return Ok(Ipv4Addr::new(b[0], b[1], b[2], b[3]));
                }
                SpecializedVector::General(vals) if vals.len() >= 4 => {
                    return Ok(Ipv4Addr::new(
                        vals[0].as_fixnum().unwrap_or(0) as u8,
                        vals[1].as_fixnum().unwrap_or(0) as u8,
                        vals[2].as_fixnum().unwrap_or(0) as u8,
                        vals[3].as_fixnum().unwrap_or(0) as u8,
                    ));
                }
                _ => {}
            }
        }
        if let Some(s) = self.heap.get_str(val) {
            if let Ok(ip) = s.trim().parse::<Ipv4Addr>() {
                return Ok(ip);
            }
            if s.eq_ignore_ascii_case("localhost") {
                return Ok(Ipv4Addr::LOCALHOST);
            }
        }
        Err(self.make_error("TYPE-ERROR", "Expected IPv4 address vector or dotted string", val))
    }

    fn register_sb_bsd_sockets(&mut self) {
        // Initialize newly created INET-SOCKET / LOCAL-SOCKET via `:AFTER` INITIALIZE-INSTANCE!
        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "%INIT-SOCKET-INSTANCE", |vm, args| {
            let sock = args.first().copied().unwrap_or(Value::NIL);
            let mut is_udp = false;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "TYPE" {
                    let t = vm.designator_str(pair[1]);
                    if t == "DATAGRAM" || t == "UDP" {
                        is_udp = true;
                    }
                }
            }
            let existing = vm.heap.instance_slot(sock, 0).and_then(Value::as_fixnum);
            if existing.is_none() {
                let id = vm.os_state.borrow_mut().alloc_id();
                vm.os_state.borrow_mut().sockets.insert(
                    id,
                    OsSocketEntry {
                        kind: if is_udp {
                            SocketKind::UnboundUdp
                        } else {
                            SocketKind::UnboundTcp
                        },
                        reuse_addr: false,
                        non_blocking: false,
                    },
                );
                let _ = vm.heap.set_instance_slot(sock, 0, Value::from_fixnum(id as i64));
            }
            Ok(sock)
        });
        self.eval_str(
            "(cl:defmethod cl:initialize-instance :after ((sb-bsd-sockets::%s sb-bsd-sockets:socket) cl:&rest sb-bsd-sockets::%initargs)
               (cl:apply #'sb-bsd-sockets::%init-socket-instance sb-bsd-sockets::%s sb-bsd-sockets::%initargs))",
        )
        .expect("SB-BSD-SOCKETS socket init method must compile");

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "MAKE-INET-ADDRESS", |vm, args| {
            let s = args
                .first()
                .and_then(|&v| vm.heap.get_str(v))
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected IPv4 dotted string", Value::NIL))?;
            let ip: Ipv4Addr = s
                .trim()
                .parse()
                .map_err(|_| vm.make_error("ERROR", "Invalid IPv4 address", args[0]))?;
            Ok(vm.alloc_u8_vector(ip.octets().to_vec()))
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "GET-HOST-BY-NAME", |vm, args| {
            let name = args
                .first()
                .and_then(|&v| vm.heap.get_str(v))
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected hostname string", Value::NIL))?;
            let ip = if let Ok(p) = name.trim().parse::<Ipv4Addr>() {
                p
            } else if name.eq_ignore_ascii_case("localhost") {
                Ipv4Addr::LOCALHOST
            } else {
                use std::net::ToSocketAddrs;
                let addr_str = format!("{}:0", name.trim());
                let mut resolved = Ipv4Addr::LOCALHOST;
                if let Ok(iter) = addr_str.to_socket_addrs() {
                    for sa in iter {
                        if let std::net::SocketAddr::V4(v4) = sa {
                            resolved = *v4.ip();
                            break;
                        }
                    }
                }
                resolved
            };
            let n_val = vm.heap.alloc_str(&name);
            let addr_vec = vm.alloc_u8_vector(ip.octets().to_vec());
            let addrs = vm.heap.list(&[addr_vec]);
            Ok(vm.heap.alloc_instance(
                vm.os_ids.host_ent,
                vec![n_val, Value::NIL, Value::from_fixnum(2), addrs],
            ))
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "HOST-ENT-NAME", |vm, args| {
            Ok(args
                .first()
                .and_then(|&v| vm.heap.instance_slot(v, 0))
                .unwrap_or(Value::NIL))
        });
        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "HOST-ENT-ADDRESSES", |vm, args| {
            Ok(args
                .first()
                .and_then(|&v| vm.heap.instance_slot(v, 3))
                .unwrap_or(Value::NIL))
        });
        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "HOST-ENT-ADDRESS", |vm, args| {
            let list = args
                .first()
                .and_then(|&v| vm.heap.instance_slot(v, 3))
                .unwrap_or(Value::NIL);
            Ok(vm.heap.car(list).unwrap_or(Value::NIL))
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "SOCKET-OPEN-P", |vm, args| {
            let sock = args.first().copied().unwrap_or(Value::NIL);
            let open = vm
                .os_handle_of(sock, vm.os_ids.socket)
                .and_then(|id| {
                    vm.os_state
                        .borrow()
                        .sockets
                        .get(&id)
                        .map(|s| !matches!(s.kind, SocketKind::Closed))
                })
                .unwrap_or(false);
            Ok(if open { Value::T } else { Value::NIL })
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "SOCKET-CLOSE", |vm, args| {
            let sock = args.first().copied().unwrap_or(Value::NIL);
            if let Some(id) = vm.os_handle_of(sock, vm.os_ids.socket)
                && let Some(entry) = vm.os_state.borrow_mut().sockets.get_mut(&id)
            {
                entry.kind = SocketKind::Closed;
            }
            Ok(Value::T)
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "SOCKOPT-REUSE-ADDRESS", |vm, args| {
            let sock = args.first().copied().unwrap_or(Value::NIL);
            let on = vm
                .os_handle_of(sock, vm.os_ids.socket)
                .and_then(|id| vm.os_state.borrow().sockets.get(&id).map(|s| s.reuse_addr))
                .unwrap_or(false);
            Ok(if on { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "%SET-REUSE-ADDR", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let sock = args.get(1).copied().unwrap_or(Value::NIL);
            if let Some(id) = vm.os_handle_of(sock, vm.os_ids.socket)
                && let Some(entry) = vm.os_state.borrow_mut().sockets.get_mut(&id)
            {
                entry.reuse_addr = val.is_truthy();
            }
            Ok(val)
        });
        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "NON-BLOCKING-MODE", |vm, args| {
            let sock = args.first().copied().unwrap_or(Value::NIL);
            let nb = vm
                .os_handle_of(sock, vm.os_ids.socket)
                .and_then(|id| vm.os_state.borrow().sockets.get(&id).map(|s| s.non_blocking))
                .unwrap_or(false);
            Ok(if nb { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "%SET-NON-BLOCKING", |vm, args| {
            let val = args.first().copied().unwrap_or(Value::NIL);
            let sock = args.get(1).copied().unwrap_or(Value::NIL);
            let nb = val.is_truthy();
            if let Some(id) = vm.os_handle_of(sock, vm.os_ids.socket)
                && let Some(entry) = vm.os_state.borrow_mut().sockets.get_mut(&id)
            {
                entry.non_blocking = nb;
                match &entry.kind {
                    SocketKind::TcpListener(l) => {
                        let _ = l.set_nonblocking(nb);
                    }
                    SocketKind::TcpStream(s) => {
                        let _ = s.set_nonblocking(nb);
                    }
                    SocketKind::Udp(u) => {
                        let _ = u.set_nonblocking(nb);
                    }
                    SocketKind::UnboundTcp | SocketKind::UnboundUdp | SocketKind::Closed => {}
                }
            }
            Ok(val)
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "SOCKET-BIND", |vm, args| {
            let sock = args.first().copied().unwrap_or(Value::NIL);
            let ip = vm.parse_ipv4_arg(args.get(1).copied().unwrap_or(Value::NIL))?;
            let port = args.get(2).and_then(|v| v.as_fixnum()).unwrap_or(0) as u16;
            let Some(id) = vm.os_handle_of(sock, vm.os_ids.socket) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected SOCKET", sock));
            };
            let sa = SocketAddrV4::new(ip, port);
            let is_udp = matches!(
                vm.os_state.borrow().sockets.get(&id).map(|e| &e.kind),
                Some(SocketKind::UnboundUdp | SocketKind::Udp(_))
            );
            let nb = vm
                .os_state
                .borrow()
                .sockets
                .get(&id)
                .is_some_and(|e| e.non_blocking);
            if is_udp {
                let udp =
                    UdpSocket::bind(sa).map_err(|e| vm.raise_socket_error_mut(&e, "socket-bind"))?;
                let _ = udp.set_nonblocking(nb);
                if let Some(e) = vm.os_state.borrow_mut().sockets.get_mut(&id) {
                    e.kind = SocketKind::Udp(udp);
                }
            } else {
                let listener = TcpListener::bind(sa)
                    .map_err(|e| vm.raise_socket_error_mut(&e, "socket-bind"))?;
                let _ = listener.set_nonblocking(nb);
                if let Some(e) = vm.os_state.borrow_mut().sockets.get_mut(&id) {
                    e.kind = SocketKind::TcpListener(listener);
                }
            }
            Ok(sock)
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "SOCKET-LISTEN", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::NIL))
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "SOCKET-ACCEPT", |vm, args| {
            let sock = args.first().copied().unwrap_or(Value::NIL);
            let Some(id) = vm.os_handle_of(sock, vm.os_ids.socket) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected SOCKET", sock));
            };
            let accept_res = {
                let st = vm.os_state.borrow();
                let Some(entry) = st.sockets.get(&id) else {
                    return Err(vm.make_error("ERROR", "Invalid socket", sock));
                };
                match &entry.kind {
                    SocketKind::TcpListener(l) => l.accept(),
                    _ => return Err(vm.make_error("ERROR", "Socket is not listening", sock)),
                }
            };
            let (stream, peer) =
                accept_res.map_err(|e| vm.raise_socket_error_mut(&e, "socket-accept"))?;
            let peer_id = vm.os_state.borrow_mut().alloc_id();
            vm.os_state.borrow_mut().sockets.insert(
                peer_id,
                OsSocketEntry {
                    kind: SocketKind::TcpStream(stream),
                    reuse_addr: false,
                    non_blocking: false,
                },
            );
            let peer_sock = vm.heap.alloc_instance(
                vm.os_ids.inet_socket,
                vec![Value::from_fixnum(peer_id as i64), Value::NIL, Value::NIL],
            );
            let peer_ip = match peer {
                std::net::SocketAddr::V4(v4) => vm.alloc_u8_vector(v4.ip().octets().to_vec()),
                std::net::SocketAddr::V6(_) => vm.alloc_u8_vector(vec![0, 0, 0, 0]),
            };
            let peer_port = Value::from_fixnum(i64::from(peer.port()));
            vm.multiple_values = vec![peer_sock, peer_ip, peer_port];
            Ok(peer_sock)
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "SOCKET-CONNECT", |vm, args| {
            let sock = args.first().copied().unwrap_or(Value::NIL);
            let ip = vm.parse_ipv4_arg(args.get(1).copied().unwrap_or(Value::NIL))?;
            let port = args.get(2).and_then(|v| v.as_fixnum()).unwrap_or(0) as u16;
            let Some(id) = vm.os_handle_of(sock, vm.os_ids.socket) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected SOCKET", sock));
            };
            let sa = SocketAddrV4::new(ip, port);
            let stream = TcpStream::connect(sa)
                .map_err(|e| vm.raise_socket_error_mut(&e, "socket-connect"))?;
            let nb = vm
                .os_state
                .borrow()
                .sockets
                .get(&id)
                .is_some_and(|e| e.non_blocking);
            let _ = stream.set_nonblocking(nb);
            if let Some(entry) = vm.os_state.borrow_mut().sockets.get_mut(&id) {
                entry.kind = SocketKind::TcpStream(stream);
            }
            Ok(sock)
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "SOCKET-NAME", |vm, args| {
            let sock = args.first().copied().unwrap_or(Value::NIL);
            let Some(id) = vm.os_handle_of(sock, vm.os_ids.socket) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected SOCKET", sock));
            };
            let addr_res = {
                let st = vm.os_state.borrow();
                match st.sockets.get(&id).map(|e| &e.kind) {
                    Some(SocketKind::TcpListener(l)) => l.local_addr(),
                    Some(SocketKind::TcpStream(s)) => s.local_addr(),
                    Some(SocketKind::Udp(u)) => u.local_addr(),
                    _ => return Err(vm.make_error("ERROR", "Socket is not bound", sock)),
                }
            };
            let addr = addr_res.map_err(|e| vm.raise_socket_error_mut(&e, "socket-name"))?;
            let ip_val = match addr {
                std::net::SocketAddr::V4(v4) => vm.alloc_u8_vector(v4.ip().octets().to_vec()),
                std::net::SocketAddr::V6(_) => vm.alloc_u8_vector(vec![0, 0, 0, 0]),
            };
            let port_val = Value::from_fixnum(i64::from(addr.port()));
            vm.multiple_values = vec![ip_val, port_val];
            Ok(ip_val)
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "SOCKET-PEERNAME", |vm, args| {
            let sock = args.first().copied().unwrap_or(Value::NIL);
            let Some(id) = vm.os_handle_of(sock, vm.os_ids.socket) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected SOCKET", sock));
            };
            let addr_res = {
                let st = vm.os_state.borrow();
                match st.sockets.get(&id).map(|e| &e.kind) {
                    Some(SocketKind::TcpStream(s)) => s.peer_addr(),
                    Some(SocketKind::Udp(u)) => u.peer_addr(),
                    _ => return Err(vm.make_error("ERROR", "Socket is not connected", sock)),
                }
            };
            let addr = addr_res.map_err(|e| vm.raise_socket_error_mut(&e, "socket-peername"))?;
            let ip_val = match addr {
                std::net::SocketAddr::V4(v4) => vm.alloc_u8_vector(v4.ip().octets().to_vec()),
                std::net::SocketAddr::V6(_) => vm.alloc_u8_vector(vec![0, 0, 0, 0]),
            };
            let port_val = Value::from_fixnum(i64::from(addr.port()));
            vm.multiple_values = vec![ip_val, port_val];
            Ok(ip_val)
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "SOCKET-SHUTDOWN", |vm, args| {
            let sock = args.first().copied().unwrap_or(Value::NIL);
            let mut dir = Shutdown::Both;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "DIRECTION" {
                    dir = match vm.designator_str(pair[1]).as_str() {
                        "INPUT" => Shutdown::Read,
                        "OUTPUT" => Shutdown::Write,
                        _ => Shutdown::Both,
                    };
                }
            }
            if let Some(id) = vm.os_handle_of(sock, vm.os_ids.socket)
                && let Some(entry) = vm.os_state.borrow().sockets.get(&id)
                && let SocketKind::TcpStream(ref s) = entry.kind
            {
                let _ = s.shutdown(dir);
            }
            Ok(Value::NIL)
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "SOCKET-MAKE-STREAM", |vm, args| {
            let sock = args.first().copied().unwrap_or(Value::NIL);
            let Some(id) = vm.os_handle_of(sock, vm.os_ids.socket) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected SOCKET", sock));
            };
            let mut readable = false;
            let mut writable = false;
            let mut binary = false;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "INPUT" => readable = pair[1].is_truthy(),
                        "OUTPUT" => writable = pair[1].is_truthy(),
                        "ELEMENT-TYPE" => {
                            let s = vm.heap.prin1(pair[1]).to_ascii_uppercase();
                            if s.contains("BYTE") || s.contains("INTEGER") {
                                binary = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            if !readable && !writable {
                readable = true;
            }
            let clone_res = {
                let st = vm.os_state.borrow();
                match st.sockets.get(&id).map(|e| &e.kind) {
                    Some(SocketKind::TcpStream(s)) => s.try_clone(),
                    _ => return Err(vm.make_error("ERROR", "Socket is not connected TCP stream", sock)),
                }
            };
            let cloned = clone_res.map_err(|e| vm.raise_socket_error_mut(&e, "socket-make-stream"))?;
            Ok(vm.alloc_fd_stream_instance(FdBackend::Tcp(cloned), readable, writable, binary))
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "SOCKET-SEND", |vm, args| {
            let sock = args.first().copied().unwrap_or(Value::NIL);
            let buf_val = args.get(1).copied().unwrap_or(Value::NIL);
            let len_opt = args.get(2).and_then(|v| v.as_fixnum()).map(|n| n as usize);
            let data: Vec<u8> = if let Some(s) = vm.heap.get_str(buf_val) {
                s.into_bytes()
            } else if let Some((_, v_idx)) = buf_val.as_vector() {
                match &vm.heap.vectors[v_idx as usize] {
                    SpecializedVector::U8(b) => b.clone(),
                    SpecializedVector::General(vals) => {
                        vals.iter().map(|v| v.as_fixnum().unwrap_or(0) as u8).collect()
                    }
                    _ => Vec::new(),
                }
            } else {
                Vec::new()
            };
            let slice = &data[..len_opt.map_or(data.len(), |l| l.min(data.len()))];
            let Some(id) = vm.os_handle_of(sock, vm.os_ids.socket) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected SOCKET", sock));
            };
            let write_res = {
                let mut st = vm.os_state.borrow_mut();
                match st.sockets.get_mut(&id).map(|e| &mut e.kind) {
                    Some(SocketKind::TcpStream(s)) => s.write(slice),
                    Some(SocketKind::Udp(u)) => u.send(slice),
                    _ => return Err(vm.make_error("ERROR", "Socket is not connected", sock)),
                }
            };
            let n = write_res.map_err(|e| vm.raise_socket_error_mut(&e, "socket-send"))?;
            Ok(Value::from_fixnum(n as i64))
        });

        self.def_builtin_in_pkg("SB-BSD-SOCKETS", "SOCKET-RECEIVE", |vm, args| {
            let sock = args.first().copied().unwrap_or(Value::NIL);
            let len = args.get(2).and_then(|v| v.as_fixnum()).unwrap_or(4096).max(1) as usize;
            let Some(id) = vm.os_handle_of(sock, vm.os_ids.socket) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected SOCKET", sock));
            };
            let mut buf = vec![0u8; len];
            let read_res = {
                let mut st = vm.os_state.borrow_mut();
                match st.sockets.get_mut(&id).map(|e| &mut e.kind) {
                    Some(SocketKind::TcpStream(s)) => s.read(&mut buf),
                    Some(SocketKind::Udp(u)) => u.recv(&mut buf),
                    _ => return Err(vm.make_error("ERROR", "Socket is not connected", sock)),
                }
            };
            let n = read_res.map_err(|e| vm.raise_socket_error_mut(&e, "socket-receive"))?;
            buf.truncate(n);
            let out_v = if args.get(1).is_some_and(|v| vm.heap.is_str(*v)) {
                vm.heap.alloc_str(&String::from_utf8_lossy(&buf))
            } else {
                vm.alloc_u8_vector(buf)
            };
            vm.multiple_values = vec![out_v, Value::from_fixnum(n as i64), Value::NIL];
            Ok(out_v)
        });

        self.eval_str(
            "(cl:progn
               (cl:defsetf sb-bsd-sockets:sockopt-reuse-address (sb-bsd-sockets::%s) (sb-bsd-sockets::%v)
                 `(sb-bsd-sockets::%set-reuse-addr ,sb-bsd-sockets::%v ,sb-bsd-sockets::%s))
               (cl:defsetf sb-bsd-sockets:non-blocking-mode (sb-bsd-sockets::%s) (sb-bsd-sockets::%v)
                 `(sb-bsd-sockets::%set-non-blocking ,sb-bsd-sockets::%v ,sb-bsd-sockets::%s)))",
        )
        .expect("SB-BSD-SOCKETS setf expanders must compile");
    }

    fn register_sb_gray(&mut self) {
        let saved_pkg = self.heap.symbols.current_pkg;
        if let Some(gray_pkg) = self.heap.symbols.find_package("SB-GRAY") {
            self.heap.symbols.current_pkg = gray_pkg;
        }
        self.eval_str(
            "(progn
               (defgeneric sb-gray:stream-read-char (stream))
               (defgeneric sb-gray:stream-unread-char (stream character))
               (defgeneric sb-gray:stream-read-char-no-hang (stream))
               (defgeneric sb-gray:stream-peek-char (stream))
               (defgeneric sb-gray:stream-listen (stream))
               (defgeneric sb-gray:stream-read-line (stream))
               (defgeneric sb-gray:stream-clear-input (stream))
               (defgeneric sb-gray:stream-read-byte (stream))
               (defgeneric sb-gray:stream-write-char (stream character))
               (defgeneric sb-gray:stream-write-string (stream string &optional start end))
               (defgeneric sb-gray:stream-terpri (stream))
               (defgeneric sb-gray:stream-fresh-line (stream))
               (defgeneric sb-gray:stream-force-output (stream))
               (defgeneric sb-gray:stream-finish-output (stream))
               (defgeneric sb-gray:stream-clear-output (stream))
               (defgeneric sb-gray:stream-write-byte (stream byte))
               (defgeneric sb-gray:stream-line-column (stream))
               (defgeneric sb-gray:stream-start-line-p (stream))
               (defgeneric sb-gray:stream-advance-to-column (stream column))
               (defgeneric sb-gray:stream-read-sequence (stream seq &optional start end))
               (defgeneric sb-gray:stream-write-sequence (stream seq &optional start end))

               (defmethod sb-gray:stream-line-column ((s sb-gray:fundamental-output-stream)) nil)
               (defmethod sb-gray:stream-advance-to-column ((s sb-gray:fundamental-character-output-stream) column)
                 (let ((col (sb-gray:stream-line-column s)))
                   (when col
                     (loop while (< col column) do
                       (sb-gray:stream-write-char s #\\Space)
                       (incf col))
                     t)))
               (defmethod sb-gray:stream-start-line-p ((s sb-gray:fundamental-output-stream))
                 (let ((col (sb-gray:stream-line-column s)))
                   (and col (zerop col))))
               (defmethod sb-gray:stream-write-string ((s sb-gray:fundamental-character-output-stream)
                                                        string &optional (start 0) end)
                 (let ((limit (or end (length string))))
                   (do ((i start (1+ i)))
                       ((>= i limit) string)
                     (sb-gray:stream-write-char s (char string i)))))
               (defmethod sb-gray:stream-terpri ((s sb-gray:fundamental-character-output-stream))
                 (sb-gray:stream-write-char s #\\Newline)
                 nil)
               (defmethod sb-gray:stream-fresh-line ((s sb-gray:fundamental-character-output-stream))
                 (unless (sb-gray:stream-start-line-p s)
                   (sb-gray:stream-terpri s)
                   t))
               (defmethod sb-gray:stream-force-output ((s sb-gray:fundamental-output-stream)) nil)
               (defmethod sb-gray:stream-finish-output ((s sb-gray:fundamental-output-stream)) nil)
               (defmethod sb-gray:stream-clear-output ((s sb-gray:fundamental-output-stream)) nil)
               (defmethod sb-gray:stream-clear-input ((s sb-gray:fundamental-input-stream)) nil)
               (defmethod sb-gray:stream-listen ((s sb-gray:fundamental-character-input-stream))
                 (let ((c (sb-gray:stream-read-char-no-hang s)))
                   (and c (not (eq c :eof)) (progn (sb-gray:stream-unread-char s c) t))))
               (defmethod sb-gray:stream-read-char-no-hang ((s sb-gray:fundamental-character-input-stream))
                 (sb-gray:stream-read-char s))
               (defmethod sb-gray:stream-peek-char ((s sb-gray:fundamental-character-input-stream))
                 (let ((c (sb-gray:stream-read-char s)))
                   (unless (or (null c) (eq c :eof))
                     (sb-gray:stream-unread-char s c))
                   c))
               (defmethod sb-gray:stream-read-line ((s sb-gray:fundamental-character-input-stream))
                 (let ((acc (make-string-output-stream))
                       (eof-p nil))
                   (loop
                     (let ((c (sb-gray:stream-read-char s)))
                       (when (or (null c) (eq c :eof))
                         (setf eof-p t)
                         (return))
                       (when (char= c #\\Newline)
                         (return))
                       (write-char c acc)))
                   (values (get-output-stream-string acc) eof-p))))",
        )
        .expect("SB-GRAY generics and defaults must compile cleanly");
        if let Some(gray_pkg) = self.heap.symbols.find_package("SB-GRAY") {
            for name in [
                "STREAM-ADVANCE-TO-COLUMN",
                "STREAM-READ-SEQUENCE",
                "STREAM-WRITE-SEQUENCE",
            ] {
                let sym = self.heap.symbols.intern_in(gray_pkg, name);
                self.heap.symbols.export(gray_pkg, sym);
            }
        }
        self.heap.symbols.current_pkg = saved_pkg;
    }
}
