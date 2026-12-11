//! Tiny Target IR Virtual Machine for end-to-end verification of lowered REDUCE ASTs.
//!
//! Executes lowered Target IR nodes (`iadd`, `isub`, `imul`, `idiv`, `uadd`, `dadd`,
//! comparisons, lazy `select`/`if`, short-circuit `and`/`or`, `#split_head`, `#max`,
//! `#min`, `#len`, `#head`, `#tail`, `#list`, `#tuple`, hygienic `LetBind`, and `Index`).
//!
//! Evaluation runs on an explicit heap work-stack (zero Rust recursion) so deep ASTs
//! (1,000+ levels) execute safely on Windows debug stacks and 1 MB WASM stacks.

use std::collections::HashMap;
use std::fmt;

use crate::ast::{Arena, NodeId, NodeKind, Span, format_double};
use crate::intern::{Interner, SymbolId};
use crate::rule_ir::IrResultView;

/// Runtime value produced by the Target IR VM.
#[derive(Clone, Debug, PartialEq)]
pub enum IrValue {
    Int(i64),
    Uint(u64),
    Double(f64),
    Bool(bool),
    Str(String),
    Tuple(Vec<IrValue>),
    List(Vec<IrValue>),
    Unit,
}

impl IrValue {
    /// Returns the REDUCE type tag name for this runtime value.
    pub const fn type_tag_name(&self) -> &'static str {
        match self {
            IrValue::Int(_) => "Int",
            IrValue::Uint(_) => "Uint",
            IrValue::Double(_) => "Double",
            IrValue::Bool(_) => "Bool",
            IrValue::Str(_) => "Str",
            IrValue::Tuple(_) => "Tuple",
            IrValue::List(_) => "List",
            IrValue::Unit => "Unit",
        }
    }

    /// Formats the value cleanly for CLI and Playground display.
    pub fn display_string(&self) -> String {
        match self {
            IrValue::Int(v) => v.to_string(),
            IrValue::Uint(v) => format!("{v}u"),
            IrValue::Double(v) => format_double(*v),
            IrValue::Bool(b) => b.to_string(),
            IrValue::Str(s) => format!("{s:?}"),
            IrValue::Tuple(es) => {
                let parts: Vec<String> = es.iter().map(IrValue::display_string).collect();
                if es.len() == 1 {
                    format!("({},)", parts[0])
                } else {
                    format!("({})", parts.join(", "))
                }
            }
            IrValue::List(es) => {
                let parts: Vec<String> = es.iter().map(IrValue::display_string).collect();
                format!("[{}]", parts.join(", "))
            }
            IrValue::Unit => "()".to_owned(),
        }
    }
}

impl fmt::Display for IrValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display_string())
    }
}

/// Error produced during Target IR execution, carrying the offending AST [`Span`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrVmError {
    pub message: String,
    pub span: Span,
}

impl IrVmError {
    pub fn new(message: impl Into<String>, span: Span) -> Self {
        Self {
            message: message.into(),
            span,
        }
    }
}

impl fmt::Display for IrVmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.span.line > 0 {
            write!(
                f,
                "{} (at line {}, col {})",
                self.message, self.span.line, self.span.col
            )
        } else {
            f.write_str(&self.message)
        }
    }
}

impl std::error::Error for IrVmError {}

/// Execution limits for the IR VM.
#[derive(Copy, Clone, Debug)]
pub struct IrVmConfig {
    pub max_depth: usize,
}

impl Default for IrVmConfig {
    fn default() -> Self {
        Self { max_depth: 10_000 }
    }
}

/// Hygienic lexical environment supporting both unique `binder_id` slots and scoped symbol lookup.
#[derive(Default)]
struct VmEnv {
    by_binder: HashMap<u32, IrValue>,
    by_name: HashMap<SymbolId, IrValue>,
}

/// Explicit heap work-stack frame for recursion-free IR evaluation.
enum Frame {
    Eval(NodeId, usize),
    BuildTuple(usize),
    BuildList(usize),
    FinishIndex {
        index: u32,
        span: Span,
    },
    FinishApply {
        head: SymbolId,
        is_extern: bool,
        arg_count: usize,
        span: Span,
    },
    BranchSelect {
        op_name: &'static str,
        then_branch: NodeId,
        else_branch: NodeId,
        span: Span,
        depth: usize,
    },
    ShortCircuitAnd {
        rhs: NodeId,
        span: Span,
        depth: usize,
    },
    ShortCircuitOr {
        rhs: NodeId,
        span: Span,
        depth: usize,
    },
    ExpectBool {
        op_name: &'static str,
        span: Span,
    },
    EnterLetBind {
        result_var: SymbolId,
        injections: Vec<(SymbolId, u32, NodeId)>,
        body: NodeId,
        depth: usize,
    },
    BindInjectionsAndEvalBody {
        injections_meta: Vec<(SymbolId, u32)>,
        body: NodeId,
        depth: usize,
    },
    RestoreInjections {
        saved_binders: Vec<(u32, Option<IrValue>)>,
        saved_names: Vec<(SymbolId, Option<IrValue>)>,
    },
    RestoreResultVar {
        result_var: SymbolId,
        prev_res: Option<IrValue>,
    },
}

