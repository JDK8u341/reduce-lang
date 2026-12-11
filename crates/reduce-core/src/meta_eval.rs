//! Compile-time meta-expression and `where` guard evaluator.
//!
//! Evaluates predicates (`isInt`, `isUint`, `isDouble`, `isBool`, `isStr`,
//! `isIter`, `isTuple`, `isList`, `isAtom`), collection operations (`Len`,
//! `head`, `tail`, `++`, `t[i]`), arithmetic, comparisons, boolean logic
//! (short-circuiting `&&` / `||`), and `otherwise` against an [`Arena`] and
//! [`ExternTable`].

use std::collections::HashMap;
use std::fmt;

use crate::ast::{Arena, NodeId, NodeKind, Span, TypeTag, format_double};
use crate::intern::{Interner, SymbolId, sym};
use crate::rule_ir::{BinOp, ExternTable, GuardExpr, MetaExpr, UnaryOp};

/// Variable environment mapping pattern variable [`SymbolId`]s to matched [`NodeId`]s.
pub type MetaEnv = HashMap<SymbolId, NodeId>;

/// Runtime value produced by compile-time [`eval_meta`].
#[derive(Clone, Debug, PartialEq)]
pub enum MetaValue {
    Bool(bool),
    Int(i64),
    Uint(u64),
    Double(f64),
    Str(SymbolId),
    Node(NodeId),
}

/// Error raised while evaluating a compile-time meta-expression or guard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetaError {
    pub message: String,
}

impl MetaError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
        }
    }
}

impl fmt::Display for MetaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MetaError {}

impl MetaValue {
    /// Materializes this [`MetaValue`] as an AST [`NodeId`] inside `arena`.
    pub fn into_node(
        self,
        arena: &mut Arena,
        span: Span,
        externs: &ExternTable,
    ) -> NodeId {
        match self {
            MetaValue::Node(id) => id,
            MetaValue::Bool(b) => arena.alloc_inferred(NodeKind::Bool(b), span, externs),
            MetaValue::Int(i) => arena.alloc_inferred(NodeKind::Int(i), span, externs),
            MetaValue::Uint(u) => arena.alloc_inferred(NodeKind::Uint(u), span, externs),
            MetaValue::Double(d) => arena.alloc_inferred(NodeKind::Double(d), span, externs),
            MetaValue::Str(s) => arena.alloc_inferred(NodeKind::Str(s), span, externs),
        }
    }

    /// Extracts a `bool` from either a direct `MetaValue::Bool` or a `NodeKind::Bool` node.
    pub fn as_bool(&self, arena: &Arena) -> Result<bool, MetaError> {
        match self {
            MetaValue::Bool(b) => Ok(*b),
            MetaValue::Node(id) => match arena.get(*id) {
                NodeKind::Bool(b) => Ok(*b),
                other => Err(MetaError::new(format!(
                    "expected Bool value in meta expression, got {other:?}"
                ))),
            },
            other => Err(MetaError::new(format!(
                "expected Bool value in meta expression, got {other:?}"
            ))),
        }
    }

    /// Extracts an `i64` from either a direct `MetaValue::Int` or a `NodeKind::Int` node.
    pub fn as_i64(&self, arena: &Arena) -> Result<i64, MetaError> {
        match self {
            MetaValue::Int(v) => Ok(*v),
            MetaValue::Node(id) => match arena.get(*id) {
                NodeKind::Int(v) => Ok(*v),
                other => Err(MetaError::new(format!(
                    "expected Int value in meta expression, got {other:?}"
                ))),
            },
            other => Err(MetaError::new(format!(
                "expected Int value in meta expression, got {other:?}"
            ))),
        }
    }

