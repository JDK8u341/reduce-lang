//! Compiled intermediate rule representation and JSON report contracts.
//!
//! Shared across `rule_parser`, `syntax_engine`, `meta_eval`, `rewriter`,
//! `ir_vm`, `pipeline`, `reduce-cli`, and `reduce-wasm`.

use std::collections::{BTreeMap, HashMap};

use crate::ast::TypeTag;
use crate::intern::{Interner, SymbolId, sym};

/// Numeric identifier for a compilation pass.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PassId(pub u32);

/// Numeric identifier for a syntax or rewrite rule.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RuleId(pub u32);

/// Operator associativity for `@syntax` rules.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Assoc {
    #[default]
    Left,
    Right,
    NonAssoc,
}

/// Automatically inferred skeleton classification for open dynamic syntax dispatch.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SyntaxFixity {
    Prefix,
    Infix,
    Postfix,
    Mixfix,
    Juxt,
}

/// External target-IR operator type signature declared via `extern`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ExternSig {
    pub name: SymbolId,
    pub is_hash: bool,
    pub param_types: Vec<TypeTag>,
    pub ret_type: TypeTag,
}

/// Lookup table of all `extern` IR operator signatures.
#[derive(Clone, Debug, Default)]
pub struct ExternTable {
    sigs: Vec<ExternSig>,
    by_name: HashMap<SymbolId, Vec<usize>>,
}

impl ExternTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an `extern` signature (supports overloading on parameter types).
    pub fn register(&mut self, sig: ExternSig) {
        let idx = self.sigs.len();
        self.by_name.entry(sig.name).or_default().push(idx);
        self.sigs.push(sig);
    }

    /// Returns all registered signatures.
    pub fn all(&self) -> &[ExternSig] {
        &self.sigs
    }

    /// Checks whether any signature is declared for `(name, is_hash)`.
    pub fn is_declared(&self, name: SymbolId, is_hash: bool) -> bool {
        self.by_name
            .get(&name)
            .map(|indices| indices.iter().any(|&i| self.sigs[i].is_hash == is_hash))
            .unwrap_or(false)
    }

    /// Looks up the best matching signature for `(name, is_hash, arg_types)`.
    pub fn lookup(&self, name: SymbolId, is_hash: bool, arg_types: &[TypeTag]) -> Option<&ExternSig> {
        let indices = self.by_name.get(&name)?;
        // Pass 1: exact concrete parameter type match (with Unknown parameter acting as wildcard).
        for &i in indices {
            let sig = &self.sigs[i];
            if sig.is_hash == is_hash
                && sig.param_types.len() == arg_types.len()
                && sig
                    .param_types
                    .iter()
                    .zip(arg_types.iter())
                    .all(|(&p, &a)| p == TypeTag::Unknown || p == a)
            {
                return Some(sig);
            }
        }
        // Pass 2: compatible match where some argument types are still Unknown.
        let mut compatible: Option<&ExternSig> = None;
        for &i in indices {
            let sig = &self.sigs[i];
            if sig.is_hash == is_hash
                && sig.param_types.len() == arg_types.len()
                && sig
                    .param_types
                    .iter()
                    .zip(arg_types.iter())
                    .all(|(&p, &a)| p == TypeTag::Unknown || a == TypeTag::Unknown || p == a)
            {
                match compatible {
                    None => compatible = Some(sig),
                    Some(prev) if prev.ret_type == sig.ret_type => {}
                    Some(_) => return None, // Ambiguous return types across overloads.
                }
            }
        }
        compatible
    }

    /// Infers the return [`TypeTag`] for an `Apply` node, or [`TypeTag::Unknown`] if none matches.
    pub fn infer_ret_type(&self, name: SymbolId, is_hash: bool, arg_types: &[TypeTag]) -> TypeTag {
        self.lookup(name, is_hash, arg_types)
            .map(|s| s.ret_type)
            .unwrap_or(TypeTag::Unknown)
    }
}

/// Element inside an `@syntax` rule pattern.
#[derive(Clone, Debug, PartialEq)]
pub enum SyntaxElem {
    /// Literal syntax anchor token: `[+]`, `[->]`, `[split_head]`, `[?]`, `[:]`, `[<*>]`.
    Anchor(SymbolId),
    /// Expression operand hole: `a`, `'t`, etc.
    Hole {
        name: SymbolId,
        lazy: bool,
        min_prec: Option<u16>,
    },
    /// Variadic operand repetition: `*0(xs)` or `*1(add_syms)`.
    Variadic {
        name: SymbolId,
        min_count: u8,
        sep_anchor: Option<SymbolId>,
        lazy: bool,
    },
    /// Delimited or structured sub-pattern group: `{($t0):($t1)}`, `(...)`, `[...]`.
    Group {
        open: char,
        close: char,
        elems: Vec<SyntaxElem>,
    },
    /// Context binder capture variable: `$t0`, `$t1`.
    InjectVar(SymbolId),
}

