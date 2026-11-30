//! `rucl-reader`: Eclector-inspired Common Lisp Reader with byte-offset `Span` tracking,
//! SBCL-compatible backquote expansion (`'`, `` ` ``, `,`, `,@`), `#()` vectors,
//! `#\Char`, `#x`/`#b`/`#o` radix integers, and Parinfer-style parenthesis diagnostics.

use rucl_core::{BigInt, Heap, Value};
use std::fmt;

/// Source byte span for Rust-compiler-grade diagnostics and AI agent AST patching.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadError {
    pub message: String,
    pub span: Span,
    /// Optional auto-heal suggestion for AI agents (e.g., missing closing parens).
    pub agent_hint: Option<String>,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "READER-ERROR at {}:{}: {}",
            self.span.line, self.span.col, self.message
        )?;
        if let Some(hint) = &self.agent_hint {
            write!(f, " (Hint: {hint})")?;
        }
        Ok(())
    }
}

/// Readtable case conversion mode matching ANSI CL `READTABLE-CASE`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum ReadtableCase {
    #[default]
    Upcase,
    Downcase,
    Preserve,
    Invert,
}

/// Evaluation hook for `#.` read-time evaluation without forcing a dependency
/// on the VM crate from `rucl-reader`.
pub trait ReadEvalContext {
    fn heap(&self) -> &Heap;
    fn heap_mut(&mut self) -> &mut Heap;
    fn eval_read_time(&mut self, _form: Value) -> Result<Value, String> {
        Err("#. read-time evaluation is not enabled in this reader".to_string())
    }
    /// Construct a `PATHNAME` from a `#P"..."` namestring when backed by a VM.
    fn make_pathname_from_str(&mut self, _s: &str) -> Option<Value> {
        None
    }
    /// Construct a `defstruct` instance from a `#S(...)` form when backed by a VM.
    fn make_struct_from_form(&mut self, _form: Value) -> Result<Option<Value>, String> {
        Ok(None)
    }
    /// Record the source byte span of a newly read cons form (for diagnostics, debug info, and xref).
    fn record_form_span(&mut self, _form: Value, _span: Span) {}
}

impl ReadEvalContext for Heap {
    fn heap(&self) -> &Heap {
        self
    }

    fn heap_mut(&mut self) -> &mut Heap {
        self
    }
}

pub struct Reader<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: u32,
    col: u32,
    /// Active `*features*` keywords for `#+` and `#-` reader conditionals.
    pub features: Vec<String>,
    /// Active `*read-base*` radix (`2..=36`, default `10`).
    pub read_base: u32,
    /// Active `READTABLE-CASE` mode (default `ReadtableCase::Upcase`).
    pub readtable_case: ReadtableCase,
    /// True when reading inside a skipped `#+`/`#-` branch or `*READ-SUPPRESS*`.
    pub read_suppress: bool,
    /// Reader labels for `#n=` and `#n#` shared/circular structures.
    labels: std::collections::HashMap<usize, Value>,
}