    /// Normalizes a `MetaValue::Node` pointing to a primitive literal into its unboxed variant.
    fn unbox_primitive(&self, arena: &Arena) -> MetaValue {
        match self {
            MetaValue::Node(id) => match arena.get(*id) {
                NodeKind::Int(v) => MetaValue::Int(*v),
                NodeKind::Uint(v) => MetaValue::Uint(*v),
                NodeKind::Double(v) => MetaValue::Double(*v),
                NodeKind::Bool(v) => MetaValue::Bool(*v),
                NodeKind::Str(s) => MetaValue::Str(*s),
                _ => self.clone(),
            },
            other => other.clone(),
        }
    }

    fn type_tag(&self, arena: &Arena, externs: &ExternTable) -> TypeTag {
        match self {
            MetaValue::Bool(_) => TypeTag::Bool,
            MetaValue::Int(_) => TypeTag::Int,
            MetaValue::Uint(_) => TypeTag::Uint,
            MetaValue::Double(_) => TypeTag::Double,
            MetaValue::Str(_) => TypeTag::Str,
            MetaValue::Node(id) => arena.infer_type(*id, externs),
        }
    }
}

/// Evaluates a compile-time [`MetaExpr`] under `env`.
pub fn eval_meta(
    expr: &MetaExpr,
    env: &MetaEnv,
    arena: &mut Arena,
    interner: &mut Interner,
    externs: &ExternTable,
) -> Result<MetaValue, MetaError> {
    match expr {
        MetaExpr::Var(sym_id) => env
            .get(sym_id)
            .copied()
            .map(MetaValue::Node)
            .ok_or_else(|| {
                MetaError::new(format!(
                    "unbound meta variable '{}'",
                    interner.resolve(*sym_id)
                ))
            }),
        MetaExpr::Int(v) => Ok(MetaValue::Int(*v)),
        MetaExpr::Uint(v) => Ok(MetaValue::Uint(*v)),
        MetaExpr::Double(v) => Ok(MetaValue::Double(*v)),
        MetaExpr::Bool(v) => Ok(MetaValue::Bool(*v)),
        MetaExpr::Str(s) => Ok(MetaValue::Str(*s)),
        MetaExpr::Otherwise => Ok(MetaValue::Bool(true)),
        MetaExpr::UnaryOp(op, inner) => {
            let val = eval_meta(inner, env, arena, interner, externs)?;
            match op {
                UnaryOp::Not => Ok(MetaValue::Bool(!val.as_bool(arena)?)),
                UnaryOp::Neg => match val.unbox_primitive(arena) {
                    MetaValue::Int(i) => i
                        .checked_neg()
                        .map(MetaValue::Int)
                        .ok_or_else(|| MetaError::new("integer overflow in unary negation")),
                    MetaValue::Double(d) => Ok(MetaValue::Double(-d)),
                    other => Err(MetaError::new(format!(
                        "unary '-' expects Int or Double, got {other:?}"
                    ))),
                },
            }
        }
        MetaExpr::BinOp(BinOp::And, lhs, rhs) => {
            let l = eval_meta(lhs, env, arena, interner, externs)?.as_bool(arena)?;
            if !l {
                return Ok(MetaValue::Bool(false));
            }
            let r = eval_meta(rhs, env, arena, interner, externs)?.as_bool(arena)?;
            Ok(MetaValue::Bool(r))
        }
        MetaExpr::BinOp(BinOp::Or, lhs, rhs) => {
            let l = eval_meta(lhs, env, arena, interner, externs)?.as_bool(arena)?;
            if l {
                return Ok(MetaValue::Bool(true));
            }
            let r = eval_meta(rhs, env, arena, interner, externs)?.as_bool(arena)?;
            Ok(MetaValue::Bool(r))
        }
        MetaExpr::BinOp(BinOp::Concat, lhs, rhs) => {
            let lv = eval_meta(lhs, env, arena, interner, externs)?;
            let rv = eval_meta(rhs, env, arena, interner, externs)?;
            eval_concat(lv, rv, arena, interner, externs)
        }
        MetaExpr::BinOp(op, lhs, rhs) => {
            let lv = eval_meta(lhs, env, arena, interner, externs)?;
            let rv = eval_meta(rhs, env, arena, interner, externs)?;
            eval_binop(*op, lv, rv, arena)
        }
        MetaExpr::Index(target, index) => {
            let tv = eval_meta(target, env, arena, interner, externs)?;
            let MetaValue::Node(id) = tv else {
                return Err(MetaError::new(format!(
                    "cannot index into non-collection value {tv:?}"
                )));
            };
            match arena.get(id) {
                NodeKind::Tuple(elems) | NodeKind::List(elems) => elems
                    .get(*index as usize)
                    .copied()
                    .map(MetaValue::Node)
                    .ok_or_else(|| {
                        MetaError::new(format!(
                            "index {index} out of bounds for collection of length {}",
                            elems.len()
                        ))
                    }),
                other => Err(MetaError::new(format!(
                    "cannot index into non-collection AST node {other:?}"
                ))),
            }
        }
        MetaExpr::Call(func, args) => eval_call(*func, args, env, arena, interner, externs),
    }
}

