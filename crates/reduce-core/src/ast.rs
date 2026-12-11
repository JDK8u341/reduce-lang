//! Zero-GC Arena AST representation for REDUCE.
//!
//! Every AST node is stored flat inside [`Arena`] and referenced via a 4-byte
//! [`NodeId`], carrying cached source [`Span`] and static [`TypeTag`] metadata.

use std::fmt;

use crate::intern::{Interner, SymbolId};
use crate::rule_ir::{AstView, ExternTable};

/// Compact 4-byte index into an [`Arena`].
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct NodeId(pub u32);

impl NodeId {
    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0
    }

    #[inline]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "node#{}", self.0)
    }
}

/// Byte offset and 1-based line/column span in source text.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Span {
    pub start: u32,
    pub end: u32,
    pub line: u32,
    pub col: u32,
}

impl Span {
    #[inline]
    pub const fn new(start: u32, end: u32, line: u32, col: u32) -> Self {
        Self {
            start,
            end,
            line,
            col,
        }
    }

    /// Returns a zeroed span for compiler-synthesized nodes.
    #[inline]
    pub const fn synthetic() -> Self {
        Self {
            start: 0,
            end: 0,
            line: 0,
            col: 0,
        }
    }

    /// Merges two spans covering from the earliest start to the latest end.
    #[inline]
    pub fn merge(self, other: Span) -> Span {
        if self.line == 0 && self.start == 0 && self.end == 0 {
            return other;
        }
        if other.line == 0 && other.start == 0 && other.end == 0 {
            return self;
        }
        let (start, line, col) = if self.start <= other.start {
            (self.start, self.line, self.col)
        } else {
            (other.start, other.line, other.col)
        };
        let end = self.end.max(other.end);
        Span {
            start,
            end,
            line,
            col,
        }
    }
}

/// Static compile-time type tag cached per Arena node for O(1) `where` guards.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TypeTag {
    Unknown,
    Int,
    Uint,
    Double,
    Bool,
    Str,
    Tuple,
    List,
    RuleClosure,
    Custom(SymbolId),
}

impl TypeTag {
    /// Parses a type annotation name (e.g. `"Int"`, `"Uint"`, `"List"`, `"MyType"`).
    pub fn from_name(name: &str, interner: &mut Interner) -> Self {
        match name {
            "Unknown" | "Any" | "_" => TypeTag::Unknown,
            "Int" | "i64" => TypeTag::Int,
            "Uint" | "u64" => TypeTag::Uint,
            "Double" | "Float" | "f64" => TypeTag::Double,
            "Bool" | "bool" => TypeTag::Bool,
            "Str" | "String" => TypeTag::Str,
            "Tuple" => TypeTag::Tuple,
            "List" => TypeTag::List,
            "RuleClosure" | "Rule" => TypeTag::RuleClosure,
            other => TypeTag::Custom(interner.intern(other)),
        }
    }

    /// Human-readable type tag string for JSON views and diagnostics.
    pub fn display_name(self, interner: &Interner) -> String {
        match self {
            TypeTag::Unknown => "Unknown".to_owned(),
            TypeTag::Int => "Int".to_owned(),
            TypeTag::Uint => "Uint".to_owned(),
            TypeTag::Double => "Double".to_owned(),
            TypeTag::Bool => "Bool".to_owned(),
            TypeTag::Str => "Str".to_owned(),
            TypeTag::Tuple => "Tuple".to_owned(),
            TypeTag::List => "List".to_owned(),
            TypeTag::RuleClosure => "RuleClosure".to_owned(),
            TypeTag::Custom(sym) => interner.resolve(sym).to_owned(),
        }
    }

    /// Returns `true` for iterable collection types (`Tuple` or `List`).
    #[inline]
    pub const fn is_iter(self) -> bool {
        matches!(self, TypeTag::Tuple | TypeTag::List)
    }
}