/// Compiled `@syntax` open dynamic syntax rule.
#[derive(Clone, Debug)]
pub struct SyntaxRule {
    pub id: RuleId,
    pub name: String,
    /// Optional open syntax group (e.g. `Some(sym::SYM)` for `sym += ...`).
    pub group: Option<SymbolId>,
    pub pass: SymbolId,
    pub prec: u16,
    pub assoc: Assoc,
    pub line: u32,
    pub pattern: Vec<SyntaxElem>,
    pub branches: Vec<RuleBranch>,
}

impl SyntaxRule {
    /// Classifies this rule's skeleton into Nud (`Prefix`/`Mixfix`), Led (`Infix`/`Postfix`/`Mixfix`), or `Juxt`.
    pub fn fixity(&self) -> SyntaxFixity {
        let anchor_count = self
            .pattern
            .iter()
            .filter(|e| matches!(e, SyntaxElem::Anchor(_)))
            .count();
        match self.pattern.first() {
            Some(SyntaxElem::Anchor(_)) => {
                if anchor_count > 1 {
                    SyntaxFixity::Mixfix
                } else {
                    SyntaxFixity::Prefix
                }
            }
            Some(SyntaxElem::Hole { .. }) | Some(SyntaxElem::Variadic { .. }) => {
                match self.pattern.get(1) {
                    Some(SyntaxElem::Anchor(_)) => {
                        if anchor_count == 1 && self.pattern.len() == 2 {
                            SyntaxFixity::Postfix
                        } else if anchor_count == 1 {
                            SyntaxFixity::Infix
                        } else {
                            SyntaxFixity::Mixfix
                        }
                    }
                    Some(SyntaxElem::Hole { .. }) | Some(SyntaxElem::Variadic { .. }) => {
                        SyntaxFixity::Juxt
                    }
                    _ => SyntaxFixity::Mixfix,
                }
            }
            _ => SyntaxFixity::Mixfix,
        }
    }

    /// Returns the leading anchor for Nud (prefix / keyword-led) dispatch.
    pub fn leading_anchor(&self) -> Option<SymbolId> {
        match self.pattern.first() {
            Some(SyntaxElem::Anchor(sym)) => Some(*sym),
            _ => None,
        }
    }

    /// Returns the operator anchor for Led (infix / postfix / ternary) dispatch.
    pub fn infix_anchor(&self) -> Option<SymbolId> {
        match (self.pattern.first(), self.pattern.get(1)) {
            (
                Some(SyntaxElem::Hole { .. }) | Some(SyntaxElem::Variadic { .. }),
                Some(SyntaxElem::Anchor(sym)),
            ) => Some(*sym),
            _ => None,
        }
    }

    /// Collects all anchor [`SymbolId`]s referenced anywhere in this rule's pattern.
    pub fn anchors(&self) -> Vec<SymbolId> {
        let mut out = Vec::new();
        collect_syntax_anchors(&self.pattern, &mut out);
        out
    }
}

fn collect_syntax_anchors(elems: &[SyntaxElem], out: &mut Vec<SymbolId>) {
    for elem in elems {
        match elem {
            SyntaxElem::Anchor(sym) => {
                if !out.contains(sym) {
                    out.push(*sym);
                }
            }
            SyntaxElem::Variadic {
                sep_anchor: Some(sym),
                ..
            } => {
                if !out.contains(sym) {
                    out.push(*sym);
                }
            }
            SyntaxElem::Group { elems: inner, .. } => {
                collect_syntax_anchors(inner, out);
            }
            _ => {}
        }
    }
}

/// Tree pattern for `@desugar` / `@lower` / custom-pass AST rewrite rules.
#[derive(Clone, Debug, PartialEq)]
pub enum TreePat {
    Any(SymbolId),
    Lazy(SymbolId),
    Variadic {
        name: SymbolId,
        min_count: u8,
    },
    LitInt(i64),
    LitUint(u64),
    LitDouble(f64),
    LitBool(bool),
    LitStr(SymbolId),
    Tuple(Vec<TreePat>),
    List(Vec<TreePat>),
    Apply {
        head: SymbolId,
        is_extern: bool,
        args: Vec<TreePat>,
    },
    InjectBinder(SymbolId),
}

