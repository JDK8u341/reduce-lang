//! Layer 0 & Layer 1 open dynamic syntax engine for REDUCE (`reduce-lang`).
//!
//! - **Layer 0 (`AnchorTrie` + `Scanner`)**: Single-pass $O(n)$ tokenization with a dynamically
//!   compiled longest-match byte trie over all registered `[...]` syntax anchors (zero hardcoded
//!   operator table) plus a precomputed $O(n)$ `bracket_pair` jump table for $O(1)$ balanced
//!   subtree skipping.
//! - **Layer 1 (`DynamicSyntaxEngine`)**: Automatically classifies `@syntax` rules into Nud
//!   (prefix / keyword-led mixfix), Led (infix / postfix / ternary mixfix), and Juxt dispatch
//!   tables, running Pratt precedence climbing with flat N-ary variadic `*0`/`*1` collection,
//!   Packrat memoization, hygienic `$t0/$t1` binder injection, and step-by-step `@syntax` trace
//!   recording.

use std::collections::{BTreeMap, HashMap};

use crate::ast::{Arena, NodeId, NodeKind, Span};
use crate::intern::{Interner, SymbolId, sym};
use crate::meta_eval::{MetaEnv, eval_guard, eval_meta};
use crate::rule_ir::{
    Assoc, AstView, BinOp, BindingView, Diagnostic, MetaExpr, ProgramRules, RuleBranch,
    SyntaxElem, SyntaxRule, Template, TraceEvent, UnaryOp,
};

// ============================================================================
// Layer 0: Dynamic Longest-Match Byte-Trie (`AnchorTrie`)
// ============================================================================

#[derive(Clone, Debug)]
struct AnchorTerminal {
    sym: SymbolId,
    ends_with_ident_char: bool,
}

#[derive(Clone, Debug, Default)]
struct TrieNode {
    edges: Vec<(u8, u32)>,
    terminal: Option<AnchorTerminal>,
}

/// Compact byte-level longest-match trie built dynamically from registered `@syntax` anchors.
#[derive(Clone, Debug, Default)]
pub struct AnchorTrie {
    nodes: Vec<TrieNode>,
    anchor_count: usize,
}

impl AnchorTrie {
    /// Creates an empty [`AnchorTrie`].
    pub fn new() -> Self {
        Self {
            nodes: vec![TrieNode::default()],
            anchor_count: 0,
        }
    }

    /// Compiles an [`AnchorTrie`] from all anchors in [`ProgramRules`].
    pub fn from_rules(rules: &ProgramRules, interner: &Interner) -> Self {
        let mut trie = Self::new();
        for anchor_str in &rules.anchors {
            if let Some(sym_id) = interner.lookup(anchor_str) {
                trie.insert(anchor_str, sym_id);
            }
        }
        // Also scan syntax rules directly in case rules were constructed programmatically
        // without explicitly populating `rules.anchors`.
        for rule in &rules.syntax_rules {
            for sym_id in rule.anchors() {
                let text = interner.resolve(sym_id);
                trie.insert(text, sym_id);
            }
        }
        trie
    }

    /// Inserts an anchor string and its interned [`SymbolId`] into the trie.
    pub fn insert(&mut self, anchor: &str, sym_id: SymbolId) {
        if anchor.is_empty() {
            return;
        }
        if self.nodes.is_empty() {
            self.nodes.push(TrieNode::default());
        }
        let mut cur = 0usize;
        for &b in anchor.as_bytes() {
            if let Some(&(_, next)) = self.nodes[cur].edges.iter().find(|&&(eb, _)| eb == b) {
                cur = next as usize;
            } else {
                let next_idx = self.nodes.len() as u32;
                self.nodes.push(TrieNode::default());
                self.nodes[cur].edges.push((b, next_idx));
                cur = next_idx as usize;
            }
        }
        if self.nodes[cur].terminal.is_none() {
            self.anchor_count += 1;
        }
        let ends_with_ident_char = anchor
            .as_bytes()
            .last()
            .copied()
            .map(is_ident_continue)
            .unwrap_or(false);
        self.nodes[cur].terminal = Some(AnchorTerminal {
            sym: sym_id,
            ends_with_ident_char,
        });
    }

    /// Returns the number of distinct anchors registered in this trie.
    #[inline]
    pub fn len(&self) -> usize {
        self.anchor_count
    }

    /// Returns `true` if no anchors are registered.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.anchor_count == 0
    }

    /// Finds the longest registered anchor matching a prefix of `bytes`, enforcing
    /// identifier-boundary discipline for word-like anchors (e.g. `[if]` will not match
    /// a prefix of `ifelse`).
    #[inline]
    pub fn longest_match(&self, bytes: &[u8]) -> Option<(SymbolId, usize)> {
        if self.anchor_count == 0 || bytes.is_empty() {
            return None;
        }
        let mut cur = 0usize;
        let mut best: Option<(SymbolId, usize)> = None;

        for (depth, &b) in bytes.iter().enumerate() {
            let Some(&(_, next)) = self.nodes[cur].edges.iter().find(|&&(eb, _)| eb == b) else {
                break;
            };
            cur = next as usize;
            let match_len = depth + 1;
            if let Some(ref term) = self.nodes[cur].terminal {
                let boundary_ok = if term.ends_with_ident_char {
                    bytes
                        .get(match_len)
                        .copied()
                        .map(|next_b| !is_ident_continue(next_b))
                        .unwrap_or(true)
                } else {
                    true
                };
                if boundary_ok {
                    best = Some((term.sym, match_len));
                }
            }
        }
        best
    }
}

// ============================================================================
// Layer 0: Single-Pass O(n) Scanner + O(n) Bracket Skip-Table
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
enum RawTokKind {
    Anchor(SymbolId),
    Int(i64),
    Uint(u64),
    Double(f64),
    Bool(bool),
    Str(SymbolId),
    Ident(SymbolId),
    HashIdent(SymbolId),

    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,

    Comma,
    Quote,
    At,
    Bang,
    Minus,
    Other(char),

    Eof,
}

#[derive(Clone, Debug)]
struct RawToken {
    kind: RawTokKind,
    span: Span,
}

struct ScanOutput {
    tokens: Vec<RawToken>,
    /// For every delimiter token at index `i`, stores the matching closing/opening token index
    /// (or `u32::MAX` for non-delimiters). Enables $O(1)$ balanced subtree skipping.
    bracket_pair: Vec<u32>,
}

