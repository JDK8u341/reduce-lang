//! Meta-rule parser for REDUCE (`.rd`) files (`extern`, `@syntax`, `@desugar`, `@lower`,
//! and custom passes).
//!
//! Compiles textual rule definitions into [`ProgramRules`] with exact 1-based source line
//! metadata, collected literal syntax anchors for the Layer 0 Byte-Trie, and rich diagnostics.

use crate::ast::TypeTag;
use crate::intern::{Interner, SymbolId, sym};
use crate::rule_ir::{
    Assoc, BinOp, Diagnostic, ExternSig, GuardExpr, MetaExpr, ProgramRules, RewriteRule,
    RuleBranch, RuleId, RuleSummary, SyntaxElem, SyntaxRule, Template, TreePat, UnaryOp,
};

/// Parses a complete REDUCE `.rd` rule file into compiled [`ProgramRules`].
pub fn parse_rules(src: &str, interner: &mut Interner) -> Result<ProgramRules, Vec<Diagnostic>> {
    let (tokens, mut diagnostics) = lex_rules(src);
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    let mut parser = RuleParser::new(src, &tokens, interner);
    let rules = parser.parse_program(&mut diagnostics);

    if diagnostics.is_empty() {
        Ok(rules)
    } else {
        Err(diagnostics)
    }
}

/// Produces sorted [`RuleSummary`] descriptors for validation and UI inspection.
pub fn summarize_rules(rules: &ProgramRules, interner: &Interner) -> Vec<RuleSummary> {
    rules.summaries(interner)
}

// ============================================================================
// Lexer for `.rd` Meta-Rule Source
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
enum TokKind {
    Ident(String),
    DollarIdent(String),
    Int(i64),
    Uint(u64),
    Double(f64),
    Str(String),

    // Delimiters
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,

    // Multi-char operators
    PlusEq, // +=
    Arrow,  // ->
    PlusPlus, // ++
    EqEq,   // ==
    NotEq,  // !=
    Le,     // <=
    Ge,     // >=
    AndAnd, // &&
    OrOr,   // ||

    // Single-char punctuation
    At,
    Hash,
    Quote,
    Comma,
    Semi,
    Colon,
    Eq,
    Bang,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Lt,
    Gt,
    Other(char),

    Eof,
}

#[derive(Clone, Debug)]
struct Token {
    kind: TokKind,
    start: usize,
    end: usize,
    line: u32,
    col: u32,
}

fn lex_rules(src: &str) -> (Vec<Token>, Vec<Diagnostic>) {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1u32;
    let mut col = 1u32;
    let mut tokens = Vec::with_capacity(src.len() / 4 + 8);
    let mut diags = Vec::new();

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

        // Line comment `// ...`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                advance_char(&mut i, &mut line, &mut col);
            }
            continue;
        }

        // Block comment `/* ... */` (supports nesting).
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start_line = line;
            let start_col = col;
            advance_char(&mut i, &mut line, &mut col);
            advance_char(&mut i, &mut line, &mut col);
            let mut depth = 1u32;
            while i < len && depth > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    advance_char(&mut i, &mut line, &mut col);
                    advance_char(&mut i, &mut line, &mut col);
                    depth += 1;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    advance_char(&mut i, &mut line, &mut col);
                    advance_char(&mut i, &mut line, &mut col);
                    depth -= 1;
                } else {
                    advance_char(&mut i, &mut line, &mut col);
                }
            }
            if depth > 0 {
                diags.push(Diagnostic {
                    stage: "rule_parser".to_owned(),
                    message: "unterminated block comment".to_owned(),
                    line: start_line,
                    col: start_col,
                });
            }
            continue;
        }

        let start = i;
        let tok_line = line;
        let tok_col = col;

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
                    stage: "rule_parser".to_owned(),
                    message: "unterminated string literal".to_owned(),
                    line: tok_line,
                    col: tok_col,
                });
            }
            tokens.push(Token {
                kind: TokKind::Str(val),
                start,
                end: i,
                line: tok_line,
                col: tok_col,
            });
            continue;
        }

        // Binder reference `$ident`.
        if b == b'$' && i + 1 < len && is_ident_start(bytes[i + 1]) {
            advance_char(&mut i, &mut line, &mut col);
            while i < len && is_ident_continue(bytes[i]) {
                advance_char(&mut i, &mut line, &mut col);
            }
            tokens.push(Token {
                kind: TokKind::DollarIdent(src[start..i].to_owned()),
                start,
                end: i,
                line: tok_line,
                col: tok_col,
            });
            continue;
        }

        // Identifier / keyword.
        if is_ident_start(b) {
            while i < len && is_ident_continue(bytes[i]) {
                advance_char(&mut i, &mut line, &mut col);
            }
            tokens.push(Token {
                kind: TokKind::Ident(src[start..i].to_owned()),
                start,
                end: i,
                line: tok_line,
                col: tok_col,
            });
            continue;
        }

        // Numeric literal: Int, Uint (`42u`), or Double (`3.14`, `1e5`).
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

            if !is_float && i < len && (bytes[i] == b'u' || bytes[i] == b'U') {
                let raw = src[start..i].replace('_', "");
                advance_char(&mut i, &mut line, &mut col);
                match raw.parse::<u64>() {
                    Ok(v) => tokens.push(Token {
                        kind: TokKind::Uint(v),
                        start,
                        end: i,
                        line: tok_line,
                        col: tok_col,
                    }),
                    Err(_) => diags.push(Diagnostic {
                        stage: "rule_parser".to_owned(),
                        message: format!("invalid unsigned integer literal '{raw}u'"),
                        line: tok_line,
                        col: tok_col,
                    }),
                }
            } else if is_float {
                let raw = src[start..i].replace('_', "");
                match raw.parse::<f64>() {
                    Ok(v) => tokens.push(Token {
                        kind: TokKind::Double(v),
                        start,
                        end: i,
                        line: tok_line,
                        col: tok_col,
                    }),
                    Err(_) => diags.push(Diagnostic {
                        stage: "rule_parser".to_owned(),
                        message: format!("invalid floating-point literal '{raw}'"),
                        line: tok_line,
                        col: tok_col,
                    }),
                }
            } else {
                let raw = src[start..i].replace('_', "");
                match raw.parse::<i64>() {
                    Ok(v) => tokens.push(Token {
                        kind: TokKind::Int(v),
                        start,
                        end: i,
                        line: tok_line,
                        col: tok_col,
                    }),
                    Err(_) => diags.push(Diagnostic {
                        stage: "rule_parser".to_owned(),
                        message: format!("invalid integer literal '{raw}'"),
                        line: tok_line,
                        col: tok_col,
                    }),
                }
            }
            continue;
        }

        // Two-character operators.
        if i + 1 < len {
            let two = (b, bytes[i + 1]);
            let two_kind = match two {
                (b'+', b'=') => Some(TokKind::PlusEq),
                (b'-', b'>') => Some(TokKind::Arrow),
                (b'+', b'+') => Some(TokKind::PlusPlus),
                (b'=', b'=') => Some(TokKind::EqEq),
                (b'!', b'=') => Some(TokKind::NotEq),
                (b'<', b'=') => Some(TokKind::Le),
                (b'>', b'=') => Some(TokKind::Ge),
                (b'&', b'&') => Some(TokKind::AndAnd),
                (b'|', b'|') => Some(TokKind::OrOr),
                _ => None,
            };
            if let Some(kind) = two_kind {
                advance_char(&mut i, &mut line, &mut col);
                advance_char(&mut i, &mut line, &mut col);
                tokens.push(Token {
                    kind,
                    start,
                    end: i,
                    line: tok_line,
                    col: tok_col,
                });
                continue;
            }
        }

        // Single-character token.
        let ch = advance_char(&mut i, &mut line, &mut col).unwrap();
        let kind = match ch {
            '(' => TokKind::LParen,
            ')' => TokKind::RParen,
            '[' => TokKind::LBracket,
            ']' => TokKind::RBracket,
            '{' => TokKind::LBrace,
            '}' => TokKind::RBrace,
            '@' => TokKind::At,
            '#' => TokKind::Hash,
            '\'' => TokKind::Quote,
            ',' => TokKind::Comma,
            ';' => TokKind::Semi,
            ':' => TokKind::Colon,
            '=' => TokKind::Eq,
            '!' => TokKind::Bang,
            '+' => TokKind::Plus,
            '-' => TokKind::Minus,
            '*' => TokKind::Star,
            '/' => TokKind::Slash,
            '%' => TokKind::Percent,
            '<' => TokKind::Lt,
            '>' => TokKind::Gt,
            other => TokKind::Other(other),
        };
        tokens.push(Token {
            kind,
            start,
            end: i,
            line: tok_line,
            col: tok_col,
        });
    }

    tokens.push(Token {
        kind: TokKind::Eof,
        start: len,
        end: len,
        line,
        col,
    });
    (tokens, diags)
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
// Recursive-Descent Meta-Rule Parser
// ============================================================================

struct PassAttr {
    pass: SymbolId,
    prec: u16,
    assoc: Assoc,
}

struct RuleParser<'a> {
    src: &'a str,
    tokens: &'a [Token],
    pos: usize,
    interner: &'a mut Interner,
    next_rule_id: u32,
}

impl<'a> RuleParser<'a> {
    fn new(src: &'a str, tokens: &'a [Token], interner: &'a mut Interner) -> Self {
        Self {
            src,
            tokens,
            pos: 0,
            interner,
            next_rule_id: 0,
        }
    }