impl TreePat {
    /// Returns `true` if this pattern contains any lazy capture (`'x`).
    pub fn has_lazy(&self) -> bool {
        match self {
            TreePat::Lazy(_) => true,
            TreePat::Tuple(ps) | TreePat::List(ps) => ps.iter().any(TreePat::has_lazy),
            TreePat::Apply { args, .. } => args.iter().any(TreePat::has_lazy),
            _ => false,
        }
    }
}

/// Binary operators supported in compile-time `MetaExpr` and `where` guards.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

impl BinOp {
    pub const fn as_str(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Mod => "%",
            BinOp::Concat => "++",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
        }
    }
}

/// Unary operators supported in compile-time `MetaExpr` and `where` guards.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum UnaryOp {
    Neg,
    Not,
}

impl UnaryOp {
    pub const fn as_str(self) -> &'static str {
        match self {
            UnaryOp::Neg => "-",
            UnaryOp::Not => "!",
        }
    }
}

/// Compile-time meta expression used for `where` guards, `let` meta-bindings,
/// and inline meta calls (`head(b)`, `tail(b)`, `x ++ xs`, `t[0]`).
#[derive(Clone, Debug, PartialEq)]
pub enum MetaExpr {
    Var(SymbolId),
    Int(i64),
    Uint(u64),
    Double(f64),
    Bool(bool),
    Str(SymbolId),
    Call(SymbolId, Vec<MetaExpr>),
    BinOp(BinOp, Box<MetaExpr>, Box<MetaExpr>),
    UnaryOp(UnaryOp, Box<MetaExpr>),
    Index(Box<MetaExpr>, u32),
    Otherwise,
}

/// Guard expression attached to `to ... where <guard>`.
pub type GuardExpr = MetaExpr;

/// RHS template of a `to ...` rewrite branch.
#[derive(Clone, Debug, PartialEq)]
pub enum Template {
    Var(SymbolId),
    /// Reference to a syntax-captured binder variable (`$t0`, `$t1`).
    InjectRef(SymbolId),
    Int(i64),
    Uint(u64),
    Double(f64),
    Bool(bool),
    Str(SymbolId),
    Tuple(Vec<Template>),
    List(Vec<Template>),
    Apply {
        head: SymbolId,
        is_extern: bool,
        args: Vec<Template>,
    },
    /// Post-injection binding template:
    /// `to init as result_var let ($t0 = expr0, $t1 = expr1) in body`
    LetInject {
        init: Box<Template>,
        result_var: SymbolId,
        injections: Vec<(SymbolId, MetaExpr)>,
        body: Box<Template>,
    },
    /// Structural index node construction (`t[0]`).
    Index {
        target: Box<Template>,
        index: u32,
    },
    Quote(Box<Template>),
    ForceReduce {
        target_pass: Option<SymbolId>,
        expr: Box<Template>,
    },
    MetaEval(MetaExpr),
    NestedBranches {
        setup_lets: Vec<(SymbolId, MetaExpr)>,
        branches: Vec<RuleBranch>,
    },
}

/// A single guarded rewrite branch inside a rule.
#[derive(Clone, Debug, PartialEq)]
pub struct RuleBranch {
    pub setup_lets: Vec<(SymbolId, MetaExpr)>,
    pub template: Template,
    pub guard: Option<GuardExpr>,
}

/// Compiled AST rewrite rule for `@desugar`, `@lower`, or a custom pass.
#[derive(Clone, Debug)]
pub struct RewriteRule {
    pub id: RuleId,
    pub name: String,
    pub pass: SymbolId,
    pub line: u32,
    pub head: SymbolId,
    pub has_lazy_param: bool,
    pub pattern: TreePat,
    pub branches: Vec<RuleBranch>,
}

/// Complete compiled rule bundle produced by `rule_parser` and consumed by
/// `syntax_engine`, `rewriter`, and `pipeline`.
#[derive(Clone, Debug)]
pub struct ProgramRules {
    pub passes: Vec<SymbolId>,
    pub externs: ExternTable,
    pub syntax_rules: Vec<SyntaxRule>,
    pub rewrite_rules: Vec<RewriteRule>,
    pub anchors: Vec<String>,
}