/// Core AST node payload stored inside [`Arena`].
#[derive(Clone, Debug)]
pub enum NodeKind {
    Int(i64),
    Uint(u64),
    Double(f64),
    Bool(bool),
    Str(SymbolId),
    Var {
        name: SymbolId,
        binder: Option<u32>,
    },
    Tuple(Vec<NodeId>),
    List(Vec<NodeId>),
    /// General AST application node: `head(args...)`, e.g. `add(1, 2)` or `#split_head(src)`.
    Apply {
        head: SymbolId,
        is_extern: bool,
        args: Vec<NodeId>,
    },
    /// Hygienic post-injection lexical binding:
    /// `init as result_var let ($t0 = rhs0, $t1 = rhs1) in body`
    LetBind {
        init: NodeId,
        result_var: SymbolId,
        /// `(injected_var_name, unique_binder_id, rhs_expr)`
        injections: Vec<(SymbolId, u32, NodeId)>,
        body: NodeId,
    },
    /// Structural tuple/list index projection: `target[index]`.
    Index {
        target: NodeId,
        index: u32,
    },
    /// Explicitly frozen (quoted) AST subtree: `'expr`.
    Quote(NodeId),
    /// Explicit reduction trigger: `reduce!(expr)` or `reduce!(@pass, expr)`.
    ForceReduce {
        target_pass: Option<SymbolId>,
        expr: NodeId,
    },
    /// First-class dynamically generated rule handle.
    RuleValue(u32),
}

/// Contiguous Arena owning all AST nodes, spans, and cached type tags.
#[derive(Clone, Debug, Default)]
pub struct Arena {
    nodes: Vec<NodeKind>,
    spans: Vec<Span>,
    types: Vec<TypeTag>,
    next_binder_id: u32,
}

impl Arena {
    /// Creates an empty AST Arena.
    pub fn new() -> Self {
        Self {
            nodes: Vec::with_capacity(256),
            spans: Vec::with_capacity(256),
            types: Vec::with_capacity(256),
            next_binder_id: 1,
        }
    }