    #[inline]
    fn cur(&self) -> &'a Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    #[inline]
    fn peek(&self, offset: usize) -> &'a Token {
        let idx = (self.pos + offset).min(self.tokens.len() - 1);
        &self.tokens[idx]
    }

    #[inline]
    fn is_eof(&self) -> bool {
        matches!(self.cur().kind, TokKind::Eof)
    }

    #[inline]
    fn bump(&mut self) -> &'a Token {
        let tok = self.cur();
        if !matches!(tok.kind, TokKind::Eof) {
            self.pos += 1;
        }
        tok
    }

    #[inline]
    fn check_ident(&self, kw: &str) -> bool {
        matches!(&self.cur().kind, TokKind::Ident(s) if s == kw)
    }

    #[inline]
    fn eat_ident(&mut self, kw: &str) -> bool {
        if self.check_ident(kw) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn err_here(&self, msg: impl Into<String>) -> Diagnostic {
        let t = self.cur();
        Diagnostic {
            stage: "rule_parser".to_owned(),
            message: msg.into(),
            line: t.line,
            col: t.col,
        }
    }

    fn err_at(&self, tok: &Token, msg: impl Into<String>) -> Diagnostic {
        Diagnostic {
            stage: "rule_parser".to_owned(),
            message: msg.into(),
            line: tok.line,
            col: tok.col,
        }
    }

    fn expect_kind(&mut self, expected: &TokKind, desc: &str) -> Result<&'a Token, Diagnostic> {
        if &self.cur().kind == expected {
            Ok(self.bump())
        } else {
            Err(self.err_here(format!(
                "expected {desc}, found '{}'",
                self.token_snippet(self.cur())
            )))
        }
    }

    fn expect_ident(&mut self, desc: &str) -> Result<(&'a str, &'a Token), Diagnostic> {
        let tok = self.cur();
        if let TokKind::Ident(ref s) = tok.kind {
            self.bump();
            Ok((s.as_str(), tok))
        } else {
            Err(self.err_here(format!(
                "expected {desc}, found '{}'",
                self.token_snippet(tok)
            )))
        }
    }

    fn token_snippet(&self, tok: &Token) -> &'a str {
        if matches!(tok.kind, TokKind::Eof) {
            "<eof>"
        } else {
            &self.src[tok.start..tok.end]
        }
    }

    fn alloc_rule_id(&mut self) -> RuleId {
        let id = RuleId(self.next_rule_id);
        self.next_rule_id += 1;
        id
    }

    fn parse_program(&mut self, diags: &mut Vec<Diagnostic>) -> ProgramRules {
        let mut rules = ProgramRules::new();

        while !self.is_eof() {
            // Skip stray semicolons between top-level items.
            if matches!(self.cur().kind, TokKind::Semi) {
                self.bump();
                continue;
            }

            if self.check_ident("extern") {
                match self.parse_extern() {
                    Ok(sig) => rules.externs.register(sig),
                    Err(d) => {
                        diags.push(d);
                        self.synchronize_top_level();
                    }
                }
                continue;
            }

            if matches!(self.cur().kind, TokKind::At) {
                match self.parse_annotated_rule(&mut rules) {
                    Ok(()) => {}
                    Err(d) => {
                        diags.push(d);
                        self.synchronize_top_level();
                    }
                }
                continue;
            }

            // Allow unannotated rewrite rule defaulting to `@desugar` if clearly `name = reduce ...`.
            if matches!(self.cur().kind, TokKind::Ident(_))
                && (matches!(self.peek(1).kind, TokKind::PlusEq)
                    || (matches!(self.peek(1).kind, TokKind::Eq)
                        && matches!(&self.peek(2).kind, TokKind::Ident(s) if s == "reduce")))
            {
                let default_attr = if matches!(self.peek(1).kind, TokKind::PlusEq) {
                    PassAttr {
                        pass: sym::SYNTAX,
                        prec: 10,
                        assoc: Assoc::Left,
                    }
                } else {
                    PassAttr {
                        pass: sym::DESUGAR,
                        prec: 10,
                        assoc: Assoc::Left,
                    }
                };
                match self.parse_rule_with_attr(default_attr, &mut rules) {
                    Ok(()) => {}
                    Err(d) => {
                        diags.push(d);
                        self.synchronize_top_level();
                    }
                }
                continue;
            }

            diags.push(self.err_here(format!(
                "unexpected token '{}' at top level; expected 'extern' or '@pass'",
                self.token_snippet(self.cur())
            )));
            self.bump();
            self.synchronize_top_level();
        }

        rules
    }

    fn synchronize_top_level(&mut self) {
        while !self.is_eof() {
            if matches!(self.cur().kind, TokKind::At) || self.check_ident("extern") {
                break;
            }
            self.bump();
        }
    }

    // ------------------------------------------------------------------------
    // `extern [#]name(T1, T2) -> Ret`
    // ------------------------------------------------------------------------

    fn parse_extern(&mut self) -> Result<ExternSig, Diagnostic> {
        self.bump(); // consume `extern`
        let is_hash = if matches!(self.cur().kind, TokKind::Hash) {
            self.bump();
            true
        } else {
            false
        };
        let (name_str, _) = self.expect_ident("extern function name")?;
        let name = self.interner.intern(name_str);

        self.expect_kind(&TokKind::LParen, "'('")?;
        let mut param_types = Vec::new();
        while !matches!(self.cur().kind, TokKind::RParen | TokKind::Eof) {
            let (ty_str, _) = self.expect_ident("parameter type name")?;
            param_types.push(TypeTag::from_name(ty_str, self.interner));
            if matches!(self.cur().kind, TokKind::Comma) {
                self.bump();
            } else {
                break;
            }
        }
        self.expect_kind(&TokKind::RParen, "')'")?;
        self.expect_kind(&TokKind::Arrow, "'->'")?;
        let (ret_str, _) = self.expect_ident("return type name")?;
        let ret_type = TypeTag::from_name(ret_str, self.interner);

        Ok(ExternSig {
            name,
            is_hash,
            param_types,
            ret_type,
        })
    }

    // ------------------------------------------------------------------------
    // Pass Annotation & Rule Dispatch
    // ------------------------------------------------------------------------

    fn parse_annotated_rule(&mut self, rules: &mut ProgramRules) -> Result<(), Diagnostic> {
        let attr = self.parse_pass_attr()?;
        rules.ensure_pass(attr.pass);
        self.parse_rule_with_attr(attr, rules)
    }

    fn parse_pass_attr(&mut self) -> Result<PassAttr, Diagnostic> {
        self.expect_kind(&TokKind::At, "'@'")?;
        let (pass_name, _) = self.expect_ident("pass name after '@'")?;
        let pass = self.interner.intern(pass_name);
        let mut prec: u16 = 10;
        let mut assoc = Assoc::Left;

        if matches!(self.cur().kind, TokKind::LParen) {
            self.bump();
            while !matches!(self.cur().kind, TokKind::RParen | TokKind::Eof) {
                let (key, key_tok) = self.expect_ident("pass attribute key (e.g. 'prec' or 'assoc')")?;
                self.expect_kind(&TokKind::Eq, "'='")?;
                match key {
                    "prec" | "precedence" => {
                        let tok = self.cur();
                        match tok.kind {
                            TokKind::Int(v) if (0..=u16::MAX as i64).contains(&v) => {
                                prec = v as u16;
                                self.bump();
                            }
                            _ => {
                                return Err(self.err_at(
                                    tok,
                                    "expected non-negative integer for 'prec'",
                                ));
                            }
                        }
                    }
                    "assoc" | "associativity" => {
                        let (val, val_tok) =
                            self.expect_ident("associativity ('left', 'right', or 'nonassoc')")?;
                        assoc = match val.to_ascii_lowercase().as_str() {
                            "left" => Assoc::Left,
                            "right" => Assoc::Right,
                            "nonassoc" | "non_assoc" | "none" => Assoc::NonAssoc,
                            other => {
                                return Err(self.err_at(
                                    val_tok,
                                    format!(
                                        "unknown associativity '{other}'; expected 'left', 'right', or 'nonassoc'"
                                    ),
                                ));
                            }
                        };
                    }
                    other => {
                        return Err(self.err_at(
                            key_tok,
                            format!("unknown pass attribute '{other}'; expected 'prec' or 'assoc'"),
                        ));
                    }
                }
                if matches!(self.cur().kind, TokKind::Comma) {
                    self.bump();
                } else {
                    break;
                }
            }
            self.expect_kind(&TokKind::RParen, "')'")?;
        }

        Ok(PassAttr { pass, prec, assoc })
    }

    fn parse_rule_with_attr(
        &mut self,
        attr: PassAttr,
        rules: &mut ProgramRules,
    ) -> Result<(), Diagnostic> {
        if attr.pass == sym::SYNTAX {
            let rule = self.parse_syntax_rule(attr, rules)?;
            rules.syntax_rules.push(rule);
            Ok(())
        } else {
            let rule = self.parse_rewrite_rule(attr, rules)?;
            rules.rewrite_rules.push(rule);
            Ok(())
        }
    }

    // ------------------------------------------------------------------------
    // `@syntax` Open Dynamic Syntax Rule
    // ------------------------------------------------------------------------

    fn parse_syntax_rule(
        &mut self,
        attr: PassAttr,
        rules: &mut ProgramRules,
    ) -> Result<SyntaxRule, Diagnostic> {
        let rule_line = self.cur().line;
        let mut group: Option<SymbolId> = None;

        // Optional `group +=` prefix (e.g. `sym += ...`).
        if matches!(self.cur().kind, TokKind::Ident(_))
            && matches!(self.peek(1).kind, TokKind::PlusEq)
        {
            let (grp_str, _) = self.expect_ident("syntax group name")?;
            group = Some(self.interner.intern(grp_str));
            self.bump(); // consume `+=`
        }

        // Rule name (`rule_name = reduce ...`) or anonymous `reduce ...`.
        let name = if self.eat_ident("reduce") {
            format!("syntax_line_{rule_line}")
        } else {
            let (name_str, _) = self.expect_ident("syntax rule name")?;
            let owned = name_str.to_owned();
            self.expect_kind(&TokKind::Eq, "'='")?;
            if !self.eat_ident("reduce") {
                return Err(self.err_here("expected 'reduce' keyword after '='"));
            }
            owned
        };

        let mut pattern = Vec::new();
        while !self.is_eof() {
            if matches!(self.cur().kind, TokKind::LParen) && self.is_branch_block_start(self.pos) {
                break;
            }
            let elem = self.parse_syntax_elem(&pattern, rules)?;
            pattern.push(elem);
        }

        if pattern.is_empty() {
            return Err(self.err_here("syntax rule pattern cannot be empty"));
        }

        let branches = self.parse_branches_block(rules)?;

        // Register all anchors referenced anywhere in the pattern.
        let id = self.alloc_rule_id();
        let rule = SyntaxRule {
            id,
            name,
            group,
            pass: attr.pass,
            prec: attr.prec,
            assoc: attr.assoc,
            line: rule_line,
            pattern,
            branches,
        };
        for anchor_sym in rule.anchors() {
            let text = self.interner.resolve(anchor_sym).to_owned();
            rules.register_anchor(text);
        }
        Ok(rule)
    }

    fn parse_syntax_elem(
        &mut self,
        prev_elems: &[SyntaxElem],
        rules: &mut ProgramRules,
    ) -> Result<SyntaxElem, Diagnostic> {
        match &self.cur().kind {
            // Literal anchor `[...]`
            TokKind::LBracket => {
                let anchor_str = self.parse_bracketed_anchor_text()?;
                if anchor_str.is_empty() {
                    return Err(self.err_here("empty syntax anchor '[]' is not allowed"));
                }
                let sym_id = self.interner.intern(&anchor_str);
                rules.register_anchor(anchor_str);
                Ok(SyntaxElem::Anchor(sym_id))
            }

            // Structured sub-pattern group `{($t0):($t1)}`
            TokKind::LBrace => self.parse_brace_group(rules),

            // Parenthesized literal delimiter group `(...)` inside a syntax pattern
            TokKind::LParen => {
                self.bump(); // consume `(`
                let mut elems = Vec::new();
                while !matches!(self.cur().kind, TokKind::RParen | TokKind::Eof) {
                    let elem = self.parse_syntax_elem(&elems, rules)?;
                    elems.push(elem);
                }
                self.expect_kind(&TokKind::RParen, "')'")?;
                Ok(SyntaxElem::Group {
                    open: '(',
                    close: ')',
                    elems,
                })
            }

            // Variadic `*0(xs)` or `*1(add_syms)` (also supports `*1('xs)` and `*1(xs, [,])`)
            TokKind::Star => self.parse_syntax_variadic(prev_elems, rules),

            // Lazy hole `'x`
            TokKind::Quote => {
                self.bump();
                let (name_str, _) = self.expect_ident("lazy pattern variable name after \"'\"")?;
                let name = self.interner.intern(name_str);
                Ok(SyntaxElem::Hole {
                    name,
                    lazy: true,
                    min_prec: None,
                })
            }

            // Direct binder capture `$t0`
            TokKind::DollarIdent(name) => {
                let sym_id = self.interner.intern(name);
                self.bump();
                Ok(SyntaxElem::InjectVar(sym_id))
            }

            // Expression operand hole `a`, `src`, `body`, `cond`
            TokKind::Ident(name) => {
                let sym_id = self.interner.intern(name);
                self.bump();
                Ok(SyntaxElem::Hole {
                    name: sym_id,
                    lazy: false,
                    min_prec: None,
                })
            }

            _ => Err(self.err_here(format!(
                "unexpected token '{}' in @syntax pattern",
                self.token_snippet(self.cur())
            ))),
        }
    }

    /// Reads raw text inside `[...]` so arbitrary multi-character anchors like `[<*>]`,
    /// `[->]`, `[==]`, `[+]`, `[split_head]` are captured verbatim.
    fn parse_bracketed_anchor_text(&mut self) -> Result<String, Diagnostic> {
        let open_tok = self.expect_kind(&TokKind::LBracket, "'['")?;
        let content_start = open_tok.end;
        let open_line = open_tok.line;
        while !self.is_eof() {
            if matches!(self.cur().kind, TokKind::RBracket) {
                let close_tok = self.bump();
                return Ok(self.src[content_start..close_tok.start].trim().to_owned());
            }
            if self.cur().line != open_line {
                return Err(self.err_at(open_tok, "unclosed '[' in syntax anchor"));
            }
            self.bump();
        }
        Err(self.err_at(open_tok, "unclosed '[' in syntax anchor"))
    }

    /// Parses a structured quasi-quoted pattern group `{($t0):($t1)}`.
    ///
    /// Inside `{...}`:
    /// - `($t0)` or `$t0` -> [`SyntaxElem::InjectVar`]
    /// - `(x)` / `('x)` / `(*1(xs))` -> interpolated [`SyntaxElem::Hole`] or [`SyntaxElem::Variadic`]
    /// - `[anchor]` -> explicit [`SyntaxElem::Anchor`]
    /// - Nested `{...}` -> nested [`SyntaxElem::Group`]
    /// - Raw punctuation / keyword tokens (e.g. `:`, `,`, `=>`) -> [`SyntaxElem::Anchor`]
    fn parse_brace_group(&mut self, rules: &mut ProgramRules) -> Result<SyntaxElem, Diagnostic> {
        let open_tok = self.expect_kind(&TokKind::LBrace, "'{'")?;
        let mut elems = Vec::new();

        while !matches!(self.cur().kind, TokKind::RBrace | TokKind::Eof) {
            match &self.cur().kind {
                TokKind::LParen => {
                    self.bump(); // consume `(`
                    let inner = match &self.cur().kind {
                        TokKind::DollarIdent(s) => {
                            let sym_id = self.interner.intern(s);
                            self.bump();
                            SyntaxElem::InjectVar(sym_id)
                        }
                        TokKind::Quote => {
                            self.bump();
                            let (name_str, _) =
                                self.expect_ident("lazy variable name inside '{(...)}'")?;
                            SyntaxElem::Hole {
                                name: self.interner.intern(name_str),
                                lazy: true,
                                min_prec: None,
                            }
                        }
                        TokKind::Star => self.parse_syntax_variadic(&elems, rules)?,
                        TokKind::Ident(s) => {
                            let sym_id = self.interner.intern(s);
                            self.bump();
                            SyntaxElem::Hole {
                                name: sym_id,
                                lazy: false,
                                min_prec: None,
                            }
                        }
                        _ => {
                            return Err(self.err_here(format!(
                                "expected binder or variable inside '{{(...)}}', found '{}'",
                                self.token_snippet(self.cur())
                            )));
                        }
                    };
                    self.expect_kind(&TokKind::RParen, "')'")?;
                    elems.push(inner);
                }
                TokKind::DollarIdent(s) => {
                    let sym_id = self.interner.intern(s);
                    self.bump();
                    elems.push(SyntaxElem::InjectVar(sym_id));
                }
                TokKind::LBracket => {
                    let text = self.parse_bracketed_anchor_text()?;
                    if text.is_empty() {
                        return Err(self.err_here("empty anchor '[]' inside '{...}'"));
                    }
                    let sym_id = self.interner.intern(&text);
                    rules.register_anchor(text);
                    elems.push(SyntaxElem::Anchor(sym_id));
                }
                TokKind::LBrace => {
                    elems.push(self.parse_brace_group(rules)?);
                }
                _ => {
                    // Contiguous raw literal anchor characters (e.g. `:`, `::`, `=>`, `,`, keyword).
                    let first = self.bump();
                    let anchor_start = first.start;
                    let mut anchor_end = first.end;
                    let is_word = matches!(first.kind, TokKind::Ident(_));
                    if !is_word {
                        while !self.is_eof()
                            && self.cur().start == anchor_end
                            && !matches!(
                                self.cur().kind,
                                TokKind::LParen
                                    | TokKind::RParen
                                    | TokKind::LBrace
                                    | TokKind::RBrace
                                    | TokKind::LBracket
                                    | TokKind::RBracket
                                    | TokKind::DollarIdent(_)
                                    | TokKind::Ident(_)
                                    | TokKind::Int(_)
                                    | TokKind::Uint(_)
                                    | TokKind::Double(_)
                                    | TokKind::Str(_)
                            )
                        {
                            anchor_end = self.bump().end;
                        }
                    }
                    let text = self.src[anchor_start..anchor_end].to_owned();
                    let sym_id = self.interner.intern(&text);
                    rules.register_anchor(text);
                    elems.push(SyntaxElem::Anchor(sym_id));
                }
            }
        }

        if !matches!(self.cur().kind, TokKind::RBrace) {
            return Err(self.err_at(open_tok, "unclosed '{' in syntax pattern"));
        }
        self.bump(); // consume `}`

        Ok(SyntaxElem::Group {
            open: '{',
            close: '}',
            elems,
        })
    }

    fn parse_syntax_variadic(
        &mut self,
        prev_elems: &[SyntaxElem],
        rules: &mut ProgramRules,
    ) -> Result<SyntaxElem, Diagnostic> {
        self.expect_kind(&TokKind::Star, "'*'")?;
        let count_tok = self.cur();
        let min_count = match count_tok.kind {
            TokKind::Int(v) if (0..=u8::MAX as i64).contains(&v) => {
                self.bump();
                v as u8
            }
            _ => {
                return Err(self.err_at(
                    count_tok,
                    "expected variadic arity '0' or '1' after '*'",
                ));
            }
        };

        self.expect_kind(&TokKind::LParen, "'('")?;
        let lazy = if matches!(self.cur().kind, TokKind::Quote) {
            self.bump();
            true
        } else {
            false
        };
        let (name_str, _) = self.expect_ident("variadic variable name")?;
        let name = self.interner.intern(name_str);

        let mut sep_anchor: Option<SymbolId> = None;
        if matches!(self.cur().kind, TokKind::Comma) {
            self.bump();
            let sep_text = self.parse_bracketed_anchor_text()?;
            if sep_text.is_empty() {
                return Err(self.err_here("empty variadic separator anchor '[]'"));
            }
            let sep_sym = self.interner.intern(&sep_text);
            rules.register_anchor(sep_text);
            sep_anchor = Some(sep_sym);
        }
        self.expect_kind(&TokKind::RParen, "')'")?;

        // Infer infix separator anchor for patterns like `a [+] *1(add_syms)`.
        if sep_anchor.is_none()
            && prev_elems.len() >= 2
            && let Some(SyntaxElem::Anchor(prev_anchor)) = prev_elems.last()
        {
            sep_anchor = Some(*prev_anchor);
        }

        Ok(SyntaxElem::Variadic {
            name,
            min_count,
            sep_anchor,
            lazy,
        })
    }

    // ------------------------------------------------------------------------
    // `@desugar` / `@lower` / Custom-Pass Tree Rewrite Rule
    // ------------------------------------------------------------------------

    fn parse_rewrite_rule(
        &mut self,
        attr: PassAttr,
        rules: &mut ProgramRules,
    ) -> Result<RewriteRule, Diagnostic> {
        let rule_line = self.cur().line;
        let (name_str, _) = self.expect_ident("rewrite rule name")?;
        let name = name_str.to_owned();
        self.expect_kind(&TokKind::Eq, "'='")?;
        if !self.eat_ident("reduce") {
            return Err(self.err_here("expected 'reduce' keyword after '='"));
        }

        let (head, pattern) = self.parse_rewrite_lhs()?;
        let has_lazy_param = pattern.has_lazy();
        let branches = self.parse_branches_block(rules)?;

        Ok(RewriteRule {
            id: self.alloc_rule_id(),
            name,
            pass: attr.pass,
            line: rule_line,
            head,
            has_lazy_param,
            pattern,
            branches,
        })
    }

    fn parse_rewrite_lhs(&mut self) -> Result<(SymbolId, TreePat), Diagnostic> {
        // Supports:
        // - `head(p1, p2)` and `#head(p1, p2)`
        // - `[head](p1, p2)` and `[#head](p1, p2)`
        // - `[head] p1` and `head p1` (single no-paren argument)
        let (head, is_extern) = if matches!(self.cur().kind, TokKind::LBracket) {
            let text = self.parse_bracketed_anchor_text()?;
            if text.is_empty() {
                return Err(self.err_here("empty rule head '[]'"));
            }
            if let Some(stripped) = text.strip_prefix('#') {
                (self.interner.intern(stripped.trim()), true)
            } else {
                (self.interner.intern(&text), false)
            }
        } else {
            let is_ext = if matches!(self.cur().kind, TokKind::Hash) {
                self.bump();
                true
            } else {
                false
            };
            let (head_str, _) = self.expect_ident("rewrite rule head symbol")?;
            (self.interner.intern(head_str), is_ext)
        };

        let args = if matches!(self.cur().kind, TokKind::LParen) {
            if self.is_branch_block_start(self.pos) {
                Vec::new()
            } else {
                self.bump(); // consume `(`
                let mut pats = Vec::new();
                while !matches!(self.cur().kind, TokKind::RParen | TokKind::Eof) {
                    pats.push(self.parse_tree_pat()?);
                    if matches!(self.cur().kind, TokKind::Comma) {
                        self.bump();
                    } else {
                        break;
                    }
                }
                self.expect_kind(&TokKind::RParen, "')'")?;
                pats
            }
        } else {
            // Single no-paren argument pattern.
            vec![self.parse_tree_pat()?]
        };

        Ok((
            head,
            TreePat::Apply {
                head,
                is_extern,
                args,
            },
        ))
    }

    fn parse_tree_pat(&mut self) -> Result<TreePat, Diagnostic> {
        match &self.cur().kind {
            // Lazy capture `'x`
            TokKind::Quote => {
                self.bump();
                let (name_str, _) = self.expect_ident("lazy pattern variable after \"'\"")?;
                Ok(TreePat::Lazy(self.interner.intern(name_str)))
            }

            // Variadic `*0(xs)` or `*1(xs)`
            TokKind::Star => {
                self.bump();
                let count_tok = self.cur();
                let min_count = match count_tok.kind {
                    TokKind::Int(v) if (0..=u8::MAX as i64).contains(&v) => {
                        self.bump();
                        v as u8
                    }
                    _ => {
                        return Err(self.err_at(
                            count_tok,
                            "expected variadic count '0' or '1' after '*'",
                        ));
                    }
                };
                self.expect_kind(&TokKind::LParen, "'('")?;
                let (name_str, _) = self.expect_ident("variadic pattern variable name")?;
                let name = self.interner.intern(name_str);
                self.expect_kind(&TokKind::RParen, "')'")?;
                Ok(TreePat::Variadic { name, min_count })
            }

            // Binder capture `$t0`
            TokKind::DollarIdent(s) => {
                let sym_id = self.interner.intern(s);
                self.bump();
                Ok(TreePat::InjectBinder(sym_id))
            }

            // Literals
            TokKind::Int(v) => {
                let v = *v;
                self.bump();
                Ok(TreePat::LitInt(v))
            }
            TokKind::Uint(v) => {
                let v = *v;
                self.bump();
                Ok(TreePat::LitUint(v))
            }
            TokKind::Double(v) => {
                let v = *v;
                self.bump();
                Ok(TreePat::LitDouble(v))
            }
            TokKind::Str(s) => {
                let sym_id = self.interner.intern(s);
                self.bump();
                Ok(TreePat::LitStr(sym_id))
            }
            TokKind::Minus => {
                self.bump();
                match self.cur().kind {
                    TokKind::Int(v) => {
                        self.bump();
                        Ok(TreePat::LitInt(v.wrapping_neg()))
                    }
                    TokKind::Double(v) => {
                        self.bump();
                        Ok(TreePat::LitDouble(-v))
                    }
                    _ => Err(self.err_here("expected numeric literal after '-' in tree pattern")),
                }
            }

            // Tuple or grouped pattern
            TokKind::LParen => {
                self.bump();
                if matches!(self.cur().kind, TokKind::RParen) {
                    self.bump();
                    return Ok(TreePat::Tuple(Vec::new()));
                }
                let first = self.parse_tree_pat()?;
                if matches!(self.cur().kind, TokKind::Comma) {
                    self.bump();
                    let mut elems = vec![first];
                    while !matches!(self.cur().kind, TokKind::RParen | TokKind::Eof) {
                        elems.push(self.parse_tree_pat()?);
                        if matches!(self.cur().kind, TokKind::Comma) {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    self.expect_kind(&TokKind::RParen, "')'")?;
                    Ok(TreePat::Tuple(elems))
                } else {
                    self.expect_kind(&TokKind::RParen, "')'")?;
                    Ok(first)
                }
            }

            // List pattern `[p1, p2]`
            TokKind::LBracket => {
                self.bump();
                let mut elems = Vec::new();
                while !matches!(self.cur().kind, TokKind::RBracket | TokKind::Eof) {
                    elems.push(self.parse_tree_pat()?);
                    if matches!(self.cur().kind, TokKind::Comma) {
                        self.bump();
                    } else {
                        break;
                    }
                }
                self.expect_kind(&TokKind::RBracket, "']'")?;
                Ok(TreePat::List(elems))
            }

            // Extern application `#head(p1, ...)`
            TokKind::Hash => {
                self.bump();
                let (head_str, _) = self.expect_ident("extern head name after '#'")?;
                let head = self.interner.intern(head_str);
                self.expect_kind(&TokKind::LParen, "'('")?;
                let mut args = Vec::new();
                while !matches!(self.cur().kind, TokKind::RParen | TokKind::Eof) {
                    args.push(self.parse_tree_pat()?);
                    if matches!(self.cur().kind, TokKind::Comma) {
                        self.bump();
                    } else {
                        break;
                    }
                }
                self.expect_kind(&TokKind::RParen, "')'")?;
                Ok(TreePat::Apply {
                    head,
                    is_extern: true,
                    args,
                })
            }

            // Bool literal, variable, or nested application `head(p1, ...)`
            TokKind::Ident(s) => {
                if s == "true" {
                    self.bump();
                    return Ok(TreePat::LitBool(true));
                }
                if s == "false" {
                    self.bump();
                    return Ok(TreePat::LitBool(false));
                }
                let sym_id = self.interner.intern(s);
                self.bump();
                if matches!(self.cur().kind, TokKind::LParen)
                    && !self.is_branch_block_start(self.pos)
                {
                    self.bump();
                    let mut args = Vec::new();
                    while !matches!(self.cur().kind, TokKind::RParen | TokKind::Eof) {
                        args.push(self.parse_tree_pat()?);
                        if matches!(self.cur().kind, TokKind::Comma) {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    self.expect_kind(&TokKind::RParen, "')'")?;
                    Ok(TreePat::Apply {
                        head: sym_id,
                        is_extern: false,
                        args,
                    })
                } else {
                    Ok(TreePat::Any(sym_id))
                }
            }

            _ => Err(self.err_here(format!(
                "unexpected token '{}' in tree pattern",
                self.token_snippet(self.cur())
            ))),
        }
    }

    // ------------------------------------------------------------------------
    // Branches Block `( [let x = expr [in]] to <template> [where <guard>] ... )`
    // ------------------------------------------------------------------------

    /// Lookahead deciding whether `LParen` at `idx` begins a `( <branches> )` block
    /// rather than a parenthesized sub-pattern inside `@syntax` or a tuple template.
    fn is_branch_block_start(&self, idx: usize) -> bool {
        if !matches!(self.tokens.get(idx).map(|t| &t.kind), Some(TokKind::LParen)) {
            return false;
        }
        let next = self.tokens.get(idx + 1).map(|t| &t.kind);
        let starts_like_branch = match next {
            Some(TokKind::Ident(s)) if s == "to" => true,
            Some(TokKind::Ident(s)) if s == "let" => {
                matches!(
                    (
                        self.tokens.get(idx + 2).map(|t| &t.kind),
                        self.tokens.get(idx + 3).map(|t| &t.kind),
                    ),
                    (Some(TokKind::Ident(_)), Some(TokKind::Eq))
                )
            }
            _ => false,
        };
        if !starts_like_branch {
            return false;
        }

        // Verify this isn't a tiny pattern group like `(to)` followed by the real branch block.
        if let Some(close_idx) = self.find_matching_rparen(idx)
            && let Some(after) = self.tokens.get(close_idx + 1)
            && matches!(after.kind, TokKind::LParen)
            && self.is_branch_block_start(close_idx + 1)
        {
            return false;
        }
        true
    }

    fn find_matching_rparen(&self, open_idx: usize) -> Option<usize> {
        let mut depth = 0usize;
        for j in open_idx..self.tokens.len() {
            match self.tokens[j].kind {
                TokKind::LParen => depth += 1,
                TokKind::RParen => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(j);
                    }
                }
                TokKind::Eof => return None,
                _ => {}
            }
        }
        None
    }

    fn parse_branches_block(
        &mut self,
        rules: &ProgramRules,
    ) -> Result<Vec<RuleBranch>, Diagnostic> {
        self.expect_kind(&TokKind::LParen, "'(' to start rule branches")?;
        let mut branches = Vec::new();
        let mut active_lets: Vec<(SymbolId, MetaExpr)> = Vec::new();

        while !matches!(self.cur().kind, TokKind::RParen | TokKind::Eof) {
            // Skip optional `,` or `;` between branches/lets.
            if matches!(self.cur().kind, TokKind::Comma | TokKind::Semi) {
                self.bump();
                continue;
            }

            // `let name = <meta_expr> [in]` or `let name = <meta_expr> ( <nested_branches> )`
            if self.check_ident("let") {
                self.bump();
                let (var_str, _) = self.expect_ident("meta-variable name after 'let'")?;
                let var_sym = self.interner.intern(var_str);
                self.expect_kind(&TokKind::Eq, "'='")?;
                let expr = self.parse_meta_expr()?;
                self.eat_ident("in");

                if matches!(self.cur().kind, TokKind::LParen)
                    && self.is_branch_block_start(self.pos)
                {
                    let mut scoped_lets = active_lets.clone();
                    scoped_lets.push((var_sym, expr));
                    let nested = self.parse_branches_block(rules)?;
                    for mut nb in nested {
                        let mut combined = scoped_lets.clone();
                        combined.extend(nb.setup_lets);
                        nb.setup_lets = combined;
                        branches.push(nb);
                    }
                } else {
                    active_lets.push((var_sym, expr));
                }
                continue;
            }

            // `to <template> [where <guard>]`
            if self.eat_ident("to") {
                let template = self.parse_template(rules)?;
                let guard = if self.eat_ident("where") {
                    Some(self.parse_guard_expr()?)
                } else {
                    None
                };
                branches.push(RuleBranch {
                    setup_lets: active_lets.clone(),
                    template,
                    guard,
                });
                continue;
            }

            return Err(self.err_here(format!(
                "expected 'to', 'let', or ')' inside rule branch block, found '{}'",
                self.token_snippet(self.cur())
            )));
        }

        self.expect_kind(&TokKind::RParen, "')' to close rule branches")?;
        if branches.is_empty() {
            return Err(self.err_here("rule must contain at least one 'to ...' branch"));
        }
        Ok(branches)
    }

    // ------------------------------------------------------------------------
    // Templates (`to <template>`)
    // ------------------------------------------------------------------------

    fn parse_template(&mut self, rules: &ProgramRules) -> Result<Template, Diagnostic> {
        let mut tmpl = self.parse_template_concat(rules)?;

        // Shorthand destructuring: `to ($t0, $t1) = #split_head(src) in body`
        if matches!(self.cur().kind, TokKind::Eq) {
            let binders = extract_destructure_binders(&tmpl).ok_or_else(|| {
                self.err_here(
                    "left-hand side of destructuring '=' must be binder variable(s) like '($t0, $t1)'",
                )
            })?;
            self.bump(); // consume `=`
            let init = self.parse_template_concat(rules)?;
            if !self.eat_ident("in") {
                return Err(self.err_here("expected 'in' after destructuring initializer"));
            }
            let body = self.parse_template(rules)?;
            let result_var = self.choose_synthetic_result_var(&binders);
            let injections = binders
                .into_iter()
                .enumerate()
                .map(|(idx, binder_sym)| {
                    (
                        binder_sym,
                        MetaExpr::Index(Box::new(MetaExpr::Var(result_var)), idx as u32),
                    )
                })
                .collect();
            return Ok(Template::LetInject {
                init: Box::new(init),
                result_var,
                injections,
                body: Box::new(body),
            });
        }

        // Explicit post-injection form:
        // `to #split_head(src) as t let ($t0 = t[0], $t1 = t[1]) in body`
        if self.eat_ident("as") {
            let (res_str, _) = self.expect_ident("result variable name after 'as'")?;
            let result_var = self.interner.intern(res_str);
            if !self.eat_ident("let") {
                return Err(self.err_here("expected 'let' after 'as <var>'"));
            }

            let has_parens = if matches!(self.cur().kind, TokKind::LParen) {
                self.bump();
                true
            } else {
                false
            };

            let mut injections = Vec::new();
            loop {
                if has_parens && matches!(self.cur().kind, TokKind::RParen) {
                    break;
                }
                let binder_sym = match &self.cur().kind {
                    TokKind::DollarIdent(s) => {
                        let id = self.interner.intern(s);
                        self.bump();
                        id
                    }
                    TokKind::Ident(s) => {
                        let id = self.interner.intern(s);
                        self.bump();
                        id
                    }
                    _ => {
                        return Err(self.err_here(format!(
                            "expected injected binder name (e.g. '$t0'), found '{}'",
                            self.token_snippet(self.cur())
                        )));
                    }
                };
                self.expect_kind(&TokKind::Eq, "'='")?;
                let rhs = self.parse_meta_expr()?;
                injections.push((binder_sym, rhs));

                if matches!(self.cur().kind, TokKind::Comma) {
                    self.bump();
                    if has_parens && matches!(self.cur().kind, TokKind::RParen) {
                        break;
                    }
                } else {
                    break;
                }
            }

            if has_parens {
                self.expect_kind(&TokKind::RParen, "')'")?;
            }
            if !self.eat_ident("in") {
                return Err(self.err_here("expected 'in' after 'let (...)'"));
            }
            let body = self.parse_template(rules)?;
            tmpl = Template::LetInject {
                init: Box::new(tmpl),
                result_var,
                injections,
                body: Box::new(body),
            };
        }

        Ok(tmpl)
    }

    fn choose_synthetic_result_var(&mut self, binders: &[SymbolId]) -> SymbolId {
        let t_sym = self.interner.intern("t");
        if !binders.contains(&t_sym) {
            t_sym
        } else {
            self.interner.intern("__t")
        }
    }

    /// Handles infix meta-concat `a ++ b` in template position.
    fn parse_template_concat(&mut self, rules: &ProgramRules) -> Result<Template, Diagnostic> {
        let mut lhs = self.parse_template_postfix(rules)?;
        while matches!(self.cur().kind, TokKind::PlusPlus) {
            self.bump();
            let rhs = self.parse_template_postfix(rules)?;
            let l_meta = template_to_meta(&lhs).ok_or_else(|| {
                self.err_here("left operand of '++' must be a compile-time meta expression")
            })?;
            let r_meta = template_to_meta(&rhs).ok_or_else(|| {
                self.err_here("right operand of '++' must be a compile-time meta expression")
            })?;
            lhs = Template::MetaEval(MetaExpr::BinOp(
                BinOp::Concat,
                Box::new(l_meta),
                Box::new(r_meta),
            ));
        }
        Ok(lhs)
    }

    fn parse_template_postfix(&mut self, rules: &ProgramRules) -> Result<Template, Diagnostic> {
        let mut expr = self.parse_template_primary(rules)?;
        while matches!(self.cur().kind, TokKind::LBracket) {
            self.bump();
            let idx_tok = self.cur();
            let idx = match idx_tok.kind {
                TokKind::Int(v) if (0..=u32::MAX as i64).contains(&v) => {
                    self.bump();
                    v as u32
                }
                _ => {
                    return Err(self.err_at(idx_tok, "expected non-negative integer index"));
                }
            };
            self.expect_kind(&TokKind::RBracket, "']'")?;
            expr = Template::Index {
                target: Box::new(expr),
                index: idx,
            };
        }
        Ok(expr)
    }

    fn parse_template_primary(&mut self, rules: &ProgramRules) -> Result<Template, Diagnostic> {
        match &self.cur().kind {
            // Quote `'e`
            TokKind::Quote => {
                self.bump();
                let inner = self.parse_template_postfix(rules)?;
                Ok(Template::Quote(Box::new(inner)))
            }

            // Injected binder reference `$t0`
            TokKind::DollarIdent(s) => {
                let sym_id = self.interner.intern(s);
                self.bump();
                Ok(Template::InjectRef(sym_id))
            }

            // Literals
            TokKind::Int(v) => {
                let v = *v;
                self.bump();
                Ok(Template::Int(v))
            }
            TokKind::Uint(v) => {
                let v = *v;
                self.bump();
                Ok(Template::Uint(v))
            }
            TokKind::Double(v) => {
                let v = *v;
                self.bump();
                Ok(Template::Double(v))
            }
            TokKind::Str(s) => {
                let sym_id = self.interner.intern(s);
                self.bump();
                Ok(Template::Str(sym_id))
            }
            TokKind::Minus => {
                self.bump();
                match self.cur().kind {
                    TokKind::Int(v) => {
                        self.bump();
                        Ok(Template::Int(v.wrapping_neg()))
                    }
                    TokKind::Double(v) => {
                        self.bump();
                        Ok(Template::Double(-v))
                    }
                    _ => {
                        let inner = self.parse_template_postfix(rules)?;
                        if let Some(m) = template_to_meta(&inner) {
                            Ok(Template::MetaEval(MetaExpr::UnaryOp(
                                UnaryOp::Neg,
                                Box::new(m),
                            )))
                        } else {
                            let neg_sym = self.interner.intern("ineg");
                            Ok(Template::Apply {
                                head: neg_sym,
                                is_extern: false,
                                args: vec![inner],
                            })
                        }
                    }
                }
            }

            // List template `[a, b]`
            TokKind::LBracket => {
                self.bump();
                let mut elems = Vec::new();
                while !matches!(self.cur().kind, TokKind::RBracket | TokKind::Eof) {
                    elems.push(self.parse_template(rules)?);
                    if matches!(self.cur().kind, TokKind::Comma) {
                        self.bump();
                    } else {
                        break;
                    }
                }
                self.expect_kind(&TokKind::RBracket, "']'")?;
                Ok(Template::List(elems))
            }

            // Tuple, parenthesized template, or nested branch block
            TokKind::LParen => {
                if self.is_branch_block_start(self.pos) {
                    let branches = self.parse_branches_block(rules)?;
                    return Ok(Template::NestedBranches {
                        setup_lets: Vec::new(),
                        branches,
                    });
                }
                self.bump();
                if matches!(self.cur().kind, TokKind::RParen) {
                    self.bump();
                    return Ok(Template::Tuple(Vec::new()));
                }
                let first = self.parse_template(rules)?;
                if matches!(self.cur().kind, TokKind::Comma) {
                    self.bump();
                    let mut elems = vec![first];
                    while !matches!(self.cur().kind, TokKind::RParen | TokKind::Eof) {
                        elems.push(self.parse_template(rules)?);
                        if matches!(self.cur().kind, TokKind::Comma) {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    self.expect_kind(&TokKind::RParen, "')'")?;
                    Ok(Template::Tuple(elems))
                } else {
                    self.expect_kind(&TokKind::RParen, "')'")?;
                    Ok(first)
                }
            }

            // Extern call `#ext(a, b)`
            TokKind::Hash => {
                self.bump();
                let (head_str, _) = self.expect_ident("extern operator name after '#'")?;
                let head = self.interner.intern(head_str);
                self.expect_kind(&TokKind::LParen, "'('")?;
                let args = self.parse_template_args(rules)?;
                self.expect_kind(&TokKind::RParen, "')'")?;
                Ok(Template::Apply {
                    head,
                    is_extern: true,
                    args,
                })
            }

            // Identifier, Bool, `quote(e)`, `reduce!(e)`, call, or compile-time meta call
            TokKind::Ident(s) => {
                if s == "true" {
                    self.bump();
                    return Ok(Template::Bool(true));
                }
                if s == "false" {
                    self.bump();
                    return Ok(Template::Bool(false));
                }

                // `reduce!(e)` or `reduce!(@pass, e)`
                if s == "reduce"
                    && matches!(self.peek(1).kind, TokKind::Bang)
                    && matches!(self.peek(2).kind, TokKind::LParen)
                {
                    self.bump(); // `reduce`
                    self.bump(); // `!`
                    self.bump(); // `(`
                    let target_pass = if matches!(self.cur().kind, TokKind::At) {
                        self.bump();
                        let (pass_str, _) = self.expect_ident("pass name after '@'")?;
                        let pass_sym = self.interner.intern(pass_str);
                        self.expect_kind(&TokKind::Comma, "','")?;
                        Some(pass_sym)
                    } else {
                        None
                    };
                    let expr = self.parse_template(rules)?;
                    self.expect_kind(&TokKind::RParen, "')'")?;
                    return Ok(Template::ForceReduce {
                        target_pass,
                        expr: Box::new(expr),
                    });
                }

                // `quote(e)`
                if s == "quote" && matches!(self.peek(1).kind, TokKind::LParen) {
                    self.bump();
                    self.bump();
                    let inner = self.parse_template(rules)?;
                    self.expect_kind(&TokKind::RParen, "')'")?;
                    return Ok(Template::Quote(Box::new(inner)));
                }

                let sym_id = self.interner.intern(s);
                self.bump();

                if matches!(self.cur().kind, TokKind::LParen) {
                    self.bump();
                    let args = self.parse_template_args(rules)?;
                    self.expect_kind(&TokKind::RParen, "')'")?;

                    // Compile-time meta functions (`head`, `tail`, `Len`, `concat`, `isInt`, ...)
                    // lower to `Template::MetaEval` unless explicitly shadowed by a non-hash extern.
                    if is_builtin_meta_fn(sym_id) && !rules.externs.is_declared(sym_id, false) {
                        let maybe_meta_args: Option<Vec<MetaExpr>> =
                            args.iter().map(template_to_meta).collect();
                        if let Some(meta_args) = maybe_meta_args {
                            return Ok(Template::MetaEval(MetaExpr::Call(sym_id, meta_args)));
                        }
                    }

                    Ok(Template::Apply {
                        head: sym_id,
                        is_extern: false,
                        args,
                    })
                } else {
                    Ok(Template::Var(sym_id))
                }
            }

            _ => Err(self.err_here(format!(
                "unexpected token '{}' in rewrite template",
                self.token_snippet(self.cur())
            ))),
        }
    }

    fn parse_template_args(&mut self, rules: &ProgramRules) -> Result<Vec<Template>, Diagnostic> {
        let mut args = Vec::new();
        while !matches!(self.cur().kind, TokKind::RParen | TokKind::Eof) {
            args.push(self.parse_template(rules)?);
            if matches!(self.cur().kind, TokKind::Comma) {
                self.bump();
            } else {
                break;
            }
        }
        Ok(args)
    }

    // ------------------------------------------------------------------------
    // Compile-Time Meta Expressions & `where` Guards
    // ------------------------------------------------------------------------

    fn parse_guard_expr(&mut self) -> Result<GuardExpr, Diagnostic> {
        self.parse_meta_expr()
    }

    fn parse_meta_expr(&mut self) -> Result<MetaExpr, Diagnostic> {
        self.parse_meta_or()
    }

    fn parse_meta_or(&mut self) -> Result<MetaExpr, Diagnostic> {
        let mut lhs = self.parse_meta_and()?;
        while matches!(self.cur().kind, TokKind::OrOr) {
            self.bump();
            let rhs = self.parse_meta_and()?;
            lhs = MetaExpr::BinOp(BinOp::Or, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_meta_and(&mut self) -> Result<MetaExpr, Diagnostic> {
        let mut lhs = self.parse_meta_eq()?;
        while matches!(self.cur().kind, TokKind::AndAnd) {
            self.bump();
            let rhs = self.parse_meta_eq()?;
            lhs = MetaExpr::BinOp(BinOp::And, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_meta_eq(&mut self) -> Result<MetaExpr, Diagnostic> {
        let mut lhs = self.parse_meta_cmp()?;
        loop {
            let op = match self.cur().kind {
                TokKind::EqEq => BinOp::Eq,
                TokKind::NotEq => BinOp::Ne,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_meta_cmp()?;
            lhs = MetaExpr::BinOp(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_meta_cmp(&mut self) -> Result<MetaExpr, Diagnostic> {
        let mut lhs = self.parse_meta_concat()?;
        loop {
            let op = match self.cur().kind {
                TokKind::Lt => BinOp::Lt,
                TokKind::Le => BinOp::Le,
                TokKind::Gt => BinOp::Gt,
                TokKind::Ge => BinOp::Ge,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_meta_concat()?;
            lhs = MetaExpr::BinOp(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_meta_concat(&mut self) -> Result<MetaExpr, Diagnostic> {
        let mut lhs = self.parse_meta_add()?;
        while matches!(self.cur().kind, TokKind::PlusPlus) {
            self.bump();
            let rhs = self.parse_meta_add()?;
            lhs = MetaExpr::BinOp(BinOp::Concat, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_meta_add(&mut self) -> Result<MetaExpr, Diagnostic> {
        let mut lhs = self.parse_meta_mul()?;
        loop {
            let op = match self.cur().kind {
                TokKind::Plus => BinOp::Add,
                TokKind::Minus => BinOp::Sub,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_meta_mul()?;
            lhs = MetaExpr::BinOp(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_meta_mul(&mut self) -> Result<MetaExpr, Diagnostic> {
        let mut lhs = self.parse_meta_unary()?;
        loop {
            let op = match self.cur().kind {
                TokKind::Star => BinOp::Mul,
                TokKind::Slash => BinOp::Div,
                TokKind::Percent => BinOp::Mod,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_meta_unary()?;
            lhs = MetaExpr::BinOp(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_meta_unary(&mut self) -> Result<MetaExpr, Diagnostic> {
        match self.cur().kind {
            TokKind::Bang => {
                self.bump();
                let inner = self.parse_meta_unary()?;
                Ok(MetaExpr::UnaryOp(UnaryOp::Not, Box::new(inner)))
            }
            TokKind::Minus => {
                self.bump();
                let inner = self.parse_meta_unary()?;
                Ok(MetaExpr::UnaryOp(UnaryOp::Neg, Box::new(inner)))
            }
            _ => self.parse_meta_postfix(),
        }
    }

    fn parse_meta_postfix(&mut self) -> Result<MetaExpr, Diagnostic> {
        let mut expr = self.parse_meta_primary()?;
        while matches!(self.cur().kind, TokKind::LBracket) {
            self.bump();
            let idx_tok = self.cur();
            let idx = match idx_tok.kind {
                TokKind::Int(v) if (0..=u32::MAX as i64).contains(&v) => {
                    self.bump();
                    v as u32
                }
                _ => {
                    return Err(self.err_at(idx_tok, "expected non-negative integer index"));
                }
            };
            self.expect_kind(&TokKind::RBracket, "']'")?;
            expr = MetaExpr::Index(Box::new(expr), idx);
        }
        Ok(expr)
    }

    fn parse_meta_primary(&mut self) -> Result<MetaExpr, Diagnostic> {
        match &self.cur().kind {
            TokKind::Int(v) => {
                let v = *v;
                self.bump();
                Ok(MetaExpr::Int(v))
            }
            TokKind::Uint(v) => {
                let v = *v;
                self.bump();
                Ok(MetaExpr::Uint(v))
            }
            TokKind::Double(v) => {
                let v = *v;
                self.bump();
                Ok(MetaExpr::Double(v))
            }
            TokKind::Str(s) => {
                let sym_id = self.interner.intern(s);
                self.bump();
                Ok(MetaExpr::Str(sym_id))
            }
            TokKind::LParen => {
                self.bump();
                let inner = self.parse_meta_expr()?;
                self.expect_kind(&TokKind::RParen, "')'")?;
                Ok(inner)
            }
            TokKind::DollarIdent(s) => {
                let sym_id = self.interner.intern(s);
                self.bump();
                Ok(MetaExpr::Var(sym_id))
            }
            TokKind::Ident(s) => {
                if s == "true" {
                    self.bump();
                    return Ok(MetaExpr::Bool(true));
                }
                if s == "false" {
                    self.bump();
                    return Ok(MetaExpr::Bool(false));
                }
                if s == "otherwise" && !matches!(self.peek(1).kind, TokKind::LParen) {
                    self.bump();
                    return Ok(MetaExpr::Otherwise);
                }
                let sym_id = self.interner.intern(s);
                self.bump();
                if matches!(self.cur().kind, TokKind::LParen)
                    && !self.is_branch_block_start(self.pos)
                {
                    self.bump();
                    let mut args = Vec::new();
                    while !matches!(self.cur().kind, TokKind::RParen | TokKind::Eof) {
                        args.push(self.parse_meta_expr()?);
                        if matches!(self.cur().kind, TokKind::Comma) {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    self.expect_kind(&TokKind::RParen, "')'")?;
                    Ok(MetaExpr::Call(sym_id, args))
                } else {
                    Ok(MetaExpr::Var(sym_id))
                }
            }
            _ => Err(self.err_here(format!(
                "unexpected token '{}' in meta expression",
                self.token_snippet(self.cur())
            ))),
        }
    }
}

/// Checks whether a symbol corresponds to a built-in compile-time meta function.
#[inline]
fn is_builtin_meta_fn(s: SymbolId) -> bool {
    matches!(
        s,
        sym::HEAD
            | sym::TAIL
            | sym::LEN
            | sym::LEN_LOWER
            | sym::CONCAT
            | sym::IS_INT
            | sym::IS_UINT
            | sym::IS_DOUBLE
            | sym::IS_BOOL
            | sym::IS_STR
            | sym::IS_ITER
            | sym::IS_TUPLE
            | sym::IS_LIST
            | sym::IS_ATOM
    )
}

/// Converts a pure meta-compatible [`Template`] into a [`MetaExpr`].
fn template_to_meta(t: &Template) -> Option<MetaExpr> {
    match t {
        Template::Var(s) | Template::InjectRef(s) => Some(MetaExpr::Var(*s)),
        Template::Int(v) => Some(MetaExpr::Int(*v)),
        Template::Uint(v) => Some(MetaExpr::Uint(*v)),
        Template::Double(v) => Some(MetaExpr::Double(*v)),
        Template::Bool(v) => Some(MetaExpr::Bool(*v)),
        Template::Str(s) => Some(MetaExpr::Str(*s)),
        Template::Index { target, index } => {
            Some(MetaExpr::Index(Box::new(template_to_meta(target)?), *index))
        }
        Template::MetaEval(m) => Some(m.clone()),
        _ => None,
    }
}

/// Extracts binder variable symbols from the LHS of `to ($t0, $t1) = init in body`.
fn extract_destructure_binders(t: &Template) -> Option<Vec<SymbolId>> {
    match t {
        Template::InjectRef(s) | Template::Var(s) => Some(vec![*s]),
        Template::Tuple(elems) if !elems.is_empty() => {
            let mut out = Vec::with_capacity(elems.len());
            for elem in elems {
                match elem {
                    Template::InjectRef(s) | Template::Var(s) => out.push(*s),
                    _ => return None,
                }
            }
            Some(out)
        }
        _ => None,
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule_ir::SyntaxFixity;

    #[test]
    fn parses_example_01_overloaded_add() {
        let src = include_str!("../../../examples/01_overloaded_add.rd");
        let mut interner = Interner::new();
        let rules = parse_rules(src, &mut interner).expect("01_overloaded_add.rd should parse");

        assert_eq!(rules.externs.all().len(), 3);
        assert_eq!(
            rules
                .externs
                .infer_ret_type(sym::IADD, false, &[TypeTag::Int, TypeTag::Int]),
            TypeTag::Int
        );
        assert_eq!(
            rules
                .externs
                .infer_ret_type(sym::UADD, false, &[TypeTag::Uint, TypeTag::Uint]),
            TypeTag::Uint
        );
        assert_eq!(
            rules
                .externs
                .infer_ret_type(sym::DADD, false, &[TypeTag::Double, TypeTag::Double]),
            TypeTag::Double
        );

        assert_eq!(rules.syntax_rules.len(), 1);
        let add_sym = &rules.syntax_rules[0];
        assert_eq!(add_sym.name, "add_sym");
        assert_eq!(add_sym.group, Some(sym::SYM));
        assert_eq!(add_sym.prec, 10);
        assert_eq!(add_sym.assoc, Assoc::Right);
        assert_eq!(add_sym.line, 14);
        assert_eq!(add_sym.fixity(), SyntaxFixity::Infix);
        assert_eq!(rules.anchors, vec!["+".to_owned()]);

        // Verify inferred infix separator on `*1(add_syms)`.
        assert!(matches!(
            add_sym.pattern.get(2),
            Some(SyntaxElem::Variadic { min_count: 1, sep_anchor: Some(sep), lazy: false, .. })
                if interner.resolve(*sep) == "+"
        ));

        assert_eq!(rules.rewrite_rules.len(), 2);
        let add_rev = &rules.rewrite_rules[0];
        assert_eq!(add_rev.name, "add_rev");
        assert_eq!(add_rev.pass, sym::DESUGAR);
        assert_eq!(add_rev.line, 20);
        assert_eq!(add_rev.head, sym::RADD);
        assert_eq!(add_rev.branches.len(), 2);
        // `head(b)` and `tail(b)` must be parsed as `Template::MetaEval`.
        assert!(matches!(
            &add_rev.branches[1].template,
            Template::Apply { head, args, .. }
                if *head == sym::ADD && matches!(&args[1], Template::MetaEval(MetaExpr::Call(f, _)) if *f == sym::HEAD)
        ));

        let lower_add = &rules.rewrite_rules[1];
        assert_eq!(lower_add.name, "lower_add");
        assert_eq!(lower_add.pass, sym::LOWER);
        assert_eq!(lower_add.line, 27);
        assert_eq!(lower_add.branches.len(), 3);

        let summaries = summarize_rules(&rules, &interner);
        assert_eq!(summaries.len(), 3);
        assert_eq!(summaries[0].line, 14);
        assert_eq!(summaries[1].line, 20);
        assert_eq!(summaries[2].line, 27);
    }

    #[test]
    fn parses_example_02_split_head_inject() {
        let src = include_str!("../../../examples/02_split_head_inject.rd");
        let mut interner = Interner::new();
        let rules = parse_rules(src, &mut interner).expect("02_split_head_inject.rd should parse");

        assert!(rules.externs.is_declared(sym::SPLIT_HEAD, true));
        assert!(rules.externs.is_declared(sym::LEN_LOWER, true));
        assert!(rules.externs.is_declared(sym::IADD, false));

        assert_eq!(rules.syntax_rules.len(), 2);
        let sh = &rules.syntax_rules[0];
        assert_eq!(sh.name, "split_head_sym");
        assert_eq!(sh.line, 12);
        assert_eq!(sh.prec, 5);
        assert_eq!(sh.assoc, Assoc::Right);
        assert_eq!(sh.leading_anchor(), Some(sym::SPLIT_HEAD));
        assert_eq!(sh.pattern.len(), 5);

        // Verify `{($t0):($t1)}` group parsed cleanly with InjectVar + Anchor(":") + InjectVar.
        match &sh.pattern[3] {
            SyntaxElem::Group {
                open: '{',
                close: '}',
                elems,
            } => {
                assert_eq!(elems.len(), 3);
                assert!(matches!(elems[0], SyntaxElem::InjectVar(s) if interner.resolve(s) == "$t0"));
                assert!(matches!(elems[1], SyntaxElem::Anchor(s) if interner.resolve(s) == ":"));
                assert!(matches!(elems[2], SyntaxElem::InjectVar(s) if interner.resolve(s) == "$t1"));
            }
            other => panic!("expected brace group, got {other:?}"),
        }

        // Verify `to #split_head(src) as t let ($t0 = t[0], $t1 = t[1]) in body`.
        match &sh.branches[0].template {
            Template::LetInject {
                init,
                result_var,
                injections,
                body,
            } => {
                assert!(matches!(
                    init.as_ref(),
                    Template::Apply { head, is_extern: true, args } if *head == sym::SPLIT_HEAD && args.len() == 1
                ));
                assert_eq!(interner.resolve(*result_var), "t");
                assert_eq!(injections.len(), 2);
                assert_eq!(interner.resolve(injections[0].0), "$t0");
                assert_eq!(interner.resolve(injections[1].0), "$t1");
                assert!(matches!(injections[0].1, MetaExpr::Index(_, 0)));
                assert!(matches!(injections[1].1, MetaExpr::Index(_, 1)));
                assert!(matches!(body.as_ref(), Template::Var(v) if interner.resolve(*v) == "body"));
            }
            other => panic!("expected LetInject, got {other:?}"),
        }

        // Verify all anchors collected, including `:` from inside `{($t0):($t1)}`.
        assert!(rules.anchors.contains(&"split_head".to_owned()));
        assert!(rules.anchors.contains(&"->".to_owned()));
        assert!(rules.anchors.contains(&":".to_owned()));
        assert!(rules.anchors.contains(&"+".to_owned()));

        // Verify `@lower lower_len = reduce Len(xs) ( to #len(xs) )`.
        let lower_len = rules
            .rewrite_rules
            .iter()
            .find(|r| r.name == "lower_len")
            .expect("lower_len rule");
        assert_eq!(lower_len.line, 30);
        assert!(matches!(
            &lower_len.branches[0].template,
            Template::Apply { head, is_extern: true, .. } if *head == sym::LEN_LOWER
        ));
    }

    #[test]
    fn parses_example_03_maxinum_lazy() {
        let src = include_str!("../../../examples/03_maxinum_lazy.rd");
        let mut interner = Interner::new();
        let rules = parse_rules(src, &mut interner).expect("03_maxinum_lazy.rd should parse");

        assert_eq!(rules.externs.all().len(), 5);
        let mv = rules
            .rewrite_rules
            .iter()
            .find(|r| r.name == "maxinum_variadic")
            .expect("maxinum_variadic");
        assert_eq!(mv.line, 28);
        assert!(mv.has_lazy_param);
        assert_eq!(mv.branches.len(), 1);
        assert_eq!(mv.branches[0].setup_lets.len(), 1);
        assert_eq!(interner.resolve(mv.branches[0].setup_lets[0].0), "all");
        assert!(matches!(
            mv.branches[0].setup_lets[0].1,
            MetaExpr::BinOp(BinOp::Concat, _, _)
        ));
        assert_eq!(mv.branches[0].guard, Some(MetaExpr::Otherwise));

        let mi = rules
            .rewrite_rules
            .iter()
            .find(|r| r.name == "maxinum_iter")
            .expect("maxinum_iter");
        assert_eq!(mi.line, 35);
        assert!(mi.has_lazy_param);
        assert_eq!(mi.branches.len(), 3);
        assert!(matches!(
            &mi.branches[0].template,
            Template::Apply { head, is_extern: true, args }
                if *head == sym::MAX
                && matches!(&args[0], Template::ForceReduce { target_pass: None, .. })
        ));
        assert!(matches!(
            &mi.branches[1].template,
            Template::ForceReduce { target_pass: None, .. }
        ));
        assert!(matches!(
            &mi.branches[2].template,
            Template::ForceReduce { target_pass: None, .. }
        ));
    }

    #[test]
    fn parses_example_04_custom_mixfix() {
        let src = include_str!("../../../examples/04_custom_mixfix.rd");
        let mut interner = Interner::new();
        let rules = parse_rules(src, &mut interner).expect("04_custom_mixfix.rd should parse");

        assert_eq!(rules.externs.all().len(), 10);
        assert_eq!(rules.syntax_rules.len(), 7);
        assert_eq!(rules.rewrite_rules.len(), 7);

        for expected in ["if", "then", "else", "?", ":", "<", ">", "==", "+", "<*>"] {
            assert!(
                rules.anchors.iter().any(|a| a == expected),
                "missing anchor '{expected}' in {:?}",
                rules.anchors
            );
        }

        let star = rules
            .syntax_rules
            .iter()
            .find(|r| r.name == "star_sym")
            .expect("star_sym");
        assert_eq!(star.prec, 15);
        assert_eq!(star.assoc, Assoc::Left);
        assert_eq!(star.line, 50);
    }

    #[test]
    fn parses_shorthand_destructure_bracket_head_custom_pass_and_commas() {
        let src = r#"
            /* nested /* block */ comment */
            extern #split_head(Any) -> Tuple

            @syntax(prec=5, assoc=right)
            sh_short = reduce [sh] src [->] {($t0):($t1)} body (
              to ($t0, $t1) = #split_head(src) in body,
            )

            @optimize
            fold_const = reduce [add] (1, 2) (
              to 3,
            )

            @optimize
            explicit_pass = reduce [wrap] x (
              to reduce!(@lower, 'x) where otherwise,
            )
        "#;

        let mut interner = Interner::new();
        let rules = parse_rules(src, &mut interner).expect("extended constructs should parse");

        assert!(rules.passes.contains(&interner.intern("optimize")));
        assert_eq!(rules.syntax_rules.len(), 1);
        assert!(matches!(
            &rules.syntax_rules[0].branches[0].template,
            Template::LetInject { injections, .. } if injections.len() == 2
        ));

        assert_eq!(rules.rewrite_rules.len(), 2);
        assert_eq!(rules.rewrite_rules[0].head, sym::ADD);
        assert!(matches!(
            &rules.rewrite_rules[1].branches[0].template,
            Template::ForceReduce { target_pass: Some(p), expr }
                if *p == sym::LOWER && matches!(expr.as_ref(), Template::Quote(_))
        ));
    }

    #[test]
    fn reports_accurate_diagnostics_on_invalid_rules() {
        let bad = r#"
            @syntax(prec=10, assoc=diagonal)
            sym += bad_rule = reduce a [+] b (
              to add(a, b)
            )
        "#;
        let mut interner = Interner::new();
        let errs = parse_rules(bad, &mut interner).expect_err("should fail on invalid assoc");
        assert!(!errs.is_empty());
        assert_eq!(errs[0].stage, "rule_parser");
        assert_eq!(errs[0].line, 2);
        assert!(errs[0].message.contains("diagonal"));
    }
}