/// Evaluates a `where` [`GuardExpr`], returning `(passed, formatted_trace)`.
///
/// Example trace string: `"Len(b) > 1 => true"` or `"isInt(a) && isInt(b) => false"`.
pub fn eval_guard(
    guard: &GuardExpr,
    env: &MetaEnv,
    arena: &mut Arena,
    interner: &mut Interner,
    externs: &ExternTable,
) -> Result<(bool, String), MetaError> {
    let expr_str = format_meta_expr(guard, interner);
    let val = eval_meta(guard, env, arena, interner, externs)?;
    let passed = val.as_bool(arena)?;
    Ok((passed, format!("{expr_str} => {passed}")))
}

/// Formats a [`MetaExpr`] cleanly for trace and diagnostic output.
pub fn format_meta_expr(expr: &MetaExpr, interner: &Interner) -> String {
    match expr {
        MetaExpr::Var(s) => interner.resolve(*s).to_owned(),
        MetaExpr::Int(v) => v.to_string(),
        MetaExpr::Uint(v) => format!("{v}u"),
        MetaExpr::Double(v) => format_double(*v),
        MetaExpr::Bool(b) => b.to_string(),
        MetaExpr::Str(s) => format!("{:?}", interner.resolve(*s)),
        MetaExpr::Otherwise => "otherwise".to_owned(),
        MetaExpr::Call(func, args) => {
            let rendered: Vec<String> = args
                .iter()
                .map(|a| format_meta_expr(a, interner))
                .collect();
            format!("{}({})", interner.resolve(*func), rendered.join(", "))
        }
        MetaExpr::BinOp(op, lhs, rhs) => {
            format!(
                "{} {} {}",
                format_meta_expr(lhs, interner),
                op.as_str(),
                format_meta_expr(rhs, interner)
            )
        }
        MetaExpr::UnaryOp(op, inner) => {
            format!("{}{}", op.as_str(), format_meta_expr(inner, interner))
        }
        MetaExpr::Index(target, idx) => {
            format!("{}[{idx}]", format_meta_expr(target, interner))
        }
    }
}