impl<'a> Reader<'a> {
    pub fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
            col: 1,
            features: vec![
                "RUCL".to_string(),
                "ANSI-CL".to_string(),
                "COMMON-LISP".to_string(),
                "IEEE-FLOATING-POINT".to_string(),
                "UNIX".to_string(),
                "SBCL-COMPAT".to_string(),
                "SBCL".to_string(), // Enabled by default for seamless Quicklisp/SBCL compatibility
                "SB-THREAD".to_string(),
                "BORDEAUX-THREADS".to_string(),
                "THREAD-SUPPORT".to_string(),
            ],
            read_base: 10,
            readtable_case: ReadtableCase::Upcase,
            read_suppress: false,
            labels: std::collections::HashMap::new(),
        }
    }

    /// Read all top-level forms from `src` along with exact UTF-8 byte spans `(start, end, line, col)`
    /// excluding leading whitespace and comments (`;` / `#|...|#`).
    pub fn read_all_with_spans(
        src: &'a str,
        heap: &mut Heap,
    ) -> Result<Vec<(Value, Span)>, ReadError> {
        let mut reader = Self::new(src);
        let mut out = Vec::new();
        loop {
            reader.skip_whitespace_and_comments()?;
            if reader.is_eof() {
                break;
            }
            let start = reader.pos;
            let s_line = reader.line;
            let s_col = reader.col;
            if let Some(val) = reader.read_form_opt_ctx(heap)? {
                let span = reader.current_span(start, s_line, s_col);
                out.push((val, span));
            }
        }
        Ok(out)
    }

    /// Read all top-level forms from `src`.
    pub fn read_all(src: &'a str, heap: &mut Heap) -> Result<Vec<Value>, ReadError> {
        Self::read_all_with_eval(src, heap)
    }

    /// Read all top-level forms from `src` with an optional `#.` read-time evaluator.
    pub fn read_all_with_eval<C: ReadEvalContext>(
        src: &'a str,
        ctx: &mut C,
    ) -> Result<Vec<Value>, ReadError> {
        let mut reader = Self::new(src);
        let mut forms = Vec::new();
        while let Some(val) = reader.read_next_with_eval(ctx)? {
            forms.push(val);
        }
        Ok(forms)
    }

    /// Read the next top-level S-expression, returning `Ok(None)` on EOF.
    pub fn read_next(&mut self, heap: &mut Heap) -> Result<Option<Value>, ReadError> {
        self.read_next_with_eval(heap)
    }

    /// Read the next top-level S-expression with a `#.` evaluator, returning `Ok(None)` on EOF.
    pub fn read_next_with_eval<C: ReadEvalContext>(
        &mut self,
        ctx: &mut C,
    ) -> Result<Option<Value>, ReadError> {
        loop {
            self.skip_whitespace_and_comments()?;
            if self.is_eof() {
                return Ok(None);
            }
            if let Some(val) = self.read_form_opt_ctx(ctx)? {
                return Ok(Some(val));
            }
        }
    }

    fn current_span(&self, start: usize, start_line: u32, start_col: u32) -> Span {
        Span {
            start,
            end: self.pos,
            line: start_line,
            col: start_col,
        }
    }

    /// Return the current UTF-8 byte offset within the input source string.
    #[inline]
    pub fn position(&self) -> usize {
        self.pos
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.bytes.get(self.pos).copied()?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(b)
    }

    fn skip_whitespace_and_comments(&mut self) -> Result<(), ReadError> {
        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() {
                self.bump();
            } else if b == b';' {
                // Line comment `; ... \n`
                while let Some(c) = self.bump() {
                    if c == b'\n' {
                        break;
                    }
                }
            } else if b == b'#' && self.bytes.get(self.pos + 1) == Some(&b'|') {
                // Nested block comment `#| ... |#`
                let start = self.pos;
                let s_line = self.line;
                let s_col = self.col;
                self.bump();
                self.bump();
                let mut depth = 1;
                while depth > 0 {
                    match self.bump() {
                        Some(b'#') if self.peek() == Some(b'|') => {
                            self.bump();
                            depth += 1;
                        }
                        Some(b'|') if self.peek() == Some(b'#') => {
                            self.bump();
                            depth -= 1;
                        }
                        Some(_) => {}
                        None => {
                            return Err(ReadError {
                                message: "Unterminated #| ... |# block comment".to_string(),
                                span: self.current_span(start, s_line, s_col),
                                agent_hint: Some("Append |# to close block comment".to_string()),
                            });
                        }
                    }
                }
            } else {
                break;
            }
        }
        Ok(())
    }

    fn read_form_ctx<C: ReadEvalContext>(&mut self, ctx: &mut C) -> Result<Value, ReadError> {
        loop {
            self.skip_whitespace_and_comments()?;
            if let Some(v) = self.read_form_opt_ctx(ctx)? {
                return Ok(v);
            }
        }
    }

    /// Reads a form, or returns `Ok(None)` if a `#+` / `#-` reader conditional skipped the form!
    fn read_form_opt_ctx<C: ReadEvalContext>(
        &mut self,
        ctx: &mut C,
    ) -> Result<Option<Value>, ReadError> {
        self.skip_whitespace_and_comments()?;
        let start = self.pos;
        let s_line = self.line;
        let s_col = self.col;

        let Some(b) = self.peek() else {
            return Err(ReadError {
                message: "Unexpected EOF while reading form".to_string(),
                span: self.current_span(start, s_line, s_col),
                agent_hint: None,
            });
        };

        match b {
            b'(' => self.read_list_ctx(ctx).map(Some),
            b')' => Err(ReadError {
                message: "Unmatched closing parenthesis ')'".to_string(),
                span: self.current_span(start, s_line, s_col),
                agent_hint: Some("Remove extra ')' or add matching '('".to_string()),
            }),
            b'\'' => {
                self.bump();
                let inner = self.read_form_ctx(ctx)?;
                if self.read_suppress {
                    return Ok(Some(Value::NIL));
                }
                let val = {
                    let heap = ctx.heap_mut();
                    let quote_sym = heap.symbols.intern_cl("QUOTE");
                    heap.list(&[quote_sym, inner])
                };
                ctx.record_form_span(val, self.current_span(start, s_line, s_col));
                Ok(Some(val))
            }
            b'`' => {
                self.bump();
                let inner = self.read_form_ctx(ctx)?;
                if self.read_suppress {
                    return Ok(Some(Value::NIL));
                }
                let val = self.expand_quasiquote(inner, ctx.heap_mut())?;
                ctx.record_form_span(val, self.current_span(start, s_line, s_col));
                Ok(Some(val))
            }
            b',' => {
                self.bump();
                let is_splicing = if self.peek() == Some(b'@') {
                    self.bump();
                    true
                } else {
                    false
                };
                let inner = self.read_form_ctx(ctx)?;
                if self.read_suppress {
                    return Ok(Some(Value::NIL));
                }
                let val = {
                    let heap = ctx.heap_mut();
                    let marker = if is_splicing {
                        heap.symbols.intern("RUCL::UNQUOTE-SPLICING")
                    } else {
                        heap.symbols.intern("RUCL::UNQUOTE")
                    };
                    heap.list(&[marker, inner])
                };
                ctx.record_form_span(val, self.current_span(start, s_line, s_col));
                Ok(Some(val))
            }
            b'"' => self.read_string(ctx.heap_mut()).map(|s| {
                if self.read_suppress {
                    Some(Value::NIL)
                } else {
                    Some(s)
                }
            }),
            b'#' => self.read_dispatch_ctx(ctx),
            _ => self.read_atom_or_number(ctx.heap_mut()).map(Some),
        }
    }

    /// Expand Common Lisp backquote `` `(...) `` into standard `CONS`, `LIST`, `VECTOR`, and `APPEND` forms.
    fn expand_quasiquote(&self, form: Value, heap: &mut Heap) -> Result<Value, ReadError> {
        let uq = heap.symbols.intern("RUCL::UNQUOTE");
        let uqs = heap.symbols.intern("RUCL::UNQUOTE-SPLICING");
        let quote_sym = heap.symbols.intern_cl("QUOTE");
        let append_sym = heap.symbols.intern_cl("APPEND");
        let list_sym = heap.symbols.intern_cl("LIST");
        let cons_sym = heap.symbols.intern_cl("CONS");

        if let Some((0, v_idx)) = form.as_vector()
            && let Some(rucl_core::SpecializedVector::General(elems)) =
                heap.vectors.get(v_idx as usize).cloned()
        {
            let vector_sym = heap.symbols.intern_cl("VECTOR");
            let apply_sym = heap.symbols.intern_cl("APPLY");
            let fn_sym = heap.symbols.intern_cl("FUNCTION");
            let mut has_splice = false;
            let mut plain_elems = Vec::with_capacity(elems.len() + 1);
            plain_elems.push(vector_sym);
            let mut splice_parts = Vec::with_capacity(elems.len() + 1);
            splice_parts.push(append_sym);
            for item in elems {
                if item.is_cons() && heap.car(item).unwrap_or(Value::NIL) == uqs {
                    has_splice = true;
                    let cdr = heap.cdr(item).unwrap_or(Value::NIL);
                    let spliced = heap.car(cdr).unwrap_or(Value::NIL);
                    splice_parts.push(spliced);
                } else {
                    let expanded_item = self.expand_quasiquote(item, heap)?;
                    plain_elems.push(expanded_item);
                    splice_parts.push(heap.list(&[list_sym, expanded_item]));
                }
            }
            if !has_splice {
                return Ok(heap.list(&plain_elems));
            }
            let fn_vector = heap.list(&[fn_sym, vector_sym]);
            let appended = heap.list(&splice_parts);
            return Ok(heap.list(&[apply_sym, fn_vector, appended]));
        }

        if !form.is_cons() {
            return Ok(heap.list(&[quote_sym, form]));
        }

        let head = heap.car(form).unwrap_or(Value::NIL);
        if head == uq {
            let cdr = heap.cdr(form).unwrap_or(Value::NIL);
            return Ok(heap.car(cdr).unwrap_or(Value::NIL));
        }

        // Walk proper or dotted list elements (stopping before a dotted `,tail` = `(UNQUOTE ...)`)
        let mut parts = Vec::new();
        let mut cur = form;
        while let Some(cid) = cur.as_cons() {
            let item = heap.conses.car(cid);
            if item == uq {
                break;
            }
            if item.is_cons() && heap.car(item).unwrap_or(Value::NIL) == uqs {
                let cdr = heap.cdr(item).unwrap_or(Value::NIL);
                let spliced = heap.car(cdr).unwrap_or(Value::NIL);
                parts.push(spliced);
            } else {
                let expanded_item = self.expand_quasiquote(item, heap)?;
                parts.push(heap.list(&[list_sym, expanded_item]));
            }
            cur = heap.conses.cdr(cid);
        }

        if !cur.is_nil() {
            let expanded_tail = self.expand_quasiquote(cur, heap)?;
            if parts.len() == 1 && heap.car(parts[0]).unwrap_or(Value::NIL) == list_sym {
                // Simple `(a . b)`
                let first_list = parts[0];
                let first_arg = heap
                    .car(heap.cdr(first_list).unwrap_or(Value::NIL))
                    .unwrap_or(Value::NIL);
                return Ok(heap.list(&[cons_sym, first_arg, expanded_tail]));
            }
            parts.push(expanded_tail);
        }

        let mut acc = Vec::with_capacity(parts.len() + 1);
        acc.push(append_sym);
        acc.extend(parts);
        Ok(heap.list(&acc))
    }

    fn read_list_ctx<C: ReadEvalContext>(&mut self, ctx: &mut C) -> Result<Value, ReadError> {
        let start = self.pos;
        let s_line = self.line;
        let s_col = self.col;
        self.bump(); // consume '('

        let mut elements = Vec::new();
        let mut dotted_tail = None;

        loop {
            self.skip_whitespace_and_comments()?;
            if self.is_eof() {
                return Err(ReadError {
                    message: format!("Unclosed '(' opened at {s_line}:{s_col}"),
                    span: self.current_span(start, s_line, s_col),
                    agent_hint: Some("Append ')' to close list form".to_string()),
                });
            }
            if self.peek() == Some(b')') {
                self.bump();
                break;
            }
            // Check for dotted pair `.` token
            if self.peek() == Some(b'.')
                && self
                    .bytes
                    .get(self.pos + 1)
                    .is_none_or(|c| c.is_ascii_whitespace() || *c == b'(' || *c == b')')
            {
                self.bump();
                if self.read_suppress {
                    // Under *READ-SUPPRESS*, accept arbitrary tokens inside (...) cleanly.
                    continue;
                }
                if elements.is_empty() {
                    return Err(ReadError {
                        message: "Illegal dotted pair: nothing before '.'".to_string(),
                        span: self.current_span(start, s_line, s_col),
                        agent_hint: None,
                    });
                }
                let tail = self.read_form_ctx(ctx)?;
                dotted_tail = Some(tail);
                self.skip_whitespace_and_comments()?;
                if self.peek() != Some(b')') {
                    return Err(ReadError {
                        message: "Expected ')' immediately after dotted pair tail".to_string(),
                        span: self.current_span(start, s_line, s_col),
                        agent_hint: None,
                    });
                }
                self.bump();
                break;
            }

            let Some(elem) = self.read_form_opt_ctx(ctx)? else {
                continue;
            };
            elements.push(elem);
        }

        if self.read_suppress {
            return Ok(Value::NIL);
        }
        let acc = {
            let heap = ctx.heap_mut();
            let mut acc = dotted_tail.unwrap_or(Value::NIL);
            for &item in elements.iter().rev() {
                acc = heap.cons(item, acc);
            }
            acc
        };
        ctx.record_form_span(acc, self.current_span(start, s_line, s_col));
        Ok(acc)
    }

    fn read_string(&mut self, heap: &mut Heap) -> Result<Value, ReadError> {
        let start = self.pos;
        let s_line = self.line;
        let s_col = self.col;
        self.bump(); // consume opening '"'

        let mut buf = String::new();
        loop {
            let Some(b) = self.bump() else {
                return Err(ReadError {
                    message: format!("Unterminated string literal starting at {s_line}:{s_col}"),
                    span: self.current_span(start, s_line, s_col),
                    agent_hint: Some("Append '\"' to close string literal".to_string()),
                });
            };
            if b == b'"' {
                break;
            }
            if b == b'\\' {
                let Some(esc_ch) = self.src.get(self.pos..).and_then(|s| s.chars().next()) else {
                    return Err(ReadError {
                        message: "EOF after '\\' in string literal".to_string(),
                        span: self.current_span(start, s_line, s_col),
                        agent_hint: None,
                    });
                };
                for _ in 0..esc_ch.len_utf8() {
                    self.bump();
                }
                match esc_ch {
                    'n' => buf.push('\n'),
                    't' => buf.push('\t'),
                    'r' => buf.push('\r'),
                    '"' => buf.push('"'),
                    '\\' => buf.push('\\'),
                    other => buf.push(other),
                }
            } else {
                // Handle multi-byte UTF-8 properly
                let char_start = self.pos - 1;
                let rest = &self.src[char_start..];
                let ch = rest.chars().next().unwrap_or('\0');
                for _ in 1..ch.len_utf8() {
                    self.bump();
                }
                buf.push(ch);
            }
        }
        Ok(heap.alloc_str(&buf))
    }

    fn read_dispatch_ctx<C: ReadEvalContext>(
        &mut self,
        ctx: &mut C,
    ) -> Result<Option<Value>, ReadError> {
        let start = self.pos;
        let s_line = self.line;
        let s_col = self.col;
        self.bump(); // consume '#'

        let Some(d_first) = self.bump() else {
            return Err(ReadError {
                message: "Unexpected EOF after '#'".to_string(),
                span: self.current_span(start, s_line, s_col),
                agent_hint: None,
            });
        };

        let mut infix: Option<usize> = None;
        let mut d = d_first;
        if d.is_ascii_digit() {
            let mut n = (d - b'0') as usize;
            while let Some(next_b) = self.peek() {
                if next_b.is_ascii_digit() {
                    n = n
                        .saturating_mul(10)
                        .saturating_add((next_b - b'0') as usize);
                    self.bump();
                } else {
                    break;
                }
            }
            infix = Some(n);
            d = self.bump().ok_or_else(|| ReadError {
                message: "Unexpected EOF after '#' infix digit".to_string(),
                span: self.current_span(start, s_line, s_col),
                agent_hint: None,
            })?;
        }

        match d {
            b'+' | b'-' => {
                // Reader conditional `#+feature form` or `#-feature form`
                if self.read_suppress {
                    let _ = self.read_form_ctx(ctx)?;
                    let _ = self.read_form_ctx(ctx)?;
                    return Ok(Some(Value::NIL));
                }
                let feat_expr = self.read_form_ctx(ctx)?;
                let matched = self.eval_feature_expr(feat_expr, ctx.heap());
                let include = if d == b'+' { matched } else { !matched };
                let prev_suppress = self.read_suppress;
                self.read_suppress = prev_suppress || !include;
                let target_res = self.read_form_ctx(ctx);
                self.read_suppress = prev_suppress;
                let target_form = target_res?;
                if include {
                    Ok(Some(target_form))
                } else {
                    Ok(None)
                }
            }
            b'.' => {
                // Read-time evaluation `#.form`
                let form = self.read_form_ctx(ctx)?;
                if self.read_suppress {
                    return Ok(Some(Value::NIL));
                }
                let val = ctx.eval_read_time(form).map_err(|msg| ReadError {
                    message: msg,
                    span: self.current_span(start, s_line, s_col),
                    agent_hint: Some("Check #. read-time expression and *READ-EVAL*".to_string()),
                })?;
                Ok(Some(val))
            }
            b'\'' => {
                // `#'foo` -> `(FUNCTION foo)`
                let inner = self.read_form_ctx(ctx)?;
                if self.read_suppress {
                    return Ok(Some(Value::NIL));
                }
                let heap = ctx.heap_mut();
                let fn_sym = heap.symbols.intern_cl("FUNCTION");
                Ok(Some(heap.list(&[fn_sym, inner])))
            }
            b'(' => {
                // Vector literal `#(1 2 3)`
                self.pos -= 1; // put '(' back so `read_list_ctx` can parse elements
                let list_val = self.read_list_ctx(ctx)?;
                if self.read_suppress {
                    return Ok(Some(Value::NIL));
                }
                let heap = ctx.heap_mut();
                let elems = heap.list_to_vec(list_val).map_err(|msg| ReadError {
                    message: msg,
                    span: self.current_span(start, s_line, s_col),
                    agent_hint: None,
                })?;
                Ok(Some(heap.alloc_vector(elems)))
            }
            b'\\' => {
                // Character literal `#\a`, `#\Space`, `#\Newline`, `#\Tab`, or UTF-8 chars
                let tok_start = self.pos;
                if let Some(first_ch) = self.src.get(self.pos..).and_then(|s| s.chars().next()) {
                    for _ in 0..first_ch.len_utf8() {
                        self.bump();
                    }
                    if first_ch.is_ascii() {
                        while let Some(c) = self.peek() {
                            if c.is_ascii_alphanumeric() || c == b'-' || c == b'_' {
                                self.bump();
                            } else {
                                break;
                            }
                        }
                    }
                    if self.read_suppress {
                        return Ok(Some(Value::NIL));
                    }
                    let name = &self.src[tok_start..self.pos];
                    let ch = if name.chars().nth(1).is_none() {
                        first_ch
                    } else {
                        match name.to_ascii_lowercase().as_str() {
                            "space" => ' ',
                            "newline" | "linefeed" => '\n',
                            "tab" => '\t',
                            "return" => '\r',
                            "backspace" => '\x08',
                            "page" => '\x0c',
                            "rubout" => '\x7f',
                            "nul" | "null" => '\0',
                            _ => first_ch,
                        }
                    };
                    Ok(Some(Value::from_char(ch)))
                } else {
                    Err(ReadError {
                        message: "EOF after '#\\'".to_string(),
                        span: self.current_span(start, s_line, s_col),
                        agent_hint: None,
                    })
                }
            }
            b'x' | b'X' => {
                if self.read_suppress {
                    self.read_symbol_token();
                    return Ok(Some(Value::NIL));
                }
                self.read_radix_int(16, start, s_line, s_col, ctx.heap_mut())
                    .map(Some)
            }
            b'b' | b'B' => {
                if self.read_suppress {
                    self.read_symbol_token();
                    return Ok(Some(Value::NIL));
                }
                self.read_radix_int(2, start, s_line, s_col, ctx.heap_mut())
                    .map(Some)
            }
            b'o' | b'O' => {
                if self.read_suppress {
                    self.read_symbol_token();
                    return Ok(Some(Value::NIL));
                }
                self.read_radix_int(8, start, s_line, s_col, ctx.heap_mut())
                    .map(Some)
            }
            b'c' | b'C' => {
                // Complex number literal `#C(real imag)`
                let pair_list = self.read_form_ctx(ctx)?;
                if self.read_suppress {
                    return Ok(Some(Value::NIL));
                }
                let heap = ctx.heap_mut();
                let parts = heap.list_to_vec(pair_list).map_err(|msg| ReadError {
                    message: msg,
                    span: self.current_span(start, s_line, s_col),
                    agent_hint: None,
                })?;
                if parts.len() != 2 {
                    return Err(ReadError {
                        message: "#C(...) requires exactly 2 elements (real imag)".to_string(),
                        span: self.current_span(start, s_line, s_col),
                        agent_hint: None,
                    });
                }
                Ok(Some(heap.alloc_complex(parts[0], parts[1])))
            }
            b':' => {
                // Uninterned gensym `#:G1`
                let (tok, _, _) = self.read_symbol_token();
                if self.read_suppress {
                    return Ok(Some(Value::NIL));
                }
                let sym = ctx.heap_mut().symbols.make_uninterned(&tok);
                Ok(Some(sym))
            }
            b'*' => {
                // Bit-vector literal `#*1010` or `#4*1`
                if self.read_suppress {
                    self.read_symbol_token();
                    return Ok(Some(Value::NIL));
                }
                let mut bits = Vec::new();
                while let Some(b) = self.peek() {
                    if b.is_ascii_whitespace()
                        || matches!(b, b'(' | b')' | b'\'' | b'`' | b',' | b'"' | b';')
                    {
                        break;
                    }
                    self.bump();
                    match b {
                        b'0' => bits.push(0),
                        b'1' => bits.push(1),
                        _ => {
                            return Err(ReadError {
                                message: format!(
                                    "Illegal character '{}' in '#*' bit-vector",
                                    b as char
                                ),
                                span: self.current_span(start, s_line, s_col),
                                agent_hint: None,
                            });
                        }
                    }
                }
                if let Some(len) = infix {
                    if len > 0 && bits.is_empty() {
                        return Err(ReadError {
                            message: format!(
                                "Bit-vector literal '#{len}*' requires at least one bit"
                            ),
                            span: self.current_span(start, s_line, s_col),
                            agent_hint: None,
                        });
                    }
                    if bits.len() > len {
                        return Err(ReadError {
                            message: format!(
                                "Bit-vector literal has {} bits, exceeding '#{len}*'",
                                bits.len()
                            ),
                            span: self.current_span(start, s_line, s_col),
                            agent_hint: None,
                        });
                    }
                    let pad = *bits.last().unwrap_or(&0);
                    bits.resize(len, pad);
                }
                Ok(Some(ctx.heap_mut().alloc_bit_vector(bits, None, false)))
            }
            b'p' | b'P' => {
                let arg = self.read_form_ctx(ctx)?;
                if self.read_suppress {
                    return Ok(Some(Value::NIL));
                }
                let Some(s) = ctx.heap().get_str(arg) else {
                    return Err(ReadError {
                        message: "Expected pathname namestring after '#P'".to_string(),
                        span: self.current_span(start, s_line, s_col),
                        agent_hint: None,
                    });
                };
                Ok(Some(ctx.make_pathname_from_str(&s).unwrap_or(arg)))
            }
            b's' | b'S' => {
                let form = self.read_form_ctx(ctx)?;
                if self.read_suppress {
                    return Ok(Some(Value::NIL));
                }
                match ctx.make_struct_from_form(form) {
                    Ok(Some(inst)) => Ok(Some(inst)),
                    Ok(None) => Ok(Some(form)),
                    Err(msg) => Err(ReadError {
                        message: msg,
                        span: self.current_span(start, s_line, s_col),
                        agent_hint: None,
                    }),
                }
            }
            b'=' => {
                if self.read_suppress {
                    let _ = self.read_form_opt_ctx(ctx)?;
                    return Ok(Some(Value::NIL));
                }
                let n = infix.ok_or_else(|| ReadError {
                    message: "Reader label '#=' requires an integer label (e.g. #1=...)".to_string(),
                    span: self.current_span(start, s_line, s_col),
                    agent_hint: None,
                })?;
                let placeholder = ctx
                    .heap_mut()
                    .symbols
                    .make_uninterned(&format!("__READER_LABEL_{n}_"));
                let prev = self.labels.insert(n, placeholder);
                let val = self.read_form_opt_ctx(ctx)?.ok_or_else(|| ReadError {
                    message: format!("Unexpected EOF after '#{n}='"),
                    span: self.current_span(start, s_line, s_col),
                    agent_hint: None,
                })?;
                if val == placeholder {
                    return Err(ReadError {
                        message: format!("Circular self-reference '#{n}=#{n}#'"),
                        span: self.current_span(start, s_line, s_col),
                        agent_hint: None,
                    });
                }
                let mut visited = std::collections::HashSet::new();
                patch_reader_label(ctx.heap_mut(), val, placeholder, val, &mut visited);
                self.labels.insert(n, val);
                let _ = prev;
                Ok(Some(val))
            }
            b'#' => {
                if self.read_suppress {
                    return Ok(Some(Value::NIL));
                }
                let n = infix.ok_or_else(|| ReadError {
                    message: "Reader backreference '##' requires an integer label (e.g. #1#)".to_string(),
                    span: self.current_span(start, s_line, s_col),
                    agent_hint: None,
                })?;
                let val = self.labels.get(&n).copied().ok_or_else(|| ReadError {
                    message: format!("Undefined reader label '#{n}#'"),
                    span: self.current_span(start, s_line, s_col),
                    agent_hint: None,
                })?;
                Ok(Some(val))
            }
            b'a' | b'A' => {
                let contents = self.read_form_opt_ctx(ctx)?.unwrap_or(Value::NIL);
                if self.read_suppress {
                    return Ok(Some(Value::NIL));
                }
                let rank = infix.ok_or_else(|| ReadError {
                    message: "Array literal '#A' requires a rank (e.g. #2A(...))".to_string(),
                    span: self.current_span(start, s_line, s_col),
                    agent_hint: None,
                })?;
                if rank == 0 {
                    let arr = ctx.heap_mut().alloc_vector(vec![contents]);
                    ctx.heap_mut().set_vector_dimensions(arr, Vec::new());
                    return Ok(Some(arr));
                }
                let mut dims = Vec::with_capacity(rank);
                let mut elems = Vec::new();
                collect_array_dims_and_elems(
                    ctx.heap(),
                    contents,
                    rank,
                    0,
                    &mut dims,
                    &mut elems,
                )
                .map_err(|msg| ReadError {
                    message: msg,
                    span: self.current_span(start, s_line, s_col),
                    agent_hint: None,
                })?;
                let arr = ctx.heap_mut().alloc_vector(elems);
                if rank != 1 {
                    ctx.heap_mut().set_vector_dimensions(arr, dims);
                }
                Ok(Some(arr))
            }
            b'r' | b'R' => {
                if self.read_suppress {
                    self.read_symbol_token();
                    return Ok(Some(Value::NIL));
                }
                let Some(radix_val) = infix else {
                    return Err(ReadError {
                        message: "Radix literal '#R' requires an integer radix (e.g. #3R120)".to_string(),
                        span: self.current_span(start, s_line, s_col),
                        agent_hint: None,
                    });
                };
                let radix = radix_val as u32;
                if !(2..=36).contains(&radix) {
                    return Err(ReadError {
                        message: format!("Invalid radix #{radix}R (must be 2..36)"),
                        span: self.current_span(start, s_line, s_col),
                        agent_hint: None,
                    });
                }
                self.read_radix_int(radix, start, s_line, s_col, ctx.heap_mut())
                    .map(Some)
            }
            other => {
                if self.read_suppress {
                    self.read_symbol_token();
                    return Ok(Some(Value::NIL));
                }
                Err(ReadError {
                    message: format!("Unknown reader dispatch macro '#{}'", other as char),
                    span: self.current_span(start, s_line, s_col),
                    agent_hint: None,
                })
            }
        }
    }

    fn eval_feature_expr(&self, expr: Value, heap: &Heap) -> bool {
        if let Some(sym_raw) = expr.as_symbol_raw() {
            let name = heap.symbols.name(rucl_core::SymbolId(sym_raw));
            let clean = name.strip_prefix(':').unwrap_or(name);
            return self.features.iter().any(|f| f.eq_ignore_ascii_case(clean));
        }
        if let Ok(items) = heap.list_to_vec(expr) {
            if let Some(first) = items.first().and_then(|v| v.as_symbol_raw()) {
                let op = heap.symbols.name(rucl_core::SymbolId(first));
                match op {
                    "AND" => return items[1..].iter().all(|&x| self.eval_feature_expr(x, heap)),
                    "OR" => return items[1..].iter().any(|&x| self.eval_feature_expr(x, heap)),
                    "NOT" => {
                        return items
                            .get(1)
                            .is_some_and(|&x| !self.eval_feature_expr(x, heap));
                    }
                    _ => {}
                }
            }
        }
        false
    }

    fn read_radix_int(
        &mut self,
        radix: u32,
        start: usize,
        s_line: u32,
        s_col: u32,
        heap: &mut Heap,
    ) -> Result<Value, ReadError> {
        let (tok, _, _) = self.read_symbol_token();
        if let Some((lhs, rhs)) = tok.split_once('/')
            && !rhs.starts_with(['+', '-'])
            && let (Some(num), Some(den)) = (
                BigInt::from_str_radix(lhs, radix),
                BigInt::from_str_radix(rhs, radix),
            )
            && !den.is_zero()
        {
            return heap.alloc_ratio_big(num, den).map_err(|msg| ReadError {
                message: msg,
                span: self.current_span(start, s_line, s_col),
                agent_hint: None,
            });
        }
        BigInt::from_str_radix(&tok, radix)
            .map(|n| heap.alloc_bigint(n))
            .ok_or_else(|| ReadError {
                message: format!("Invalid base-{radix} integer: {tok}"),
                span: self.current_span(start, s_line, s_col),
                agent_hint: None,
            })
    }

    fn read_symbol_token(&mut self) -> (String, bool, Option<(usize, usize)>) {
        let mut chars: Vec<(char, bool)> = Vec::new();
        let mut in_bars = false;
        let mut has_escape = false;
        let mut colon_char_idx: Option<(usize, usize)> = None;
        while let Some(b) = self.peek() {
            if !in_bars
                && (b.is_ascii_whitespace()
                    || matches!(b, b'(' | b')' | b'\'' | b'`' | b',' | b'"' | b';'))
            {
                break;
            }
            self.bump();
            if b == b'\\' {
                has_escape = true;
                if let Some(esc_ch) = self.src.get(self.pos..).and_then(|s| s.chars().next()) {
                    for _ in 0..esc_ch.len_utf8() {
                        self.bump();
                    }
                    chars.push((esc_ch, true));
                }
            } else if b == b'|' {
                has_escape = true;
                in_bars = !in_bars;
            } else if in_bars {
                let char_start = self.pos - 1;
                let ch = self.src[char_start..].chars().next().unwrap_or(b as char);
                for _ in 1..ch.len_utf8() {
                    self.bump();
                }
                chars.push((ch, true));
            } else if b == b':' {
                let colon_idx = chars.len();
                chars.push((':', false));
                let clen = if self.peek() == Some(b':') {
                    self.bump();
                    chars.push((':', false));
                    2
                } else {
                    1
                };
                if colon_char_idx.is_none() {
                    colon_char_idx = Some((colon_idx, clen));
                }
            } else {
                let char_start = self.pos - 1;
                let ch = self.src[char_start..].chars().next().unwrap_or(b as char);
                for _ in 1..ch.len_utf8() {
                    self.bump();
                }
                chars.push((ch, false));
            }
        }
        match self.readtable_case {
            ReadtableCase::Upcase => {
                for (ch, esc) in &mut chars {
                    if !*esc && ch.is_ascii_lowercase() {
                        *ch = ch.to_ascii_uppercase();
                    }
                }
            }
            ReadtableCase::Downcase => {
                for (ch, esc) in &mut chars {
                    if !*esc && ch.is_ascii_uppercase() {
                        *ch = ch.to_ascii_lowercase();
                    }
                }
            }
            ReadtableCase::Preserve => {}
            ReadtableCase::Invert => {
                let mut saw_upper = false;
                let mut saw_lower = false;
                for &(ch, esc) in &chars {
                    if !esc {
                        if ch.is_ascii_uppercase() {
                            saw_upper = true;
                        } else if ch.is_ascii_lowercase() {
                            saw_lower = true;
                        }
                    }
                }
                if saw_upper && !saw_lower {
                    for (ch, esc) in &mut chars {
                        if !*esc && ch.is_ascii_uppercase() {
                            *ch = ch.to_ascii_lowercase();
                        }
                    }
                } else if saw_lower && !saw_upper {
                    for (ch, esc) in &mut chars {
                        if !*esc && ch.is_ascii_lowercase() {
                            *ch = ch.to_ascii_uppercase();
                        }
                    }
                }
            }
        }
        let mut tok = String::with_capacity(chars.len());
        let mut unescaped_colon = None;
        for (idx, (ch, _)) in chars.into_iter().enumerate() {
            if let Some((c_idx, clen)) = colon_char_idx
                && idx == c_idx
            {
                unescaped_colon = Some((tok.len(), clen));
            }
            tok.push(ch);
        }
        (tok, has_escape, unescaped_colon)
    }

    fn read_atom_or_number(&mut self, heap: &mut Heap) -> Result<Value, ReadError> {
        let (raw_tok, has_escape, unescaped_colon) = self.read_symbol_token();
        if self.read_suppress {
            return Ok(Value::NIL);
        }
        let radix = self.read_base.clamp(2, 36);
        // Common Lisp `1+` and `1-` are standard functions, not numbers!
        // Escaped tokens (`\123`, `|123|`) always read as symbols, never numbers.
        if !has_escape && raw_tok != "1+" && raw_tok != "1-" {
            if let Ok(n) = i128::from_str_radix(&raw_tok, radix) {
                return Ok(heap.alloc_int(n));
            }
            if let Some(big) = BigInt::from_str_radix(&raw_tok, radix) {
                return Ok(heap.alloc_bigint(big));
            }
            // ANSI CL 2.3.1: Decimal integers may end in a trailing dot (e.g., `3.`, `-3.`, `+1.`) in base 10.
            if let Some(int_tok) = raw_tok.strip_suffix('.') {
                if let Ok(n) = int_tok.parse::<i128>() {
                    return Ok(heap.alloc_int(n));
                }
                if let Some(big) = BigInt::from_str_radix(int_tok, 10) {
                    return Ok(heap.alloc_bigint(big));
                }
            }
            // Exact Ratio literal (`num/den` in `*read-base*`)
            if let Some((num_s, den_s)) = raw_tok.split_once('/')
                && !num_s.is_empty()
                && !den_s.is_empty()
                && !den_s.starts_with(['+', '-'])
                && den_s.chars().all(|c| c.is_digit(radix))
            {
                if let (Ok(num), Ok(den)) = (
                    i128::from_str_radix(num_s, radix),
                    i128::from_str_radix(den_s, radix),
                ) && den > 0
                    && let Ok(ratio_val) = heap.alloc_ratio(num, den)
                {
                    return Ok(ratio_val);
                }
                if let (Some(num), Some(den)) = (
                    BigInt::from_str_radix(num_s, radix),
                    BigInt::from_str_radix(den_s, radix),
                ) && den.is_positive()
                    && let Ok(ratio_val) = heap.alloc_ratio_big(num, den)
                {
                    return Ok(ratio_val);
                }
            }
            // Check Common Lisp float markers (`1.5`, `1.5d0`, `1.5f0`, `1e-3`)
            if raw_tok.bytes().any(|b| b.is_ascii_digit()) {
                let up = raw_tok.to_ascii_uppercase();
                let is_double = up.contains('D') || up.contains('L');
                let normalized = up.replace(['D', 'F', 'S', 'L'], "E");
                if up.contains('.')
                    || up.contains('D')
                    || up.contains('F')
                    || up.contains('S')
                    || up.contains('E')
                {
                    if is_double {
                        if let Ok(f) = normalized.parse::<f64>()
                            && f.is_finite()
                        {
                            return Ok(heap.alloc_f64(f));
                        }
                    } else if let Ok(f) = normalized.parse::<f32>()
                        && f.is_finite()
                    {
                        return Ok(Value::from_f32(f));
                    }
                }
            }
        }
        match unescaped_colon {
            None => {
                let id = heap.symbols.intern_in(heap.symbols.current_pkg, &raw_tok);
                Ok(Value::from_symbol_raw(id.0))
            }
            Some((0, clen)) => {
                let kw = &raw_tok[clen..];
                let id = heap.symbols.intern_in(heap.symbols.keyword_pkg, kw);
                Ok(Value::from_symbol_raw(id.0))
            }
            Some((cpos, clen)) => {
                let pkg_part = &raw_tok[..cpos];
                let sym_part = &raw_tok[cpos + clen..];
                let pkg = heap
                    .symbols
                    .find_package(pkg_part)
                    .unwrap_or(heap.symbols.current_pkg);
                let id = heap.symbols.intern_in(pkg, sym_part);
                Ok(Value::from_symbol_raw(id.0))
            }
        }
    }
}