fn scan_source(
    src: &str,
    trie: &AnchorTrie,
    interner: &mut Interner,
) -> Result<ScanOutput, Vec<Diagnostic>> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1u32;
    let mut col = 1u32;

    let mut tokens = Vec::with_capacity(src.len() / 3 + 8);
    let mut bracket_pair = Vec::with_capacity(src.len() / 3 + 8);
    let mut open_stack: Vec<(usize, char, u32, u32)> = Vec::new();
    let mut diags = Vec::new();

    let advance_n_bytes = |idx: &mut usize, ln: &mut u32, cl: &mut u32, n: usize| {
        let target = (*idx + n).min(len);
        for ch in src[*idx..target].chars() {
            if ch == '\n' {
                *ln += 1;
                *cl = 1;
            } else {
                *cl += 1;
            }
        }
        *idx = target;
    };

    let advance_char = |idx: &mut usize, ln: &mut u32, cl: &mut u32| -> Option<char> {
        if *idx >= len {
            return None;
        }
        let ch = src[*idx..].chars().next()?;
        *idx += ch.len_utf8();
        if ch == '\n' {
            *ln += 1;
            *cl = 1;
        } else {
            *cl += 1;
        }
        Some(ch)
    };

    while i < len {
        let b = bytes[i];

        // Skip whitespace.
        if b.is_ascii_whitespace() {
            advance_char(&mut i, &mut line, &mut col);
            continue;
        }

        // Longest-match dynamic anchor probe (only if not overriding built-in `#ident`).
        let is_hash_ident = b == b'#' && i + 1 < len && is_ident_start(bytes[i + 1]);
        if !is_hash_ident
            && let Some((anchor_sym, match_len)) = trie.longest_match(&bytes[i..])
        {
            let is_single_bracket =
                match_len == 1 && matches!(b, b'(' | b')' | b'[' | b']' | b'{' | b'}');
            if !is_single_bracket {
                let start = i as u32;
                let tok_line = line;
                let tok_col = col;
                advance_n_bytes(&mut i, &mut line, &mut col, match_len);
                tokens.push(RawToken {
                    kind: RawTokKind::Anchor(anchor_sym),
                    span: Span::new(start, i as u32, tok_line, tok_col),
                });
                bracket_pair.push(u32::MAX);
                continue;
            }
        }

        // Line comments `// ...` (when `//` was not registered as an anchor).
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                advance_char(&mut i, &mut line, &mut col);
            }
            continue;
        }

        // Block comments `/* ... */` (when `/*` was not registered as an anchor).
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start_line = line;
            let start_col = col;
            advance_n_bytes(&mut i, &mut line, &mut col, 2);
            let mut depth = 1u32;
            while i < len && depth > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    advance_n_bytes(&mut i, &mut line, &mut col, 2);
                    depth += 1;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    advance_n_bytes(&mut i, &mut line, &mut col, 2);
                    depth -= 1;
                } else {
                    advance_char(&mut i, &mut line, &mut col);
                }
            }
            if depth > 0 {
                diags.push(Diagnostic {
                    stage: "syntax".to_owned(),
                    message: "unterminated block comment in expression".to_owned(),
                    line: start_line,
                    col: start_col,
                });
            }
            continue;
        }

        let start = i;
        let tok_line = line;
        let tok_col = col;

        // Extern hash identifier `#split_head`, `#max`, `#len`.
        if is_hash_ident {
            advance_char(&mut i, &mut line, &mut col); // `#`
            let name_start = i;
            while i < len && is_ident_continue(bytes[i]) {
                advance_char(&mut i, &mut line, &mut col);
            }
            let sym_id = interner.intern(&src[name_start..i]);
            tokens.push(RawToken {
                kind: RawTokKind::HashIdent(sym_id),
                span: Span::new(start as u32, i as u32, tok_line, tok_col),
            });
            bracket_pair.push(u32::MAX);
            continue;
        }

        // String literal `"..."`.
        if b == b'"' {
            advance_char(&mut i, &mut line, &mut col);
            let mut val = String::new();
            let mut closed = false;
            while i < len {
                let ch = advance_char(&mut i, &mut line, &mut col).unwrap();
                if ch == '"' {
                    closed = true;
                    break;
                } else if ch == '\\' {
                    match advance_char(&mut i, &mut line, &mut col) {
                        Some('n') => val.push('\n'),
                        Some('r') => val.push('\r'),
                        Some('t') => val.push('\t'),
                        Some('\\') => val.push('\\'),
                        Some('"') => val.push('"'),
                        Some('\'') => val.push('\''),
                        Some('0') => val.push('\0'),
                        Some(other) => {
                            val.push('\\');
                            val.push(other);
                        }
                        None => break,
                    }
                } else {
                    val.push(ch);
                }
            }
            if !closed {
                diags.push(Diagnostic {
                    stage: "syntax".to_owned(),
                    message: "unterminated string literal".to_owned(),
                    line: tok_line,
                    col: tok_col,
                });
            }
            let sym_id = interner.intern(&val);
            tokens.push(RawToken {
                kind: RawTokKind::Str(sym_id),
                span: Span::new(start as u32, i as u32, tok_line, tok_col),
            });
            bracket_pair.push(u32::MAX);
            continue;
        }

        // Numeric literal: Int, Uint (`42u`), Double (`3.14`, `1e5`).
        if b.is_ascii_digit() {
            while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                advance_char(&mut i, &mut line, &mut col);
            }
            let mut is_float = false;
            if i + 1 < len && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                is_float = true;
                advance_char(&mut i, &mut line, &mut col);
                while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    advance_char(&mut i, &mut line, &mut col);
                }
            }
            if i < len && (bytes[i] == b'e' || bytes[i] == b'E') {
                let mut probe = i + 1;
                if probe < len && (bytes[probe] == b'+' || bytes[probe] == b'-') {
                    probe += 1;
                }
                if probe < len && bytes[probe].is_ascii_digit() {
                    is_float = true;
                    advance_char(&mut i, &mut line, &mut col);
                    if i < len && (bytes[i] == b'+' || bytes[i] == b'-') {
                        advance_char(&mut i, &mut line, &mut col);
                    }
                    while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                        advance_char(&mut i, &mut line, &mut col);
                    }
                }
            }

            if !is_float
                && i < len
                && (bytes[i] == b'u' || bytes[i] == b'U')
                && !bytes.get(i + 1).copied().map(is_ident_continue).unwrap_or(false)
            {
                let raw = src[start..i].replace('_', "");
                advance_char(&mut i, &mut line, &mut col);
                match raw.parse::<u64>() {
                    Ok(v) => {
                        tokens.push(RawToken {
                            kind: RawTokKind::Uint(v),
                            span: Span::new(start as u32, i as u32, tok_line, tok_col),
                        });
                        bracket_pair.push(u32::MAX);
                    }
                    Err(_) => diags.push(Diagnostic {
                        stage: "syntax".to_owned(),
                        message: format!("invalid unsigned integer literal '{raw}u'"),
                        line: tok_line,
                        col: tok_col,
                    }),
                }
            } else if is_float {
                let raw = src[start..i].replace('_', "");
                match raw.parse::<f64>() {
                    Ok(v) => {
                        tokens.push(RawToken {
                            kind: RawTokKind::Double(v),
                            span: Span::new(start as u32, i as u32, tok_line, tok_col),
                        });
                        bracket_pair.push(u32::MAX);
                    }
                    Err(_) => diags.push(Diagnostic {
                        stage: "syntax".to_owned(),
                        message: format!("invalid floating-point literal '{raw}'"),
                        line: tok_line,
                        col: tok_col,
                    }),
                }
            } else {
                let raw = src[start..i].replace('_', "");
                match raw.parse::<i64>() {
                    Ok(v) => {
                        tokens.push(RawToken {
                            kind: RawTokKind::Int(v),
                            span: Span::new(start as u32, i as u32, tok_line, tok_col),
                        });
                        bracket_pair.push(u32::MAX);
                    }
                    Err(_) => diags.push(Diagnostic {
                        stage: "syntax".to_owned(),
                        message: format!("invalid integer literal '{raw}'"),
                        line: tok_line,
                        col: tok_col,
                    }),
                }
            }
            continue;
        }

        // Identifier or Bool literal.
        if is_ident_start(b) {
            while i < len && is_ident_continue(bytes[i]) {
                advance_char(&mut i, &mut line, &mut col);
            }
            let word = &src[start..i];
            let kind = match word {
                "true" => RawTokKind::Bool(true),
                "false" => RawTokKind::Bool(false),
                _ => RawTokKind::Ident(interner.intern(word)),
            };
            tokens.push(RawToken {
                kind,
                span: Span::new(start as u32, i as u32, tok_line, tok_col),
            });
            bracket_pair.push(u32::MAX);
            continue;
        }

        // Structural delimiters + built-in punctuation.
        let ch = advance_char(&mut i, &mut line, &mut col).unwrap();
        let tok_idx = tokens.len();
        let kind = match ch {
            '(' => {
                open_stack.push((tok_idx, ')', tok_line, tok_col));
                RawTokKind::LParen
            }
            '[' => {
                open_stack.push((tok_idx, ']', tok_line, tok_col));
                RawTokKind::LBracket
            }
            '{' => {
                open_stack.push((tok_idx, '}', tok_line, tok_col));
                RawTokKind::LBrace
            }
            ')' | ']' | '}' => {
                if let Some((open_idx, expected, open_ln, open_cl)) = open_stack.pop() {
                    if expected == ch {
                        bracket_pair[open_idx] = tok_idx as u32;
                        bracket_pair.push(open_idx as u32);
                        let close_kind = match ch {
                            ')' => RawTokKind::RParen,
                            ']' => RawTokKind::RBracket,
                            _ => RawTokKind::RBrace,
                        };
                        tokens.push(RawToken {
                            kind: close_kind,
                            span: Span::new(start as u32, i as u32, tok_line, tok_col),
                        });
                        continue;
                    } else {
                        diags.push(Diagnostic {
                            stage: "syntax".to_owned(),
                            message: format!(
                                "mismatched delimiter '{ch}'; expected '{expected}' to close opener at line {open_ln}, col {open_cl}"
                            ),
                            line: tok_line,
                            col: tok_col,
                        });
                    }
                } else {
                    diags.push(Diagnostic {
                        stage: "syntax".to_owned(),
                        message: format!("unmatched closing delimiter '{ch}'"),
                        line: tok_line,
                        col: tok_col,
                    });
                }
                match ch {
                    ')' => RawTokKind::RParen,
                    ']' => RawTokKind::RBracket,
                    _ => RawTokKind::RBrace,
                }
            }
            ',' => RawTokKind::Comma,
            '\'' => RawTokKind::Quote,
            '@' => RawTokKind::At,
            '!' => RawTokKind::Bang,
            '-' => RawTokKind::Minus,
            other => RawTokKind::Other(other),
        };
        tokens.push(RawToken {
            kind,
            span: Span::new(start as u32, i as u32, tok_line, tok_col),
        });
        bracket_pair.push(u32::MAX);
    }

    for (_, expected, open_ln, open_cl) in open_stack {
        diags.push(Diagnostic {
            stage: "syntax".to_owned(),
            message: format!("unclosed delimiter; expected '{expected}'"),
            line: open_ln,
            col: open_cl,
        });
    }

    tokens.push(RawToken {
        kind: RawTokKind::Eof,
        span: Span::new(len as u32, len as u32, line, col),
    });
    bracket_pair.push(u32::MAX);

    if diags.is_empty() {
        Ok(ScanOutput {
            tokens,
            bracket_pair,
        })
    } else {
        Err(diags)
    }
}

#[inline]
fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

#[inline]
fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

// ============================================================================
// Layer 1: Precompiled Pratt-Mixfix + Packrat Dynamic Syntax Engine
// ============================================================================

/// Result of parsing a source expression through Layer 0 + Layer 1 (`@syntax`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ParseOutput {
    pub root: NodeId,
    pub steps: u32,
}

#[derive(Clone, Debug)]
struct CompiledRuleEntry {
    rule_idx: usize,
    prec: u16,
    assoc: Assoc,
    left_bp: u32,
    right_bp: u32,
    base_bp: u32,
    infix_anchor: Option<SymbolId>,
    /// Required subsequent top-level anchors used for $O(1)$ bracket-skip pre-checks.
    required_anchors: Vec<SymbolId>,
    specificity: (usize, usize),
}

/// Precompiled open dynamic syntax engine built from [`ProgramRules`].
#[derive(Clone, Debug)]
pub struct DynamicSyntaxEngine {
    trie: AnchorTrie,
    nud_table: HashMap<SymbolId, Vec<CompiledRuleEntry>>,
    led_table: HashMap<SymbolId, Vec<CompiledRuleEntry>>,
    juxt_rules: Vec<CompiledRuleEntry>,
    comma_anchor: Option<SymbolId>,
    minus_anchor: Option<SymbolId>,
    bang_anchor: Option<SymbolId>,
}

impl DynamicSyntaxEngine {
    /// Compiles dispatch tables and the dynamic [`AnchorTrie`] from `rules`.
    pub fn compile(rules: &ProgramRules, interner: &Interner) -> Self {
        let trie = AnchorTrie::from_rules(rules, interner);
        let mut nud_table: HashMap<SymbolId, Vec<CompiledRuleEntry>> = HashMap::new();
        let mut led_table: HashMap<SymbolId, Vec<CompiledRuleEntry>> = HashMap::new();
        let mut juxt_rules: Vec<CompiledRuleEntry> = Vec::new();

        for (rule_idx, rule) in rules.syntax_rules.iter().enumerate() {
            let base_bp = (rule.prec as u32) * 2 + 2;
            let (left_bp, right_bp) = match rule.assoc {
                Assoc::Left => (base_bp, base_bp + 1),
                Assoc::Right => (base_bp, base_bp),
                Assoc::NonAssoc => (base_bp, base_bp + 1),
            };
            let anchor_count = rule.anchors().len();
            let specificity = (anchor_count, rule.pattern.len());

            if let Some(lead) = rule.leading_anchor() {
                let required_anchors = collect_required_anchors(&rule.pattern[1..]);
                nud_table.entry(lead).or_default().push(CompiledRuleEntry {
                    rule_idx,
                    prec: rule.prec,
                    assoc: rule.assoc,
                    left_bp,
                    right_bp,
                    base_bp,
                    infix_anchor: None,
                    required_anchors,
                    specificity,
                });
            } else if let Some(infix) = rule.infix_anchor() {
                let required_anchors = if rule.pattern.len() > 2 {
                    collect_required_anchors(&rule.pattern[2..])
                } else {
                    Vec::new()
                };
                led_table.entry(infix).or_default().push(CompiledRuleEntry {
                    rule_idx,
                    prec: rule.prec,
                    assoc: rule.assoc,
                    left_bp,
                    right_bp,
                    base_bp,
                    infix_anchor: Some(infix),
                    required_anchors,
                    specificity,
                });
            } else if matches!(
                (rule.pattern.first(), rule.pattern.get(1)),
                (
                    Some(SyntaxElem::Hole { .. }),
                    Some(SyntaxElem::Hole { .. } | SyntaxElem::Variadic { .. })
                )
            ) {
                let required_anchors = if rule.pattern.len() > 2 {
                    collect_required_anchors(&rule.pattern[2..])
                } else {
                    Vec::new()
                };
                juxt_rules.push(CompiledRuleEntry {
                    rule_idx,
                    prec: rule.prec,
                    assoc: rule.assoc,
                    left_bp,
                    right_bp,
                    base_bp,
                    infix_anchor: None,
                    required_anchors,
                    specificity,
                });
            }
        }

        // Order overloaded candidates by higher specificity first (e.g. `if..then..else` before `if..then`),
        // breaking ties by declaration order.
        for entries in nud_table.values_mut() {
            entries.sort_by(|a, b| {
                b.specificity
                    .cmp(&a.specificity)
                    .then_with(|| a.rule_idx.cmp(&b.rule_idx))
            });
        }
        for entries in led_table.values_mut() {
            entries.sort_by(|a, b| {
                b.specificity
                    .cmp(&a.specificity)
                    .then_with(|| b.prec.cmp(&a.prec))
                    .then_with(|| a.rule_idx.cmp(&b.rule_idx))
            });
        }
        juxt_rules.sort_by(|a, b| {
            b.prec
                .cmp(&a.prec)
                .then_with(|| b.specificity.cmp(&a.specificity))
                .then_with(|| a.rule_idx.cmp(&b.rule_idx))
        });

        Self {
            trie,
            nud_table,
            led_table,
            juxt_rules,
            comma_anchor: interner.lookup(","),
            minus_anchor: interner.lookup("-"),
            bang_anchor: interner.lookup("!"),
        }
    }

    /// Returns a reference to the compiled dynamic [`AnchorTrie`].
    #[inline]
    pub fn anchor_trie(&self) -> &AnchorTrie {
        &self.trie
    }