fn eval_call(
    func: SymbolId,
    args: &[MetaExpr],
    env: &MetaEnv,
    arena: &mut Arena,
    interner: &mut Interner,
    externs: &ExternTable,
) -> Result<MetaValue, MetaError> {
    let mut vals = Vec::with_capacity(args.len());
    for a in args {
        vals.push(eval_meta(a, env, arena, interner, externs)?);
    }

    let check_arity = |expected: usize, name: &str| -> Result<(), MetaError> {
        if vals.len() != expected {
            Err(MetaError::new(format!(
                "meta function '{name}' expects {expected} argument(s), got {}",
                vals.len()
            )))
        } else {
            Ok(())
        }
    };

    if func == sym::IS_INT {
        check_arity(1, "isInt")?;
        return Ok(MetaValue::Bool(
            vals[0].type_tag(arena, externs) == TypeTag::Int,
        ));
    }
    if func == sym::IS_UINT {
        check_arity(1, "isUint")?;
        return Ok(MetaValue::Bool(
            vals[0].type_tag(arena, externs) == TypeTag::Uint,
        ));
    }
    if func == sym::IS_DOUBLE {
        check_arity(1, "isDouble")?;
        return Ok(MetaValue::Bool(
            vals[0].type_tag(arena, externs) == TypeTag::Double,
        ));
    }
    if func == sym::IS_BOOL {
        check_arity(1, "isBool")?;
        return Ok(MetaValue::Bool(
            vals[0].type_tag(arena, externs) == TypeTag::Bool,
        ));
    }
    if func == sym::IS_STR {
        check_arity(1, "isStr")?;
        return Ok(MetaValue::Bool(
            vals[0].type_tag(arena, externs) == TypeTag::Str,
        ));
    }
    if func == sym::IS_TUPLE {
        check_arity(1, "isTuple")?;
        let ok = match &vals[0] {
            MetaValue::Node(id) => {
                matches!(arena.get(*id), NodeKind::Tuple(_))
                    || arena.infer_type(*id, externs) == TypeTag::Tuple
            }
            _ => false,
        };
        return Ok(MetaValue::Bool(ok));
    }
    if func == sym::IS_LIST {
        check_arity(1, "isList")?;
        let ok = match &vals[0] {
            MetaValue::Node(id) => {
                matches!(arena.get(*id), NodeKind::List(_))
                    || arena.infer_type(*id, externs) == TypeTag::List
            }
            _ => false,
        };
        return Ok(MetaValue::Bool(ok));
    }
    if func == sym::IS_ITER {
        check_arity(1, "isIter")?;
        let ok = match &vals[0] {
            MetaValue::Node(id) => {
                matches!(arena.get(*id), NodeKind::Tuple(_) | NodeKind::List(_))
                    || arena.infer_type(*id, externs).is_iter()
            }
            _ => false,
        };
        return Ok(MetaValue::Bool(ok));
    }
    if func == sym::IS_ATOM {
        check_arity(1, "isAtom")?;
        let ok = match &vals[0] {
            MetaValue::Node(id) => matches!(
                arena.get(*id),
                NodeKind::Int(_)
                    | NodeKind::Uint(_)
                    | NodeKind::Double(_)
                    | NodeKind::Bool(_)
                    | NodeKind::Str(_)
                    | NodeKind::Var { .. }
            ),
            _ => true,
        };
        return Ok(MetaValue::Bool(ok));
    }
    if func == sym::LEN || func == sym::LEN_LOWER {
        check_arity(1, "Len")?;
        return match &vals[0] {
            MetaValue::Str(s) => Ok(MetaValue::Int(interner.resolve(*s).chars().count() as i64)),
            MetaValue::Node(id) => match arena.get(*id) {
                NodeKind::Tuple(es) | NodeKind::List(es) => Ok(MetaValue::Int(es.len() as i64)),
                NodeKind::Str(s) => {
                    Ok(MetaValue::Int(interner.resolve(*s).chars().count() as i64))
                }
                other => Err(MetaError::new(format!(
                    "Len() expects Tuple, List, or Str, got {other:?}"
                ))),
            },
            other => Err(MetaError::new(format!(
                "Len() expects Tuple, List, or Str, got {other:?}"
            ))),
        };
    }
    if func == sym::HEAD {
        check_arity(1, "head")?;
        return match &vals[0] {
            MetaValue::Node(id) => match arena.get(*id) {
                NodeKind::Tuple(es) | NodeKind::List(es) => es
                    .first()
                    .copied()
                    .map(MetaValue::Node)
                    .ok_or_else(|| MetaError::new("head() called on empty collection")),
                other => Err(MetaError::new(format!(
                    "head() expects Tuple or List, got {other:?}"
                ))),
            },
            other => Err(MetaError::new(format!(
                "head() expects Tuple or List, got {other:?}"
            ))),
        };
    }
    if func == sym::TAIL {
        check_arity(1, "tail")?;
        return match &vals[0] {
            MetaValue::Node(id) => {
                let span = arena.span_of(*id);
                let rest = match arena.get(*id) {
                    NodeKind::Tuple(es) => {
                        if es.is_empty() {
                            return Err(MetaError::new("tail() called on empty Tuple"));
                        }
                        NodeKind::Tuple(es[1..].to_vec())
                    }
                    NodeKind::List(es) => {
                        if es.is_empty() {
                            return Err(MetaError::new("tail() called on empty List"));
                        }
                        NodeKind::List(es[1..].to_vec())
                    }
                    other => {
                        return Err(MetaError::new(format!(
                            "tail() expects Tuple or List, got {other:?}"
                        )));
                    }
                };
                let new_id = arena.alloc_inferred(rest, span, externs);
                Ok(MetaValue::Node(new_id))
            }
            other => Err(MetaError::new(format!(
                "tail() expects Tuple or List, got {other:?}"
            ))),
        };
    }
    if func == sym::CONCAT {
        check_arity(2, "concat")?;
        let rv = vals.pop().unwrap();
        let lv = vals.pop().unwrap();
        return eval_concat(lv, rv, arena, interner, externs);
    }

    Err(MetaError::new(format!(
        "unknown compile-time meta function '{}'",
        interner.resolve(func)
    )))
}