impl ProgramRules {
    /// Initializes a rule bundle with the 3 standard passes: `syntax`, `desugar`, `lower`.
    pub fn new() -> Self {
        Self {
            passes: vec![sym::SYNTAX, sym::DESUGAR, sym::LOWER],
            externs: ExternTable::new(),
            syntax_rules: Vec::new(),
            rewrite_rules: Vec::new(),
            anchors: Vec::new(),
        }
    }

    /// Registers a pass name if not already present (preserving declaration order).
    pub fn ensure_pass(&mut self, pass: SymbolId) {
        if !self.passes.contains(&pass) {
            self.passes.push(pass);
        }
    }

    /// Registers a literal syntax anchor string for the Layer 0 Byte-Trie.
    pub fn register_anchor(&mut self, anchor: String) {
        if !self.anchors.iter().any(|a| a == &anchor) {
            self.anchors.push(anchor);
        }
    }

    /// Produces [`RuleSummary`] items for `validate_rules` reporting.
    pub fn summaries(&self, interner: &Interner) -> Vec<RuleSummary> {
        let mut out = Vec::with_capacity(self.syntax_rules.len() + self.rewrite_rules.len());
        for r in &self.syntax_rules {
            let anchors = r
                .anchors()
                .into_iter()
                .map(|s| interner.resolve(s).to_owned())
                .collect();
            out.push(RuleSummary {
                name: r.name.clone(),
                pass: interner.resolve(r.pass).to_owned(),
                line: r.line,
                kind: "syntax".to_owned(),
                anchors,
            });
        }
        for r in &self.rewrite_rules {
            out.push(RuleSummary {
                name: r.name.clone(),
                pass: interner.resolve(r.pass).to_owned(),
                line: r.line,
                kind: "rewrite".to_owned(),
                anchors: Vec::new(),
            });
        }
        out.sort_by_key(|s| s.line);
        out
    }
}