/// Evaluates a lowered Target IR AST rooted at `root`.
pub fn eval_ir(arena: &Arena, interner: &Interner, root: NodeId) -> Result<IrValue, IrVmError> {
    eval_ir_with_config(arena, interner, root, IrVmConfig::default())
}

/// Evaluates a lowered Target IR AST rooted at `root` with custom [`IrVmConfig`].
pub fn eval_ir_with_config(
    arena: &Arena,
    interner: &Interner,
    root: NodeId,
    config: IrVmConfig,
) -> Result<IrValue, IrVmError> {
    let mut env = VmEnv::default();
    let mut work: Vec<Frame> = Vec::with_capacity(64);
    let mut values: Vec<IrValue> = Vec::with_capacity(64);
    work.push(Frame::Eval(root, 0));

    while let Some(frame) = work.pop() {
        match frame {
            Frame::Eval(id, depth) => {
                let span = arena.span_of(id);
                if depth > config.max_depth {
                    return Err(IrVmError::new(
                        format!("IR VM recursion depth limit ({}) exceeded", config.max_depth),
                        span,
                    ));
                }

                match arena.get(id) {
                    NodeKind::Int(v) => values.push(IrValue::Int(*v)),
                    NodeKind::Uint(v) => values.push(IrValue::Uint(*v)),
                    NodeKind::Double(v) => values.push(IrValue::Double(*v)),
                    NodeKind::Bool(b) => values.push(IrValue::Bool(*b)),
                    NodeKind::Str(s) => values.push(IrValue::Str(interner.resolve(*s).to_owned())),
                    NodeKind::Var { name, binder } => {
                        if let Some(bid) = binder
                            && let Some(val) = env.by_binder.get(bid)
                        {
                            values.push(val.clone());
                            continue;
                        }
                        if let Some(val) = env.by_name.get(name) {
                            values.push(val.clone());
                            continue;
                        }
                        return Err(IrVmError::new(
                            format!("unbound variable '{}' in Target IR", interner.resolve(*name)),
                            span,
                        ));
                    }
                    NodeKind::Tuple(elems) => {
                        work.push(Frame::BuildTuple(elems.len()));
                        for &e in elems.iter().rev() {
                            work.push(Frame::Eval(e, depth + 1));
                        }
                    }
                    NodeKind::List(elems) => {
                        work.push(Frame::BuildList(elems.len()));
                        for &e in elems.iter().rev() {
                            work.push(Frame::Eval(e, depth + 1));
                        }
                    }
                    NodeKind::Index { target, index } => {
                        work.push(Frame::FinishIndex {
                            index: *index,
                            span,
                        });
                        work.push(Frame::Eval(*target, depth + 1));
                    }
                    NodeKind::LetBind {
                        init,
                        result_var,
                        injections,
                        body,
                    } => {
                        work.push(Frame::EnterLetBind {
                            result_var: *result_var,
                            injections: injections.clone(),
                            body: *body,
                            depth,
                        });
                        work.push(Frame::Eval(*init, depth + 1));
                    }
                    NodeKind::Apply {
                        head,
                        is_extern,
                        args,
                    } => {
                        let op_name = interner.resolve(*head);
                        if op_name == "select" || op_name == "if" {
                            if args.len() != 3 {
                                return Err(IrVmError::new(
                                    format!("'{op_name}' expects 3 arguments, got {}", args.len()),
                                    span,
                                ));
                            }
                            let static_name = if op_name == "select" { "select" } else { "if" };
                            work.push(Frame::BranchSelect {
                                op_name: static_name,
                                then_branch: args[1],
                                else_branch: args[2],
                                span,
                                depth,
                            });
                            work.push(Frame::Eval(args[0], depth + 1));
                        } else if op_name == "and" {
                            if args.len() != 2 {
                                return Err(IrVmError::new(
                                    format!("'and' expects 2 arguments, got {}", args.len()),
                                    span,
                                ));
                            }
                            work.push(Frame::ShortCircuitAnd {
                                rhs: args[1],
                                span,
                                depth,
                            });
                            work.push(Frame::Eval(args[0], depth + 1));
                        } else if op_name == "or" {
                            if args.len() != 2 {
                                return Err(IrVmError::new(
                                    format!("'or' expects 2 arguments, got {}", args.len()),
                                    span,
                                ));
                            }
                            work.push(Frame::ShortCircuitOr {
                                rhs: args[1],
                                span,
                                depth,
                            });
                            work.push(Frame::Eval(args[0], depth + 1));
                        } else {
                            work.push(Frame::FinishApply {
                                head: *head,
                                is_extern: *is_extern,
                                arg_count: args.len(),
                                span,
                            });
                            for &arg in args.iter().rev() {
                                work.push(Frame::Eval(arg, depth + 1));
                            }
                        }
                    }
                    NodeKind::Quote(_) => {
                        return Err(IrVmError::new(
                            "unreduced Quote node cannot be executed by IR VM",
                            span,
                        ));
                    }
                    NodeKind::ForceReduce { .. } => {
                        return Err(IrVmError::new(
                            "unreduced ForceReduce (reduce!) node cannot be executed by IR VM",
                            span,
                        ));
                    }
                    NodeKind::RuleValue(rid) => {
                        return Err(IrVmError::new(
                            format!("unapplied RuleValue(rule#{rid}) cannot be executed by IR VM"),
                            span,
                        ));
                    }
                }
            }
            Frame::BuildTuple(count) => {
                let start = values.len() - count;
                let elems = values.split_off(start);
                values.push(IrValue::Tuple(elems));
            }
            Frame::BuildList(count) => {
                let start = values.len() - count;
                let elems = values.split_off(start);
                values.push(IrValue::List(elems));
            }
            Frame::FinishIndex { index, span } => {
                let target = values.pop().expect("FinishIndex expects target value");
                match target {
                    IrValue::Tuple(es) | IrValue::List(es) => {
                        let idx = index as usize;
                        let elem = es.into_iter().nth(idx).ok_or_else(|| {
                            IrVmError::new(format!("index {index} out of bounds"), span)
                        })?;
                        values.push(elem);
                    }
                    other => {
                        return Err(IrVmError::new(
                            format!("cannot index into value of type {}", other.type_tag_name()),
                            span,
                        ));
                    }
                }
            }
            Frame::FinishApply {
                head,
                is_extern,
                arg_count,
                span,
            } => {
                let start = values.len() - arg_count;
                let vals = values.split_off(start);
                let op_name = interner.resolve(head);
                let res = apply_strict_op(op_name, is_extern, vals, span)?;
                values.push(res);
            }
            Frame::BranchSelect {
                op_name,
                then_branch,
                else_branch,
                span,
                depth,
            } => {
                let cond = values.pop().expect("BranchSelect expects cond value");
                let IrValue::Bool(b) = cond else {
                    return Err(IrVmError::new(
                        format!(
                            "'{op_name}' condition must be Bool, got {}",
                            cond.type_tag_name()
                        ),
                        span,
                    ));
                };
                let branch = if b { then_branch } else { else_branch };
                work.push(Frame::Eval(branch, depth + 1));
            }
            Frame::ShortCircuitAnd { rhs, span, depth } => {
                let lhs = values.pop().expect("ShortCircuitAnd expects lhs value");
                let IrValue::Bool(a) = lhs else {
                    return Err(IrVmError::new("'and' expects Bool operands", span));
                };
                if !a {
                    values.push(IrValue::Bool(false));
                } else {
                    work.push(Frame::ExpectBool {
                        op_name: "and",
                        span,
                    });
                    work.push(Frame::Eval(rhs, depth + 1));
                }
            }
            Frame::ShortCircuitOr { rhs, span, depth } => {
                let lhs = values.pop().expect("ShortCircuitOr expects lhs value");
                let IrValue::Bool(a) = lhs else {
                    return Err(IrVmError::new("'or' expects Bool operands", span));
                };
                if a {
                    values.push(IrValue::Bool(true));
                } else {
                    work.push(Frame::ExpectBool {
                        op_name: "or",
                        span,
                    });
                    work.push(Frame::Eval(rhs, depth + 1));
                }
            }
            Frame::ExpectBool { op_name, span } => {
                let rhs = values.pop().expect("ExpectBool expects rhs value");
                let IrValue::Bool(b) = rhs else {
                    return Err(IrVmError::new(
                        format!("'{op_name}' expects Bool operands"),
                        span,
                    ));
                };
                values.push(IrValue::Bool(b));
            }
            Frame::EnterLetBind {
                result_var,
                injections,
                body,
                depth,
            } => {
                let init_val = values.pop().expect("EnterLetBind expects init value");
                let prev_res = env.by_name.insert(result_var, init_val);
                work.push(Frame::RestoreResultVar {
                    result_var,
                    prev_res,
                });

                let injections_meta: Vec<(SymbolId, u32)> = injections
                    .iter()
                    .map(|&(name, bid, _)| (name, bid))
                    .collect();
                work.push(Frame::BindInjectionsAndEvalBody {
                    injections_meta,
                    body,
                    depth,
                });

                for &(_, _, rhs_node) in injections.iter().rev() {
                    work.push(Frame::Eval(rhs_node, depth + 1));
                }
            }
            Frame::BindInjectionsAndEvalBody {
                injections_meta,
                body,
                depth,
            } => {
                let start = values.len() - injections_meta.len();
                let rhs_vals = values.split_off(start);
                let mut saved_binders = Vec::with_capacity(injections_meta.len());
                let mut saved_names = Vec::with_capacity(injections_meta.len());
                for ((inj_name, bid), val) in injections_meta.into_iter().zip(rhs_vals.into_iter())
                {
                    let prev_b = env.by_binder.insert(bid, val.clone());
                    saved_binders.push((bid, prev_b));
                    let prev_n = env.by_name.insert(inj_name, val);
                    saved_names.push((inj_name, prev_n));
                }
                work.push(Frame::RestoreInjections {
                    saved_binders,
                    saved_names,
                });
                work.push(Frame::Eval(body, depth + 1));
            }
            Frame::RestoreInjections {
                saved_binders,
                saved_names,
            } => {
                for (name, prev) in saved_names.into_iter().rev() {
                    match prev {
                        Some(v) => {
                            env.by_name.insert(name, v);
                        }
                        None => {
                            env.by_name.remove(&name);
                        }
                    }
                }
                for (bid, prev) in saved_binders.into_iter().rev() {
                    match prev {
                        Some(v) => {
                            env.by_binder.insert(bid, v);
                        }
                        None => {
                            env.by_binder.remove(&bid);
                        }
                    }
                }
            }
            Frame::RestoreResultVar {
                result_var,
                prev_res,
            } => match prev_res {
                Some(v) => {
                    env.by_name.insert(result_var, v);
                }
                None => {
                    env.by_name.remove(&result_var);
                }
            },
        }
    }

    Ok(values.pop().unwrap_or(IrValue::Unit))
}