fn eval_concat(
    lhs: MetaValue,
    rhs: MetaValue,
    arena: &mut Arena,
    interner: &mut Interner,
    externs: &ExternTable,
) -> Result<MetaValue, MetaError> {
    // Handle Str ++ Str cleanly.
    if let (MetaValue::Str(a), MetaValue::Str(b)) =
        (lhs.unbox_primitive(arena), rhs.unbox_primitive(arena))
    {
        let mut combined = String::from(interner.resolve(a));
        combined.push_str(interner.resolve(b));
        let sym_id = interner.intern(&combined);
        return Ok(MetaValue::Str(sym_id));
    }

    let l_node = lhs.into_node(arena, Span::synthetic(), externs);
    let r_node = rhs.into_node(arena, Span::synthetic(), externs);
    let span = arena.span_of(l_node).merge(arena.span_of(r_node));

    let l_kind = arena.get(l_node).clone();
    let r_kind = arena.get(r_node).clone();

    let combined = match (l_kind, r_kind) {
        (NodeKind::Tuple(mut a), NodeKind::Tuple(b))
        | (NodeKind::Tuple(mut a), NodeKind::List(b)) => {
            a.extend(b);
            NodeKind::Tuple(a)
        }
        (NodeKind::List(mut a), NodeKind::List(b))
        | (NodeKind::List(mut a), NodeKind::Tuple(b)) => {
            a.extend(b);
            NodeKind::List(a)
        }
        (_, NodeKind::Tuple(b)) => {
            let mut elems = Vec::with_capacity(b.len() + 1);
            elems.push(l_node);
            elems.extend(b);
            NodeKind::Tuple(elems)
        }
        (_, NodeKind::List(b)) => {
            let mut elems = Vec::with_capacity(b.len() + 1);
            elems.push(l_node);
            elems.extend(b);
            NodeKind::List(elems)
        }
        (NodeKind::Tuple(mut a), _) => {
            a.push(r_node);
            NodeKind::Tuple(a)
        }
        (NodeKind::List(mut a), _) => {
            a.push(r_node);
            NodeKind::List(a)
        }
        _ => NodeKind::Tuple(vec![l_node, r_node]),
    };

    Ok(MetaValue::Node(arena.alloc_inferred(combined, span, externs)))
}