    /// Creates an empty AST Arena with pre-allocated capacity.
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            nodes: Vec::with_capacity(cap),
            spans: Vec::with_capacity(cap),
            types: Vec::with_capacity(cap),
            next_binder_id: 1,
        }
    }

    /// Allocates a globally unique lexical `binder_id` (>= 1) for hygienic [`NodeKind::LetBind`].
    #[inline]
    pub fn fresh_binder(&mut self) -> u32 {
        let id = self.next_binder_id;
        self.next_binder_id = self.next_binder_id.saturating_add(1);
        id
    }

    /// Total number of allocated nodes in this Arena.
    #[inline]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Returns `true` if no nodes have been allocated.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Allocates a node with intrinsic type inference (literals, tuples, lists, rule values).
    pub fn alloc(&mut self, kind: NodeKind, span: Span) -> NodeId {
        let ty = Self::intrinsic_type(&kind);
        self.alloc_with_type(kind, span, ty)
    }

    /// Allocates a node with an explicit [`TypeTag`].
    pub fn alloc_with_type(&mut self, kind: NodeKind, span: Span, ty: TypeTag) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(kind);
        self.spans.push(span);
        self.types.push(ty);
        id
    }

    /// Allocates a node and immediately infers & caches its [`TypeTag`] using `externs`.
    pub fn alloc_inferred(&mut self, kind: NodeKind, span: Span, externs: &ExternTable) -> NodeId {
        let id = self.alloc(kind, span);
        let ty = self.infer_type(id, externs);
        self.types[id.as_usize()] = ty;
        id
    }

    /// Computes intrinsic type for immediate non-context-dependent node kinds.
    fn intrinsic_type(kind: &NodeKind) -> TypeTag {
        match kind {
            NodeKind::Int(_) => TypeTag::Int,
            NodeKind::Uint(_) => TypeTag::Uint,
            NodeKind::Double(_) => TypeTag::Double,
            NodeKind::Bool(_) => TypeTag::Bool,
            NodeKind::Str(_) => TypeTag::Str,
            NodeKind::Tuple(_) => TypeTag::Tuple,
            NodeKind::List(_) => TypeTag::List,
            NodeKind::RuleValue(_) => TypeTag::RuleClosure,
            _ => TypeTag::Unknown,
        }
    }

    /// Borrows the [`NodeKind`] at `id`.
    #[inline]
    pub fn get(&self, id: NodeId) -> &NodeKind {
        &self.nodes[id.as_usize()]
    }

    /// Returns the cached [`TypeTag`] for `id` in O(1).
    #[inline]
    pub fn type_of(&self, id: NodeId) -> TypeTag {
        self.types[id.as_usize()]
    }

    /// Updates the cached [`TypeTag`] for `id`.
    #[inline]
    pub fn set_type(&mut self, id: NodeId, ty: TypeTag) {
        self.types[id.as_usize()] = ty;
    }

    /// Returns the source [`Span`] for `id`.
    #[inline]
    pub fn span_of(&self, id: NodeId) -> Span {
        self.spans[id.as_usize()]
    }

    /// Infers the [`TypeTag`] of `id` using cached tags and `externs`.
    pub fn infer_type(&self, id: NodeId, externs: &ExternTable) -> TypeTag {
        let cached = self.types[id.as_usize()];
        if cached != TypeTag::Unknown {
            return cached;
        }
        match &self.nodes[id.as_usize()] {
            NodeKind::Int(_) => TypeTag::Int,
            NodeKind::Uint(_) => TypeTag::Uint,
            NodeKind::Double(_) => TypeTag::Double,
            NodeKind::Bool(_) => TypeTag::Bool,
            NodeKind::Str(_) => TypeTag::Str,
            NodeKind::Tuple(_) => TypeTag::Tuple,
            NodeKind::List(_) => TypeTag::List,
            NodeKind::RuleValue(_) => TypeTag::RuleClosure,
            NodeKind::Var { .. } => TypeTag::Unknown,
            NodeKind::Apply {
                head,
                is_extern,
                args,
            } => {
                let arg_types: Vec<TypeTag> = args
                    .iter()
                    .map(|&a| self.infer_type(a, externs))
                    .collect();
                externs.infer_ret_type(*head, *is_extern, &arg_types)
            }
            NodeKind::LetBind { body, .. } => self.infer_type(*body, externs),
            NodeKind::Index { target, index } => match self.get(*target) {
                NodeKind::Tuple(elems) | NodeKind::List(elems) => elems
                    .get(*index as usize)
                    .map(|&e| self.infer_type(e, externs))
                    .unwrap_or(TypeTag::Unknown),
                _ => TypeTag::Unknown,
            },
            NodeKind::Quote(_) => TypeTag::Unknown,
            NodeKind::ForceReduce { expr, .. } => self.infer_type(*expr, externs),
        }
    }

    /// Recomputes and caches the inferred [`TypeTag`] for `id`.
    pub fn refresh_type(&mut self, id: NodeId, externs: &ExternTable) -> TypeTag {
        let ty = self.infer_type(id, externs);
        self.types[id.as_usize()] = ty;
        ty
    }

    /// Structural equality check between two AST subtrees.
    pub fn nodes_equal(&self, a: NodeId, b: NodeId) -> bool {
        if a == b {
            return true;
        }
        match (self.get(a), self.get(b)) {
            (NodeKind::Int(x), NodeKind::Int(y)) => x == y,
            (NodeKind::Uint(x), NodeKind::Uint(y)) => x == y,
            (NodeKind::Double(x), NodeKind::Double(y)) => x.to_bits() == y.to_bits(),
            (NodeKind::Bool(x), NodeKind::Bool(y)) => x == y,
            (NodeKind::Str(x), NodeKind::Str(y)) => x == y,
            (
                NodeKind::Var {
                    name: n1,
                    binder: b1,
                },
                NodeKind::Var {
                    name: n2,
                    binder: b2,
                },
            ) => n1 == n2 && b1 == b2,
            (NodeKind::Tuple(xs), NodeKind::Tuple(ys))
            | (NodeKind::List(xs), NodeKind::List(ys)) => {
                xs.len() == ys.len()
                    && xs
                        .iter()
                        .zip(ys.iter())
                        .all(|(&x, &y)| self.nodes_equal(x, y))
            }
            (
                NodeKind::Apply {
                    head: h1,
                    is_extern: e1,
                    args: a1,
                },
                NodeKind::Apply {
                    head: h2,
                    is_extern: e2,
                    args: a2,
                },
            ) => {
                h1 == h2
                    && e1 == e2
                    && a1.len() == a2.len()
                    && a1
                        .iter()
                        .zip(a2.iter())
                        .all(|(&x, &y)| self.nodes_equal(x, y))
            }
            (
                NodeKind::LetBind {
                    init: i1,
                    result_var: r1,
                    injections: inj1,
                    body: bd1,
                },
                NodeKind::LetBind {
                    init: i2,
                    result_var: r2,
                    injections: inj2,
                    body: bd2,
                },
            ) => {
                r1 == r2
                    && self.nodes_equal(*i1, *i2)
                    && self.nodes_equal(*bd1, *bd2)
                    && inj1.len() == inj2.len()
                    && inj1
                        .iter()
                        .zip(inj2.iter())
                        .all(|((s1, id1, e1), (s2, id2, e2))| {
                            s1 == s2 && id1 == id2 && self.nodes_equal(*e1, *e2)
                        })
            }
            (
                NodeKind::Index {
                    target: t1,
                    index: idx1,
                },
                NodeKind::Index {
                    target: t2,
                    index: idx2,
                },
            ) => idx1 == idx2 && self.nodes_equal(*t1, *t2),
            (NodeKind::Quote(x), NodeKind::Quote(y)) => self.nodes_equal(*x, *y),
            (
                NodeKind::ForceReduce {
                    target_pass: p1,
                    expr: e1,
                },
                NodeKind::ForceReduce {
                    target_pass: p2,
                    expr: e2,
                },
            ) => p1 == p2 && self.nodes_equal(*e1, *e2),
            (NodeKind::RuleValue(x), NodeKind::RuleValue(y)) => x == y,
            _ => false,
        }
    }

    /// Rewrites unbound `Var { name, binder: None }` occurrences in `root` to attach
    /// hygienic `binder_id`s from `bindings`, respecting inner `LetBind` shadowing.
    pub fn bind_free_vars(
        &mut self,
        root: NodeId,
        bindings: &[(SymbolId, u32)],
        externs: &ExternTable,
    ) -> NodeId {
        if bindings.is_empty() {
            return root;
        }
        let span = self.span_of(root);
        let kind_cloned = self.get(root).clone();
        match kind_cloned {
            NodeKind::Var { name, binder: None } => {
                if let Some(&(_, binder_id)) = bindings.iter().rev().find(|&&(s, _)| s == name) {
                    self.alloc_inferred(
                        NodeKind::Var {
                            name,
                            binder: Some(binder_id),
                        },
                        span,
                        externs,
                    )
                } else {
                    root
                }
            }
            NodeKind::Tuple(elems) => {
                let mut changed = false;
                let mut new_elems = Vec::with_capacity(elems.len());
                for e in elems {
                    let ne = self.bind_free_vars(e, bindings, externs);
                    changed |= ne != e;
                    new_elems.push(ne);
                }
                if changed {
                    self.alloc_inferred(NodeKind::Tuple(new_elems), span, externs)
                } else {
                    root
                }
            }
            NodeKind::List(elems) => {
                let mut changed = false;
                let mut new_elems = Vec::with_capacity(elems.len());
                for e in elems {
                    let ne = self.bind_free_vars(e, bindings, externs);
                    changed |= ne != e;
                    new_elems.push(ne);
                }
                if changed {
                    self.alloc_inferred(NodeKind::List(new_elems), span, externs)
                } else {
                    root
                }
            }
            NodeKind::Apply {
                head,
                is_extern,
                args,
            } => {
                let mut changed = false;
                let mut new_args = Vec::with_capacity(args.len());
                for a in args {
                    let na = self.bind_free_vars(a, bindings, externs);
                    changed |= na != a;
                    new_args.push(na);
                }
                if changed {
                    self.alloc_inferred(
                        NodeKind::Apply {
                            head,
                            is_extern,
                            args: new_args,
                        },
                        span,
                        externs,
                    )
                } else {
                    root
                }
            }
            NodeKind::LetBind {
                init,
                result_var,
                injections,
                body,
            } => {
                let new_init = self.bind_free_vars(init, bindings, externs);
                let mut changed = new_init != init;
                // Filter out result_var for injection RHS expressions.
                let rhs_bindings: Vec<(SymbolId, u32)> = bindings
                    .iter()
                    .copied()
                    .filter(|&(s, _)| s != result_var)
                    .collect();
                let mut new_injections = Vec::with_capacity(injections.len());
                for (inj_name, bid, rhs) in &injections {
                    let new_rhs = self.bind_free_vars(*rhs, &rhs_bindings, externs);
                    changed |= new_rhs != *rhs;
                    new_injections.push((*inj_name, *bid, new_rhs));
                }
                // Filter out names shadowed by result_var or inner injections for body.
                let body_bindings: Vec<(SymbolId, u32)> = rhs_bindings
                    .into_iter()
                    .filter(|&(s, _)| !injections.iter().any(|(inj_name, _, _)| *inj_name == s))
                    .collect();
                let new_body = self.bind_free_vars(body, &body_bindings, externs);
                changed |= new_body != body;
                if changed {
                    self.alloc_inferred(
                        NodeKind::LetBind {
                            init: new_init,
                            result_var,
                            injections: new_injections,
                            body: new_body,
                        },
                        span,
                        externs,
                    )
                } else {
                    root
                }
            }
            NodeKind::Index { target, index } => {
                let new_target = self.bind_free_vars(target, bindings, externs);
                if new_target != target {
                    self.alloc_inferred(
                        NodeKind::Index {
                            target: new_target,
                            index,
                        },
                        span,
                        externs,
                    )
                } else {
                    root
                }
            }
            NodeKind::Quote(inner) => {
                let new_inner = self.bind_free_vars(inner, bindings, externs);
                if new_inner != inner {
                    self.alloc_inferred(NodeKind::Quote(new_inner), span, externs)
                } else {
                    root
                }
            }
            NodeKind::ForceReduce { target_pass, expr } => {
                let new_expr = self.bind_free_vars(expr, bindings, externs);
                if new_expr != expr {
                    self.alloc_inferred(
                        NodeKind::ForceReduce {
                            target_pass,
                            expr: new_expr,
                        },
                        span,
                        externs,
                    )
                } else {
                    root
                }
            }
            _ => root,
        }
    }

    /// Formats a subtree into human-readable REDUCE AST notation.
    pub fn pretty_print(&self, id: NodeId, interner: &Interner) -> String {
        let mut out = String::new();
        self.pretty_print_into(id, interner, &mut out);
        out
    }

    fn pretty_print_into(&self, id: NodeId, interner: &Interner, out: &mut String) {
        use std::fmt::Write;
        match self.get(id) {
            NodeKind::Int(v) => {
                let _ = write!(out, "{v}");
            }
            NodeKind::Uint(v) => {
                let _ = write!(out, "{v}u");
            }
            NodeKind::Double(v) => {
                out.push_str(&format_double(*v));
            }
            NodeKind::Bool(b) => {
                let _ = write!(out, "{b}");
            }
            NodeKind::Str(s) => {
                let _ = write!(out, "{:?}", interner.resolve(*s));
            }
            NodeKind::Var { name, .. } => {
                out.push_str(interner.resolve(*name));
            }
            NodeKind::Tuple(elems) => {
                out.push('(');
                for (i, &e) in elems.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.pretty_print_into(e, interner, out);
                }
                if elems.len() == 1 {
                    out.push(',');
                }
                out.push(')');
            }
            NodeKind::List(elems) => {
                out.push('[');
                for (i, &e) in elems.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.pretty_print_into(e, interner, out);
                }
                out.push(']');
            }
            NodeKind::Apply {
                head,
                is_extern,
                args,
            } => {
                if *is_extern {
                    out.push('#');
                }
                out.push_str(interner.resolve(*head));
                out.push('(');
                for (i, &a) in args.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.pretty_print_into(a, interner, out);
                }
                out.push(')');
            }
            NodeKind::LetBind {
                init,
                result_var,
                injections,
                body,
            } => {
                self.pretty_print_into(*init, interner, out);
                let _ = write!(out, " as {} let (", interner.resolve(*result_var));
                for (i, (inj_name, _bid, rhs)) in injections.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(interner.resolve(*inj_name));
                    out.push_str(" = ");
                    self.pretty_print_into(*rhs, interner, out);
                }
                out.push_str(") in ");
                self.pretty_print_into(*body, interner, out);
            }
            NodeKind::Index { target, index } => {
                self.pretty_print_into(*target, interner, out);
                let _ = write!(out, "[{index}]");
            }
            NodeKind::Quote(inner) => {
                out.push('\'');
                self.pretty_print_into(*inner, interner, out);
            }
            NodeKind::ForceReduce { target_pass, expr } => {
                out.push_str("reduce!(");
                if let Some(pass) = target_pass {
                    let _ = write!(out, "@{}, ", interner.resolve(*pass));
                }
                self.pretty_print_into(*expr, interner, out);
                out.push(')');
            }
            NodeKind::RuleValue(rule_id) => {
                let _ = write!(out, "<rule#{rule_id}>");
            }
        }
    }

    /// Exports a subtree into the JSON-serializable [`AstView`] contract used by
    /// `reduce-wasm` and the browser AST Evolution Theatre.
    pub fn to_ast_view(&self, id: NodeId, interner: &Interner) -> AstView {
        let type_tag = self.type_of(id).display_name(interner);
        match self.get(id) {
            NodeKind::Int(v) => AstView {
                id: id.as_u32(),
                kind: "Int".to_owned(),
                label: v.to_string(),
                type_tag,
                is_extern: false,
                binder_id: None,
                children: Vec::new(),
            },
            NodeKind::Uint(v) => AstView {
                id: id.as_u32(),
                kind: "Uint".to_owned(),
                label: format!("{v}u"),
                type_tag,
                is_extern: false,
                binder_id: None,
                children: Vec::new(),
            },
            NodeKind::Double(v) => AstView {
                id: id.as_u32(),
                kind: "Double".to_owned(),
                label: format_double(*v),
                type_tag,
                is_extern: false,
                binder_id: None,
                children: Vec::new(),
            },
            NodeKind::Bool(b) => AstView {
                id: id.as_u32(),
                kind: "Bool".to_owned(),
                label: b.to_string(),
                type_tag,
                is_extern: false,
                binder_id: None,
                children: Vec::new(),
            },
            NodeKind::Str(s) => AstView {
                id: id.as_u32(),
                kind: "Str".to_owned(),
                label: format!("{:?}", interner.resolve(*s)),
                type_tag,
                is_extern: false,
                binder_id: None,
                children: Vec::new(),
            },
            NodeKind::Var { name, binder } => AstView {
                id: id.as_u32(),
                kind: "Var".to_owned(),
                label: interner.resolve(*name).to_owned(),
                type_tag,
                is_extern: false,
                binder_id: *binder,
                children: Vec::new(),
            },
            NodeKind::Tuple(elems) => AstView {
                id: id.as_u32(),
                kind: "Tuple".to_owned(),
                label: format!("Tuple({})", elems.len()),
                type_tag,
                is_extern: false,
                binder_id: None,
                children: elems
                    .iter()
                    .map(|&e| self.to_ast_view(e, interner))
                    .collect(),
            },
            NodeKind::List(elems) => AstView {
                id: id.as_u32(),
                kind: "List".to_owned(),
                label: format!("List({})", elems.len()),
                type_tag,
                is_extern: false,
                binder_id: None,
                children: elems
                    .iter()
                    .map(|&e| self.to_ast_view(e, interner))
                    .collect(),
            },
            NodeKind::Apply {
                head,
                is_extern,
                args,
            } => AstView {
                id: id.as_u32(),
                kind: "Apply".to_owned(),
                label: interner.resolve(*head).to_owned(),
                type_tag,
                is_extern: *is_extern,
                binder_id: None,
                children: args
                    .iter()
                    .map(|&a| self.to_ast_view(a, interner))
                    .collect(),
            },
            NodeKind::LetBind {
                init,
                result_var,
                injections,
                body,
            } => {
                let inj_names: Vec<&str> = injections
                    .iter()
                    .map(|(s, _, _)| interner.resolve(*s))
                    .collect();
                let mut children = Vec::with_capacity(injections.len() + 2);
                children.push(self.to_ast_view(*init, interner));
                for &(inj_name, bid, rhs) in injections {
                    children.push(AstView {
                        id: rhs.as_u32(),
                        kind: "Inject".to_owned(),
                        label: format!("{} =", interner.resolve(inj_name)),
                        type_tag: self.type_of(rhs).display_name(interner),
                        is_extern: false,
                        binder_id: Some(bid),
                        children: vec![self.to_ast_view(rhs, interner)],
                    });
                }
                children.push(self.to_ast_view(*body, interner));
                AstView {
                    id: id.as_u32(),
                    kind: "LetBind".to_owned(),
                    label: format!(
                        "as {} let ({})",
                        interner.resolve(*result_var),
                        inj_names.join(", ")
                    ),
                    type_tag,
                    is_extern: false,
                    binder_id: None,
                    children,
                }
            }
            NodeKind::Index { target, index } => AstView {
                id: id.as_u32(),
                kind: "Index".to_owned(),
                label: format!("[{index}]"),
                type_tag,
                is_extern: false,
                binder_id: None,
                children: vec![self.to_ast_view(*target, interner)],
            },
            NodeKind::Quote(inner) => AstView {
                id: id.as_u32(),
                kind: "Quote".to_owned(),
                label: "'quote".to_owned(),
                type_tag,
                is_extern: false,
                binder_id: None,
                children: vec![self.to_ast_view(*inner, interner)],
            },
            NodeKind::ForceReduce { target_pass, expr } => {
                let label = match target_pass {
                    Some(p) => format!("reduce!(@{})", interner.resolve(*p)),
                    None => "reduce!".to_owned(),
                };
                AstView {
                    id: id.as_u32(),
                    kind: "ForceReduce".to_owned(),
                    label,
                    type_tag,
                    is_extern: false,
                    binder_id: None,
                    children: vec![self.to_ast_view(*expr, interner)],
                }
            }
            NodeKind::RuleValue(rule_id) => AstView {
                id: id.as_u32(),
                kind: "RuleValue".to_owned(),
                label: format!("rule#{rule_id}"),
                type_tag,
                is_extern: false,
                binder_id: None,
                children: Vec::new(),
            },
        }
    }
}