fn patch_reader_label(
    heap: &mut Heap,
    cur: Value,
    placeholder: Value,
    replacement: Value,
    visited: &mut std::collections::HashSet<u64>,
) {
    if !visited.insert(cur.0) {
        return;
    }
    if let Some(cid) = cur.as_cons() {
        let a = heap.conses.car(cid);
        let d = heap.conses.cdr(cid);
        if a == placeholder {
            heap.conses.set_car(cid, replacement);
        } else {
            patch_reader_label(heap, a, placeholder, replacement, visited);
        }
        if d == placeholder {
            heap.conses.set_cdr(cid, replacement);
        } else {
            patch_reader_label(heap, d, placeholder, replacement, visited);
        }
    } else if let Some((_, v_idx)) = cur.as_vector()
        && let Some(rucl_core::SpecializedVector::General(items)) =
            heap.vectors.get_mut(v_idx as usize)
    {
        let mut nested = Vec::new();
        for item in items.iter_mut() {
            if *item == placeholder {
                *item = replacement;
            } else if item.is_cons() || item.as_vector().is_some() {
                nested.push(*item);
            }
        }
        for sub in nested {
            patch_reader_label(heap, sub, placeholder, replacement, visited);
        }
    }
}

fn collect_array_dims_and_elems(
    heap: &Heap,
    val: Value,
    rank: usize,
    depth: usize,
    dims: &mut Vec<usize>,
    elems: &mut Vec<Value>,
) -> Result<(), String> {
    if depth == rank {
        elems.push(val);
        return Ok(());
    }
    let items: Vec<Value> = if val.is_list() {
        heap.list_to_vec(val)?
    } else if let Some((_, v_idx)) = val.as_vector() {
        match &heap.vectors[v_idx as usize] {
            rucl_core::SpecializedVector::General(v) => v.clone(),
            rucl_core::SpecializedVector::String(s) => s.chars().map(Value::from_char).collect(),
            rucl_core::SpecializedVector::F64(v) => {
                return Err(format!("Unsupported F64 nested vector in #A: {}", v.len()));
            }
            rucl_core::SpecializedVector::I32(v) => {
                v.iter().map(|&n| Value::from_fixnum(i64::from(n))).collect()
            }
            rucl_core::SpecializedVector::U8(v) => {
                v.iter().map(|&n| Value::from_fixnum(i64::from(n))).collect()
            }
        }
    } else {
        return Err("Expected sequence in #A array literal".to_string());
    };
    if dims.len() == depth {
        dims.push(items.len());
    } else if dims[depth] != items.len() {
        return Err(format!(
            "Inconsistent #A array dimension at axis {depth}: expected {}, got {}",
            dims[depth],
            items.len()
        ));
    }
    for item in items {
        collect_array_dims_and_elems(heap, item, rank, depth + 1, dims, elems)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reader_lists_dotted_pairs_and_comments() {
        let mut heap = Heap::new();
        let forms = Reader::read_all(
            r#"
            ; Line comment
            #| Nested #| block |# comment |#
            (defun square (x) (* x x))
            (a . b)
            #(10 20 30)
            "#,
            &mut heap,
        )
        .unwrap();

        assert_eq!(forms.len(), 3);
        assert_eq!(heap.prin1(forms[0]), "(DEFUN SQUARE (X) (* X X))");
        assert_eq!(heap.prin1(forms[1]), "(A . B)");
        assert_eq!(heap.prin1(forms[2]), "#(10 20 30)");
    }

    #[test]
    fn test_reader_backquote_unquote_and_splicing() {
        let mut heap = Heap::new();
        let forms = Reader::read_all("`(a ,b ,@c)", &mut heap).unwrap();
        assert_eq!(heap.prin1(forms[0]), "(APPEND (LIST (QUOTE A)) (LIST B) C)");
    }

    #[test]
    fn test_reader_agent_friendly_error_spans_and_hints() {
        let mut heap = Heap::new();
        let err = Reader::read_all("(defun broken (x)\n  (+ x 1)", &mut heap).unwrap_err();
        assert_eq!(err.span.line, 1);
        assert!(err.agent_hint.unwrap().contains("Append ')'"));
    }

    #[test]
    fn test_reader_conditionals_sbcl_and_rucl_features() {
        let mut heap = Heap::new();
        let forms = Reader::read_all(
            "(list #+sbcl :on-sbcl #-sbcl :not-sbcl #+(and rucl unix) :rucl-unix #+(or clisp ecl) :gpl)",
            &mut heap,
        )
        .unwrap();
        assert_eq!(heap.prin1(forms[0]), "(LIST :ON-SBCL :RUCL-UNIX)");
    }

    #[test]
    fn test_reader_backslash_single_escape_and_numeric_protection() {
        let mut heap = Heap::new();
        let forms =
            Reader::read_all("(list '\\(-pos '\\)-pos '\\123 '|123| '\\aB)", &mut heap).unwrap();
        assert_eq!(forms.len(), 1);
        let form = forms[0];
        let items = heap.list_to_vec(form).unwrap();
        for (idx, expected) in [
            (1usize, "(-POS"),
            (2usize, ")-POS"),
            (3usize, "123"),
            (4usize, "123"),
            (5usize, "aB"),
        ] {
            let quoted = heap.list_to_vec(items[idx]).unwrap();
            let sym_val = quoted[1];
            assert!(
                sym_val.is_symbol(),
                "expected symbol at index {idx}, got {:?}",
                heap.prin1(sym_val)
            );
            let sym_id = rucl_core::SymbolId(sym_val.as_symbol_raw().unwrap());
            assert_eq!(heap.symbols.name(sym_id), expected);
        }
    }

    #[test]
    fn test_reader_bit_vector_literals() {
        let mut heap = Heap::new();
        let forms = Reader::read_all("(list #* #*1011 #4*1 #4*10)", &mut heap).unwrap();
        assert_eq!(heap.prin1(forms[0]), "(LIST #* #*1011 #*1111 #*1000)");
    }

    #[test]
    fn test_reader_read_all_with_spans_preserves_exact_slices() {
        let src = "; leading header\n#| block\ncomment |#\n(defun keep () 1)\n\n; mid comment\n(defun target (x)\n  (+ x 2))\n; trailer\n";
        let mut heap = Heap::new();
        let pairs = Reader::read_all_with_spans(src, &mut heap).unwrap();
        assert_eq!(pairs.len(), 2);
        assert_eq!(&src[pairs[0].1.start..pairs[0].1.end], "(defun keep () 1)");
        assert_eq!(
            &src[pairs[1].1.start..pairs[1].1.end],
            "(defun target (x)\n  (+ x 2))"
        );
    }
}