fn eval_binop(
    op: BinOp,
    lhs: MetaValue,
    rhs: MetaValue,
    arena: &Arena,
) -> Result<MetaValue, MetaError> {
    if matches!(op, BinOp::Eq | BinOp::Ne) {
        let eq = values_equal(&lhs, &rhs, arena);
        return Ok(MetaValue::Bool(if op == BinOp::Eq { eq } else { !eq }));
    }

    let l = lhs.unbox_primitive(arena);
    let r = rhs.unbox_primitive(arena);

    match (l, r) {
        (MetaValue::Int(a), MetaValue::Int(b)) => match op {
            BinOp::Add => a
                .checked_add(b)
                .map(MetaValue::Int)
                .ok_or_else(|| MetaError::new("integer overflow in meta '+'")),
            BinOp::Sub => a
                .checked_sub(b)
                .map(MetaValue::Int)
                .ok_or_else(|| MetaError::new("integer overflow in meta '-'")),
            BinOp::Mul => a
                .checked_mul(b)
                .map(MetaValue::Int)
                .ok_or_else(|| MetaError::new("integer overflow in meta '*'")),
            BinOp::Div => {
                if b == 0 {
                    Err(MetaError::new("division by zero in meta '/'"))
                } else {
                    a.checked_div(b)
                        .map(MetaValue::Int)
                        .ok_or_else(|| MetaError::new("integer overflow in meta '/'"))
                }
            }
            BinOp::Mod => {
                if b == 0 {
                    Err(MetaError::new("modulo by zero in meta '%'"))
                } else {
                    a.checked_rem(b)
                        .map(MetaValue::Int)
                        .ok_or_else(|| MetaError::new("integer overflow in meta '%'"))
                }
            }
            BinOp::Lt => Ok(MetaValue::Bool(a < b)),
            BinOp::Le => Ok(MetaValue::Bool(a <= b)),
            BinOp::Gt => Ok(MetaValue::Bool(a > b)),
            BinOp::Ge => Ok(MetaValue::Bool(a >= b)),
            _ => unreachable!(),
        },
        (MetaValue::Uint(a), MetaValue::Uint(b)) => match op {
            BinOp::Add => a
                .checked_add(b)
                .map(MetaValue::Uint)
                .ok_or_else(|| MetaError::new("uint overflow in meta '+'")),
            BinOp::Sub => a
                .checked_sub(b)
                .map(MetaValue::Uint)
                .ok_or_else(|| MetaError::new("uint underflow in meta '-'")),
            BinOp::Mul => a
                .checked_mul(b)
                .map(MetaValue::Uint)
                .ok_or_else(|| MetaError::new("uint overflow in meta '*'")),
            BinOp::Div => {
                if b == 0 {
                    Err(MetaError::new("division by zero in meta '/'"))
                } else {
                    Ok(MetaValue::Uint(a / b))
                }
            }
            BinOp::Mod => {
                if b == 0 {
                    Err(MetaError::new("modulo by zero in meta '%'"))
                } else {
                    Ok(MetaValue::Uint(a % b))
                }
            }
            BinOp::Lt => Ok(MetaValue::Bool(a < b)),
            BinOp::Le => Ok(MetaValue::Bool(a <= b)),
            BinOp::Gt => Ok(MetaValue::Bool(a > b)),
            BinOp::Ge => Ok(MetaValue::Bool(a >= b)),
            _ => unreachable!(),
        },
        (MetaValue::Double(a), MetaValue::Double(b)) => match op {
            BinOp::Add => Ok(MetaValue::Double(a + b)),
            BinOp::Sub => Ok(MetaValue::Double(a - b)),
            BinOp::Mul => Ok(MetaValue::Double(a * b)),
            BinOp::Div => {
                if b == 0.0 {
                    Err(MetaError::new("division by zero in meta '/'"))
                } else {
                    Ok(MetaValue::Double(a / b))
                }
            }
            BinOp::Mod => {
                if b == 0.0 {
                    Err(MetaError::new("modulo by zero in meta '%'"))
                } else {
                    Ok(MetaValue::Double(a % b))
                }
            }
            BinOp::Lt => Ok(MetaValue::Bool(a < b)),
            BinOp::Le => Ok(MetaValue::Bool(a <= b)),
            BinOp::Gt => Ok(MetaValue::Bool(a > b)),
            BinOp::Ge => Ok(MetaValue::Bool(a >= b)),
            _ => unreachable!(),
        },
        (l_other, r_other) => Err(MetaError::new(format!(
            "incompatible operands for meta '{}': {:?} and {:?}",
            op.as_str(),
            l_other,
            r_other
        ))),
    }
}