/// Formats an `f64` ensuring integer-valued floats retain `.0` (e.g. `3.0`).
pub(crate) fn format_double(v: f64) -> String {
    if v.is_finite() && v.fract() == 0.0 {
        format!("{v:.1}")
    } else {
        format!("{v}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intern::sym;
    use crate::rule_ir::ExternSig;

    #[test]
    fn arena_type_inference_nested_iadd() {
        let interner = Interner::new();
        let mut externs = ExternTable::new();
        externs.register(ExternSig {
            name: sym::IADD,
            is_hash: false,
            param_types: vec![TypeTag::Int, TypeTag::Int],
            ret_type: TypeTag::Int,
        });

        let mut arena = Arena::new();
        let n1 = arena.alloc_inferred(NodeKind::Int(1), Span::synthetic(), &externs);
        let n2 = arena.alloc_inferred(NodeKind::Int(2), Span::synthetic(), &externs);
        let n3 = arena.alloc_inferred(NodeKind::Int(3), Span::synthetic(), &externs);
        let inner = arena.alloc_inferred(
            NodeKind::Apply {
                head: sym::IADD,
                is_extern: false,
                args: vec![n2, n3],
            },
            Span::synthetic(),
            &externs,
        );
        let outer = arena.alloc_inferred(
            NodeKind::Apply {
                head: sym::IADD,
                is_extern: false,
                args: vec![n1, inner],
            },
            Span::synthetic(),
            &externs,
        );

        assert_eq!(arena.type_of(inner), TypeTag::Int);
        assert_eq!(arena.type_of(outer), TypeTag::Int);
        assert_eq!(arena.pretty_print(outer, &interner), "iadd(1, iadd(2, 3))");

        let view = arena.to_ast_view(outer, &interner);
        assert_eq!(view.kind, "Apply");
        assert_eq!(view.label, "iadd");
        assert_eq!(view.type_tag, "Int");
        assert!(!view.is_extern);
        assert_eq!(view.children.len(), 2);
        assert_eq!(view.children[1].label, "iadd");
    }

    #[test]
    fn arena_nodes_equal_and_pretty_tuple_singleton() {
        let interner = Interner::new();
        let mut arena = Arena::new();
        let a = arena.alloc(NodeKind::Int(2), Span::synthetic());
        let b = arena.alloc(NodeKind::Int(2), Span::synthetic());
        let c = arena.alloc(NodeKind::Int(3), Span::synthetic());
        let t1 = arena.alloc(NodeKind::Tuple(vec![a]), Span::synthetic());
        let t2 = arena.alloc(NodeKind::Tuple(vec![b]), Span::synthetic());
        let t3 = arena.alloc(NodeKind::Tuple(vec![a, c]), Span::synthetic());

        assert!(arena.nodes_equal(t1, t2));
        assert!(!arena.nodes_equal(t1, t3));
        assert_eq!(arena.pretty_print(t1, &interner), "(2,)");
        assert_eq!(arena.pretty_print(t3, &interner), "(2, 3)");
    }

    #[test]
    fn arena_bind_free_vars_respects_shadowing() {
        let mut interner = Interner::new();
        let externs = ExternTable::new();
        let a_sym = interner.intern("a");
        let b_sym = interner.intern("b");
        let t_sym = interner.intern("t");

        let mut arena = Arena::new();
        let free_a = arena.alloc(
            NodeKind::Var {
                name: a_sym,
                binder: None,
            },
            Span::synthetic(),
        );
        let free_b = arena.alloc(
            NodeKind::Var {
                name: b_sym,
                binder: None,
            },
            Span::synthetic(),
        );
        // Inner LetBind rebinds `a`, so outer binder for `a` must NOT capture inner `a`.
        let inner_t = arena.alloc(
            NodeKind::Var {
                name: t_sym,
                binder: None,
            },
            Span::synthetic(),
        );
        let idx0 = arena.alloc(
            NodeKind::Index {
                target: inner_t,
                index: 0,
            },
            Span::synthetic(),
        );
        let inner_bid = arena.fresh_binder();
        let inner_body = arena.alloc(
            NodeKind::Apply {
                head: sym::ADD,
                is_extern: false,
                args: vec![free_a, free_b],
            },
            Span::synthetic(),
        );
        let inner_let = arena.alloc(
            NodeKind::LetBind {
                init: free_b,
                result_var: t_sym,
                injections: vec![(a_sym, inner_bid, idx0)],
                body: inner_body,
            },
            Span::synthetic(),
        );
        let outer_expr = arena.alloc(
            NodeKind::Apply {
                head: sym::ADD,
                is_extern: false,
                args: vec![free_a, inner_let],
            },
            Span::synthetic(),
        );

        let outer_a_bid = arena.fresh_binder();
        let outer_b_bid = arena.fresh_binder();
        let bound = arena.bind_free_vars(
            outer_expr,
            &[(a_sym, outer_a_bid), (b_sym, outer_b_bid)],
            &externs,
        );

        // Outer `a` should have outer_a_bid.
        let NodeKind::Apply { args, .. } = arena.get(bound) else {
            panic!("expected Apply");
        };
        assert!(matches!(
            arena.get(args[0]),
            NodeKind::Var { name, binder: Some(bid) } if *name == a_sym && *bid == outer_a_bid
        ));
        // Inside inner_let: init (`b`) gets outer_b_bid; inner body's `a` stays unbound by outer,
        // while inner body's `b` gets outer_b_bid.
        let NodeKind::LetBind { init, body, .. } = arena.get(args[1]) else {
            panic!("expected LetBind");
        };
        assert!(matches!(
            arena.get(*init),
            NodeKind::Var { name, binder: Some(bid) } if *name == b_sym && *bid == outer_b_bid
        ));
        let NodeKind::Apply {
            args: inner_args, ..
        } = arena.get(*body)
        else {
            panic!("expected inner Apply");
        };
        assert!(matches!(
            arena.get(inner_args[0]),
            NodeKind::Var { name, binder: None } if *name == a_sym
        ));
        assert!(matches!(
            arena.get(inner_args[1]),
            NodeKind::Var { name, binder: Some(bid) } if *name == b_sym && *bid == outer_b_bid
        ));
    }
}