impl Default for ProgramRules {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// JSON-Serializable Report Contracts (shared with reduce-wasm & Playground)
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AstView {
    pub id: u32,
    pub kind: String,
    pub label: String,
    pub type_tag: String,
    pub is_extern: bool,
    pub binder_id: Option<u32>,
    pub children: Vec<AstView>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Diagnostic {
    pub stage: String,
    pub message: String,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BindingView {
    pub name: String,
    pub value: String,
    pub lazy: bool,
    pub injected: bool,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TraceEvent {
    pub step: u32,
    pub pass: String,
    pub rule_name: String,
    pub rule_line: u32,
    pub matched_node_id: u32,
    pub replacement_node_id: u32,
    pub matched_pretty: String,
    pub replacement_pretty: String,
    pub before_pretty: String,
    pub after_pretty: String,
    pub before_ast: AstView,
    pub after_ast: AstView,
    pub bindings: Vec<BindingView>,
    pub guard_eval: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PassSnapshot {
    pub name: String,
    pub steps: u32,
    pub duration_us: u64,
    pub output_pretty: String,
    pub ast: AstView,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IrResultView {
    pub ok: bool,
    pub value: Option<String>,
    pub type_tag: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RunStats {
    pub total_steps: u32,
    pub arena_nodes: u32,
    pub parse_us: u64,
    pub rewrite_us: u64,
    pub vm_us: u64,
    pub total_us: u64,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RunReport {
    pub ok: bool,
    pub status: String,
    pub errors: Vec<Diagnostic>,
    pub passes: Vec<PassSnapshot>,
    pub trace: Vec<TraceEvent>,
    pub final_pretty: String,
    pub final_ast: Option<AstView>,
    pub ir_result: Option<IrResultView>,
    pub rule_hits: BTreeMap<String, u32>,
    pub stats: RunStats,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RuleSummary {
    pub name: String,
    pub pass: String,
    pub line: u32,
    pub kind: String,
    pub anchors: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ValidationReport {
    pub ok: bool,
    pub errors: Vec<Diagnostic>,
    pub rules: Vec<RuleSummary>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extern_table_overload_resolution() {
        let mut table = ExternTable::new();
        table.register(ExternSig {
            name: sym::MAX,
            is_hash: true,
            param_types: vec![TypeTag::Int, TypeTag::Int],
            ret_type: TypeTag::Int,
        });
        table.register(ExternSig {
            name: sym::MAX,
            is_hash: true,
            param_types: vec![TypeTag::Double, TypeTag::Double],
            ret_type: TypeTag::Double,
        });

        assert_eq!(
            table.infer_ret_type(sym::MAX, true, &[TypeTag::Int, TypeTag::Int]),
            TypeTag::Int
        );
        assert_eq!(
            table.infer_ret_type(sym::MAX, true, &[TypeTag::Double, TypeTag::Double]),
            TypeTag::Double
        );
        assert_eq!(
            table.infer_ret_type(sym::MAX, true, &[TypeTag::Int, TypeTag::Unknown]),
            TypeTag::Int
        );
        // Ambiguous when both args are Unknown across differing return types.
        assert_eq!(
            table.infer_ret_type(sym::MAX, true, &[TypeTag::Unknown, TypeTag::Unknown]),
            TypeTag::Unknown
        );
        // Hash flag is respected.
        assert_eq!(
            table.infer_ret_type(sym::MAX, false, &[TypeTag::Int, TypeTag::Int]),
            TypeTag::Unknown
        );
    }

    #[test]
    fn syntax_rule_fixity_classification() {
        let mut interner = Interner::new();
        let a = interner.intern("a");
        let b = interner.intern("b");
        let c = interner.intern("c");
        let plus = interner.intern("+");
        let q = interner.intern("?");
        let colon = interner.intern(":");
        let sh = interner.intern("split_head");
        let arrow = interner.intern("->");

        let mk = |pattern| SyntaxRule {
            id: RuleId(0),
            name: "r".into(),
            group: Some(sym::SYM),
            pass: sym::SYNTAX,
            prec: 10,
            assoc: Assoc::Right,
            line: 1,
            pattern,
            branches: vec![],
        };

        let infix = mk(vec![
            SyntaxElem::Hole {
                name: a,
                lazy: false,
                min_prec: None,
            },
            SyntaxElem::Anchor(plus),
            SyntaxElem::Variadic {
                name: b,
                min_count: 1,
                sep_anchor: Some(plus),
                lazy: false,
            },
        ]);
        assert_eq!(infix.fixity(), SyntaxFixity::Infix);
        assert_eq!(infix.infix_anchor(), Some(plus));
        assert_eq!(infix.leading_anchor(), None);

        let ternary = mk(vec![
            SyntaxElem::Hole {
                name: a,
                lazy: false,
                min_prec: None,
            },
            SyntaxElem::Anchor(q),
            SyntaxElem::Hole {
                name: b,
                lazy: false,
                min_prec: None,
            },
            SyntaxElem::Anchor(colon),
            SyntaxElem::Hole {
                name: c,
                lazy: false,
                min_prec: None,
            },
        ]);
        assert_eq!(ternary.fixity(), SyntaxFixity::Mixfix);
        assert_eq!(ternary.infix_anchor(), Some(q));

        let nud_mixfix = mk(vec![
            SyntaxElem::Anchor(sh),
            SyntaxElem::Hole {
                name: a,
                lazy: false,
                min_prec: None,
            },
            SyntaxElem::Anchor(arrow),
            SyntaxElem::Hole {
                name: b,
                lazy: false,
                min_prec: None,
            },
        ]);
        assert_eq!(nud_mixfix.fixity(), SyntaxFixity::Mixfix);
        assert_eq!(nud_mixfix.leading_anchor(), Some(sh));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn run_report_serializes_exact_json_schema() {
        let report = RunReport {
            ok: true,
            status: "converged".into(),
            errors: vec![],
            passes: vec![],
            trace: vec![],
            final_pretty: "iadd(1, iadd(2, 3))".into(),
            final_ast: Some(AstView {
                id: 1,
                kind: "Apply".into(),
                label: "iadd".into(),
                type_tag: "Int".into(),
                is_extern: false,
                binder_id: None,
                children: vec![],
            }),
            ir_result: Some(IrResultView {
                ok: true,
                value: Some("6".into()),
                type_tag: Some("Int".into()),
                error: None,
            }),
            rule_hits: BTreeMap::from([("14".to_owned(), 2)]),
            stats: RunStats {
                total_steps: 5,
                arena_nodes: 24,
                parse_us: 10,
                rewrite_us: 12,
                vm_us: 3,
                total_us: 25,
            },
        };
        let json = serde_json::to_string(&report).expect("serialize RunReport");
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("parse JSON");
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["status"], "converged");
        assert_eq!(parsed["final_pretty"], "iadd(1, iadd(2, 3))");
        assert_eq!(parsed["ir_result"]["value"], "6");
        assert_eq!(parsed["ir_result"]["type_tag"], "Int");
        assert_eq!(parsed["rule_hits"]["14"], 2);
        assert_eq!(parsed["stats"]["total_us"], 25);
    }
}