fn values_equal(lhs: &MetaValue, rhs: &MetaValue, arena: &Arena) -> bool {
    match (lhs, rhs) {
        (MetaValue::Node(a), MetaValue::Node(b)) => arena.nodes_equal(*a, *b),
        _ => match (lhs.unbox_primitive(arena), rhs.unbox_primitive(arena)) {
            (MetaValue::Int(a), MetaValue::Int(b)) => a == b,
            (MetaValue::Uint(a), MetaValue::Uint(b)) => a == b,
            (MetaValue::Double(a), MetaValue::Double(b)) => a.to_bits() == b.to_bits(),
            (MetaValue::Bool(a), MetaValue::Bool(b)) => a == b,
            (MetaValue::Str(a), MetaValue::Str(b)) => a == b,
            (MetaValue::Node(a), MetaValue::Node(b)) => arena.nodes_equal(a, b),
            _ => false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule_ir::ExternSig;

    fn setup() -> (Interner, ExternTable, Arena) {
        let interner = Interner::new();
        let mut externs = ExternTable::new();
        externs.register(ExternSig {
            name: sym::IADD,
            is_hash: false,
            param_types: vec![TypeTag::Int, TypeTag::Int],
            ret_type: TypeTag::Int,
        });
        let arena = Arena::new();
        (interner, externs, arena)
    }

    #[test]
    fn guard_type_predicates_and_short_circuit() {
        let (mut interner, externs, mut arena) = setup();
        let a_sym = interner.intern("a");
        let b_sym = interner.intern("b");
        let x_sym = interner.intern("x");

        let n1 = arena.alloc_inferred(NodeKind::Int(1), Span::synthetic(), &externs);
        let n2 = arena.alloc_inferred(NodeKind::Int(2), Span::synthetic(), &externs);
        let n3 = arena.alloc_inferred(NodeKind::Int(3), Span::synthetic(), &externs);
        let nested_iadd = arena.alloc_inferred(
            NodeKind::Apply {
                head: sym::IADD,
                is_extern: false,
                args: vec![n2, n3],
            },
            Span::synthetic(),
            &externs,
        );

        let mut env = MetaEnv::new();
        env.insert(a_sym, n1);
        env.insert(b_sym, nested_iadd);
        env.insert(x_sym, n1);

        // isInt(a) && isInt(b) where b = iadd(2, 3) => true!
        let guard = GuardExpr::BinOp(
            BinOp::And,
            Box::new(MetaExpr::Call(sym::IS_INT, vec![MetaExpr::Var(a_sym)])),
            Box::new(MetaExpr::Call(sym::IS_INT, vec![MetaExpr::Var(b_sym)])),
        );
        let (ok, trace) = eval_guard(&guard, &env, &mut arena, &mut interner, &externs).unwrap();
        assert!(ok);
        assert_eq!(trace, "isInt(a) && isInt(b) => true");

        // Short-circuit: isIter(x) && Len(x) > 1 when x = Int(1) must NOT fail on Len(1)!
        let short_guard = GuardExpr::BinOp(
            BinOp::And,
            Box::new(MetaExpr::Call(sym::IS_ITER, vec![MetaExpr::Var(x_sym)])),
            Box::new(MetaExpr::BinOp(
                BinOp::Gt,
                Box::new(MetaExpr::Call(sym::LEN, vec![MetaExpr::Var(x_sym)])),
                Box::new(MetaExpr::Int(1)),
            )),
        );
        let (ok2, trace2) =
            eval_guard(&short_guard, &env, &mut arena, &mut interner, &externs).unwrap();
        assert!(!ok2);
        assert_eq!(trace2, "isIter(x) && Len(x) > 1 => false");
    }

    #[test]
    fn meta_collection_ops_head_tail_concat_index() {
        let (mut interner, externs, mut arena) = setup();
        let x_sym = interner.intern("x");
        let xs_sym = interner.intern("xs");

        let n1 = arena.alloc(NodeKind::Int(1), Span::synthetic());
        let n2 = arena.alloc(NodeKind::Int(2), Span::synthetic());
        let n3 = arena.alloc(NodeKind::Int(3), Span::synthetic());
        let tup = arena.alloc(NodeKind::Tuple(vec![n2, n3]), Span::synthetic());

        let mut env = MetaEnv::new();
        env.insert(x_sym, n1);
        env.insert(xs_sym, tup);

        // x ++ xs => (1, 2, 3)
        let concat_expr = MetaExpr::BinOp(
            BinOp::Concat,
            Box::new(MetaExpr::Var(x_sym)),
            Box::new(MetaExpr::Var(xs_sym)),
        );
        let xsd_val = eval_meta(&concat_expr, &env, &mut arena, &mut interner, &externs).unwrap();
        let xsd_node = xsd_val.into_node(&mut arena, Span::synthetic(), &externs);
        assert_eq!(arena.pretty_print(xsd_node, &interner), "(1, 2, 3)");

        let xsd_sym = interner.intern("xsd");
        env.insert(xsd_sym, xsd_node);

        // Len(xsd) == 3
        let len_expr = MetaExpr::Call(sym::LEN, vec![MetaExpr::Var(xsd_sym)]);
        assert_eq!(
            eval_meta(&len_expr, &env, &mut arena, &mut interner, &externs).unwrap(),
            MetaValue::Int(3)
        );

        // head(xsd) => 1
        let head_expr = MetaExpr::Call(sym::HEAD, vec![MetaExpr::Var(xsd_sym)]);
        let h_val = eval_meta(&head_expr, &env, &mut arena, &mut interner, &externs).unwrap();
        assert_eq!(h_val.as_i64(&arena).unwrap(), 1);

        // tail(xsd) => (2, 3)
        let tail_expr = MetaExpr::Call(sym::TAIL, vec![MetaExpr::Var(xsd_sym)]);
        let t_val = eval_meta(&tail_expr, &env, &mut arena, &mut interner, &externs).unwrap();
        let t_node = t_val.into_node(&mut arena, Span::synthetic(), &externs);
        assert_eq!(arena.pretty_print(t_node, &interner), "(2, 3)");

        // xsd[1] => 2
        let idx_expr = MetaExpr::Index(Box::new(MetaExpr::Var(xsd_sym)), 1);
        let i_val = eval_meta(&idx_expr, &env, &mut arena, &mut interner, &externs).unwrap();
        assert_eq!(i_val.as_i64(&arena).unwrap(), 2);

        // otherwise => true
        let (ok, trace) =
            eval_guard(&GuardExpr::Otherwise, &env, &mut arena, &mut interner, &externs).unwrap();
        assert!(ok);
        assert_eq!(trace, "otherwise => true");
    }

    #[test]
    fn meta_div_by_zero_errors_cleanly() {
        let (mut interner, externs, mut arena) = setup();
        let env = MetaEnv::new();
        let div0 = MetaExpr::BinOp(
            BinOp::Div,
            Box::new(MetaExpr::Int(10)),
            Box::new(MetaExpr::Int(0)),
        );
        let err = eval_meta(&div0, &env, &mut arena, &mut interner, &externs).unwrap_err();
        assert!(err.message.contains("division by zero"));
    }
}