    /// Parses `src` into an [`Arena`] AST rooted at [`ParseOutput::root`], recording
    /// `@syntax` [`TraceEvent`]s and `rule_hits` when `record_trace` is enabled.
    #[allow(clippy::too_many_arguments)]
    pub fn parse_expr(
        &self,
        src: &str,
        rules: &ProgramRules,
        interner: &mut Interner,
        arena: &mut Arena,
        trace: &mut Vec<TraceEvent>,
        rule_hits: &mut BTreeMap<String, u32>,
        record_trace: bool,
    ) -> Result<ParseOutput, Vec<Diagnostic>> {
        let scan = scan_source(src, &self.trie, interner)?;
        if scan.tokens.len() <= 1 {
            return Err(vec![Diagnostic {
                stage: "syntax".to_owned(),
                message: "expression is empty".to_owned(),
                line: 1,
                col: 1,
            }]);
        }

        let mut parser = DynamicParser {
            engine: self,
            src,
            tokens: &scan.tokens,
            bracket_pair: &scan.bracket_pair,
            pos: 0,
            rules,
            interner,
            arena,
            record_trace,
            trace_pool: Vec::new(),
            committed_events: Vec::new(),
            hit_pool: Vec::new(),
            committed_hits: Vec::new(),
            steps: 0,
            memo: HashMap::new(),
            best_error: None,
        };

        let root = match parser.parse_expr_bp(0) {
            Ok(id) => id,
            Err(diag) => {
                let chosen = match parser.best_error {
                    Some((err_pos, best_diag)) if err_pos >= parser.pos => best_diag,
                    _ => diag,
                };
                return Err(vec![chosen]);
            }
        };

        if !matches!(parser.cur().kind, RawTokKind::Eof) {
            let tok = parser.cur();
            let msg = format!(
                "unexpected trailing token '{}'",
                parser.token_text(tok)
            );
            let chosen = match parser.best_error {
                Some((err_pos, best_diag)) if err_pos > parser.pos => best_diag,
                _ => Diagnostic {
                    stage: "syntax".to_owned(),
                    message: msg,
                    line: tok.span.line,
                    col: tok.span.col,
                },
            };
            return Err(vec![chosen]);
        }

        // Flush committed `@syntax` rule hits and trace events with sequential step indices.
        for &hit_idx in &parser.committed_hits {
            let line_key = parser.hit_pool[hit_idx as usize].to_string();
            *rule_hits.entry(line_key).or_insert(0) += 1;
        }
        if record_trace {
            let base_step = trace.len() as u32;
            for (offset, &ev_idx) in parser.committed_events.iter().enumerate() {
                let mut ev = parser.trace_pool[ev_idx as usize].clone();
                ev.step = base_step + (offset as u32) + 1;
                trace.push(ev);
            }
        }

        Ok(ParseOutput {
            root,
            steps: parser.steps,
        })
    }
}

