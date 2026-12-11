//! `reduce-core`: Core Arena AST, rule IR, meta-rule parser, open dynamic syntax
//! engine, compile-time meta evaluator, staged term rewriter, Target IR VM, and
//! unified execution pipeline for REDUCE (`reduce-lang`).

pub mod ast;
pub mod intern;
pub mod ir_vm;
pub mod meta_eval;
pub mod pipeline;
pub mod rewriter;
pub mod rule_ir;
pub mod rule_parser;
pub mod syntax_engine;

pub use ast::{Arena, NodeId, NodeKind, Span, TypeTag};
pub use intern::{Interner, SymbolId, sym};
pub use ir_vm::{IrValue, IrVmConfig, IrVmError, eval_ir, eval_ir_report, eval_ir_with_config};
pub use meta_eval::{MetaEnv, MetaError, MetaValue, eval_guard, eval_meta, format_meta_expr};
pub use pipeline::{Engine, RunConfig, run_reduce, run_reduce_with_timer, validate_rules};
pub use rule_ir::{
    Assoc, AstView, BinOp, BindingView, Diagnostic, ExternSig, ExternTable, GuardExpr,
    IrResultView, MetaExpr, PassId, PassSnapshot, ProgramRules, RewriteRule, RuleBranch, RuleId,
    RuleSummary, RunReport, RunStats, SyntaxElem, SyntaxFixity, SyntaxRule, Template, TraceEvent,
    TreePat, UnaryOp, ValidationReport,
};