/// Evaluates `root` and converts the result into a JSON-serializable [`IrResultView`].
pub fn eval_ir_report(arena: &Arena, interner: &Interner, root: NodeId) -> IrResultView {
    match eval_ir(arena, interner, root) {
        Ok(val) => IrResultView {
            ok: true,
            value: Some(val.display_string()),
            type_tag: Some(val.type_tag_name().to_owned()),
            error: None,
        },
        Err(err) => IrResultView {
            ok: false,
            value: None,
            type_tag: None,
            error: Some(err.message),
        },
    }
}

fn apply_strict_op(
    op_name: &str,
    is_extern: bool,
    mut vals: Vec<IrValue>,
    span: Span,
) -> Result<IrValue, IrVmError> {
    let check_arity = |n: usize, len: usize| -> Result<(), IrVmError> {
        if len != n {
            let prefix = if is_extern { "#" } else { "" };
            Err(IrVmError::new(
                format!("'{prefix}{op_name}' expects {n} argument(s), got {len}"),
                span,
            ))
        } else {
            Ok(())
        }
    };

    match op_name {
        // Signed Int arithmetic
        "iadd" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_i64_pair(&vals, "iadd", span)?;
            a.checked_add(b)
                .map(IrValue::Int)
                .ok_or_else(|| IrVmError::new("integer overflow in iadd", span))
        }
        "isub" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_i64_pair(&vals, "isub", span)?;
            a.checked_sub(b)
                .map(IrValue::Int)
                .ok_or_else(|| IrVmError::new("integer overflow in isub", span))
        }
        "imul" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_i64_pair(&vals, "imul", span)?;
            a.checked_mul(b)
                .map(IrValue::Int)
                .ok_or_else(|| IrVmError::new("integer overflow in imul", span))
        }
        "idiv" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_i64_pair(&vals, "idiv", span)?;
            if b == 0 {
                return Err(IrVmError::new("division by zero in idiv", span));
            }
            a.checked_div(b)
                .map(IrValue::Int)
                .ok_or_else(|| IrVmError::new("integer overflow in idiv", span))
        }
        "imod" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_i64_pair(&vals, "imod", span)?;
            if b == 0 {
                return Err(IrVmError::new("modulo by zero in imod", span));
            }
            a.checked_rem(b)
                .map(IrValue::Int)
                .ok_or_else(|| IrVmError::new("integer overflow in imod", span))
        }
        "ineg" => {
            check_arity(1, vals.len())?;
            let IrValue::Int(a) = vals[0] else {
                return Err(IrVmError::new("ineg expects Int operand", span));
            };
            a.checked_neg()
                .map(IrValue::Int)
                .ok_or_else(|| IrVmError::new("integer overflow in ineg", span))
        }

        // Unsigned Int arithmetic
        "uadd" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_u64_pair(&vals, "uadd", span)?;
            a.checked_add(b)
                .map(IrValue::Uint)
                .ok_or_else(|| IrVmError::new("uint overflow in uadd", span))
        }
        "usub" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_u64_pair(&vals, "usub", span)?;
            a.checked_sub(b)
                .map(IrValue::Uint)
                .ok_or_else(|| IrVmError::new("uint underflow in usub", span))
        }
        "umul" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_u64_pair(&vals, "umul", span)?;
            a.checked_mul(b)
                .map(IrValue::Uint)
                .ok_or_else(|| IrVmError::new("uint overflow in umul", span))
        }
        "udiv" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_u64_pair(&vals, "udiv", span)?;
            if b == 0 {
                return Err(IrVmError::new("division by zero in udiv", span));
            }
            Ok(IrValue::Uint(a / b))
        }

        // Double arithmetic
        "dadd" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_f64_pair(&vals, "dadd", span)?;
            Ok(IrValue::Double(a + b))
        }
        "dsub" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_f64_pair(&vals, "dsub", span)?;
            Ok(IrValue::Double(a - b))
        }
        "dmul" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_f64_pair(&vals, "dmul", span)?;
            Ok(IrValue::Double(a * b))
        }
        "ddiv" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_f64_pair(&vals, "ddiv", span)?;
            if b == 0.0 {
                return Err(IrVmError::new("division by zero in ddiv", span));
            }
            Ok(IrValue::Double(a / b))
        }

        // Signed Int comparisons
        "ilt" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_i64_pair(&vals, "ilt", span)?;
            Ok(IrValue::Bool(a < b))
        }
        "igt" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_i64_pair(&vals, "igt", span)?;
            Ok(IrValue::Bool(a > b))
        }
        "ile" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_i64_pair(&vals, "ile", span)?;
            Ok(IrValue::Bool(a <= b))
        }
        "ige" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_i64_pair(&vals, "ige", span)?;
            Ok(IrValue::Bool(a >= b))
        }
        "ieq" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_i64_pair(&vals, "ieq", span)?;
            Ok(IrValue::Bool(a == b))
        }
        "ine" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_i64_pair(&vals, "ine", span)?;
            Ok(IrValue::Bool(a != b))
        }

        // Unsigned Int comparisons
        "ult" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_u64_pair(&vals, "ult", span)?;
            Ok(IrValue::Bool(a < b))
        }
        "ugt" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_u64_pair(&vals, "ugt", span)?;
            Ok(IrValue::Bool(a > b))
        }
        "ule" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_u64_pair(&vals, "ule", span)?;
            Ok(IrValue::Bool(a <= b))
        }
        "uge" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_u64_pair(&vals, "uge", span)?;
            Ok(IrValue::Bool(a >= b))
        }
        "ueq" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_u64_pair(&vals, "ueq", span)?;
            Ok(IrValue::Bool(a == b))
        }
        "une" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_u64_pair(&vals, "une", span)?;
            Ok(IrValue::Bool(a != b))
        }

        // Double comparisons
        "dlt" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_f64_pair(&vals, "dlt", span)?;
            Ok(IrValue::Bool(a < b))
        }
        "dgt" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_f64_pair(&vals, "dgt", span)?;
            Ok(IrValue::Bool(a > b))
        }
        "dle" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_f64_pair(&vals, "dle", span)?;
            Ok(IrValue::Bool(a <= b))
        }
        "dge" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_f64_pair(&vals, "dge", span)?;
            Ok(IrValue::Bool(a >= b))
        }
        "deq" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_f64_pair(&vals, "deq", span)?;
            Ok(IrValue::Bool(a == b))
        }
        "dne" => {
            check_arity(2, vals.len())?;
            let (a, b) = expect_f64_pair(&vals, "dne", span)?;
            Ok(IrValue::Bool(a != b))
        }

        // Boolean unary
        "not" => {
            check_arity(1, vals.len())?;
            let IrValue::Bool(b) = vals[0] else {
                return Err(IrVmError::new("not expects Bool operand", span));
            };
            Ok(IrValue::Bool(!b))
        }

        // Structural / collection IR primitives (#split_head, #max, #min, #len, #head, #tail, #list, #tuple)
        "split_head" if is_extern => {
            check_arity(1, vals.len())?;
            match vals.pop().unwrap() {
                IrValue::List(mut es) => {
                    if es.is_empty() {
                        return Err(IrVmError::new("#split_head called on empty List", span));
                    }
                    let first = es.remove(0);
                    Ok(IrValue::Tuple(vec![first, IrValue::List(es)]))
                }
                IrValue::Tuple(mut es) => {
                    if es.is_empty() {
                        return Err(IrVmError::new("#split_head called on empty Tuple", span));
                    }
                    let first = es.remove(0);
                    Ok(IrValue::Tuple(vec![first, IrValue::Tuple(es)]))
                }
                other => Err(IrVmError::new(
                    format!(
                        "#split_head expects List or Tuple, got {}",
                        other.type_tag_name()
                    ),
                    span,
                )),
            }
        }
        "max" => {
            check_arity(2, vals.len())?;
            match (&vals[0], &vals[1]) {
                (IrValue::Int(a), IrValue::Int(b)) => Ok(IrValue::Int(*a.max(b))),
                (IrValue::Uint(a), IrValue::Uint(b)) => Ok(IrValue::Uint(*a.max(b))),
                (IrValue::Double(a), IrValue::Double(b)) => Ok(IrValue::Double(a.max(*b))),
                (l, r) => Err(IrVmError::new(
                    format!(
                        "#max expects matching numeric operands, got {} and {}",
                        l.type_tag_name(),
                        r.type_tag_name()
                    ),
                    span,
                )),
            }
        }
        "min" => {
            check_arity(2, vals.len())?;
            match (&vals[0], &vals[1]) {
                (IrValue::Int(a), IrValue::Int(b)) => Ok(IrValue::Int(*a.min(b))),
                (IrValue::Uint(a), IrValue::Uint(b)) => Ok(IrValue::Uint(*a.min(b))),
                (IrValue::Double(a), IrValue::Double(b)) => Ok(IrValue::Double(a.min(*b))),
                (l, r) => Err(IrVmError::new(
                    format!(
                        "#min expects matching numeric operands, got {} and {}",
                        l.type_tag_name(),
                        r.type_tag_name()
                    ),
                    span,
                )),
            }
        }
        "len" | "Len" => {
            check_arity(1, vals.len())?;
            match &vals[0] {
                IrValue::List(es) | IrValue::Tuple(es) => Ok(IrValue::Int(es.len() as i64)),
                IrValue::Str(s) => Ok(IrValue::Int(s.chars().count() as i64)),
                other => Err(IrVmError::new(
                    format!(
                        "#len expects List, Tuple, or Str, got {}",
                        other.type_tag_name()
                    ),
                    span,
                )),
            }
        }
        "head" if is_extern => {
            check_arity(1, vals.len())?;
            match vals.pop().unwrap() {
                IrValue::List(es) | IrValue::Tuple(es) => es
                    .into_iter()
                    .next()
                    .ok_or_else(|| IrVmError::new("#head called on empty collection", span)),
                other => Err(IrVmError::new(
                    format!("#head expects List or Tuple, got {}", other.type_tag_name()),
                    span,
                )),
            }
        }
        "tail" if is_extern => {
            check_arity(1, vals.len())?;
            match vals.pop().unwrap() {
                IrValue::List(mut es) => {
                    if es.is_empty() {
                        return Err(IrVmError::new("#tail called on empty List", span));
                    }
                    es.remove(0);
                    Ok(IrValue::List(es))
                }
                IrValue::Tuple(mut es) => {
                    if es.is_empty() {
                        return Err(IrVmError::new("#tail called on empty Tuple", span));
                    }
                    es.remove(0);
                    Ok(IrValue::Tuple(es))
                }
                other => Err(IrVmError::new(
                    format!("#tail expects List or Tuple, got {}", other.type_tag_name()),
                    span,
                )),
            }
        }
        "list" if is_extern => Ok(IrValue::List(vals)),
        "tuple" if is_extern => Ok(IrValue::Tuple(vals)),

        _ => {
            let prefix = if is_extern { "#" } else { "" };
            Err(IrVmError::new(
                format!("unreduced or unknown Target IR operator '{prefix}{op_name}'"),
                span,
            ))
        }
    }
}

