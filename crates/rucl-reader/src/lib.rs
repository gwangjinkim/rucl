//! `rucl-reader`: Eclector-inspired Common Lisp Reader with byte-offset `Span` tracking,
//! SBCL-compatible backquote expansion (`'`, `` ` ``, `,`, `,@`), `#()` vectors,
//! `#\Char`, `#x`/`#b`/`#o` radix integers, and Parinfer-style parenthesis diagnostics.

use rucl_core::{Heap, Value};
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

pub struct Reader<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: u32,
    col: u32,
    /// Active `*features*` keywords for `#+` and `#-` reader conditionals.
    pub features: Vec<String>,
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
        }
    }

    /// Read all top-level forms from `src`.
    pub fn read_all(src: &'a str, heap: &mut Heap) -> Result<Vec<Value>, ReadError> {
        let mut reader = Self::new(src);
        let mut forms = Vec::new();
        while let Some(val) = reader.read_next(heap)? {
            forms.push(val);
        }
        Ok(forms)
    }

    /// Read the next top-level S-expression, returning `Ok(None)` on EOF.
    pub fn read_next(&mut self, heap: &mut Heap) -> Result<Option<Value>, ReadError> {
        loop {
            self.skip_whitespace_and_comments()?;
            if self.is_eof() {
                return Ok(None);
            }
            if let Some(val) = self.read_form_opt(heap)? {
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

    fn read_form(&mut self, heap: &mut Heap) -> Result<Value, ReadError> {
        loop {
            self.skip_whitespace_and_comments()?;
            if let Some(v) = self.read_form_opt(heap)? {
                return Ok(v);
            }
        }
    }

    /// Reads a form, or returns `Ok(None)` if a `#+` / `#-` reader conditional skipped the form!
    fn read_form_opt(&mut self, heap: &mut Heap) -> Result<Option<Value>, ReadError> {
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
            b'(' => self.read_list(heap).map(Some),
            b')' => Err(ReadError {
                message: "Unmatched closing parenthesis ')'".to_string(),
                span: self.current_span(start, s_line, s_col),
                agent_hint: Some("Remove extra ')' or add matching '('".to_string()),
            }),
            b'\'' => {
                self.bump();
                let inner = self.read_form(heap)?;
                let quote_sym = heap.symbols.intern_cl("QUOTE");
                Ok(Some(heap.list(&[quote_sym, inner])))
            }
            b'`' => {
                self.bump();
                let inner = self.read_form(heap)?;
                self.expand_quasiquote(inner, heap).map(Some)
            }
            b',' => {
                self.bump();
                let is_splicing = if self.peek() == Some(b'@') {
                    self.bump();
                    true
                } else {
                    false
                };
                let inner = self.read_form(heap)?;
                let marker = if is_splicing {
                    heap.symbols.intern("RUCL::UNQUOTE-SPLICING")
                } else {
                    heap.symbols.intern("RUCL::UNQUOTE")
                };
                Ok(Some(heap.list(&[marker, inner])))
            }
            b'"' => self.read_string(heap).map(Some),
            b'#' => self.read_dispatch(heap),
            _ => self.read_atom_or_number(heap).map(Some),
        }
    }

    /// Expand Common Lisp backquote `` `(...) `` into standard `CONS`, `LIST`, and `APPEND` forms.
    fn expand_quasiquote(&self, form: Value, heap: &mut Heap) -> Result<Value, ReadError> {
        let uq = heap.symbols.intern("RUCL::UNQUOTE");
        let uqs = heap.symbols.intern("RUCL::UNQUOTE-SPLICING");
        let quote_sym = heap.symbols.intern_cl("QUOTE");
        let append_sym = heap.symbols.intern_cl("APPEND");
        let list_sym = heap.symbols.intern_cl("LIST");
        let cons_sym = heap.symbols.intern_cl("CONS");

        if !form.is_cons() {
            return Ok(heap.list(&[quote_sym, form]));
        }

        let head = heap.car(form).unwrap_or(Value::NIL);
        if head == uq {
            let cdr = heap.cdr(form).unwrap_or(Value::NIL);
            return Ok(heap.car(cdr).unwrap_or(Value::NIL));
        }

        // Walk proper or dotted list elements
        let mut parts = Vec::new();
        let mut cur = form;
        while let Some(cid) = cur.as_cons() {
            let item = heap.conses.car(cid);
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
            if parts.len() == 1 {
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

    fn read_list(&mut self, heap: &mut Heap) -> Result<Value, ReadError> {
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
                if elements.is_empty() {
                    return Err(ReadError {
                        message: "Illegal dotted pair: nothing before '.'".to_string(),
                        span: self.current_span(start, s_line, s_col),
                        agent_hint: None,
                    });
                }
                let tail = self.read_form(heap)?;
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

            let Some(elem) = self.read_form_opt(heap)? else {
                continue;
            };
            elements.push(elem);
        }

        let mut acc = dotted_tail.unwrap_or(Value::NIL);
        for &item in elements.iter().rev() {
            acc = heap.cons(item, acc);
        }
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
                let Some(esc) = self.bump() else {
                    return Err(ReadError {
                        message: "EOF after '\\' in string literal".to_string(),
                        span: self.current_span(start, s_line, s_col),
                        agent_hint: None,
                    });
                };
                match esc {
                    b'n' => buf.push('\n'),
                    b't' => buf.push('\t'),
                    b'r' => buf.push('\r'),
                    b'"' => buf.push('"'),
                    b'\\' => buf.push('\\'),
                    other => buf.push(other as char),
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

    fn read_dispatch(&mut self, heap: &mut Heap) -> Result<Option<Value>, ReadError> {
        let start = self.pos;
        let s_line = self.line;
        let s_col = self.col;
        self.bump(); // consume '#'

        let Some(d) = self.bump() else {
            return Err(ReadError {
                message: "Unexpected EOF after '#'".to_string(),
                span: self.current_span(start, s_line, s_col),
                agent_hint: None,
            });
        };

        match d {
            b'+' | b'-' => {
                // Reader conditional `#+feature form` or `#-feature form`
                let feat_expr = self.read_form(heap)?;
                let matched = self.eval_feature_expr(feat_expr, heap);
                let include = if d == b'+' { matched } else { !matched };
                let target_form = self.read_form(heap)?;
                if include {
                    Ok(Some(target_form))
                } else {
                    Ok(None)
                }
            }
            b'\'' => {
                // `#'foo` -> `(FUNCTION foo)`
                let inner = self.read_form(heap)?;
                let fn_sym = heap.symbols.intern_cl("FUNCTION");
                Ok(Some(heap.list(&[fn_sym, inner])))
            }
            b'(' => {
                // Vector literal `#(1 2 3)`
                self.pos -= 1; // put '(' back so `read_list` can parse elements
                let list_val = self.read_list(heap)?;
                let elems = heap.list_to_vec(list_val).map_err(|msg| ReadError {
                    message: msg,
                    span: self.current_span(start, s_line, s_col),
                    agent_hint: None,
                })?;
                Ok(Some(heap.alloc_vector(elems)))
            }
            b'\\' => {
                // Character literal `#\a`, `#\Space`, `#\Newline`, `#\Tab`
                let tok_start = self.pos;
                if let Some(first) = self.bump() {
                    while let Some(c) = self.peek() {
                        if c.is_ascii_alphanumeric() || c == b'-' || c == b'_' {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    let name = &self.src[tok_start..self.pos];
                    let ch = if name.len() == 1 {
                        first as char
                    } else if name.eq_ignore_ascii_case("space") {
                        ' '
                    } else if name.eq_ignore_ascii_case("newline") {
                        '\n'
                    } else if name.eq_ignore_ascii_case("tab") {
                        '\t'
                    } else if name.eq_ignore_ascii_case("return") {
                        '\r'
                    } else if name.eq_ignore_ascii_case("nul") || name.eq_ignore_ascii_case("null")
                    {
                        '\0'
                    } else {
                        name.chars().next().unwrap_or(first as char)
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
            b'x' | b'X' => self
                .read_radix_int(16, start, s_line, s_col, heap)
                .map(Some),
            b'b' | b'B' => self.read_radix_int(2, start, s_line, s_col, heap).map(Some),
            b'o' | b'O' => self.read_radix_int(8, start, s_line, s_col, heap).map(Some),
            b'c' | b'C' => {
                // Complex number literal `#C(real imag)`
                let pair_list = self.read_form(heap)?;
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
                let tok = self.read_symbol_token();
                let sym = heap.symbols.make_uninterned(&tok);
                Ok(Some(sym))
            }
            other => Err(ReadError {
                message: format!("Unknown reader dispatch macro '#{}'", other as char),
                span: self.current_span(start, s_line, s_col),
                agent_hint: None,
            }),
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
        let tok = self.read_symbol_token();
        i128::from_str_radix(&tok, radix)
            .map(|n| heap.alloc_int(n))
            .map_err(|_| ReadError {
                message: format!("Invalid base-{radix} integer: {tok}"),
                span: self.current_span(start, s_line, s_col),
                agent_hint: None,
            })
    }

    fn read_symbol_token(&mut self) -> String {
        let mut tok = String::new();
        let mut in_bars = false;
        while let Some(b) = self.peek() {
            if !in_bars
                && (b.is_ascii_whitespace()
                    || matches!(b, b'(' | b')' | b'\'' | b'`' | b',' | b'"' | b';'))
            {
                break;
            }
            self.bump();
            if b == b'|' {
                in_bars = !in_bars;
            } else if in_bars {
                tok.push(b as char);
            } else {
                tok.push((b as char).to_ascii_uppercase());
            }
        }
        tok
    }

    fn read_atom_or_number(&mut self, heap: &mut Heap) -> Result<Value, ReadError> {
        let raw_tok = self.read_symbol_token();
        // Common Lisp `1+` and `1-` are standard functions, not numbers!
        if raw_tok != "1+" && raw_tok != "1-" {
            if let Ok(n) = raw_tok.parse::<i128>() {
                return Ok(heap.alloc_int(n));
            }
            // Exact Ratio literal (`num/den`, e.g., `1/3`, `-6/3`, `2/4`)
            if let Some((num_s, den_s)) = raw_tok.split_once('/')
                && !num_s.is_empty()
                && !den_s.is_empty()
                && !den_s.contains('/')
                && let (Ok(num), Ok(den)) = (num_s.parse::<i128>(), den_s.parse::<i128>())
                && den > 0
                && let Ok(ratio_val) = heap.alloc_ratio(num, den)
            {
                return Ok(ratio_val);
            }
            // Check Common Lisp float markers (`1.5`, `1.5d0`, `1.5f0`, `1e-3`)
            let is_double = raw_tok.contains('D') || raw_tok.contains('L');
            let normalized = raw_tok.replace(['D', 'F', 'S', 'L'], "E");
            if raw_tok.contains('.')
                || raw_tok.contains('D')
                || raw_tok.contains('F')
                || raw_tok.contains('S')
                || raw_tok.contains('E')
            {
                if is_double {
                    if let Ok(f) = normalized.parse::<f64>() {
                        return Ok(heap.alloc_f64(f));
                    }
                } else if let Ok(f) = normalized.parse::<f32>() {
                    return Ok(Value::from_f32(f));
                }
            }
        }
        Ok(heap.symbols.intern(&raw_tok))
    }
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
}