fn collect_required_anchors(elems: &[SyntaxElem]) -> Vec<SymbolId> {
    let mut out = Vec::new();
    for elem in elems {
        match elem {
            SyntaxElem::Anchor(sym_id) => {
                if !out.contains(sym_id) {
                    out.push(*sym_id);
                }
            }
            SyntaxElem::Group {
                open: '{',
                close: '}',
                elems: inner,
            } => {
                for a in collect_required_anchors(inner) {
                    if !out.contains(&a) {
                        out.push(a);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

// ============================================================================
// Packrat-Memoized Pratt-Mixfix Parser State
// ============================================================================

#[derive(Clone)]
enum MemoEntry {
    Failed(Diagnostic),
    Matched {
        node: NodeId,
        next_pos: usize,
        steps: u32,
        ev_ids: Vec<u32>,
        hit_ids: Vec<u32>,
    },
}

#[derive(Clone)]
struct CapturedBinding {
    name: SymbolId,
    node: Option<NodeId>,
    injected_ident: Option<SymbolId>,
    lazy: bool,
}

#[derive(Default)]
struct CaptureState {
    nodes: MetaEnv,
    injects: HashMap<SymbolId, SymbolId>,
    order: Vec<CapturedBinding>,
}

impl CaptureState {
    fn bind_node(&mut self, name: SymbolId, node: NodeId, lazy: bool) {
        self.nodes.insert(name, node);
        self.order.push(CapturedBinding {
            name,
            node: Some(node),
            injected_ident: None,
            lazy,
        });
    }

    fn bind_inject(&mut self, var_sym: SymbolId, ident_sym: SymbolId) {
        self.injects.insert(var_sym, ident_sym);
        self.order.push(CapturedBinding {
            name: var_sym,
            node: None,
            injected_ident: Some(ident_sym),
            lazy: false,
        });
    }
}

struct DynamicParser<'a> {
    engine: &'a DynamicSyntaxEngine,
    src: &'a str,
    tokens: &'a [RawToken],
    bracket_pair: &'a [u32],
    pos: usize,
    rules: &'a ProgramRules,
    interner: &'a mut Interner,
    arena: &'a mut Arena,
    record_trace: bool,
    trace_pool: Vec<TraceEvent>,
    committed_events: Vec<u32>,
    hit_pool: Vec<u32>,
    committed_hits: Vec<u32>,
    steps: u32,
    memo: HashMap<(usize, u32), MemoEntry>,
    best_error: Option<(usize, Diagnostic)>,
}

impl<'a> DynamicParser<'a> {
    #[inline]
    fn cur(&self) -> &'a RawToken {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    #[inline]
    fn peek(&self, offset: usize) -> &'a RawToken {
        let idx = (self.pos + offset).min(self.tokens.len() - 1);
        &self.tokens[idx]
    }

    #[inline]
    fn token_text(&self, tok: &RawToken) -> &'a str {
        if matches!(tok.kind, RawTokKind::Eof) {
            "<eof>"
        } else {
            &self.src[tok.span.start as usize..tok.span.end as usize]
        }
    }

    #[inline]
    fn is_comma(&self, tok: &RawToken) -> bool {
        match tok.kind {
            RawTokKind::Comma => true,
            RawTokKind::Anchor(s) => self.engine.comma_anchor == Some(s),
            _ => false,
        }
    }

    #[inline]
    fn is_minus(&self, tok: &RawToken) -> bool {
        match tok.kind {
            RawTokKind::Minus => true,
            RawTokKind::Anchor(s) => self.engine.minus_anchor == Some(s),
            _ => false,
        }
    }

    #[inline]
    fn is_bang(&self, tok: &RawToken) -> bool {
        match tok.kind {
            RawTokKind::Bang => true,
            RawTokKind::Anchor(s) => self.engine.bang_anchor == Some(s),
            _ => false,
        }
    }

    fn err_here(&self, msg: impl Into<String>) -> Diagnostic {
        let tok = self.cur();
        Diagnostic {
            stage: "syntax".to_owned(),
            message: msg.into(),
            line: tok.span.line,
            col: tok.span.col,
        }
    }

    fn record_error(&mut self, pos: usize, diag: Diagnostic) {
        match &self.best_error {
            Some((best_pos, _)) if *best_pos > pos => {}
            _ => self.best_error = Some((pos, diag)),
        }
    }

    /// Scans forward from `start` at the current bracket depth using `bracket_pair`
    /// to skip balanced `()` / `[]` / `{}` groups in $O(1)$ per group.
    fn has_anchor_ahead(&self, start: usize, target: SymbolId) -> bool {
        let mut idx = start;
        let len = self.tokens.len();
        while idx < len {
            match self.tokens[idx].kind {
                RawTokKind::Anchor(s) if s == target => return true,
                RawTokKind::LParen | RawTokKind::LBracket | RawTokKind::LBrace => {
                    let close = self.bracket_pair[idx];
                    if close != u32::MAX {
                        idx = (close as usize) + 1;
                    } else {
                        idx += 1;
                    }
                }
                RawTokKind::RParen | RawTokKind::RBracket | RawTokKind::RBrace | RawTokKind::Eof => {
                    return false;
                }
                _ => idx += 1,
            }
        }
        false
    }

    /// Core Packrat-memoized Pratt precedence climbing parser.
    fn parse_expr_bp(&mut self, min_bp: u32) -> Result<NodeId, Diagnostic> {
        let start_pos = self.pos;
        if let Some(entry) = self.memo.get(&(start_pos, min_bp)).cloned() {
            return match entry {
                MemoEntry::Failed(diag) => Err(diag),
                MemoEntry::Matched {
                    node,
                    next_pos,
                    steps,
                    ev_ids,
                    hit_ids,
                } => {
                    self.pos = next_pos;
                    self.steps += steps;
                    self.committed_events.extend_from_slice(&ev_ids);
                    self.committed_hits.extend_from_slice(&hit_ids);
                    Ok(node)
                }
            };
        }

        let ev_mark = self.committed_events.len();
        let hit_mark = self.committed_hits.len();
        let step_mark = self.steps;

        let res = self.parse_expr_bp_uncached(min_bp);
        match res {
            Ok(node) => {
                let ev_ids = self.committed_events[ev_mark..].to_vec();
                let hit_ids = self.committed_hits[hit_mark..].to_vec();
                let steps = self.steps - step_mark;
                self.memo.insert(
                    (start_pos, min_bp),
                    MemoEntry::Matched {
                        node,
                        next_pos: self.pos,
                        steps,
                        ev_ids,
                        hit_ids,
                    },
                );
                Ok(node)
            }
            Err(diag) => {
                self.pos = start_pos;
                self.committed_events.truncate(ev_mark);
                self.committed_hits.truncate(hit_mark);
                self.steps = step_mark;
                self.memo
                    .insert((start_pos, min_bp), MemoEntry::Failed(diag.clone()));
                Err(diag)
            }
        }
    }

    fn parse_expr_bp_uncached(&mut self, min_bp: u32) -> Result<NodeId, Diagnostic> {
        let lhs_start_pos = self.pos;
        let mut lhs = self.parse_nud()?;
        let mut last_nonassoc_prec: Option<u16> = None;

        loop {
            // 1. Adjacent postfix index `expr[0]` (when `[` is directly adjacent to `lhs`).
            if matches!(self.cur().kind, RawTokKind::LBracket)
                && self.pos > lhs_start_pos
                && self.cur().span.start == self.tokens[self.pos - 1].span.end
                && matches!(self.peek(1).kind, RawTokKind::Int(v) if v >= 0)
                && matches!(self.peek(2).kind, RawTokKind::RBracket)
            {
                let idx_bp = u32::MAX - 2;
                if idx_bp >= min_bp {
                    self.pos += 1; // `[`
                    let RawTokKind::Int(idx_val) = self.cur().kind else {
                        unreachable!()
                    };
                    self.pos += 1; // index
                    let close_span = self.cur().span;
                    self.pos += 1; // `]`
                    let span = self.tokens[lhs_start_pos].span.merge(close_span);
                    lhs = self.arena.alloc_inferred(
                        NodeKind::Index {
                            target: lhs,
                            index: idx_val as u32,
                        },
                        span,
                        &self.rules.externs,
                    );
                    last_nonassoc_prec = None;
                    continue;
                }
            }

            // 2. Led dispatch on registered infix/postfix/mixfix anchor.
            if let RawTokKind::Anchor(anchor_sym) = self.cur().kind
                && let Some(candidates) = self.engine.led_table.get(&anchor_sym)
            {
                let mut matched_led: Option<(NodeId, Option<u16>)> = None;
                let mut nonassoc_err: Option<Diagnostic> = None;

                for entry in candidates {
                    if entry.left_bp < min_bp {
                        continue;
                    }
                    if entry.assoc == Assoc::NonAssoc && last_nonassoc_prec == Some(entry.prec) {
                        nonassoc_err = Some(self.err_here(format!(
                            "non-associative operator '{}' cannot be chained without parentheses",
                            self.interner.resolve(anchor_sym)
                        )));
                        break;
                    }

                    // O(1) bracket-skip pre-check for multi-anchor mixfix rules (e.g. `? :`).
                    let mut missing_anchor: Option<SymbolId> = None;
                    for &req in &entry.required_anchors {
                        if !self.has_anchor_ahead(self.pos + 1, req) {
                            missing_anchor = Some(req);
                            break;
                        }
                    }
                    if let Some(miss) = missing_anchor {
                        let diag = self.err_here(format!(
                            "expected '{}' to complete syntax rule '{}'",
                            self.interner.resolve(miss),
                            self.rules.syntax_rules[entry.rule_idx].name
                        ));
                        self.record_error(self.pos, diag);
                        continue;
                    }

                    if let Some(node) = self.try_led_rule(entry, lhs, lhs_start_pos) {
                        let next_nonassoc = if entry.assoc == Assoc::NonAssoc {
                            Some(entry.prec)
                        } else {
                            None
                        };
                        matched_led = Some((node, next_nonassoc));
                        break;
                    }
                }

                if let Some(err) = nonassoc_err {
                    return Err(err);
                }
                if let Some((new_lhs, next_nonassoc)) = matched_led {
                    lhs = new_lhs;
                    last_nonassoc_prec = next_nonassoc;
                    continue;
                }
            }

            // 3. Juxtaposition dispatch (only if the grammar defines explicit Juxt rules).
            if !self.engine.juxt_rules.is_empty() && self.can_start_juxt_rhs() {
                let mut matched_juxt: Option<(NodeId, Option<u16>)> = None;
                for entry in &self.engine.juxt_rules {
                    if entry.left_bp < min_bp {
                        continue;
                    }
                    if let Some(node) = self.try_juxt_rule(entry, lhs, lhs_start_pos) {
                        let next_nonassoc = if entry.assoc == Assoc::NonAssoc {
                            Some(entry.prec)
                        } else {
                            None
                        };
                        matched_juxt = Some((node, next_nonassoc));
                        break;
                    }
                }
                if let Some((new_lhs, next_nonassoc)) = matched_juxt {
                    lhs = new_lhs;
                    last_nonassoc_prec = next_nonassoc;
                    continue;
                }
            }

            break;
        }

        Ok(lhs)
    }

    fn can_start_juxt_rhs(&self) -> bool {
        match self.cur().kind {
            RawTokKind::Int(_)
            | RawTokKind::Uint(_)
            | RawTokKind::Double(_)
            | RawTokKind::Bool(_)
            | RawTokKind::Str(_)
            | RawTokKind::Ident(_)
            | RawTokKind::HashIdent(_)
            | RawTokKind::LParen
            | RawTokKind::LBracket
            | RawTokKind::Quote => true,
            RawTokKind::Anchor(s) => self.engine.nud_table.contains_key(&s),
            _ => false,
        }
    }

    // ------------------------------------------------------------------------
    // Nud Dispatch (Prefix / Keyword-Led Mixfix / Primary Expressions)
    // ------------------------------------------------------------------------

    fn parse_nud(&mut self) -> Result<NodeId, Diagnostic> {
        // 1. Dynamic `@syntax` Nud rules indexed by leading anchor.
        if let RawTokKind::Anchor(anchor_sym) = self.cur().kind
            && let Some(candidates) = self.engine.nud_table.get(&anchor_sym)
        {
            for entry in candidates {
                let mut missing_anchor: Option<SymbolId> = None;
                for &req in &entry.required_anchors {
                    if !self.has_anchor_ahead(self.pos + 1, req) {
                        missing_anchor = Some(req);
                        break;
                    }
                }
                if let Some(miss) = missing_anchor {
                    let diag = self.err_here(format!(
                        "expected '{}' to complete syntax rule '{}'",
                        self.interner.resolve(miss),
                        self.rules.syntax_rules[entry.rule_idx].name
                    ));
                    self.record_error(self.pos, diag);
                    continue;
                }

                if let Some(node) = self.try_nud_rule(entry) {
                    return Ok(node);
                }
            }
        }

        // 2. Built-in primary expressions.
        let tok = self.cur();
        let span = tok.span;

        // Unary `-` (works whether `-` is built-in `Minus` or a registered `Anchor("-")`).
        if self.is_minus(tok) {
            self.pos += 1;
            match self.cur().kind {
                RawTokKind::Int(v) => {
                    let end_span = self.cur().span;
                    self.pos += 1;
                    return Ok(self.arena.alloc_inferred(
                        NodeKind::Int(v.wrapping_neg()),
                        span.merge(end_span),
                        &self.rules.externs,
                    ));
                }
                RawTokKind::Double(v) => {
                    let end_span = self.cur().span;
                    self.pos += 1;
                    return Ok(self.arena.alloc_inferred(
                        NodeKind::Double(-v),
                        span.merge(end_span),
                        &self.rules.externs,
                    ));
                }
                _ => {
                    let operand = self.parse_expr_bp(u32::MAX / 2)?;
                    let full_span = span.merge(self.arena.span_of(operand));
                    let head = self.interner.intern("ineg");
                    return Ok(self.arena.alloc_inferred(
                        NodeKind::Apply {
                            head,
                            is_extern: false,
                            args: vec![operand],
                        },
                        full_span,
                        &self.rules.externs,
                    ));
                }
            }
        }

        // Unary `!` (works whether `!` is built-in `Bang` or a registered `Anchor("!")`).
        if self.is_bang(tok) {
            self.pos += 1;
            let operand = self.parse_expr_bp(u32::MAX / 2)?;
            let full_span = span.merge(self.arena.span_of(operand));
            let head = self.interner.intern("not");
            return Ok(self.arena.alloc_inferred(
                NodeKind::Apply {
                    head,
                    is_extern: false,
                    args: vec![operand],
                },
                full_span,
                &self.rules.externs,
            ));
        }

        match tok.kind {
            RawTokKind::Int(v) => {
                self.pos += 1;
                Ok(self
                    .arena
                    .alloc_inferred(NodeKind::Int(v), span, &self.rules.externs))
            }
            RawTokKind::Uint(v) => {
                self.pos += 1;
                Ok(self
                    .arena
                    .alloc_inferred(NodeKind::Uint(v), span, &self.rules.externs))
            }
            RawTokKind::Double(v) => {
                self.pos += 1;
                Ok(self
                    .arena
                    .alloc_inferred(NodeKind::Double(v), span, &self.rules.externs))
            }
            RawTokKind::Bool(b) => {
                self.pos += 1;
                Ok(self
                    .arena
                    .alloc_inferred(NodeKind::Bool(b), span, &self.rules.externs))
            }
            RawTokKind::Str(s) => {
                self.pos += 1;
                Ok(self
                    .arena
                    .alloc_inferred(NodeKind::Str(s), span, &self.rules.externs))
            }
            RawTokKind::Quote => {
                self.pos += 1;
                let inner = self.parse_expr_bp(u32::MAX / 2)?;
                let full_span = span.merge(self.arena.span_of(inner));
                Ok(self.arena.alloc_inferred(
                    NodeKind::Quote(inner),
                    full_span,
                    &self.rules.externs,
                ))
            }
            RawTokKind::HashIdent(head) => {
                self.pos += 1;
                if matches!(self.cur().kind, RawTokKind::LParen) {
                    let (args, end_span) = self.parse_call_args()?;
                    Ok(self.arena.alloc_inferred(
                        NodeKind::Apply {
                            head,
                            is_extern: true,
                            args,
                        },
                        span.merge(end_span),
                        &self.rules.externs,
                    ))
                } else {
                    Err(self.err_here(format!(
                        "expected '(' after extern operator '#{}'",
                        self.interner.resolve(head)
                    )))
                }
            }
            RawTokKind::Ident(name) => {
                // `reduce!(expr)` or `reduce!(@pass, expr)`
                if name == sym::REDUCE
                    && self.is_bang(self.peek(1))
                    && matches!(self.peek(2).kind, RawTokKind::LParen)
                {
                    self.pos += 3; // `reduce`, `!`, `(`
                    let target_pass = if matches!(self.cur().kind, RawTokKind::At) {
                        self.pos += 1;
                        let pass_sym = match self.cur().kind {
                            RawTokKind::Ident(s) | RawTokKind::Anchor(s) => {
                                self.pos += 1;
                                s
                            }
                            _ => return Err(self.err_here("expected pass name after '@'")),
                        };
                        if !self.is_comma(self.cur()) {
                            return Err(self.err_here("expected ',' after pass name in reduce!"));
                        }
                        self.pos += 1;
                        Some(pass_sym)
                    } else {
                        None
                    };
                    let expr = self.parse_expr_bp(0)?;
                    if !matches!(self.cur().kind, RawTokKind::RParen) {
                        return Err(self.err_here("expected ')' after reduce! argument"));
                    }
                    let end_span = self.cur().span;
                    self.pos += 1;
                    return Ok(self.arena.alloc_inferred(
                        NodeKind::ForceReduce { target_pass, expr },
                        span.merge(end_span),
                        &self.rules.externs,
                    ));
                }

                self.pos += 1;
                if matches!(self.cur().kind, RawTokKind::LParen) {
                    let (args, end_span) = self.parse_call_args()?;
                    Ok(self.arena.alloc_inferred(
                        NodeKind::Apply {
                            head: name,
                            is_extern: false,
                            args,
                        },
                        span.merge(end_span),
                        &self.rules.externs,
                    ))
                } else {
                    Ok(self.arena.alloc_inferred(
                        NodeKind::Var { name, binder: None },
                        span,
                        &self.rules.externs,
                    ))
                }
            }
            // Fallback for word-like anchors used in function-call position (e.g. `if(c, t, f)`).
            RawTokKind::Anchor(name)
                if self
                    .interner
                    .resolve(name)
                    .as_bytes()
                    .first()
                    .copied()
                    .map(is_ident_start)
                    .unwrap_or(false)
                    && matches!(self.peek(1).kind, RawTokKind::LParen) =>
            {
                self.pos += 1;
                let (args, end_span) = self.parse_call_args()?;
                Ok(self.arena.alloc_inferred(
                    NodeKind::Apply {
                        head: name,
                        is_extern: false,
                        args,
                    },
                    span.merge(end_span),
                    &self.rules.externs,
                ))
            }
            RawTokKind::LParen => {
                self.pos += 1;
                if matches!(self.cur().kind, RawTokKind::RParen) {
                    let end_span = self.cur().span;
                    self.pos += 1;
                    return Ok(self.arena.alloc_inferred(
                        NodeKind::Tuple(Vec::new()),
                        span.merge(end_span),
                        &self.rules.externs,
                    ));
                }
                let first = self.parse_expr_bp(0)?;
                if self.is_comma(self.cur()) {
                    self.pos += 1;
                    let mut elems = vec![first];
                    while !matches!(self.cur().kind, RawTokKind::RParen | RawTokKind::Eof) {
                        elems.push(self.parse_expr_bp(0)?);
                        if self.is_comma(self.cur()) {
                            self.pos += 1;
                        } else {
                            break;
                        }
                    }
                    if !matches!(self.cur().kind, RawTokKind::RParen) {
                        return Err(self.err_here("expected ')' to close tuple"));
                    }
                    let end_span = self.cur().span;
                    self.pos += 1;
                    Ok(self.arena.alloc_inferred(
                        NodeKind::Tuple(elems),
                        span.merge(end_span),
                        &self.rules.externs,
                    ))
                } else {
                    if !matches!(self.cur().kind, RawTokKind::RParen) {
                        return Err(self.err_here("expected ')' to close grouped expression"));
                    }
                    self.pos += 1;
                    Ok(first)
                }
            }
            RawTokKind::LBracket => {
                self.pos += 1;
                let mut elems = Vec::new();
                while !matches!(self.cur().kind, RawTokKind::RBracket | RawTokKind::Eof) {
                    elems.push(self.parse_expr_bp(0)?);
                    if self.is_comma(self.cur()) {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if !matches!(self.cur().kind, RawTokKind::RBracket) {
                    return Err(self.err_here("expected ']' to close list literal"));
                }
                let end_span = self.cur().span;
                self.pos += 1;
                Ok(self.arena.alloc_inferred(
                    NodeKind::List(elems),
                    span.merge(end_span),
                    &self.rules.externs,
                ))
            }
            _ => {
                let diag = self.err_here(format!(
                    "unexpected token '{}' while parsing expression",
                    self.token_text(tok)
                ));
                self.record_error(self.pos, diag.clone());
                Err(diag)
            }
        }
    }

    fn parse_call_args(&mut self) -> Result<(Vec<NodeId>, Span), Diagnostic> {
        self.pos += 1; // consume `(`
        let mut args = Vec::new();
        while !matches!(self.cur().kind, RawTokKind::RParen | RawTokKind::Eof) {
            args.push(self.parse_expr_bp(0)?);
            if self.is_comma(self.cur()) {
                self.pos += 1;
            } else {
                break;
            }
        }
        if !matches!(self.cur().kind, RawTokKind::RParen) {
            return Err(self.err_here("expected ')' to close call arguments"));
        }
        let end_span = self.cur().span;
        self.pos += 1;
        Ok((args, end_span))
    }

    // ------------------------------------------------------------------------
    // Rule Pattern Matching & Instantiation (`Nud` / `Led` / `Juxt`)
    // ------------------------------------------------------------------------

    fn try_nud_rule(&mut self, entry: &CompiledRuleEntry) -> Option<NodeId> {
        let saved_pos = self.pos;
        let ev_mark = self.committed_events.len();
        let hit_mark = self.committed_hits.len();
        let step_mark = self.steps;

        let rule = &self.rules.syntax_rules[entry.rule_idx];
        let start_span = self.cur().span;
        let mut captures = CaptureState::default();

        if self
            .match_syntax_slice(&rule.pattern, entry, &mut captures)
            .is_ok()
        {
            let end_span = self.tokens[self.pos.saturating_sub(1)].span;
            let matched_span = start_span.merge(end_span);
            if let Ok(node) = self.instantiate_syntax_rule(rule, &captures, matched_span) {
                return Some(node);
            }
        }

        self.pos = saved_pos;
        self.committed_events.truncate(ev_mark);
        self.committed_hits.truncate(hit_mark);
        self.steps = step_mark;
        None
    }

    fn try_led_rule(
        &mut self,
        entry: &CompiledRuleEntry,
        lhs: NodeId,
        lhs_start_pos: usize,
    ) -> Option<NodeId> {
        let saved_pos = self.pos;
        let ev_mark = self.committed_events.len();
        let hit_mark = self.committed_hits.len();
        let step_mark = self.steps;

        let rule = &self.rules.syntax_rules[entry.rule_idx];
        let start_span = self.tokens[lhs_start_pos].span;
        let mut captures = CaptureState::default();

        match rule.pattern.first() {
            Some(SyntaxElem::Hole { name, lazy, .. }) => {
                captures.bind_node(*name, lhs, *lazy);
            }
            Some(SyntaxElem::Variadic { name, lazy, .. }) => {
                let tup = self.arena.alloc_inferred(
                    NodeKind::Tuple(vec![lhs]),
                    start_span,
                    &self.rules.externs,
                );
                captures.bind_node(*name, tup, *lazy);
            }
            _ => return None,
        }

        if self
            .match_syntax_slice(&rule.pattern[1..], entry, &mut captures)
            .is_ok()
        {
            let end_span = self.tokens[self.pos.saturating_sub(1)].span;
            let matched_span = start_span.merge(end_span);
            if let Ok(node) = self.instantiate_syntax_rule(rule, &captures, matched_span) {
                return Some(node);
            }
        }

        self.pos = saved_pos;
        self.committed_events.truncate(ev_mark);
        self.committed_hits.truncate(hit_mark);
        self.steps = step_mark;
        None
    }

    fn try_juxt_rule(
        &mut self,
        entry: &CompiledRuleEntry,
        lhs: NodeId,
        lhs_start_pos: usize,
    ) -> Option<NodeId> {
        let saved_pos = self.pos;
        let ev_mark = self.committed_events.len();
        let hit_mark = self.committed_hits.len();
        let step_mark = self.steps;

        let rule = &self.rules.syntax_rules[entry.rule_idx];
        let start_span = self.tokens[lhs_start_pos].span;
        let mut captures = CaptureState::default();

        let Some(SyntaxElem::Hole { name, lazy, .. }) = rule.pattern.first() else {
            return None;
        };
        captures.bind_node(*name, lhs, *lazy);

        if self
            .match_syntax_slice(&rule.pattern[1..], entry, &mut captures)
            .is_ok()
        {
            let end_span = self.tokens[self.pos.saturating_sub(1)].span;
            let matched_span = start_span.merge(end_span);
            if let Ok(node) = self.instantiate_syntax_rule(rule, &captures, matched_span) {
                return Some(node);
            }
        }

        self.pos = saved_pos;
        self.committed_events.truncate(ev_mark);
        self.committed_hits.truncate(hit_mark);
        self.steps = step_mark;
        None
    }

    fn match_syntax_slice(
        &mut self,
        elems: &[SyntaxElem],
        entry: &CompiledRuleEntry,
        captures: &mut CaptureState,
    ) -> Result<(), ()> {
        for (idx, elem) in elems.iter().enumerate() {
            let next_elem = elems.get(idx + 1);
            match elem {
                SyntaxElem::Anchor(expected) => {
                    if self.cur().kind == RawTokKind::Anchor(*expected)
                        || (self.engine.comma_anchor == Some(*expected)
                            && matches!(self.cur().kind, RawTokKind::Comma))
                    {
                        self.pos += 1;
                    } else {
                        let diag = self.err_here(format!(
                            "expected '{}' in syntax rule '{}', found '{}'",
                            self.interner.resolve(*expected),
                            self.rules.syntax_rules[entry.rule_idx].name,
                            self.token_text(self.cur())
                        ));
                        self.record_error(self.pos, diag);
                        return Err(());
                    }
                }

                SyntaxElem::InjectVar(var_sym) => {
                    let next_anchor = match next_elem {
                        Some(SyntaxElem::Anchor(a)) => Some(*a),
                        _ => None,
                    };
                    if let Some(ident_sym) = self.match_inject_ident(next_anchor) {
                        captures.bind_inject(*var_sym, ident_sym);
                    } else {
                        let diag = self.err_here(format!(
                            "expected binder identifier for '{}' in syntax rule '{}'",
                            self.interner.resolve(*var_sym),
                            self.rules.syntax_rules[entry.rule_idx].name
                        ));
                        self.record_error(self.pos, diag);
                        return Err(());
                    }
                }

                SyntaxElem::Group {
                    open,
                    close,
                    elems: inner,
                } => {
                    if *open == '{' && *close == '}' {
                        // Structured template group (e.g. `{($t0):($t1)}` matches `a:b` or `(a):(b)`).
                        self.match_syntax_slice(inner, entry, captures)?;
                    } else {
                        let (open_kind, close_kind) = match (*open, *close) {
                            ('(', ')') => (RawTokKind::LParen, RawTokKind::RParen),
                            ('[', ']') => (RawTokKind::LBracket, RawTokKind::RBracket),
                            _ => (RawTokKind::LBrace, RawTokKind::RBrace),
                        };
                        if self.cur().kind != open_kind {
                            let diag = self.err_here(format!("expected '{open}'"));
                            self.record_error(self.pos, diag);
                            return Err(());
                        }
                        self.pos += 1;
                        self.match_syntax_slice(inner, entry, captures)?;
                        if self.cur().kind != close_kind {
                            let diag = self.err_here(format!("expected '{close}'"));
                            self.record_error(self.pos, diag);
                            return Err(());
                        }
                        self.pos += 1;
                    }
                }

                SyntaxElem::Hole {
                    name,
                    lazy,
                    min_prec,
                } => {
                    let hole_min_bp = if let Some(p) = min_prec {
                        (*p as u32) * 2 + 2
                    } else if next_elem.is_some() {
                        0
                    } else {
                        entry.right_bp
                    };
                    match self.parse_expr_bp(hole_min_bp) {
                        Ok(node) => captures.bind_node(*name, node, *lazy),
                        Err(diag) => {
                            self.record_error(self.pos, diag);
                            return Err(());
                        }
                    }
                }

                SyntaxElem::Variadic {
                    name,
                    min_count,
                    sep_anchor,
                    lazy,
                } => {
                    // For flat N-ary infix chains like `a [+] *1(add_syms)`:
                    // parse each item at `base_bp + 1` so tighter operators bind inside each item
                    // while same-precedence `+` is consumed flatly by this loop.
                    let item_min_bp = if sep_anchor.is_some() && *sep_anchor == entry.infix_anchor {
                        entry.base_bp + 1
                    } else if sep_anchor.is_some() || next_elem.is_some() {
                        0
                    } else {
                        entry.right_bp
                    };

                    let stop_anchor = match next_elem {
                        Some(SyntaxElem::Anchor(a)) => Some(*a),
                        _ => None,
                    };

                    let mut items = Vec::new();
                    let span_start = self.cur().span;

                    if *min_count >= 1 {
                        match self.parse_expr_bp(item_min_bp) {
                            Ok(first) => items.push(first),
                            Err(diag) => {
                                self.record_error(self.pos, diag);
                                return Err(());
                            }
                        }
                    } else if !self.at_variadic_stop(stop_anchor) {
                        let save_p = self.pos;
                        let save_ev = self.committed_events.len();
                        let save_h = self.committed_hits.len();
                        let save_st = self.steps;
                        if let Ok(first) = self.parse_expr_bp(item_min_bp) {
                            items.push(first);
                        } else {
                            self.pos = save_p;
                            self.committed_events.truncate(save_ev);
                            self.committed_hits.truncate(save_h);
                            self.steps = save_st;
                        }
                    }

                    if !items.is_empty() {
                        if let Some(sep) = sep_anchor {
                            loop {
                                let sep_matches = self.cur().kind == RawTokKind::Anchor(*sep)
                                    || (self.engine.comma_anchor == Some(*sep)
                                        && matches!(self.cur().kind, RawTokKind::Comma));
                                if !sep_matches {
                                    break;
                                }
                                let save_p = self.pos;
                                let save_ev = self.committed_events.len();
                                let save_h = self.committed_hits.len();
                                let save_st = self.steps;
                                self.pos += 1; // consume separator
                                match self.parse_expr_bp(item_min_bp) {
                                    Ok(next_item) => items.push(next_item),
                                    Err(_) => {
                                        self.pos = save_p;
                                        self.committed_events.truncate(save_ev);
                                        self.committed_hits.truncate(save_h);
                                        self.steps = save_st;
                                        break;
                                    }
                                }
                            }
                        } else {
                            while !self.at_variadic_stop(stop_anchor) {
                                let save_p = self.pos;
                                let save_ev = self.committed_events.len();
                                let save_h = self.committed_hits.len();
                                let save_st = self.steps;
                                match self.parse_expr_bp(item_min_bp) {
                                    Ok(next_item) if self.pos > save_p => items.push(next_item),
                                    _ => {
                                        self.pos = save_p;
                                        self.committed_events.truncate(save_ev);
                                        self.committed_hits.truncate(save_h);
                                        self.steps = save_st;
                                        break;
                                    }
                                }
                            }
                        }
                    }

                    if items.len() < *min_count as usize {
                        let diag = self.err_here(format!(
                            "expected at least {} operand(s) for '*{}({})'",
                            min_count,
                            min_count,
                            self.interner.resolve(*name)
                        ));
                        self.record_error(self.pos, diag);
                        return Err(());
                    }

                    let tup_span = if items.is_empty() {
                        span_start
                    } else {
                        let first_sp = self.arena.span_of(*items.first().unwrap());
                        let last_sp = self.arena.span_of(*items.last().unwrap());
                        first_sp.merge(last_sp)
                    };
                    let tup_node = self.arena.alloc_inferred(
                        NodeKind::Tuple(items),
                        tup_span,
                        &self.rules.externs,
                    );
                    captures.bind_node(*name, tup_node, *lazy);
                }
            }
        }
        Ok(())
    }

    fn at_variadic_stop(&self, stop_anchor: Option<SymbolId>) -> bool {
        match self.cur().kind {
            RawTokKind::Eof | RawTokKind::RParen | RawTokKind::RBracket | RawTokKind::RBrace => {
                true
            }
            RawTokKind::Anchor(s) if Some(s) == stop_anchor => true,
            _ => false,
        }
    }

    /// Matches a binder identifier in `{($t0):($t1)}`, supporting both `a:b` and `(a):(b)`.
    fn match_inject_ident(&mut self, forbidden_anchor: Option<SymbolId>) -> Option<SymbolId> {
        match self.cur().kind {
            RawTokKind::Ident(s) => {
                self.pos += 1;
                Some(s)
            }
            RawTokKind::Anchor(s)
                if Some(s) != forbidden_anchor
                    && self
                        .interner
                        .resolve(s)
                        .as_bytes()
                        .first()
                        .copied()
                        .map(is_ident_start)
                        .unwrap_or(false) =>
            {
                self.pos += 1;
                Some(s)
            }
            RawTokKind::LParen => {
                let inner_sym = match self.peek(1).kind {
                    RawTokKind::Ident(s) => Some(s),
                    RawTokKind::Anchor(s)
                        if Some(s) != forbidden_anchor
                            && self
                                .interner
                                .resolve(s)
                                .as_bytes()
                                .first()
                                .copied()
                                .map(is_ident_start)
                                .unwrap_or(false) =>
                    {
                        Some(s)
                    }
                    _ => None,
                };
                if let Some(s) = inner_sym
                    && matches!(self.peek(2).kind, RawTokKind::RParen)
                {
                    self.pos += 3;
                    return Some(s);
                }
                None
            }
            _ => None,
        }
    }

    // ------------------------------------------------------------------------
    // `@syntax` Branch Evaluation, Hygienic Instantiation & Trace Recording
    // ------------------------------------------------------------------------

    fn instantiate_syntax_rule(
        &mut self,
        rule: &SyntaxRule,
        captures: &CaptureState,
        matched_span: Span,
    ) -> Result<NodeId, Diagnostic> {
        let (result_node, guard_eval) = self.eval_branch_list(
            &rule.branches,
            &captures.nodes,
            &captures.injects,
            matched_span,
        )?;

        self.steps += 1;
        let hit_id = self.hit_pool.len() as u32;
        self.hit_pool.push(rule.line);
        self.committed_hits.push(hit_id);

        if self.record_trace {
            let start = (matched_span.start as usize).min(self.src.len());
            let end = (matched_span.end as usize).min(self.src.len());
            let matched_src = if start <= end {
                self.src[start..end].to_owned()
            } else {
                rule.name.clone()
            };
            let replacement_pretty = self.arena.pretty_print(result_node, self.interner);
            let after_ast = self.arena.to_ast_view(result_node, self.interner);

            let mut bindings = Vec::with_capacity(captures.order.len());
            let mut before_children = Vec::with_capacity(captures.order.len());
            for cap in &captures.order {
                if let Some(ident_sym) = cap.injected_ident {
                    let ident_str = self.interner.resolve(ident_sym).to_owned();
                    bindings.push(BindingView {
                        name: self.interner.resolve(cap.name).to_owned(),
                        value: ident_str.clone(),
                        lazy: false,
                        injected: true,
                    });
                    before_children.push(AstView {
                        id: 0,
                        kind: "InjectBinder".to_owned(),
                        label: format!("{} -> {ident_str}", self.interner.resolve(cap.name)),
                        type_tag: "Unknown".to_owned(),
                        is_extern: false,
                        binder_id: None,
                        children: Vec::new(),
                    });
                } else if let Some(node_id) = cap.node {
                    bindings.push(BindingView {
                        name: self.interner.resolve(cap.name).to_owned(),
                        value: self.arena.pretty_print(node_id, self.interner),
                        lazy: cap.lazy,
                        injected: false,
                    });
                    before_children.push(self.arena.to_ast_view(node_id, self.interner));
                }
            }

            let before_ast = AstView {
                id: result_node.as_u32(),
                kind: "Syntax".to_owned(),
                label: matched_src.clone(),
                type_tag: self.arena.type_of(result_node).display_name(self.interner),
                is_extern: false,
                binder_id: None,
                children: before_children,
            };

            let ev_id = self.trace_pool.len() as u32;
            self.trace_pool.push(TraceEvent {
                step: 0, // assigned sequentially on commit
                pass: "syntax".to_owned(),
                rule_name: rule.name.clone(),
                rule_line: rule.line,
                matched_node_id: result_node.as_u32(),
                replacement_node_id: result_node.as_u32(),
                matched_pretty: matched_src.clone(),
                replacement_pretty: replacement_pretty.clone(),
                before_pretty: matched_src,
                after_pretty: replacement_pretty,
                before_ast,
                after_ast,
                bindings,
                guard_eval,
            });
            self.committed_events.push(ev_id);
        }

        Ok(result_node)
    }

    fn eval_branch_list(
        &mut self,
        branches: &[RuleBranch],
        base_env: &MetaEnv,
        injects: &HashMap<SymbolId, SymbolId>,
        span: Span,
    ) -> Result<(NodeId, Option<String>), Diagnostic> {
        for branch in branches {
            let mut env = base_env.clone();
            let mut lets_ok = true;
            for (let_name, let_expr) in &branch.setup_lets {
                match eval_meta(let_expr, &env, self.arena, self.interner, &self.rules.externs) {
                    Ok(val) => {
                        let node = val.into_node(self.arena, span, &self.rules.externs);
                        env.insert(*let_name, node);
                    }
                    Err(_) => {
                        lets_ok = false;
                        break;
                    }
                }
            }
            if !lets_ok {
                continue;
            }

            let guard_str = if let Some(ref guard) = branch.guard {
                match eval_guard(guard, &env, self.arena, self.interner, &self.rules.externs) {
                    Ok((true, text)) => Some(text),
                    Ok((false, _)) | Err(_) => continue,
                }
            } else {
                None
            };

            let node = self.instantiate_template(&branch.template, &env, injects, span)?;
            return Ok((node, guard_str));
        }

        Err(Diagnostic {
            stage: "syntax".to_owned(),
            message: "no branch guard matched for syntax rule".to_owned(),
            line: span.line,
            col: span.col,
        })
    }

    fn instantiate_template(
        &mut self,
        template: &Template,
        env: &MetaEnv,
        injects: &HashMap<SymbolId, SymbolId>,
        span: Span,
    ) -> Result<NodeId, Diagnostic> {
        match template {
            Template::Var(s) => {
                if let Some(&node) = env.get(s) {
                    Ok(node)
                } else {
                    Ok(self.arena.alloc_inferred(
                        NodeKind::Var {
                            name: *s,
                            binder: None,
                        },
                        span,
                        &self.rules.externs,
                    ))
                }
            }
            Template::InjectRef(s) => {
                let actual = injects.get(s).copied().unwrap_or(*s);
                Ok(self.arena.alloc_inferred(
                    NodeKind::Var {
                        name: actual,
                        binder: None,
                    },
                    span,
                    &self.rules.externs,
                ))
            }
            Template::Int(v) => Ok(self
                .arena
                .alloc_inferred(NodeKind::Int(*v), span, &self.rules.externs)),
            Template::Uint(v) => Ok(self
                .arena
                .alloc_inferred(NodeKind::Uint(*v), span, &self.rules.externs)),
            Template::Double(v) => Ok(self
                .arena
                .alloc_inferred(NodeKind::Double(*v), span, &self.rules.externs)),
            Template::Bool(b) => Ok(self
                .arena
                .alloc_inferred(NodeKind::Bool(*b), span, &self.rules.externs)),
            Template::Str(s) => Ok(self
                .arena
                .alloc_inferred(NodeKind::Str(*s), span, &self.rules.externs)),
            Template::Tuple(ts) => {
                let mut elems = Vec::with_capacity(ts.len());
                for t in ts {
                    elems.push(self.instantiate_template(t, env, injects, span)?);
                }
                Ok(self
                    .arena
                    .alloc_inferred(NodeKind::Tuple(elems), span, &self.rules.externs))
            }
            Template::List(ts) => {
                let mut elems = Vec::with_capacity(ts.len());
                for t in ts {
                    elems.push(self.instantiate_template(t, env, injects, span)?);
                }
                Ok(self
                    .arena
                    .alloc_inferred(NodeKind::List(elems), span, &self.rules.externs))
            }
            Template::Apply {
                head,
                is_extern,
                args,
            } => {
                let mut inst_args = Vec::with_capacity(args.len());
                for a in args {
                    inst_args.push(self.instantiate_template(a, env, injects, span)?);
                }
                Ok(self.arena.alloc_inferred(
                    NodeKind::Apply {
                        head: *head,
                        is_extern: *is_extern,
                        args: inst_args,
                    },
                    span,
                    &self.rules.externs,
                ))
            }
            Template::Index { target, index } => {
                let target_node = self.instantiate_template(target, env, injects, span)?;
                Ok(self.arena.alloc_inferred(
                    NodeKind::Index {
                        target: target_node,
                        index: *index,
                    },
                    span,
                    &self.rules.externs,
                ))
            }
            Template::Quote(inner) => {
                let inner_node = self.instantiate_template(inner, env, injects, span)?;
                Ok(self.arena.alloc_inferred(
                    NodeKind::Quote(inner_node),
                    span,
                    &self.rules.externs,
                ))
            }
            Template::ForceReduce { target_pass, expr } => {
                let expr_node = self.instantiate_template(expr, env, injects, span)?;
                Ok(self.arena.alloc_inferred(
                    NodeKind::ForceReduce {
                        target_pass: *target_pass,
                        expr: expr_node,
                    },
                    span,
                    &self.rules.externs,
                ))
            }
            Template::MetaEval(meta_expr) => {
                let val = eval_meta(
                    meta_expr,
                    env,
                    self.arena,
                    self.interner,
                    &self.rules.externs,
                )
                .map_err(|e| Diagnostic {
                    stage: "syntax".to_owned(),
                    message: e.message,
                    line: span.line,
                    col: span.col,
                })?;
                Ok(val.into_node(self.arena, span, &self.rules.externs))
            }
            Template::LetInject {
                init,
                result_var,
                injections,
                body,
            } => {
                let init_node = self.instantiate_template(init, env, injects, span)?;
                let raw_body = self.instantiate_template(body, env, injects, span)?;

                let mut inst_injections = Vec::with_capacity(injections.len());
                let mut binder_pairs = Vec::with_capacity(injections.len());

                for (inj_key, rhs_meta) in injections {
                    let actual_name = injects.get(inj_key).copied().unwrap_or(*inj_key);
                    let bid = self.arena.fresh_binder();
                    let rhs_node =
                        self.lower_injection_meta(rhs_meta, *result_var, env, span)?;
                    inst_injections.push((actual_name, bid, rhs_node));
                    binder_pairs.push((actual_name, bid));
                }

                // Hygienically bind free occurrences of injected variables in `body`,
                // respecting inner `LetBind` shadowing.
                let bound_body =
                    self.arena
                        .bind_free_vars(raw_body, &binder_pairs, &self.rules.externs);

                Ok(self.arena.alloc_inferred(
                    NodeKind::LetBind {
                        init: init_node,
                        result_var: *result_var,
                        injections: inst_injections,
                        body: bound_body,
                    },
                    span,
                    &self.rules.externs,
                ))
            }
            Template::NestedBranches {
                setup_lets,
                branches,
            } => {
                let mut nested_env = env.clone();
                for (let_name, let_expr) in setup_lets {
                    let val = eval_meta(
                        let_expr,
                        &nested_env,
                        self.arena,
                        self.interner,
                        &self.rules.externs,
                    )
                    .map_err(|e| Diagnostic {
                        stage: "syntax".to_owned(),
                        message: e.message,
                        line: span.line,
                        col: span.col,
                    })?;
                    let node = val.into_node(self.arena, span, &self.rules.externs);
                    nested_env.insert(*let_name, node);
                }
                let (node, _) = self.eval_branch_list(branches, &nested_env, injects, span)?;
                Ok(node)
            }
        }
    }

    /// Materializes an injection RHS expression (such as `t[0]` or `t[1]`) into a runtime
    /// AST node while substituting any compile-time pattern variables that are not `result_var`.
    fn lower_injection_meta(
        &mut self,
        expr: &MetaExpr,
        result_var: SymbolId,
        env: &MetaEnv,
        span: Span,
    ) -> Result<NodeId, Diagnostic> {
        match expr {
            MetaExpr::Var(s) => {
                if *s != result_var
                    && let Some(&bound) = env.get(s)
                {
                    return Ok(bound);
                }
                Ok(self.arena.alloc_inferred(
                    NodeKind::Var {
                        name: *s,
                        binder: None,
                    },
                    span,
                    &self.rules.externs,
                ))
            }
            MetaExpr::Int(v) => Ok(self
                .arena
                .alloc_inferred(NodeKind::Int(*v), span, &self.rules.externs)),
            MetaExpr::Uint(v) => Ok(self
                .arena
                .alloc_inferred(NodeKind::Uint(*v), span, &self.rules.externs)),
            MetaExpr::Double(v) => Ok(self
                .arena
                .alloc_inferred(NodeKind::Double(*v), span, &self.rules.externs)),
            MetaExpr::Bool(b) => Ok(self
                .arena
                .alloc_inferred(NodeKind::Bool(*b), span, &self.rules.externs)),
            MetaExpr::Str(s) => Ok(self
                .arena
                .alloc_inferred(NodeKind::Str(*s), span, &self.rules.externs)),
            MetaExpr::Otherwise => Ok(self.arena.alloc_inferred(
                NodeKind::Bool(true),
                span,
                &self.rules.externs,
            )),
            MetaExpr::Index(target, idx) => {
                let target_node = self.lower_injection_meta(target, result_var, env, span)?;
                Ok(self.arena.alloc_inferred(
                    NodeKind::Index {
                        target: target_node,
                        index: *idx,
                    },
                    span,
                    &self.rules.externs,
                ))
            }
            MetaExpr::Call(func, args) => {
                // Evaluate statically if independent of `result_var`, otherwise lower to `Apply`.
                if !meta_mentions_var(expr, result_var)
                    && let Ok(val) =
                        eval_meta(expr, env, self.arena, self.interner, &self.rules.externs)
                {
                    return Ok(val.into_node(self.arena, span, &self.rules.externs));
                }
                let mut lowered = Vec::with_capacity(args.len());
                for a in args {
                    lowered.push(self.lower_injection_meta(a, result_var, env, span)?);
                }
                Ok(self.arena.alloc_inferred(
                    NodeKind::Apply {
                        head: *func,
                        is_extern: false,
                        args: lowered,
                    },
                    span,
                    &self.rules.externs,
                ))
            }
            MetaExpr::BinOp(op, lhs, rhs) => {
                if !meta_mentions_var(expr, result_var)
                    && let Ok(val) =
                        eval_meta(expr, env, self.arena, self.interner, &self.rules.externs)
                {
                    return Ok(val.into_node(self.arena, span, &self.rules.externs));
                }
                let l = self.lower_injection_meta(lhs, result_var, env, span)?;
                let r = self.lower_injection_meta(rhs, result_var, env, span)?;
                let head = match op {
                    BinOp::Add => sym::IADD,
                    BinOp::Sub => sym::ISUB,
                    BinOp::Mul => sym::IMUL,
                    BinOp::Div => sym::IDIV,
                    BinOp::Mod => sym::IMOD,
                    BinOp::Concat => sym::CONCAT,
                    BinOp::Eq => sym::IEQ,
                    BinOp::Ne => sym::INE,
                    BinOp::Lt => sym::ILT,
                    BinOp::Le => sym::ILE,
                    BinOp::Gt => sym::IGT,
                    BinOp::Ge => sym::IGE,
                    BinOp::And => self.interner.intern("and"),
                    BinOp::Or => self.interner.intern("or"),
                };
                Ok(self.arena.alloc_inferred(
                    NodeKind::Apply {
                        head,
                        is_extern: false,
                        args: vec![l, r],
                    },
                    span,
                    &self.rules.externs,
                ))
            }
            MetaExpr::UnaryOp(op, inner) => {
                if !meta_mentions_var(expr, result_var)
                    && let Ok(val) =
                        eval_meta(expr, env, self.arena, self.interner, &self.rules.externs)
                {
                    return Ok(val.into_node(self.arena, span, &self.rules.externs));
                }
                let inner_node = self.lower_injection_meta(inner, result_var, env, span)?;
                let head = match op {
                    UnaryOp::Neg => self.interner.intern("ineg"),
                    UnaryOp::Not => self.interner.intern("not"),
                };
                Ok(self.arena.alloc_inferred(
                    NodeKind::Apply {
                        head,
                        is_extern: false,
                        args: vec![inner_node],
                    },
                    span,
                    &self.rules.externs,
                ))
            }
        }
    }
}

fn meta_mentions_var(expr: &MetaExpr, target: SymbolId) -> bool {
    match expr {
        MetaExpr::Var(s) => *s == target,
        MetaExpr::Call(_, args) => args.iter().any(|a| meta_mentions_var(a, target)),
        MetaExpr::BinOp(_, l, r) => {
            meta_mentions_var(l, target) || meta_mentions_var(r, target)
        }
        MetaExpr::UnaryOp(_, inner) | MetaExpr::Index(inner, _) => meta_mentions_var(inner, target),
        _ => false,
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule_parser::parse_rules;

    fn parse_with_rules(
        rules_src: &str,
        expr_src: &str,
    ) -> (Interner, ProgramRules, Arena, ParseOutput, Vec<TraceEvent>, BTreeMap<String, u32>) {
        let mut interner = Interner::new();
        let rules = parse_rules(rules_src, &mut interner).expect("rules should parse");
        let engine = DynamicSyntaxEngine::compile(&rules, &interner);
        let mut arena = Arena::new();
        let mut trace = Vec::new();
        let mut rule_hits = BTreeMap::new();
        let out = engine
            .parse_expr(
                expr_src,
                &rules,
                &mut interner,
                &mut arena,
                &mut trace,
                &mut rule_hits,
                true,
            )
            .expect("expression should parse");
        (interner, rules, arena, out, trace, rule_hits)
    }

    #[test]
    fn anchor_trie_longest_match_and_word_boundaries() {
        let mut interner = Interner::new();
        let mut trie = AnchorTrie::new();

        let lt = interner.intern("<");
        let le = interner.intern("<=");
        let star = interner.intern("<*>");
        let kw_if = interner.intern("if");
        let sh = interner.intern("split_head");

        trie.insert("<", lt);
        trie.insert("<=", le);
        trie.insert("<*>", star);
        trie.insert("if", kw_if);
        trie.insert("split_head", sh);

        assert_eq!(trie.len(), 5);
        assert_eq!(trie.longest_match(b"< 2"), Some((lt, 1)));
        assert_eq!(trie.longest_match(b"<= 2"), Some((le, 2)));
        assert_eq!(trie.longest_match(b"<*> 3"), Some((star, 3)));
        assert_eq!(trie.longest_match(b"if x"), Some((kw_if, 2)));
        assert_eq!(trie.longest_match(b"if(x)"), Some((kw_if, 2)));
        // Word boundary: must NOT match `if` as a prefix of `ifelse` or `if_1`!
        assert_eq!(trie.longest_match(b"ifelse"), None);
        assert_eq!(trie.longest_match(b"if_1"), None);
        assert_eq!(trie.longest_match(b"split_head [1]"), Some((sh, 10)));
        assert_eq!(trie.longest_match(b"split_head_sym"), None);
    }

    #[test]
    fn example_01_variadic_flat_nary_collection() {
        let rules_src = include_str!("../../../examples/01_overloaded_add.rd");

        // 1 + 2 + 3 -> radd(1, (2, 3))
        let (interner, _, arena, out, trace, hits) = parse_with_rules(rules_src, "1 + 2 + 3");
        assert_eq!(arena.pretty_print(out.root, &interner), "radd(1, (2, 3))");
        assert_eq!(out.steps, 1);
        assert_eq!(trace.len(), 1);
        assert_eq!(trace[0].pass, "syntax");
        assert_eq!(trace[0].rule_name, "add_sym");
        assert_eq!(trace[0].rule_line, 14);
        assert_eq!(trace[0].matched_pretty, "1 + 2 + 3");
        assert_eq!(trace[0].replacement_pretty, "radd(1, (2, 3))");
        assert_eq!(hits.get("14"), Some(&1));

        // 1 + 2 -> radd(1, (2,))
        let (interner, _, arena, out, _, _) = parse_with_rules(rules_src, "1 + 2");
        assert_eq!(arena.pretty_print(out.root, &interner), "radd(1, (2,))");

        // Typed literals: Uint & Double
        let (interner, _, arena, out, _, _) = parse_with_rules(rules_src, "1u + 2u + 3u");
        assert_eq!(
            arena.pretty_print(out.root, &interner),
            "radd(1u, (2u, 3u))"
        );

        let (interner, _, arena, out, _, _) = parse_with_rules(rules_src, "1.5 + 2.5 + 3.0");
        assert_eq!(
            arena.pretty_print(out.root, &interner),
            "radd(1.5, (2.5, 3.0))"
        );
    }

    #[test]
    fn example_02_split_head_hygienic_injection_and_shadowing() {
        let rules_src = include_str!("../../../examples/02_split_head_inject.rd");

        // Case 1: basic `split_head [10, 20, 30] -> a:b (a + Len(b))`
        let (interner, _, arena, out, trace, hits) =
            parse_with_rules(rules_src, "split_head [10, 20, 30] -> a:b (a + Len(b))");
        assert_eq!(
            arena.pretty_print(out.root, &interner),
            "#split_head([10, 20, 30]) as t let (a = t[0], b = t[1]) in radd(a, (Len(b),))"
        );
        assert_eq!(out.steps, 2); // inner `+` and outer `split_head`
        assert_eq!(hits.get("12"), Some(&1));
        assert_eq!(hits.get("17"), Some(&1));

        // Verify injected bindings are marked `injected: true` in trace.
        let sh_ev = trace
            .iter()
            .find(|e| e.rule_name == "split_head_sym")
            .expect("split_head trace event");
        assert!(
            sh_ev
                .bindings
                .iter()
                .any(|b| b.name == "$t0" && b.value == "a" && b.injected)
        );
        assert!(
            sh_ev
                .bindings
                .iter()
                .any(|b| b.name == "$t1" && b.value == "b" && b.injected)
        );

        // Verify binder IDs are attached inside body.
        let NodeKind::LetBind {
            injections, body, ..
        } = arena.get(out.root)
        else {
            panic!("expected LetBind");
        };
        let a_bid = injections[0].1;
        let b_bid = injections[1].1;
        assert_ne!(a_bid, b_bid);
        let NodeKind::Apply { args, .. } = arena.get(*body) else {
            panic!("expected radd");
        };
        assert!(matches!(
            arena.get(args[0]),
            NodeKind::Var { binder: Some(bid), .. } if *bid == a_bid
        ));

        // Case 2: nested shadowing `split_head [10, 20, 30] -> a:b (a + (split_head b -> a:rest (a + Len(rest))))`
        let (interner, _, arena, out, _, _) = parse_with_rules(
            rules_src,
            "split_head [10, 20, 30] -> a:b (a + (split_head b -> a:rest (a + Len(rest))))",
        );
        let NodeKind::LetBind {
            injections: outer_inj,
            body: outer_body,
            ..
        } = arena.get(out.root)
        else {
            panic!("expected outer LetBind");
        };
        let outer_a = outer_inj[0].1;
        let outer_b = outer_inj[1].1;
        let NodeKind::Apply {
            args: outer_radd_args,
            ..
        } = arena.get(*outer_body)
        else {
            panic!("expected outer radd");
        };
        // Outer `a` uses `outer_a`.
        assert!(matches!(
            arena.get(outer_radd_args[0]),
            NodeKind::Var { binder: Some(bid), .. } if *bid == outer_a
        ));
        // Second arg is `(inner_let,)`.
        let NodeKind::Tuple(tup_elems) = arena.get(outer_radd_args[1]) else {
            panic!("expected singleton tuple");
        };
        let NodeKind::LetBind {
            init: inner_init,
            injections: inner_inj,
            body: inner_body,
            ..
        } = arena.get(tup_elems[0])
        else {
            panic!("expected inner LetBind");
        };
        let inner_a = inner_inj[0].1;
        assert_ne!(outer_a, inner_a);
        // Inner `init` is `#split_head(b)` where `b` has `outer_b`!
        let NodeKind::Apply {
            head,
            is_extern: true,
            args: init_args,
        } = arena.get(*inner_init)
        else {
            panic!("expected #split_head(b)");
        };
        assert_eq!(*head, sym::SPLIT_HEAD);
        assert!(matches!(
            arena.get(init_args[0]),
            NodeKind::Var { binder: Some(bid), .. } if *bid == outer_b
        ));
        // Inner body's `a` uses `inner_a` (NOT captured by `outer_a`!).
        let NodeKind::Apply {
            args: inner_radd_args,
            ..
        } = arena.get(*inner_body)
        else {
            panic!("expected inner radd");
        };
        assert!(matches!(
            arena.get(inner_radd_args[0]),
            NodeKind::Var { binder: Some(bid), .. } if *bid == inner_a
        ));

        // Case 3: parenthesized binder pattern `(a):(b)` also works cleanly!
        let (interner3, _, arena3, out3, _, _) =
            parse_with_rules(rules_src, "split_head [10, 20] -> (a):(b) (a + Len(b))");
        assert_eq!(
            arena3.pretty_print(out3.root, &interner3),
            "#split_head([10, 20]) as t let (a = t[0], b = t[1]) in radd(a, (Len(b),))"
        );
        let _ = interner;
    }

    #[test]
    fn example_03_calls_lists_and_embedded_syntax() {
        let rules_src = include_str!("../../../examples/03_maxinum_lazy.rd");

        let (interner, _, arena, out, _, _) =
            parse_with_rules(rules_src, "maxinum([3, 1 + 8, 2, 7])");
        assert_eq!(
            arena.pretty_print(out.root, &interner),
            "maxinum([3, radd(1, (8,)), 2, 7])"
        );

        let (interner, _, arena, out, _, _) =
            parse_with_rules(rules_src, "maxinum(3, 9, 2, 7)");
        assert_eq!(
            arena.pretty_print(out.root, &interner),
            "maxinum(3, 9, 2, 7)"
        );
    }

    #[test]
    fn example_04_custom_mixfix_precedence_and_nonassoc() {
        let rules_src = include_str!("../../../examples/04_custom_mixfix.rd");

        let (interner, _, arena, out, _, _) =
            parse_with_rules(rules_src, "1 < 2 ? 10 + 20 : 99");
        assert_eq!(
            arena.pretty_print(out.root, &interner),
            "cond_if(lt(1, 2), radd(10, (20,)), 99)"
        );

        let (interner, _, arena, out, _, _) =
            parse_with_rules(rules_src, "if 1 < 2 then 10 <*> 3 else 99");
        assert_eq!(
            arena.pretty_print(out.root, &interner),
            "cond_if(lt(1, 2), mul(10, 3), 99)"
        );

        let (interner, _, arena, out, _, _) =
            parse_with_rules(rules_src, "if 5 == 5 then 2 <*> 3 + 4 else 0");
        assert_eq!(
            arena.pretty_print(out.root, &interner),
            "cond_if(eq(5, 5), radd(mul(2, 3), (4,)), 0)"
        );

        // Variadic `+` mixed with tighter `<*>`: `1 + 2 <*> 3 + 4`
        let (interner, _, arena, out, _, _) =
            parse_with_rules(rules_src, "1 + 2 <*> 3 + 4");
        assert_eq!(
            arena.pretty_print(out.root, &interner),
            "radd(1, (mul(2, 3), 4))"
        );

        // Left-associative `<*>`: `2 <*> 3 <*> 4` -> `mul(mul(2, 3), 4)`
        let (interner, _, arena, out, _, _) =
            parse_with_rules(rules_src, "2 <*> 3 <*> 4");
        assert_eq!(
            arena.pretty_print(out.root, &interner),
            "mul(mul(2, 3), 4)"
        );

        // Non-associative `<`: `1 < 2 < 3` must produce a clean diagnostic!
        let mut interner = Interner::new();
        let rules = parse_rules(rules_src, &mut interner).unwrap();
        let engine = DynamicSyntaxEngine::compile(&rules, &interner);
        let mut arena = Arena::new();
        let mut trace = Vec::new();
        let mut hits = BTreeMap::new();
        let errs = engine
            .parse_expr(
                "1 < 2 < 3",
                &rules,
                &mut interner,
                &mut arena,
                &mut trace,
                &mut hits,
                false,
            )
            .expect_err("chained nonassoc '<' should fail");
        assert!(errs[0].message.contains("non-associative"));
    }

    #[test]
    fn overloaded_prefix_mixfix_and_packrat_memoization() {
        let rules_src = r#"
            @syntax(prec=5, assoc=right)
            sym += if_short = reduce [if] c [then] t (
              to if1(c, t)
            )
            @syntax(prec=5, assoc=right)
            sym += if_full = reduce [if] c [then] t [else] f (
              to if2(c, t, f)
            )
        "#;

        let (interner, _, arena, out, _, _) =
            parse_with_rules(rules_src, "if true then 1 else 2");
        assert_eq!(arena.pretty_print(out.root, &interner), "if2(true, 1, 2)");

        let (interner, _, arena, out, _, _) = parse_with_rules(rules_src, "if true then 1");
        assert_eq!(arena.pretty_print(out.root, &interner), "if1(true, 1)");
    }

    #[test]
    fn juxt_rule_and_builtin_primaries() {
        let rules_src = r#"
            @syntax(prec=20, assoc=left)
            sym += juxt_app = reduce f x (
              to app(f, x)
            )
        "#;

        let (interner, _, arena, out, _, _) = parse_with_rules(rules_src, "f x y");
        assert_eq!(
            arena.pretty_print(out.root, &interner),
            "app(app(f, x), y)"
        );

        let (interner, _, arena, out, _, _) = parse_with_rules(
            "",
            "(#split_head([1, -2]), (42,), 'x, reduce!(@lower, y))",
        );
        assert_eq!(
            arena.pretty_print(out.root, &interner),
            "(#split_head([1, -2]), (42,), 'x, reduce!(@lower, y))"
        );
    }

    #[test]
    fn parses_1000_term_sum_linearly() {
        let rules_src = include_str!("../../../examples/01_overloaded_add.rd");
        let mut expr = String::with_capacity(4096);
        for i in 1..=1000 {
            if i > 1 {
                expr.push_str(" + ");
            }
            expr.push_str(&i.to_string());
        }

        let mut interner = Interner::new();
        let rules = parse_rules(rules_src, &mut interner).unwrap();
        let engine = DynamicSyntaxEngine::compile(&rules, &interner);
        let mut arena = Arena::new();
        let mut trace = Vec::new();
        let mut hits = BTreeMap::new();
        let out = engine
            .parse_expr(
                &expr,
                &rules,
                &mut interner,
                &mut arena,
                &mut trace,
                &mut hits,
                false,
            )
            .expect("1000-term sum should parse");

        let NodeKind::Apply { head, args, .. } = arena.get(out.root) else {
            panic!("expected radd");
        };
        assert_eq!(*head, sym::RADD);
        assert_eq!(args.len(), 2);
        let NodeKind::Tuple(tail) = arena.get(args[1]) else {
            panic!("expected flat Tuple tail");
        };
        assert_eq!(tail.len(), 999);
    }

    #[test]
    fn nested_unparenthesized_mixfix_parenthesized_spans_and_syntax_guards() {
        let rules_src = include_str!("../../../examples/04_custom_mixfix.rd");

        // Nested unparenthesized `if`: inner `if` consumes its own `else`, outer takes outer `else`.
        let (interner, _, arena, out, _, _) =
            parse_with_rules(rules_src, "if true then if false then 1 else 2 else 3");
        assert_eq!(
            arena.pretty_print(out.root, &interner),
            "cond_if(true, cond_if(false, 1, 2), 3)"
        );

        // Parenthesized LHS preserves full `(1 + 2) + 3` span in trace.
        let (interner, _, arena, out, trace, _) =
            parse_with_rules(rules_src, "(1 + 2) + 3");
        assert_eq!(
            arena.pretty_print(out.root, &interner),
            "radd(radd(1, (2,)), (3,))"
        );
        assert_eq!(trace.last().unwrap().matched_pretty, "(1 + 2) + 3");

        // `@syntax` rule with compile-time `where` guards + postfix indexing.
        let guarded_rules = r#"
            @syntax(prec=10, assoc=left)
            sym += typed_plus = reduce a [+] b (
              to iadd(a, b) where isInt(a) && isInt(b)
              to add(a, b) where otherwise
            )
        "#;
        let (interner, _, arena, out, trace, _) = parse_with_rules(guarded_rules, "2 + 3");
        assert_eq!(arena.pretty_print(out.root, &interner), "iadd(2, 3)");
        assert_eq!(
            trace[0].guard_eval.as_deref(),
            Some("isInt(a) && isInt(b) => true")
        );

        let (interner, _, arena, out, _, _) = parse_with_rules(guarded_rules, "arr[0] + 1");
        assert_eq!(arena.pretty_print(out.root, &interner), "add(arr[0], 1)");
    }
}