fn expect_i64_pair(vals: &[IrValue], op: &str, span: Span) -> Result<(i64, i64), IrVmError> {
    match (&vals[0], &vals[1]) {
        (IrValue::Int(a), IrValue::Int(b)) => Ok((*a, *b)),
        (l, r) => Err(IrVmError::new(
            format!(
                "'{op}' expects (Int, Int), got ({}, {})",
                l.type_tag_name(),
                r.type_tag_name()
            ),
            span,
        )),
    }
}

fn expect_u64_pair(vals: &[IrValue], op: &str, span: Span) -> Result<(u64, u64), IrVmError> {
    match (&vals[0], &vals[1]) {
        (IrValue::Uint(a), IrValue::Uint(b)) => Ok((*a, *b)),
        (l, r) => Err(IrVmError::new(
            format!(
                "'{op}' expects (Uint, Uint), got ({}, {})",
                l.type_tag_name(),
                r.type_tag_name()
            ),
            span,
        )),
    }
}

fn expect_f64_pair(vals: &[IrValue], op: &str, span: Span) -> Result<(f64, f64), IrVmError> {
    match (&vals[0], &vals[1]) {
        (IrValue::Double(a), IrValue::Double(b)) => Ok((*a, *b)),
        (l, r) => Err(IrVmError::new(
            format!(
                "'{op}' expects (Double, Double), got ({}, {})",
                l.type_tag_name(),
                r.type_tag_name()
            ),
            span,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intern::sym;

    #[test]
    fn eval_nested_iadd_uadd_dadd() {
        let interner = Interner::new();
        let mut arena = Arena::new();

        // iadd(1, iadd(2, 3)) => 6
        let n1 = arena.alloc(NodeKind::Int(1), Span::synthetic());
        let n2 = arena.alloc(NodeKind::Int(2), Span::synthetic());
        let n3 = arena.alloc(NodeKind::Int(3), Span::synthetic());
        let inner = arena.alloc(
            NodeKind::Apply {
                head: sym::IADD,
                is_extern: false,
                args: vec![n2, n3],
            },
            Span::synthetic(),
        );
        let outer = arena.alloc(
            NodeKind::Apply {
                head: sym::IADD,
                is_extern: false,
                args: vec![n1, inner],
            },
            Span::synthetic(),
        );
        let report = eval_ir_report(&arena, &interner, outer);
        assert!(report.ok);
        assert_eq!(report.value.as_deref(), Some("6"));
        assert_eq!(report.type_tag.as_deref(), Some("Int"));

        // dadd(1.5, dadd(2.5, 3.0)) => 7.0
        let d1 = arena.alloc(NodeKind::Double(1.5), Span::synthetic());
        let d2 = arena.alloc(NodeKind::Double(2.5), Span::synthetic());
        let d3 = arena.alloc(NodeKind::Double(3.0), Span::synthetic());
        let dinner = arena.alloc(
            NodeKind::Apply {
                head: sym::DADD,
                is_extern: false,
                args: vec![d2, d3],
            },
            Span::synthetic(),
        );
        let douter = arena.alloc(
            NodeKind::Apply {
                head: sym::DADD,
                is_extern: false,
                args: vec![d1, dinner],
            },
            Span::synthetic(),
        );
        assert_eq!(
            eval_ir(&arena, &interner, douter).unwrap(),
            IrValue::Double(7.0)
        );
    }

    #[test]
    fn eval_split_head_let_bind_and_shadowing_hygiene() {
        let mut interner = Interner::new();
        let a_sym = interner.intern("a");
        let b_sym = interner.intern("b");
        let rest_sym = interner.intern("rest");
        let t_sym = interner.intern("t");

        let mut arena = Arena::new();
        let e10 = arena.alloc(NodeKind::Int(10), Span::synthetic());
        let e20 = arena.alloc(NodeKind::Int(20), Span::synthetic());
        let e30 = arena.alloc(NodeKind::Int(30), Span::synthetic());
        let list = arena.alloc(NodeKind::List(vec![e10, e20, e30]), Span::synthetic());
        let outer_init = arena.alloc(
            NodeKind::Apply {
                head: sym::SPLIT_HEAD,
                is_extern: true,
                args: vec![list],
            },
            Span::synthetic(),
        );
        let t_var = arena.alloc(
            NodeKind::Var {
                name: t_sym,
                binder: None,
            },
            Span::synthetic(),
        );
        let t0 = arena.alloc(
            NodeKind::Index {
                target: t_var,
                index: 0,
            },
            Span::synthetic(),
        );
        let t1 = arena.alloc(
            NodeKind::Index {
                target: t_var,
                index: 1,
            },
            Span::synthetic(),
        );

        let bid_a1 = arena.fresh_binder();
        let bid_b2 = arena.fresh_binder();
        let bid_a3 = arena.fresh_binder();
        let bid_rest4 = arena.fresh_binder();

        let b2_ref = arena.alloc(
            NodeKind::Var {
                name: b_sym,
                binder: Some(bid_b2),
            },
            Span::synthetic(),
        );
        let inner_init = arena.alloc(
            NodeKind::Apply {
                head: sym::SPLIT_HEAD,
                is_extern: true,
                args: vec![b2_ref],
            },
            Span::synthetic(),
        );
        let a3_ref = arena.alloc(
            NodeKind::Var {
                name: a_sym,
                binder: Some(bid_a3),
            },
            Span::synthetic(),
        );
        let rest4_ref = arena.alloc(
            NodeKind::Var {
                name: rest_sym,
                binder: Some(bid_rest4),
            },
            Span::synthetic(),
        );
        let len_rest = arena.alloc(
            NodeKind::Apply {
                head: sym::LEN_LOWER,
                is_extern: true,
                args: vec![rest4_ref],
            },
            Span::synthetic(),
        );
        let inner_sum = arena.alloc(
            NodeKind::Apply {
                head: sym::IADD,
                is_extern: false,
                args: vec![a3_ref, len_rest],
            },
            Span::synthetic(),
        );
        let inner_let = arena.alloc(
            NodeKind::LetBind {
                init: inner_init,
                result_var: t_sym,
                injections: vec![(a_sym, bid_a3, t0), (rest_sym, bid_rest4, t1)],
                body: inner_sum,
            },
            Span::synthetic(),
        );
        let a1_ref = arena.alloc(
            NodeKind::Var {
                name: a_sym,
                binder: Some(bid_a1),
            },
            Span::synthetic(),
        );
        let outer_sum = arena.alloc(
            NodeKind::Apply {
                head: sym::IADD,
                is_extern: false,
                args: vec![a1_ref, inner_let],
            },
            Span::synthetic(),
        );
        let outer_let = arena.alloc(
            NodeKind::LetBind {
                init: outer_init,
                result_var: t_sym,
                injections: vec![(a_sym, bid_a1, t0), (b_sym, bid_b2, t1)],
                body: outer_sum,
            },
            Span::synthetic(),
        );

        assert_eq!(
            eval_ir(&arena, &interner, outer_let).unwrap(),
            IrValue::Int(31)
        );
    }

    #[test]
    fn eval_div_by_zero_and_lazy_select() {
        let interner = Interner::new();
        let mut arena = Arena::new();
        let n1 = arena.alloc(NodeKind::Int(1), Span::new(0, 1, 1, 1));
        let n0 = arena.alloc(NodeKind::Int(0), Span::new(4, 5, 1, 5));
        let n2 = arena.alloc(NodeKind::Int(2), Span::new(0, 1, 1, 1));
        let n30 = arena.alloc(NodeKind::Int(30), Span::new(0, 2, 1, 1));
        let div0 = arena.alloc(
            NodeKind::Apply {
                head: sym::IDIV,
                is_extern: false,
                args: vec![n1, n0],
            },
            Span::new(0, 5, 1, 1),
        );

        let err = eval_ir(&arena, &interner, div0).unwrap_err();
        assert!(err.message.contains("division by zero"));
        assert_eq!(err.span.line, 1);

        let cond = arena.alloc(
            NodeKind::Apply {
                head: sym::ILT,
                is_extern: false,
                args: vec![n1, n2],
            },
            Span::synthetic(),
        );
        let sel = arena.alloc(
            NodeKind::Apply {
                head: sym::SELECT,
                is_extern: false,
                args: vec![cond, n30, div0],
            },
            Span::synthetic(),
        );
        assert_eq!(eval_ir(&arena, &interner, sel).unwrap(), IrValue::Int(30));
    }

    #[test]
    fn eval_max_tree() {
        let interner = Interner::new();
        let mut arena = Arena::new();
        let n3 = arena.alloc(NodeKind::Int(3), Span::synthetic());
        let n9 = arena.alloc(NodeKind::Int(9), Span::synthetic());
        let n2 = arena.alloc(NodeKind::Int(2), Span::synthetic());
        let n7 = arena.alloc(NodeKind::Int(7), Span::synthetic());

        let m1 = arena.alloc(
            NodeKind::Apply {
                head: sym::MAX,
                is_extern: true,
                args: vec![n2, n7],
            },
            Span::synthetic(),
        );
        let m2 = arena.alloc(
            NodeKind::Apply {
                head: sym::MAX,
                is_extern: true,
                args: vec![n9, m1],
            },
            Span::synthetic(),
        );
        let m3 = arena.alloc(
            NodeKind::Apply {
                head: sym::MAX,
                is_extern: true,
                args: vec![n3, m2],
            },
            Span::synthetic(),
        );
        assert_eq!(eval_ir(&arena, &interner, m3).unwrap(), IrValue::Int(9));
    }

    #[test]
    fn eval_deep_1000_nested_iadd_stack_safe() {
        let interner = Interner::new();
        let mut arena = Arena::with_capacity(2048);
        let mut acc = arena.alloc(NodeKind::Int(1), Span::synthetic());
        for _ in 1..1000 {
            let one = arena.alloc(NodeKind::Int(1), Span::synthetic());
            acc = arena.alloc(
                NodeKind::Apply {
                    head: sym::IADD,
                    is_extern: false,
                    args: vec![one, acc],
                },
                Span::synthetic(),
            );
        }
        assert_eq!(
            eval_ir(&arena, &interner, acc).unwrap(),
            IrValue::Int(1000)
        );

        // Custom small depth limit is still enforced accurately.
        let err = eval_ir_with_config(&arena, &interner, acc, IrVmConfig { max_depth: 10 })
            .unwrap_err();
        assert!(err.message.contains("depth limit"));
    }
}
