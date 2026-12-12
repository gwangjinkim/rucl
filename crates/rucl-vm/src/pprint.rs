//! ANSI Common Lisp Pretty-Printer (`PPRINT-*` and `FORMAT ~I / ~_ / ~<...~:>`)
//! using a clean two-pass Dick Waters logical-block layout engine.

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum NewlineKind {
    Linear,
    Fill,
    Miser,
    Mandatory,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum IndentRel {
    Block,
    Current,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum TabKind {
    Line,
    Section,
    LineRelative,
    SectionRelative,
}

#[derive(Clone, Debug)]
pub(crate) enum PprintOp {
    Text(String),
    Newline(NewlineKind),
    Indent(IndentRel, isize),
    Tab(TabKind, usize, usize),
    Block(Box<PprintBlock>),
}

#[derive(Clone, Debug)]
pub(crate) struct PprintBlock {
    pub(crate) prefix: String,
    pub(crate) per_line_prefix: String,
    pub(crate) suffix: String,
    pub(crate) ops: Vec<PprintOp>,
}

#[derive(Clone, Debug)]
pub(crate) struct PprintBlockFrame {
    pub(crate) target_stream: u64,
    pub(crate) block: PprintBlock,
}

#[derive(Clone, Default)]
pub(crate) struct PprintCircleState {
    pub(crate) shared_counts: std::collections::HashMap<u64, u32>,
    pub(crate) assigned_labels: std::collections::HashMap<u64, usize>,
    pub(crate) next_label: usize,
    pub(crate) depth: usize,
}

/// Checks whether `block` can be emitted on a single line starting at `col`
/// without exceeding `right_margin` and without any mandatory/hard newlines.
fn block_fits_on_line(block: &PprintBlock, col: usize, right_margin: usize) -> Option<usize> {
    let mut c = col + block.prefix.chars().count() + block.per_line_prefix.chars().count();
    if c > right_margin {
        return None;
    }
    for op in &block.ops {
        match op {
            PprintOp::Text(s) => {
                if s.contains('\n') {
                    return None;
                }
                c += s.chars().count();
                if c > right_margin {
                    return None;
                }
            }
            PprintOp::Newline(NewlineKind::Mandatory) => return None,
            PprintOp::Newline(_) | PprintOp::Indent(_, _) => {}
            PprintOp::Tab(kind, colnum, colinc) => {
                c = advance_tab_col(c, col, *kind, *colnum, *colinc);
                if c > right_margin {
                    return None;
                }
            }
            PprintOp::Block(sub) => {
                c = block_fits_on_line(sub, c, right_margin)?;
            }
        }
    }
    c += block.suffix.chars().count();
    if c <= right_margin {
        Some(c)
    } else {
        None
    }
}

/// Minimum single-line width of the upcoming section in `ops[idx..]` up to the next
/// conditional/mandatory newline or end of `ops`, used for `:FILL` decisions.
fn section_width(
    ops: &[PprintOp],
    idx: usize,
    cur_col: usize,
    section_start: usize,
    suffix_len: usize,
) -> (usize, bool) {
    let mut w = 0usize;
    for op in &ops[idx..] {
        match op {
            PprintOp::Text(s) => {
                if let Some(nl_pos) = s.find('\n') {
                    w += s[..nl_pos].chars().count();
                    return (w, true);
                }
                w += s.chars().count();
            }
            PprintOp::Newline(_) => return (w, false),
            PprintOp::Indent(_, _) => {}
            PprintOp::Tab(kind, colnum, colinc) => {
                let next_c = advance_tab_col(cur_col + w, section_start, *kind, *colnum, *colinc);
                w = next_c.saturating_sub(cur_col);
            }
            PprintOp::Block(sub) => {
                if let Some(end_c) = block_fits_on_line(sub, cur_col + w, usize::MAX / 2) {
                    w = end_c.saturating_sub(cur_col);
                } else {
                    // Multi-line subblock: measure up to its first newline.
                    let sub_start = sub.prefix.chars().count() + sub.per_line_prefix.chars().count();
                    let (sw, hit_nl) = section_width(
                        &sub.ops,
                        0,
                        cur_col + w + sub_start,
                        cur_col + w,
                        sub.suffix.chars().count(),
                    );
                    w += sub_start + sw;
                    return (w, hit_nl);
                }
            }
        }
    }
    (w + suffix_len, false)
}

#[inline]
fn advance_tab_col(
    cur_col: usize,
    section_start: usize,
    kind: TabKind,
    colnum: usize,
    colinc: usize,
) -> usize {
    match kind {
        TabKind::Line => {
            if cur_col < colnum {
                colnum
            } else if colinc == 0 {
                cur_col
            } else {
                let rem = (cur_col - colnum) % colinc;
                cur_col + (colinc - rem)
            }
        }
        TabKind::Section => {
            let rel = cur_col.saturating_sub(section_start);
            if rel < colnum {
                section_start + colnum
            } else if colinc == 0 {
                cur_col
            } else {
                let rem = (rel - colnum) % colinc;
                cur_col + (colinc - rem)
            }
        }
        TabKind::LineRelative => {
            let target = cur_col + colnum;
            if colinc == 0 {
                target
            } else {
                let rem = target % colinc;
                if rem == 0 {
                    target
                } else {
                    target + (colinc - rem)
                }
            }
        }
        TabKind::SectionRelative => {
            let target = cur_col + colnum;
            let rel = target.saturating_sub(section_start);
            if colinc == 0 {
                target
            } else {
                let rem = rel % colinc;
                if rem == 0 {
                    target
                } else {
                    target + (colinc - rem)
                }
            }
        }
    }
}

struct RenderState<'a> {
    out: String,
    cur_col: usize,
    cur_line: usize,
    right_margin: usize,
    miser_width: Option<usize>,
    print_lines: Option<usize>,
    truncated: bool,
    per_line_prefixes: Vec<&'a str>,
}

impl<'a> RenderState<'a> {
    fn push_text(&mut self, s: &str, _indent_col: usize) {
        if self.truncated {
            return;
        }
        for ch in s.chars() {
            if ch == '\n' {
                self.emit_newline(0);
                if self.truncated {
                    return;
                }
            } else {
                self.out.push(ch);
                self.cur_col += 1;
            }
        }
    }

    fn emit_newline(&mut self, indent_col: usize) {
        if let Some(max_lines) = self.print_lines
            && self.cur_line + 1 >= max_lines
        {
            self.out.push_str(" ..");
            self.truncated = true;
            return;
        }
        while self.out.ends_with(' ') {
            self.out.pop();
        }
        self.out.push('\n');
        self.cur_line += 1;
        let mut col = 0usize;
        for pfx in &self.per_line_prefixes {
            if !pfx.is_empty() {
                self.out.push_str(pfx);
                col += pfx.chars().count();
            }
        }
        if indent_col > col {
            let spaces = indent_col - col;
            for _ in 0..spaces {
                self.out.push(' ');
            }
            col = indent_col;
        }
        self.cur_col = col;
    }

    fn render_block(&mut self, block: &'a PprintBlock) {
        if self.truncated {
            return;
        }
        let block_start_col = self.cur_col;
        if !block.prefix.is_empty() {
            self.push_text(&block.prefix, block_start_col);
        }
        if !block.per_line_prefix.is_empty() {
            self.push_text(&block.per_line_prefix, block_start_col);
        }
        let body_start_col = self.cur_col;
        let mut block_indent: usize = body_start_col;
        self.per_line_prefixes.push(&block.per_line_prefix);

        let fits = block_fits_on_line(block, block_start_col, self.right_margin).is_some();
        let is_miser = self
            .miser_width
            .is_some_and(|mw| self.right_margin.saturating_sub(body_start_col) <= mw);
        let mut line_at_section_start = self.cur_line;

        for (idx, op) in block.ops.iter().enumerate() {
            if self.truncated {
                break;
            }
            match op {
                PprintOp::Text(s) => self.push_text(s, block_indent),
                PprintOp::Indent(rel, n) => {
                    if !is_miser {
                        let base = match rel {
                            IndentRel::Block => body_start_col as isize,
                            IndentRel::Current => self.cur_col as isize,
                        };
                        block_indent = (base + *n).max(0) as usize;
                    }
                }
                PprintOp::Tab(kind, colnum, colinc) => {
                    let target = advance_tab_col(
                        self.cur_col,
                        body_start_col,
                        *kind,
                        *colnum,
                        *colinc,
                    );
                    if target > self.cur_col {
                        let spaces = target - self.cur_col;
                        for _ in 0..spaces {
                            self.out.push(' ');
                        }
                        self.cur_col = target;
                    }
                }
                PprintOp::Newline(kind) => {
                    let broke_in_section = self.cur_line > line_at_section_start;
                    let do_break = match kind {
                        NewlineKind::Mandatory => true,
                        NewlineKind::Linear => !fits,
                        NewlineKind::Miser => !fits && is_miser,
                        NewlineKind::Fill => {
                            if fits {
                                false
                            } else if is_miser || broke_in_section {
                                true
                            } else {
                                let (next_w, _) = section_width(
                                    &block.ops,
                                    idx + 1,
                                    self.cur_col,
                                    body_start_col,
                                    block.suffix.chars().count(),
                                );
                                self.cur_col + next_w > self.right_margin
                            }
                        }
                    };
                    if do_break {
                        self.emit_newline(block_indent);
                    }
                    line_at_section_start = self.cur_line;
                }
                PprintOp::Block(sub) => {
                    self.render_block(sub);
                }
            }
        }

        self.per_line_prefixes.pop();
        if !self.truncated && !block.suffix.is_empty() {
            self.push_text(&block.suffix, block_start_col);
        }
    }
}

pub(crate) fn render_block(
    block: &PprintBlock,
    start_col: usize,
    right_margin: usize,
    miser_width: Option<usize>,
    print_lines: Option<usize>,
) -> String {
    let mut state = RenderState {
        out: String::new(),
        cur_col: start_col,
        cur_line: 0,
        right_margin,
        miser_width,
        print_lines,
        truncated: false,
        per_line_prefixes: Vec::new(),
    };
    state.render_block(block);
    state.out
}
