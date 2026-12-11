//! Layer 2 & Layer 3 staged AST term rewriter: `(PassId, HeadSymbolId)` bucketed
//! compiled matching bytecode, Normal-Form epoch cache, hybrid lazy + bottom-up
//! strategy, hygienic `LetBind` preservation, and structured trace recording.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::ast::{Arena, NodeId, NodeKind, Span, TypeTag};
use crate::intern::{Interner, SymbolId, sym};
use crate::meta_eval::{self, MetaEnv, MetaError};
use crate::rule_ir::{
    BindingView, Diagnostic, ExternTable, MetaExpr, ProgramRules, RewriteRule, RuleBranch, RuleId,
    Template, TraceEvent, TreePat,
};

// ============================================================================
// Public Configuration & Result Types
// ============================================================================

/// Execution limits and tracing toggle for [`CompiledRewriter::run_pass`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct RewriteConfig {
    /// Maximum total rewrite steps allowed before terminating with [`RewriteStatus::Timeout`].
    pub max_steps: u32,
    /// Maximum Arena node count allowed before terminating with [`RewriteStatus::Overflow`].
    pub max_nodes: u32,
    /// When `true`, records full per-step [`TraceEvent`] snapshots (`before_ast`/`after_ast`).
    /// Set to `false` for maximum raw throughput in benchmarks.
    pub record_trace: bool,
}

impl Default for RewriteConfig {
    fn default() -> Self {
        Self {
            max_steps: 2048,
            max_nodes: 50_000,
            record_trace: true,
        }
    }
}

/// Termination status of a single pass execution.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum RewriteStatus {
    Converged,
    Timeout,
    Overflow,
    RuntimeError,
}

impl RewriteStatus {
    /// Canonical lowercase string representation matching `RunReport.status`.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            RewriteStatus::Converged => "converged",
            RewriteStatus::Timeout => "timeout",
            RewriteStatus::Overflow => "overflow",
            RewriteStatus::RuntimeError => "runtime_error",
        }
    }
}

/// Output of running a single compilation pass via [`CompiledRewriter::run_pass`].
#[derive(Clone, Debug)]
pub struct PassRunResult {
    pub root: NodeId,
    pub steps: u32,
    pub status: RewriteStatus,
    pub error: Option<Diagnostic>,
}

// ============================================================================
// Compiled Match Bytecode
// ============================================================================

/// Flat bytecode instruction executed over [`Arena`] handles without recursive
/// pattern allocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MatchOp {
    /// Verify `cur` is `NodeKind::Apply { head, is_extern, .. }`.
    CheckHead { head: SymbolId, is_extern: bool },
    /// Verify `cur` is `NodeKind::Tuple(_)`.
    CheckTuple,
    /// Verify `cur` is `NodeKind::List(_)`.
    CheckList,
    /// Verify `cur` is `NodeKind::Var { .. }`.
    CheckVar,
    /// Verify child count of `cur` (`Apply.args` / `Tuple` / `List`) equals `arity`.
    CheckArity(u16),
    /// Verify child count of `cur` is at least `min_arity`.
    CheckMinArity(u16),
    /// Verify `cur` is `NodeKind::Int(v)`.
    CheckLitInt(i64),
    /// Verify `cur` is `NodeKind::Uint(v)`.
    CheckLitUint(u64),
    /// Verify `cur` is `NodeKind::Double(v)` matching IEEE-754 bits.
    CheckLitDouble(u64),
    /// Verify `cur` is `NodeKind::Bool(v)`.
    CheckLitBool(bool),
    /// Verify `cur` is `NodeKind::Str(sym)`.
    CheckLitStr(SymbolId),
    /// Bind `cur` into pattern slot `slot`.
    BindSlot(u16),
    /// Nonlinear equality check: verify `cur` is structurally equal to `slots[slot]`.
    CheckEqualSlot(u16),
    /// Capture a variadic child slice `children[start .. len - trailing]` into `slots[slot]`.
    /// Deferred until full match success so failed probes allocate zero Arena nodes.
    BindVariadic {
        slot: u16,
        start: u16,
        trailing: u16,
        as_list: bool,
        check_equal: bool,
    },
    /// Push `cur` onto the cursor stack and descend into `children[index]`.
    EnterChild(u16),
    /// Push `cur` onto the cursor stack and descend into `children[len - rev_offset]`.
    EnterChildFromEnd(u16),
    /// Pop parent from the cursor stack back into `cur`.
    ExitChild,
}

/// Metadata for a variable binding slot inside a compiled pattern.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SlotMeta {
    pub name: SymbolId,
    pub lazy: bool,
    pub injected: bool,
    pub variadic: bool,
}

/// A single compiled rewrite rule containing flat [`MatchOp`] bytecode.
#[derive(Clone, Debug)]
pub struct CompiledRule {
    pub rule_index: usize,
    pub rule_id: RuleId,
    pub line: u32,
    pub is_lazy: bool,
    pub ops: Vec<MatchOp>,
    pub slots: Vec<SlotMeta>,
}

/// Bucket of compiled rules sharing a dispatch key, partitioned into lazy and eager lists
/// while preserving declaration order within each partition.
#[derive(Clone, Debug, Default)]
struct RuleBucket {
    lazy_rules: Vec<CompiledRule>,
    eager_rules: Vec<CompiledRule>,
}

impl RuleBucket {
    fn push(&mut self, rule: CompiledRule) {
        if rule.is_lazy {
            self.lazy_rules.push(rule);
        } else {
            self.eager_rules.push(rule);
        }
    }
}

/// Precompiled staged AST term rewriter built once from [`ProgramRules`].
///
/// - Dispatches `Apply` nodes in **$O(1)$** via `(PassSymbolId, HeadSymbolId)` buckets.
/// - Compiles every [`TreePat`] into flat [`MatchOp`] bytecode.
/// - Tracks lazy-parameter heads in `has_lazy_rules` for pre-order interception before
///   bottom-up child reduction.
#[derive(Clone, Debug, Default)]
pub struct CompiledRewriter {
    apply_buckets: HashMap<(SymbolId, SymbolId), RuleBucket>,
    tuple_buckets: HashMap<SymbolId, RuleBucket>,
    list_buckets: HashMap<SymbolId, RuleBucket>,
    generic_buckets: HashMap<SymbolId, RuleBucket>,
    by_rule_id: HashMap<u32, CompiledRule>,
    has_lazy_rules: HashSet<(SymbolId, SymbolId)>,
    passes_with_rules: HashSet<SymbolId>,
    defined_heads: HashSet<SymbolId>,
    total_rules: usize,
}

impl CompiledRewriter {
    /// Compiles all rewrite rules in `rules` into bucketed [`MatchOp`] bytecode programs.
    pub fn compile(rules: &ProgramRules) -> Self {
        let mut rewriter = Self::default();
        for (rule_index, rule) in rules.rewrite_rules.iter().enumerate() {
            let compiled = compile_rule(rule_index, rule);
            rewriter.by_rule_id.insert(rule.id.0, compiled.clone());
            rewriter.passes_with_rules.insert(rule.pass);
            rewriter.total_rules += 1;

            match &rule.pattern {
                TreePat::Apply { head, .. } => {
                    rewriter.defined_heads.insert(*head);
                    if compiled.is_lazy {
                        rewriter.has_lazy_rules.insert((rule.pass, *head));
                    }
                    rewriter
                        .apply_buckets
                        .entry((rule.pass, *head))
                        .or_default()
                        .push(compiled);
                }
                TreePat::Tuple(_) => {
                    rewriter
                        .tuple_buckets
                        .entry(rule.pass)
                        .or_default()
                        .push(compiled);
                }
                TreePat::List(_) => {
                    rewriter
                        .list_buckets
                        .entry(rule.pass)
                        .or_default()
                        .push(compiled);
                }
                _ => {
                    rewriter
                        .generic_buckets
                        .entry(rule.pass)
                        .or_default()
                        .push(compiled);
                }
            }
        }
        rewriter
    }

    /// Returns `true` if `pass` has at least one compiled rewrite rule.
    #[inline]
    pub fn has_rules_for_pass(&self, pass: SymbolId) -> bool {
        self.passes_with_rules.contains(&pass)
    }

    /// Returns `true` if `(pass, head)` has at least one lazy-capture rule (`'x`).
    #[inline]
    pub fn has_lazy_rules_for(&self, pass: SymbolId, head: SymbolId) -> bool {
        self.has_lazy_rules.contains(&(pass, head))
    }

    /// Total number of compiled rewrite rules across all passes.
    #[inline]
    pub fn compiled_rule_count(&self) -> usize {
        self.total_rules
    }

    /// Returns the compiled rule bytecode for a specific [`RuleId`], if present.
    pub fn compiled_rule(&self, id: RuleId) -> Option<&CompiledRule> {
        self.by_rule_id.get(&id.0)
    }

    /// Executes `pass` on `root` until fixpoint convergence (or a step/node/runtime limit).
    #[allow(clippy::too_many_arguments)]
    pub fn run_pass(
        &self,
        pass: SymbolId,
        root: NodeId,
        rules: &ProgramRules,
        interner: &mut Interner,
        arena: &mut Arena,
        config: &RewriteConfig,
        step_counter: &mut u32,
        trace: &mut Vec<TraceEvent>,
        rule_hits: &mut BTreeMap<String, u32>,
    ) -> PassRunResult {
        let (result, _metrics) = self.run_pass_internal(
            pass,
            root,
            rules,
            interner,
            arena,
            config,
            step_counter,
            trace,
            rule_hits,
        );
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn run_pass_internal(
        &self,
        pass: SymbolId,
        root: NodeId,
        rules: &ProgramRules,
        interner: &mut Interner,
        arena: &mut Arena,
        config: &RewriteConfig,
        step_counter: &mut u32,
        trace: &mut Vec<TraceEvent>,
        rule_hits: &mut BTreeMap<String, u32>,
    ) -> (PassRunResult, RunMetrics) {
        let mut ctx = RewriteCtx {
            rules,
            interner,
            arena,
            config: *config,
            step_counter,
            local_steps: 0,
            local_hits: HashMap::new(),
            nf: NfCache::with_capacity(rules.passes.len(), 0),
            scratch: MatchScratch::new(),
            metrics: RunMetrics::default(),
        };
        ctx.nf.ensure_len(ctx.arena.len());

        let result = if config.record_trace {
            self.run_traced_loop(pass, root, &mut ctx, trace)
        } else {
            self.run_fast_normalize(pass, root, &mut ctx)
        };

        // Flush integer hit counters into string-keyed BTreeMap once per pass.
        for (line, count) in ctx.local_hits {
            *rule_hits.entry(line.to_string()).or_insert(0) += count;
        }

        (result, ctx.metrics)
    }

    /// Traced single-step fixpoint loop: performs one redex reduction per iteration,
    /// rebuilds the spine up to `cur_root`, records exact whole-tree `before_ast` /
    /// `after_ast` snapshots, and skips converged subtrees in O(1) via `NfCache`.
    fn run_traced_loop(
        &self,
        pass: SymbolId,
        mut cur_root: NodeId,
        ctx: &mut RewriteCtx<'_>,
        trace: &mut Vec<TraceEvent>,
    ) -> PassRunResult {
        let epoch = ctx.nf.epoch_for(pass);
        loop {
            match self.step_once(pass, epoch, cur_root, ctx) {
                StepOutcome::Unchanged => {
                    return PassRunResult {
                        root: cur_root,
                        steps: ctx.local_steps,
                        status: RewriteStatus::Converged,
                        error: None,
                    };
                }
                StepOutcome::Rewritten { new_node, record } => {
                    let before_pretty = ctx.arena.pretty_print(cur_root, ctx.interner);
                    let after_pretty = ctx.arena.pretty_print(new_node, ctx.interner);
                    let before_ast = ctx.arena.to_ast_view(cur_root, ctx.interner);
                    let after_ast = ctx.arena.to_ast_view(new_node, ctx.interner);
                    trace.push(TraceEvent {
                        step: record.step,
                        pass: ctx.interner.resolve(record.pass).to_owned(),
                        rule_name: record.rule_name,
                        rule_line: record.rule_line,
                        matched_node_id: record.matched_node_id.as_u32(),
                        replacement_node_id: record.replacement_node_id.as_u32(),
                        matched_pretty: record.matched_pretty,
                        replacement_pretty: record.replacement_pretty,
                        before_pretty,
                        after_pretty,
                        before_ast,
                        after_ast,
                        bindings: record.bindings,
                        guard_eval: record.guard_eval,
                    });
                    cur_root = new_node;
                }
                StepOutcome::Aborted(status, error) => {
                    return PassRunResult {
                        root: cur_root,
                        steps: ctx.local_steps,
                        status,
                        error: Some(error),
                    };
                }
            }
        }
    }

    /// Zero-trace linear-time iterative normalization with `NfCache` (heap work-stack:
    /// stack-safe at arbitrary AST depth on Windows debug builds and 1 MB WASM stacks).
    fn run_fast_normalize(
        &self,
        pass: SymbolId,
        root: NodeId,
        ctx: &mut RewriteCtx<'_>,
    ) -> PassRunResult {
        let epoch = ctx.nf.epoch_for(pass);
        match self.normalize_fast(pass, epoch, root, ctx) {
            Ok(new_root) => PassRunResult {
                root: new_root,
                steps: ctx.local_steps,
                status: RewriteStatus::Converged,
                error: None,
            },
            Err((partial_root, status, error)) => PassRunResult {
                root: partial_root,
                steps: ctx.local_steps,
                status,
                error: Some(error),
            },
        }
    }

    /// Performs at most ONE rewrite step in `root_id` (following hybrid lazy pre-order +
    /// bottom-up order), stamping `nf` on converged subtrees.
    ///
    /// Uses an explicit heap work-stack (`Vec<StepFrame>`) so arbitrarily deep trees
    /// (1,000+ nested terms) never overflow the OS/WASM call stack.
    fn step_once(
        &self,
        root_pass: SymbolId,
        root_epoch: u32,
        root_id: NodeId,
        ctx: &mut RewriteCtx<'_>,
    ) -> StepOutcome {
        let mut frames: Vec<StepFrame> = Vec::with_capacity(64);
        let mut pass = root_pass;
        let mut epoch = root_epoch;
        let mut id = root_id;

        'descend: loop {
            if !ctx.nf.is_nf(id, epoch) {
                ctx.metrics.node_visits += 1;
                let span = ctx.arena.span_of(id);
                let tag = NodeTag::of(ctx.arena.get(id));

                match tag {
                    NodeTag::Quote => {
                        if let Some(outcome) = self.try_generic_rules(pass, id, ctx, true) {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        ctx.nf.mark_nf(id, epoch);
                    }
                    NodeTag::ForceReduce => {
                        let (target_pass, raw_expr) = match ctx.arena.get(id) {
                            NodeKind::ForceReduce { target_pass, expr } => (*target_pass, *expr),
                            _ => unreachable!(),
                        };
                        let eff_pass = target_pass.unwrap_or(pass);
                        let eff_epoch = ctx.nf.epoch_for(eff_pass);
                        let inner = match ctx.arena.get(raw_expr) {
                            NodeKind::Quote(unquoted) => *unquoted,
                            _ => raw_expr,
                        };
                        if let Some(outcome) =
                            self.try_dynamic_rule_invocation(eff_pass, id, inner, ctx, true)
                        {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        frames.push(StepFrame::ForceReduce {
                            orig_id: id,
                            span,
                            target_pass,
                            eff_pass,
                            inner,
                        });
                        pass = eff_pass;
                        epoch = eff_epoch;
                        id = inner;
                        continue 'descend;
                    }
                    NodeTag::Apply { head, is_extern } => {
                        // 1. Pre-order lazy interception before reducing children.
                        if self.has_lazy_rules.contains(&(pass, head))
                            && let Some(outcome) =
                                self.try_apply_rules(pass, head, id, true, ctx, true)
                        {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        // 2. Descend into first child if any.
                        let first_and_len = match ctx.arena.get(id) {
                            NodeKind::Apply { args, .. } => args.first().map(|&c| (c, args.len())),
                            _ => unreachable!(),
                        };
                        if let Some((first_child, arg_count)) = first_and_len {
                            frames.push(StepFrame::Apply {
                                pass,
                                epoch,
                                orig_id: id,
                                span,
                                head,
                                is_extern,
                                child_idx: 0,
                                arg_count,
                            });
                            id = first_child;
                            continue 'descend;
                        }
                        // Zero-arity Apply: try eager + generic rules right away.
                        if let Some(outcome) =
                            self.try_apply_rules(pass, head, id, false, ctx, true)
                        {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        if let Some(outcome) = self.try_generic_rules(pass, id, ctx, true) {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        ctx.nf.mark_nf(id, epoch);
                    }
                    NodeTag::Tuple => {
                        let first_and_len = match ctx.arena.get(id) {
                            NodeKind::Tuple(es) => es.first().map(|&c| (c, es.len())),
                            _ => unreachable!(),
                        };
                        if let Some((first_child, len)) = first_and_len {
                            frames.push(StepFrame::Tuple {
                                pass,
                                epoch,
                                orig_id: id,
                                span,
                                child_idx: 0,
                                len,
                            });
                            id = first_child;
                            continue 'descend;
                        }
                        if let Some(outcome) = self.try_tuple_rules(pass, id, ctx, true) {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        if let Some(outcome) = self.try_generic_rules(pass, id, ctx, true) {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        ctx.nf.mark_nf(id, epoch);
                    }
                    NodeTag::List => {
                        let first_and_len = match ctx.arena.get(id) {
                            NodeKind::List(es) => es.first().map(|&c| (c, es.len())),
                            _ => unreachable!(),
                        };
                        if let Some((first_child, len)) = first_and_len {
                            frames.push(StepFrame::List {
                                pass,
                                epoch,
                                orig_id: id,
                                span,
                                child_idx: 0,
                                len,
                            });
                            id = first_child;
                            continue 'descend;
                        }
                        if let Some(outcome) = self.try_list_rules(pass, id, ctx, true) {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        if let Some(outcome) = self.try_generic_rules(pass, id, ctx, true) {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        ctx.nf.mark_nf(id, epoch);
                    }
                    NodeTag::Index { index } => {
                        let target = match ctx.arena.get(id) {
                            NodeKind::Index { target, .. } => *target,
                            _ => unreachable!(),
                        };
                        frames.push(StepFrame::Index {
                            pass,
                            epoch,
                            orig_id: id,
                            span,
                            index,
                        });
                        id = target;
                        continue 'descend;
                    }
                    NodeTag::LetBind => {
                        let (init, result_var, inj_len) = match ctx.arena.get(id) {
                            NodeKind::LetBind {
                                init,
                                result_var,
                                injections,
                                ..
                            } => (*init, *result_var, injections.len()),
                            _ => unreachable!(),
                        };
                        frames.push(StepFrame::LetBind {
                            pass,
                            epoch,
                            orig_id: id,
                            span,
                            result_var,
                            inj_len,
                            phase: 0,
                        });
                        id = init;
                        continue 'descend;
                    }
                    NodeTag::Atom => {
                        if let Some(outcome) = self.try_generic_rules(pass, id, ctx, true) {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        ctx.nf.mark_nf(id, epoch);
                    }
                }
            } else {
                ctx.metrics.nf_skips += 1;
            }

            // Current child returned `Unchanged`: unwind parent frames until we find the next
            // unvisited sibling or a parent rule that fires.
            while let Some(frame) = frames.pop() {
                match frame {
                    StepFrame::Apply {
                        pass: f_pass,
                        epoch: f_epoch,
                        orig_id,
                        span,
                        head,
                        is_extern,
                        child_idx,
                        arg_count,
                    } => {
                        let next = child_idx + 1;
                        if next < arg_count {
                            let next_child = match ctx.arena.get(orig_id) {
                                NodeKind::Apply { args, .. } => args[next],
                                _ => unreachable!(),
                            };
                            frames.push(StepFrame::Apply {
                                pass: f_pass,
                                epoch: f_epoch,
                                orig_id,
                                span,
                                head,
                                is_extern,
                                child_idx: next,
                                arg_count,
                            });
                            pass = f_pass;
                            epoch = f_epoch;
                            id = next_child;
                            continue 'descend;
                        }
                        if let Some(outcome) =
                            self.try_apply_rules(f_pass, head, orig_id, false, ctx, true)
                        {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        if let Some(outcome) = self.try_generic_rules(f_pass, orig_id, ctx, true) {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        ctx.nf.mark_nf(orig_id, f_epoch);
                    }
                    StepFrame::Tuple {
                        pass: f_pass,
                        epoch: f_epoch,
                        orig_id,
                        span,
                        child_idx,
                        len,
                    } => {
                        let next = child_idx + 1;
                        if next < len {
                            let next_child = match ctx.arena.get(orig_id) {
                                NodeKind::Tuple(es) => es[next],
                                _ => unreachable!(),
                            };
                            frames.push(StepFrame::Tuple {
                                pass: f_pass,
                                epoch: f_epoch,
                                orig_id,
                                span,
                                child_idx: next,
                                len,
                            });
                            pass = f_pass;
                            epoch = f_epoch;
                            id = next_child;
                            continue 'descend;
                        }
                        if let Some(outcome) = self.try_tuple_rules(f_pass, orig_id, ctx, true) {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        if let Some(outcome) = self.try_generic_rules(f_pass, orig_id, ctx, true) {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        ctx.nf.mark_nf(orig_id, f_epoch);
                    }
                    StepFrame::List {
                        pass: f_pass,
                        epoch: f_epoch,
                        orig_id,
                        span,
                        child_idx,
                        len,
                    } => {
                        let next = child_idx + 1;
                        if next < len {
                            let next_child = match ctx.arena.get(orig_id) {
                                NodeKind::List(es) => es[next],
                                _ => unreachable!(),
                            };
                            frames.push(StepFrame::List {
                                pass: f_pass,
                                epoch: f_epoch,
                                orig_id,
                                span,
                                child_idx: next,
                                len,
                            });
                            pass = f_pass;
                            epoch = f_epoch;
                            id = next_child;
                            continue 'descend;
                        }
                        if let Some(outcome) = self.try_list_rules(f_pass, orig_id, ctx, true) {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        if let Some(outcome) = self.try_generic_rules(f_pass, orig_id, ctx, true) {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        ctx.nf.mark_nf(orig_id, f_epoch);
                    }
                    StepFrame::Index {
                        pass: f_pass,
                        epoch: f_epoch,
                        orig_id,
                        ..
                    } => {
                        if let Some(outcome) = self.try_generic_rules(f_pass, orig_id, ctx, true) {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        ctx.nf.mark_nf(orig_id, f_epoch);
                    }
                    StepFrame::LetBind {
                        pass: f_pass,
                        epoch: f_epoch,
                        orig_id,
                        span,
                        result_var,
                        inj_len,
                        phase,
                    } => {
                        let next_phase = phase + 1;
                        if next_phase <= inj_len {
                            let rhs = match ctx.arena.get(orig_id) {
                                NodeKind::LetBind { injections, .. } => {
                                    injections[next_phase - 1].2
                                }
                                _ => unreachable!(),
                            };
                            frames.push(StepFrame::LetBind {
                                pass: f_pass,
                                epoch: f_epoch,
                                orig_id,
                                span,
                                result_var,
                                inj_len,
                                phase: next_phase,
                            });
                            pass = f_pass;
                            epoch = f_epoch;
                            id = rhs;
                            continue 'descend;
                        } else if next_phase == inj_len + 1 {
                            let body = match ctx.arena.get(orig_id) {
                                NodeKind::LetBind { body, .. } => *body,
                                _ => unreachable!(),
                            };
                            frames.push(StepFrame::LetBind {
                                pass: f_pass,
                                epoch: f_epoch,
                                orig_id,
                                span,
                                result_var,
                                inj_len,
                                phase: next_phase,
                            });
                            pass = f_pass;
                            epoch = f_epoch;
                            id = body;
                            continue 'descend;
                        }
                        if let Some(outcome) = self.try_generic_rules(f_pass, orig_id, ctx, true) {
                            return rebuild_step_spine(frames, outcome, ctx);
                        }
                        ctx.nf.mark_nf(orig_id, f_epoch);
                    }
                    StepFrame::ForceReduce {
                        orig_id,
                        eff_pass,
                        inner,
                        ..
                    } => {
                        // `inner` reached normal form under `eff_pass`: unwrap `ForceReduce`!
                        if let Err((status, err)) = check_step_budget(ctx, eff_pass, 0) {
                            return StepOutcome::Aborted(status, err);
                        }
                        *ctx.step_counter += 1;
                        ctx.local_steps += 1;
                        let matched_pretty = ctx.arena.pretty_print(orig_id, ctx.interner);
                        let replacement_pretty = ctx.arena.pretty_print(inner, ctx.interner);
                        let outcome = StepOutcome::Rewritten {
                            new_node: inner,
                            record: StepRecord {
                                step: *ctx.step_counter,
                                pass: eff_pass,
                                rule_name: "reduce!".to_owned(),
                                rule_line: 0,
                                matched_node_id: orig_id,
                                replacement_node_id: inner,
                                matched_pretty,
                                replacement_pretty,
                                bindings: Vec::new(),
                                guard_eval: None,
                            },
                        };
                        return rebuild_step_spine(frames, outcome, ctx);
                    }
                }
            }

            return StepOutcome::Unchanged;
        }
    }

    /// Blazing-fast zero-trace iterative normalizer using an explicit heap work-stack
    /// (`Vec<FastFrame>`), avoiding call-stack overflow even at 10,000+ AST depth.
    fn normalize_fast(
        &self,
        root_pass: SymbolId,
        root_epoch: u32,
        root_id: NodeId,
        ctx: &mut RewriteCtx<'_>,
    ) -> Result<NodeId, (NodeId, RewriteStatus, Diagnostic)> {
        let mut frames: Vec<FastFrame> = Vec::with_capacity(64);
        let mut pass = root_pass;
        let mut epoch = root_epoch;
        let mut id = root_id;

        'enter: loop {
            let mut result = loop {
                if ctx.nf.is_nf(id, epoch) {
                    ctx.metrics.nf_skips += 1;
                    break id;
                }
                ctx.metrics.node_visits += 1;

                let span = ctx.arena.span_of(id);
                let tag = NodeTag::of(ctx.arena.get(id));

                match tag {
                    NodeTag::Quote => {
                        if let Some(outcome) = self.try_generic_rules(pass, id, ctx, false) {
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue;
                        }
                        ctx.nf.mark_nf(id, epoch);
                        break id;
                    }
                    NodeTag::ForceReduce => {
                        let (target_pass, raw_expr) = match ctx.arena.get(id) {
                            NodeKind::ForceReduce { target_pass, expr } => (*target_pass, *expr),
                            _ => unreachable!(),
                        };
                        let eff_pass = target_pass.unwrap_or(pass);
                        let eff_epoch = ctx.nf.epoch_for(eff_pass);
                        let inner = match ctx.arena.get(raw_expr) {
                            NodeKind::Quote(unquoted) => *unquoted,
                            _ => raw_expr,
                        };
                        if let Some(outcome) =
                            self.try_dynamic_rule_invocation(eff_pass, id, inner, ctx, false)
                        {
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue;
                        }
                        frames.push(FastFrame::ForceReduce {
                            outer_pass: pass,
                            outer_epoch: epoch,
                            eff_pass,
                        });
                        pass = eff_pass;
                        epoch = eff_epoch;
                        id = inner;
                        continue 'enter;
                    }
                    NodeTag::Apply { head, is_extern } => {
                        let has_lazy = self.has_lazy_rules.contains(&(pass, head));
                        if has_lazy
                            && let Some(outcome) =
                                self.try_apply_rules(pass, head, id, true, ctx, false)
                        {
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue;
                        }
                        let orig_args = match ctx.arena.get(id) {
                            NodeKind::Apply { args, .. } => args.clone(),
                            _ => unreachable!(),
                        };
                        if let Some(&first_arg) = orig_args.first() {
                            let cap = orig_args.len();
                            frames.push(FastFrame::Apply {
                                pass,
                                epoch,
                                orig_id: id,
                                span,
                                head,
                                is_extern,
                                has_lazy,
                                orig_args,
                                new_args: Vec::with_capacity(cap),
                                next_idx: 1,
                                changed: false,
                            });
                            id = first_arg;
                            continue 'enter;
                        }
                        if let Some(outcome) =
                            self.try_apply_rules(pass, head, id, false, ctx, false)
                        {
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue;
                        }
                        if let Some(outcome) = self.try_generic_rules(pass, id, ctx, false) {
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue;
                        }
                        ctx.nf.mark_nf(id, epoch);
                        break id;
                    }
                    NodeTag::Tuple => {
                        let orig_elems = match ctx.arena.get(id) {
                            NodeKind::Tuple(es) => es.clone(),
                            _ => unreachable!(),
                        };
                        if let Some(&first_elem) = orig_elems.first() {
                            let cap = orig_elems.len();
                            frames.push(FastFrame::Tuple {
                                pass,
                                epoch,
                                orig_id: id,
                                span,
                                orig_elems,
                                new_elems: Vec::with_capacity(cap),
                                next_idx: 1,
                                changed: false,
                            });
                            id = first_elem;
                            continue 'enter;
                        }
                        if let Some(outcome) = self.try_tuple_rules(pass, id, ctx, false) {
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue;
                        }
                        if let Some(outcome) = self.try_generic_rules(pass, id, ctx, false) {
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue;
                        }
                        ctx.nf.mark_nf(id, epoch);
                        break id;
                    }
                    NodeTag::List => {
                        let orig_elems = match ctx.arena.get(id) {
                            NodeKind::List(es) => es.clone(),
                            _ => unreachable!(),
                        };
                        if let Some(&first_elem) = orig_elems.first() {
                            let cap = orig_elems.len();
                            frames.push(FastFrame::List {
                                pass,
                                epoch,
                                orig_id: id,
                                span,
                                orig_elems,
                                new_elems: Vec::with_capacity(cap),
                                next_idx: 1,
                                changed: false,
                            });
                            id = first_elem;
                            continue 'enter;
                        }
                        if let Some(outcome) = self.try_list_rules(pass, id, ctx, false) {
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue;
                        }
                        if let Some(outcome) = self.try_generic_rules(pass, id, ctx, false) {
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue;
                        }
                        ctx.nf.mark_nf(id, epoch);
                        break id;
                    }
                    NodeTag::Index { index } => {
                        let target = match ctx.arena.get(id) {
                            NodeKind::Index { target, .. } => *target,
                            _ => unreachable!(),
                        };
                        frames.push(FastFrame::Index {
                            pass,
                            epoch,
                            orig_id: id,
                            span,
                            orig_target: target,
                            index,
                        });
                        id = target;
                        continue 'enter;
                    }
                    NodeTag::LetBind => {
                        let (init, result_var, injections, body) = match ctx.arena.get(id) {
                            NodeKind::LetBind {
                                init,
                                result_var,
                                injections,
                                body,
                            } => (*init, *result_var, injections.clone(), *body),
                            _ => unreachable!(),
                        };
                        let inj_cap = injections.len();
                        frames.push(FastFrame::LetBind {
                            pass,
                            epoch,
                            orig_id: id,
                            span,
                            result_var,
                            orig_init: init,
                            new_init: init,
                            orig_injections: injections,
                            new_injections: Vec::with_capacity(inj_cap),
                            orig_body: body,
                            phase: 0,
                            changed: false,
                        });
                        id = init;
                        continue 'enter;
                    }
                    NodeTag::Atom => {
                        if let Some(outcome) = self.try_generic_rules(pass, id, ctx, false) {
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue;
                        }
                        ctx.nf.mark_nf(id, epoch);
                        break id;
                    }
                }
            };

            // Unwind completed `result` into parent frames.
            while let Some(frame) = frames.pop() {
                match frame {
                    FastFrame::ForceReduce {
                        outer_pass,
                        outer_epoch,
                        eff_pass,
                    } => {
                        if let Err((status, err)) = check_step_budget(ctx, eff_pass, 0) {
                            return Err((result, status, err));
                        }
                        *ctx.step_counter += 1;
                        ctx.local_steps += 1;
                        pass = outer_pass;
                        epoch = outer_epoch;
                        id = result;
                        continue 'enter;
                    }
                    FastFrame::Apply {
                        pass: f_pass,
                        epoch: f_epoch,
                        orig_id,
                        span,
                        head,
                        is_extern,
                        has_lazy,
                        orig_args,
                        mut new_args,
                        next_idx,
                        mut changed,
                    } => {
                        let prev_idx = next_idx - 1;
                        changed |= result != orig_args[prev_idx];
                        new_args.push(result);
                        if next_idx < orig_args.len() {
                            let next_arg = orig_args[next_idx];
                            frames.push(FastFrame::Apply {
                                pass: f_pass,
                                epoch: f_epoch,
                                orig_id,
                                span,
                                head,
                                is_extern,
                                has_lazy,
                                orig_args,
                                new_args,
                                next_idx: next_idx + 1,
                                changed,
                            });
                            pass = f_pass;
                            epoch = f_epoch;
                            id = next_arg;
                            continue 'enter;
                        }
                        let mut node = orig_id;
                        if changed {
                            node = alloc_checked(
                                ctx,
                                NodeKind::Apply {
                                    head,
                                    is_extern,
                                    args: new_args,
                                },
                                span,
                                f_pass,
                                0,
                            )
                            .map_err(|(s, e)| (root_id, s, e))?;
                            if has_lazy
                                && let Some(outcome) =
                                    self.try_apply_rules(f_pass, head, node, true, ctx, false)
                            {
                                pass = f_pass;
                                epoch = f_epoch;
                                id = unwrap_fast_outcome(outcome, root_id)?;
                                continue 'enter;
                            }
                        }
                        if let Some(outcome) =
                            self.try_apply_rules(f_pass, head, node, false, ctx, false)
                        {
                            pass = f_pass;
                            epoch = f_epoch;
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue 'enter;
                        }
                        if let Some(outcome) = self.try_generic_rules(f_pass, node, ctx, false) {
                            pass = f_pass;
                            epoch = f_epoch;
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue 'enter;
                        }
                        ctx.nf.mark_nf(node, f_epoch);
                        result = node;
                    }
                    FastFrame::Tuple {
                        pass: f_pass,
                        epoch: f_epoch,
                        orig_id,
                        span,
                        orig_elems,
                        mut new_elems,
                        next_idx,
                        mut changed,
                    } => {
                        let prev_idx = next_idx - 1;
                        changed |= result != orig_elems[prev_idx];
                        new_elems.push(result);
                        if next_idx < orig_elems.len() {
                            let next_el = orig_elems[next_idx];
                            frames.push(FastFrame::Tuple {
                                pass: f_pass,
                                epoch: f_epoch,
                                orig_id,
                                span,
                                orig_elems,
                                new_elems,
                                next_idx: next_idx + 1,
                                changed,
                            });
                            pass = f_pass;
                            epoch = f_epoch;
                            id = next_el;
                            continue 'enter;
                        }
                        let mut node = orig_id;
                        if changed {
                            node = alloc_checked(ctx, NodeKind::Tuple(new_elems), span, f_pass, 0)
                                .map_err(|(s, e)| (root_id, s, e))?;
                        }
                        if let Some(outcome) = self.try_tuple_rules(f_pass, node, ctx, false) {
                            pass = f_pass;
                            epoch = f_epoch;
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue 'enter;
                        }
                        if let Some(outcome) = self.try_generic_rules(f_pass, node, ctx, false) {
                            pass = f_pass;
                            epoch = f_epoch;
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue 'enter;
                        }
                        ctx.nf.mark_nf(node, f_epoch);
                        result = node;
                    }
                    FastFrame::List {
                        pass: f_pass,
                        epoch: f_epoch,
                        orig_id,
                        span,
                        orig_elems,
                        mut new_elems,
                        next_idx,
                        mut changed,
                    } => {
                        let prev_idx = next_idx - 1;
                        changed |= result != orig_elems[prev_idx];
                        new_elems.push(result);
                        if next_idx < orig_elems.len() {
                            let next_el = orig_elems[next_idx];
                            frames.push(FastFrame::List {
                                pass: f_pass,
                                epoch: f_epoch,
                                orig_id,
                                span,
                                orig_elems,
                                new_elems,
                                next_idx: next_idx + 1,
                                changed,
                            });
                            pass = f_pass;
                            epoch = f_epoch;
                            id = next_el;
                            continue 'enter;
                        }
                        let mut node = orig_id;
                        if changed {
                            node = alloc_checked(ctx, NodeKind::List(new_elems), span, f_pass, 0)
                                .map_err(|(s, e)| (root_id, s, e))?;
                        }
                        if let Some(outcome) = self.try_list_rules(f_pass, node, ctx, false) {
                            pass = f_pass;
                            epoch = f_epoch;
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue 'enter;
                        }
                        if let Some(outcome) = self.try_generic_rules(f_pass, node, ctx, false) {
                            pass = f_pass;
                            epoch = f_epoch;
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue 'enter;
                        }
                        ctx.nf.mark_nf(node, f_epoch);
                        result = node;
                    }
                    FastFrame::Index {
                        pass: f_pass,
                        epoch: f_epoch,
                        orig_id,
                        span,
                        orig_target,
                        index,
                    } => {
                        let mut node = orig_id;
                        if result != orig_target {
                            node = alloc_checked(
                                ctx,
                                NodeKind::Index {
                                    target: result,
                                    index,
                                },
                                span,
                                f_pass,
                                0,
                            )
                            .map_err(|(s, e)| (root_id, s, e))?;
                        }
                        if let Some(outcome) = self.try_generic_rules(f_pass, node, ctx, false) {
                            pass = f_pass;
                            epoch = f_epoch;
                            id = unwrap_fast_outcome(outcome, root_id)?;
                            continue 'enter;
                        }
                        ctx.nf.mark_nf(node, f_epoch);
                        result = node;
                    }
                    FastFrame::LetBind {
                        pass: f_pass,
                        epoch: f_epoch,
                        orig_id,
                        span,
                        result_var,
                        orig_init,
                        mut new_init,
                        orig_injections,
                        mut new_injections,
                        orig_body,
                        phase,
                        mut changed,
                    } => {
                        let inj_len = orig_injections.len();
                        if phase == 0 {
                            changed |= result != orig_init;
                            new_init = result;
                        } else if phase <= inj_len {
                            let (inj_name, bid, orig_rhs) = orig_injections[phase - 1];
                            changed |= result != orig_rhs;
                            new_injections.push((inj_name, bid, result));
                        } else {
                            // `body` completed!
                            changed |= result != orig_body;
                            let mut node = orig_id;
                            if changed {
                                node = alloc_checked(
                                    ctx,
                                    NodeKind::LetBind {
                                        init: new_init,
                                        result_var,
                                        injections: new_injections,
                                        body: result,
                                    },
                                    span,
                                    f_pass,
                                    0,
                                )
                                .map_err(|(s, e)| (root_id, s, e))?;
                            }
                            if let Some(outcome) =
                                self.try_generic_rules(f_pass, node, ctx, false)
                            {
                                pass = f_pass;
                                epoch = f_epoch;
                                id = unwrap_fast_outcome(outcome, root_id)?;
                                continue 'enter;
                            }
                            ctx.nf.mark_nf(node, f_epoch);
                            result = node;
                            continue;
                        }

                        let next_phase = phase + 1;
                        let next_id = if next_phase <= inj_len {
                            orig_injections[next_phase - 1].2
                        } else {
                            orig_body
                        };
                        frames.push(FastFrame::LetBind {
                            pass: f_pass,
                            epoch: f_epoch,
                            orig_id,
                            span,
                            result_var,
                            orig_init,
                            new_init,
                            orig_injections,
                            new_injections,
                            orig_body,
                            phase: next_phase,
                            changed,
                        });
                        pass = f_pass;
                        epoch = f_epoch;
                        id = next_id;
                        continue 'enter;
                    }
                }
            }

            return Ok(result);
        }
    }

    // ------------------------------------------------------------------------
    // Rule Bucket Probing (kept out-of-line so recursive frames stay compact)
    // ------------------------------------------------------------------------

    #[inline(never)]
    fn try_apply_rules(
        &self,
        pass: SymbolId,
        head: SymbolId,
        node: NodeId,
        lazy_only: bool,
        ctx: &mut RewriteCtx<'_>,
        record_trace: bool,
    ) -> Option<StepOutcome> {
        let bucket = self.apply_buckets.get(&(pass, head))?;
        let slice = if lazy_only {
            &bucket.lazy_rules
        } else {
            &bucket.eager_rules
        };
        self.try_rule_slice(pass, node, slice, ctx, record_trace)
    }

    #[inline(never)]
    fn try_tuple_rules(
        &self,
        pass: SymbolId,
        node: NodeId,
        ctx: &mut RewriteCtx<'_>,
        record_trace: bool,
    ) -> Option<StepOutcome> {
        let bucket = self.tuple_buckets.get(&pass)?;
        if let Some(out) = self.try_rule_slice(pass, node, &bucket.lazy_rules, ctx, record_trace) {
            return Some(out);
        }
        self.try_rule_slice(pass, node, &bucket.eager_rules, ctx, record_trace)
    }

    #[inline(never)]
    fn try_list_rules(
        &self,
        pass: SymbolId,
        node: NodeId,
        ctx: &mut RewriteCtx<'_>,
        record_trace: bool,
    ) -> Option<StepOutcome> {
        let bucket = self.list_buckets.get(&pass)?;
        if let Some(out) = self.try_rule_slice(pass, node, &bucket.lazy_rules, ctx, record_trace) {
            return Some(out);
        }
        self.try_rule_slice(pass, node, &bucket.eager_rules, ctx, record_trace)
    }

    #[inline(never)]
    fn try_generic_rules(
        &self,
        pass: SymbolId,
        node: NodeId,
        ctx: &mut RewriteCtx<'_>,
        record_trace: bool,
    ) -> Option<StepOutcome> {
        let bucket = self.generic_buckets.get(&pass)?;
        if let Some(out) = self.try_rule_slice(pass, node, &bucket.lazy_rules, ctx, record_trace) {
            return Some(out);
        }
        self.try_rule_slice(pass, node, &bucket.eager_rules, ctx, record_trace)
    }

    /// Supports explicit invocation of a dynamically generated [`NodeKind::RuleValue`]
    /// inside `ForceReduce`: `reduce!(reduce(<rule#id>, target))` or `reduce!(LambdaReduce(<rule#id>, target))`.
    #[inline(never)]
    fn try_dynamic_rule_invocation(
        &self,
        pass: SymbolId,
        force_node: NodeId,
        inner: NodeId,
        ctx: &mut RewriteCtx<'_>,
        record_trace: bool,
    ) -> Option<StepOutcome> {
        let (rule_id, target) = match ctx.arena.get(inner) {
            NodeKind::Apply { head, args, .. }
                if (*head == sym::REDUCE || *head == sym::LAMBDA_REDUCE) && args.len() == 2 =>
            {
                match ctx.arena.get(args[0]) {
                    NodeKind::RuleValue(rid) => (*rid, args[1]),
                    _ => return None,
                }
            }
            _ => return None,
        };
        let compiled = self.by_rule_id.get(&rule_id)?;
        let mut outcome = self.try_compiled_rule(pass, target, compiled, ctx, record_trace)?;
        // Anchor matched_node_id at `force_node` when replacing the entire ForceReduce wrapper.
        if let StepOutcome::Rewritten { ref mut record, .. } = outcome
            && record_trace
        {
            record.matched_node_id = force_node;
            record.matched_pretty = ctx.arena.pretty_print(force_node, ctx.interner);
        }
        Some(outcome)
    }

    fn try_rule_slice(
        &self,
        pass: SymbolId,
        node: NodeId,
        rules_slice: &[CompiledRule],
        ctx: &mut RewriteCtx<'_>,
        record_trace: bool,
    ) -> Option<StepOutcome> {
        for compiled in rules_slice {
            if let Some(outcome) = self.try_compiled_rule(pass, node, compiled, ctx, record_trace) {
                return Some(outcome);
            }
        }
        None
    }

    fn try_compiled_rule(
        &self,
        pass: SymbolId,
        node: NodeId,
        compiled: &CompiledRule,
        ctx: &mut RewriteCtx<'_>,
        record_trace: bool,
    ) -> Option<StepOutcome> {
        // 1. Execute flat MatchOp bytecode with zero heap allocations.
        if !exec_match_program(&compiled.ops, compiled.slots.len(), node, ctx.arena, &mut ctx.scratch)
        {
            return None;
        }

        let rule = &ctx.rules.rewrite_rules[compiled.rule_index];
        let redex_span = ctx.arena.span_of(node);

        // 2. Materialize matched slots (including any deferred variadic slices) into MetaEnv.
        let mut env = MetaEnv::with_capacity(compiled.slots.len() + 2);
        let mut base_bindings: Vec<BindingView> = if record_trace {
            Vec::with_capacity(compiled.slots.len() + 2)
        } else {
            Vec::new()
        };

        for (i, meta) in compiled.slots.iter().enumerate() {
            let bound_node = match ctx.scratch.slots[i] {
                SlotVal::Node(nid) => nid,
                SlotVal::Slice {
                    parent,
                    start,
                    end,
                    as_list,
                } => {
                    let elems = slice_children(ctx.arena, parent, start, end);
                    let kind = if as_list {
                        NodeKind::List(elems)
                    } else {
                        NodeKind::Tuple(elems)
                    };
                    match alloc_checked(ctx, kind, redex_span, pass, rule.line) {
                        Ok(nid) => nid,
                        Err((status, err)) => return Some(StepOutcome::Aborted(status, err)),
                    }
                }
                SlotVal::Unset => continue,
            };
            env.insert(meta.name, bound_node);
            if record_trace {
                base_bindings.push(BindingView {
                    name: ctx.interner.resolve(meta.name).to_owned(),
                    value: ctx.arena.pretty_print(bound_node, ctx.interner),
                    lazy: meta.lazy,
                    injected: meta.injected,
                });
            }
        }

        // 3. Evaluate branches sequentially (setup_lets -> guard -> template instantiation).
        match self.eval_branches(
            &rule.branches,
            &env,
            redex_span,
            pass,
            rule.line,
            ctx,
            record_trace,
        ) {
            Ok(Some(branch_res)) => {
                if let Err((status, err)) = check_step_budget(ctx, pass, rule.line) {
                    return Some(StepOutcome::Aborted(status, err));
                }
                *ctx.step_counter += 1;
                ctx.local_steps += 1;
                if rule.line > 0 {
                    *ctx.local_hits.entry(rule.line).or_insert(0) += 1;
                }

                let record = if record_trace {
                    let mut bindings = base_bindings;
                    bindings.extend(branch_res.extra_bindings);
                    StepRecord {
                        step: *ctx.step_counter,
                        pass,
                        rule_name: rule.name.clone(),
                        rule_line: rule.line,
                        matched_node_id: node,
                        replacement_node_id: branch_res.node,
                        matched_pretty: ctx.arena.pretty_print(node, ctx.interner),
                        replacement_pretty: ctx.arena.pretty_print(branch_res.node, ctx.interner),
                        bindings,
                        guard_eval: branch_res.guard_eval,
                    }
                } else {
                    StepRecord::empty()
                };
                Some(StepOutcome::Rewritten {
                    new_node: branch_res.node,
                    record,
                })
            }
            Ok(None) => None,
            Err((status, err)) => Some(StepOutcome::Aborted(status, err)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_branches(
        &self,
        branches: &[RuleBranch],
        base_env: &MetaEnv,
        span: Span,
        pass: SymbolId,
        rule_line: u32,
        ctx: &mut RewriteCtx<'_>,
        record_trace: bool,
    ) -> Result<Option<BranchEvalResult>, (RewriteStatus, Diagnostic)> {
        for branch in branches {
            // Evaluate `setup_lets` sequentially into branch-local MetaEnv.
            let mut owned_env: Option<MetaEnv> = None;
            let mut let_bindings: Vec<BindingView> = Vec::new();
            if !branch.setup_lets.is_empty() {
                let mut local = base_env.clone();
                for (let_name, let_expr) in &branch.setup_lets {
                    let val = meta_eval::eval_meta(
                        let_expr,
                        &local,
                        ctx.arena,
                        ctx.interner,
                        &ctx.rules.externs,
                    )
                    .map_err(|e| meta_err_to_diag(e, pass, rule_line, ctx.interner))?;
                    let nid = val.into_node(ctx.arena, span, &ctx.rules.externs);
                    check_node_budget(ctx, pass, rule_line)?;
                    local.insert(*let_name, nid);
                    if record_trace {
                        let_bindings.push(BindingView {
                            name: ctx.interner.resolve(*let_name).to_owned(),
                            value: ctx.arena.pretty_print(nid, ctx.interner),
                            lazy: false,
                            injected: false,
                        });
                    }
                }
                owned_env = Some(local);
            }
            let env = owned_env.as_ref().unwrap_or(base_env);

            // Evaluate optional `where` guard.
            let guard_eval = if let Some(guard) = &branch.guard {
                let (passed, text) = meta_eval::eval_guard(
                    guard,
                    env,
                    ctx.arena,
                    ctx.interner,
                    &ctx.rules.externs,
                )
                .map_err(|e| meta_err_to_diag(e, pass, rule_line, ctx.interner))?;
                if !passed {
                    continue;
                }
                Some(text)
            } else {
                None
            };

            // Instantiate template (or recursively resolve `NestedBranches`).
            if let Template::NestedBranches {
                setup_lets,
                branches: nested_branches,
            } = &branch.template
            {
                let mut nested_env = env.clone();
                let mut nested_lets = let_bindings;
                for (let_name, let_expr) in setup_lets {
                    let val = meta_eval::eval_meta(
                        let_expr,
                        &nested_env,
                        ctx.arena,
                        ctx.interner,
                        &ctx.rules.externs,
                    )
                    .map_err(|e| meta_err_to_diag(e, pass, rule_line, ctx.interner))?;
                    let nid = val.into_node(ctx.arena, span, &ctx.rules.externs);
                    check_node_budget(ctx, pass, rule_line)?;
                    nested_env.insert(*let_name, nid);
                    if record_trace {
                        nested_lets.push(BindingView {
                            name: ctx.interner.resolve(*let_name).to_owned(),
                            value: ctx.arena.pretty_print(nid, ctx.interner),
                            lazy: false,
                            injected: false,
                        });
                    }
                }
                if let Some(mut inner_res) = self.eval_branches(
                    nested_branches,
                    &nested_env,
                    span,
                    pass,
                    rule_line,
                    ctx,
                    record_trace,
                )? {
                    let combined_guard = match (guard_eval, inner_res.guard_eval) {
                        (Some(a), Some(b)) => Some(format!("{a}; {b}")),
                        (Some(a), None) => Some(a),
                        (None, Some(b)) => Some(b),
                        (None, None) => None,
                    };
                    nested_lets.extend(inner_res.extra_bindings);
                    inner_res.guard_eval = combined_guard;
                    inner_res.extra_bindings = nested_lets;
                    return Ok(Some(inner_res));
                }
                // No nested branch matched; fall through to the next outer branch.
                continue;
            }

            let mut extra_bindings = let_bindings;
            let node = self.instantiate_template(
                &branch.template,
                env,
                span,
                pass,
                rule_line,
                ctx,
                record_trace,
                &mut extra_bindings,
            )?;
            return Ok(Some(BranchEvalResult {
                node,
                guard_eval,
                extra_bindings,
            }));
        }
        Ok(None)
    }

    #[allow(clippy::too_many_arguments)]
    fn instantiate_template(
        &self,
        tmpl: &Template,
        env: &MetaEnv,
        span: Span,
        pass: SymbolId,
        rule_line: u32,
        ctx: &mut RewriteCtx<'_>,
        record_trace: bool,
        extra_bindings: &mut Vec<BindingView>,
    ) -> Result<NodeId, (RewriteStatus, Diagnostic)> {
        match tmpl {
            Template::Var(name) | Template::InjectRef(name) => {
                if let Some(&bound) = env.get(name) {
                    Ok(bound)
                } else {
                    alloc_checked(
                        ctx,
                        NodeKind::Var {
                            name: *name,
                            binder: None,
                        },
                        span,
                        pass,
                        rule_line,
                    )
                }
            }
            Template::Int(v) => alloc_checked(ctx, NodeKind::Int(*v), span, pass, rule_line),
            Template::Uint(v) => alloc_checked(ctx, NodeKind::Uint(*v), span, pass, rule_line),
            Template::Double(v) => alloc_checked(ctx, NodeKind::Double(*v), span, pass, rule_line),
            Template::Bool(b) => alloc_checked(ctx, NodeKind::Bool(*b), span, pass, rule_line),
            Template::Str(s) => alloc_checked(ctx, NodeKind::Str(*s), span, pass, rule_line),
            Template::Tuple(elems) => {
                let mut ids = Vec::with_capacity(elems.len());
                for e in elems {
                    ids.push(self.instantiate_template(
                        e,
                        env,
                        span,
                        pass,
                        rule_line,
                        ctx,
                        record_trace,
                        extra_bindings,
                    )?);
                }
                alloc_checked(ctx, NodeKind::Tuple(ids), span, pass, rule_line)
            }
            Template::List(elems) => {
                let mut ids = Vec::with_capacity(elems.len());
                for e in elems {
                    ids.push(self.instantiate_template(
                        e,
                        env,
                        span,
                        pass,
                        rule_line,
                        ctx,
                        record_trace,
                        extra_bindings,
                    )?);
                }
                alloc_checked(ctx, NodeKind::List(ids), span, pass, rule_line)
            }
            Template::Apply {
                head,
                is_extern,
                args,
            } => {
                let mut arg_ids = Vec::with_capacity(args.len());
                for a in args {
                    arg_ids.push(self.instantiate_template(
                        a,
                        env,
                        span,
                        pass,
                        rule_line,
                        ctx,
                        record_trace,
                        extra_bindings,
                    )?);
                }

                // Fallback compile-time meta evaluation for unhashed `head`/`tail`/`concat`
                // if a parser emits them as `Template::Apply` rather than `Template::MetaEval`
                // and no user rewrite rule defines that head symbol.
                if !*is_extern
                    && !self.defined_heads.contains(head)
                    && let Some(meta_node) =
                        try_inline_meta_apply(*head, &arg_ids, span, pass, rule_line, ctx)?
                {
                    return Ok(meta_node);
                }

                alloc_checked(
                    ctx,
                    NodeKind::Apply {
                        head: *head,
                        is_extern: *is_extern,
                        args: arg_ids,
                    },
                    span,
                    pass,
                    rule_line,
                )
            }
            Template::Index { target, index } => {
                let target_id = self.instantiate_template(
                    target,
                    env,
                    span,
                    pass,
                    rule_line,
                    ctx,
                    record_trace,
                    extra_bindings,
                )?;
                alloc_checked(
                    ctx,
                    NodeKind::Index {
                        target: target_id,
                        index: *index,
                    },
                    span,
                    pass,
                    rule_line,
                )
            }
            Template::Quote(inner) => {
                let inner_id = self.instantiate_template(
                    inner,
                    env,
                    span,
                    pass,
                    rule_line,
                    ctx,
                    record_trace,
                    extra_bindings,
                )?;
                alloc_checked(ctx, NodeKind::Quote(inner_id), span, pass, rule_line)
            }
            Template::ForceReduce { target_pass, expr } => {
                let expr_id = self.instantiate_template(
                    expr,
                    env,
                    span,
                    pass,
                    rule_line,
                    ctx,
                    record_trace,
                    extra_bindings,
                )?;
                alloc_checked(
                    ctx,
                    NodeKind::ForceReduce {
                        target_pass: *target_pass,
                        expr: expr_id,
                    },
                    span,
                    pass,
                    rule_line,
                )
            }
            Template::MetaEval(meta_expr) => {
                let val = meta_eval::eval_meta(
                    meta_expr,
                    env,
                    ctx.arena,
                    ctx.interner,
                    &ctx.rules.externs,
                )
                .map_err(|e| meta_err_to_diag(e, pass, rule_line, ctx.interner))?;
                let nid = val.into_node(ctx.arena, span, &ctx.rules.externs);
                check_node_budget(ctx, pass, rule_line)?;
                Ok(nid)
            }
            Template::LetInject {
                init,
                result_var,
                injections,
                body,
            } => {
                let init_id = self.instantiate_template(
                    init,
                    env,
                    span,
                    pass,
                    rule_line,
                    ctx,
                    record_trace,
                    extra_bindings,
                )?;

                let mut built_injections: Vec<(SymbolId, u32, NodeId)> =
                    Vec::with_capacity(injections.len());
                let mut binder_pairs: Vec<(SymbolId, u32)> = Vec::with_capacity(injections.len());

                for (slot_sym, rhs_meta) in injections {
                    // If `slot_sym` (e.g. `$t0`) was bound to a captured `Var { name, .. }`,
                    // inject using that captured variable name; otherwise use `slot_sym` directly.
                    let inj_name = match env.get(slot_sym) {
                        Some(&bound_id) => match ctx.arena.get(bound_id) {
                            NodeKind::Var { name, .. } => *name,
                            _ => *slot_sym,
                        },
                        None => *slot_sym,
                    };
                    let bid = ctx.arena.fresh_binder();
                    let rhs_id = lower_injection_rhs(
                        rhs_meta,
                        *result_var,
                        env,
                        span,
                        pass,
                        rule_line,
                        ctx,
                    )?;
                    built_injections.push((inj_name, bid, rhs_id));
                    binder_pairs.push((inj_name, bid));
                    if record_trace {
                        extra_bindings.push(BindingView {
                            name: ctx.interner.resolve(inj_name).to_owned(),
                            value: ctx.arena.pretty_print(rhs_id, ctx.interner),
                            lazy: false,
                            injected: true,
                        });
                    }
                }

                let raw_body = self.instantiate_template(
                    body,
                    env,
                    span,
                    pass,
                    rule_line,
                    ctx,
                    record_trace,
                    extra_bindings,
                )?;
                let bound_body =
                    ctx.arena
                        .bind_free_vars(raw_body, &binder_pairs, &ctx.rules.externs);
                check_node_budget(ctx, pass, rule_line)?;

                alloc_checked(
                    ctx,
                    NodeKind::LetBind {
                        init: init_id,
                        result_var: *result_var,
                        injections: built_injections,
                        body: bound_body,
                    },
                    span,
                    pass,
                    rule_line,
                )
            }
            Template::NestedBranches {
                setup_lets,
                branches,
            } => {
                let mut nested_env = env.clone();
                for (let_name, let_expr) in setup_lets {
                    let val = meta_eval::eval_meta(
                        let_expr,
                        &nested_env,
                        ctx.arena,
                        ctx.interner,
                        &ctx.rules.externs,
                    )
                    .map_err(|e| meta_err_to_diag(e, pass, rule_line, ctx.interner))?;
                    let nid = val.into_node(ctx.arena, span, &ctx.rules.externs);
                    check_node_budget(ctx, pass, rule_line)?;
                    nested_env.insert(*let_name, nid);
                    if record_trace {
                        extra_bindings.push(BindingView {
                            name: ctx.interner.resolve(*let_name).to_owned(),
                            value: ctx.arena.pretty_print(nid, ctx.interner),
                            lazy: false,
                            injected: false,
                        });
                    }
                }
                match self.eval_branches(
                    branches,
                    &nested_env,
                    span,
                    pass,
                    rule_line,
                    ctx,
                    record_trace,
                )? {
                    Some(res) => {
                        extra_bindings.extend(res.extra_bindings);
                        Ok(res.node)
                    }
                    None => Err((
                        RewriteStatus::RuntimeError,
                        Diagnostic {
                            stage: ctx.interner.resolve(pass).to_owned(),
                            message: "no nested rewrite branch guard matched inside template"
                                .to_owned(),
                            line: rule_line,
                            col: 0,
                        },
                    )),
                }
            }
        }
    }
}

// ============================================================================
// Pattern -> MatchOp Bytecode Compiler
// ============================================================================

fn compile_rule(rule_index: usize, rule: &RewriteRule) -> CompiledRule {
    let mut compiler = PatternCompiler {
        ops: Vec::with_capacity(16),
        slots: Vec::with_capacity(4),
        var_to_slot: HashMap::new(),
    };
    compiler.compile_pat(&rule.pattern);
    CompiledRule {
        rule_index,
        rule_id: rule.id,
        line: rule.line,
        is_lazy: rule.has_lazy_param || rule.pattern.has_lazy(),
        ops: compiler.ops,
        slots: compiler.slots,
    }
}

struct PatternCompiler {
    ops: Vec<MatchOp>,
    slots: Vec<SlotMeta>,
    var_to_slot: HashMap<SymbolId, u16>,
}

impl PatternCompiler {
    fn alloc_or_get_slot(
        &mut self,
        name: SymbolId,
        lazy: bool,
        injected: bool,
        variadic: bool,
    ) -> (u16, bool) {
        if let Some(&existing) = self.var_to_slot.get(&name) {
            (existing, true)
        } else {
            let slot = self.slots.len() as u16;
            self.slots.push(SlotMeta {
                name,
                lazy,
                injected,
                variadic,
            });
            self.var_to_slot.insert(name, slot);
            (slot, false)
        }
    }

    fn compile_pat(&mut self, pat: &TreePat) {
        match pat {
            TreePat::Any(name) => {
                let (slot, exists) = self.alloc_or_get_slot(*name, false, false, false);
                if exists {
                    self.ops.push(MatchOp::CheckEqualSlot(slot));
                } else {
                    self.ops.push(MatchOp::BindSlot(slot));
                }
            }
            TreePat::Lazy(name) => {
                let (slot, exists) = self.alloc_or_get_slot(*name, true, false, false);
                if exists {
                    self.ops.push(MatchOp::CheckEqualSlot(slot));
                } else {
                    self.ops.push(MatchOp::BindSlot(slot));
                }
            }
            TreePat::InjectBinder(name) => {
                self.ops.push(MatchOp::CheckVar);
                let (slot, exists) = self.alloc_or_get_slot(*name, false, true, false);
                if exists {
                    self.ops.push(MatchOp::CheckEqualSlot(slot));
                } else {
                    self.ops.push(MatchOp::BindSlot(slot));
                }
            }
            TreePat::Variadic { name, .. } => {
                // Standalone top-level variadic binds current node directly.
                let (slot, exists) = self.alloc_or_get_slot(*name, false, false, true);
                if exists {
                    self.ops.push(MatchOp::CheckEqualSlot(slot));
                } else {
                    self.ops.push(MatchOp::BindSlot(slot));
                }
            }
            TreePat::LitInt(v) => self.ops.push(MatchOp::CheckLitInt(*v)),
            TreePat::LitUint(v) => self.ops.push(MatchOp::CheckLitUint(*v)),
            TreePat::LitDouble(v) => self.ops.push(MatchOp::CheckLitDouble(v.to_bits())),
            TreePat::LitBool(b) => self.ops.push(MatchOp::CheckLitBool(*b)),
            TreePat::LitStr(s) => self.ops.push(MatchOp::CheckLitStr(*s)),
            TreePat::Tuple(elems) => {
                self.ops.push(MatchOp::CheckTuple);
                self.compile_children(elems, false);
            }
            TreePat::List(elems) => {
                self.ops.push(MatchOp::CheckList);
                self.compile_children(elems, true);
            }
            TreePat::Apply {
                head,
                is_extern,
                args,
            } => {
                self.ops.push(MatchOp::CheckHead {
                    head: *head,
                    is_extern: *is_extern,
                });
                self.compile_children(args, false);
            }
        }
    }

    fn compile_children(&mut self, pats: &[TreePat], as_list: bool) {
        let var_pos = pats
            .iter()
            .position(|p| matches!(p, TreePat::Variadic { .. }));

        match var_pos {
            None => {
                self.ops.push(MatchOp::CheckArity(pats.len() as u16));
                for (i, sub) in pats.iter().enumerate() {
                    self.ops.push(MatchOp::EnterChild(i as u16));
                    self.compile_pat(sub);
                    self.ops.push(MatchOp::ExitChild);
                }
            }
            Some(vidx) => {
                let TreePat::Variadic { name, min_count } = pats[vidx] else {
                    unreachable!();
                };
                let trailing = pats.len() - vidx - 1;
                let min_arity = (vidx + trailing + min_count as usize) as u16;
                self.ops.push(MatchOp::CheckMinArity(min_arity));

                // Compile fixed children before the variadic.
                for (i, sub) in pats[..vidx].iter().enumerate() {
                    self.ops.push(MatchOp::EnterChild(i as u16));
                    self.compile_pat(sub);
                    self.ops.push(MatchOp::ExitChild);
                }

                // Compile fixed children after the variadic (indexed from the end) so mismatches
                // fail fast before binding the variadic slice.
                for (offset, sub) in pats[vidx + 1..].iter().enumerate() {
                    let rev_offset = (trailing - offset) as u16;
                    self.ops.push(MatchOp::EnterChildFromEnd(rev_offset));
                    self.compile_pat(sub);
                    self.ops.push(MatchOp::ExitChild);
                }

                let (slot, exists) = self.alloc_or_get_slot(name, false, false, true);
                self.ops.push(MatchOp::BindVariadic {
                    slot,
                    start: vidx as u16,
                    trailing: trailing as u16,
                    as_list,
                    check_equal: exists,
                });
            }
        }
    }
}

// ============================================================================
// Zero-Allocation Match Bytecode VM
// ============================================================================

#[derive(Copy, Clone, Debug)]
enum SlotVal {
    Unset,
    Node(NodeId),
    Slice {
        parent: NodeId,
        start: u16,
        end: u16,
        as_list: bool,
    },
}

struct MatchScratch {
    stack: Vec<NodeId>,
    slots: Vec<SlotVal>,
}

impl MatchScratch {
    fn new() -> Self {
        Self {
            stack: Vec::with_capacity(16),
            slots: Vec::with_capacity(16),
        }
    }

    #[inline]
    fn reset(&mut self, slot_count: usize) {
        self.stack.clear();
        self.slots.clear();
        self.slots.resize(slot_count, SlotVal::Unset);
    }
}

#[inline]
fn children_of(arena: &Arena, id: NodeId) -> Option<&[NodeId]> {
    match arena.get(id) {
        NodeKind::Apply { args, .. } | NodeKind::Tuple(args) | NodeKind::List(args) => {
            Some(args.as_slice())
        }
        _ => None,
    }
}

fn slice_children(arena: &Arena, parent: NodeId, start: u16, end: u16) -> Vec<NodeId> {
    let slice = children_of(arena, parent).expect("variadic parent must have children");
    slice[start as usize..end as usize].to_vec()
}

fn node_equals_slot(arena: &Arena, cur: NodeId, slot_val: SlotVal) -> bool {
    match slot_val {
        SlotVal::Node(prev) => arena.nodes_equal(cur, prev),
        SlotVal::Slice {
            parent,
            start,
            end,
            as_list,
        } => {
            let Some(prev_slice) = children_of(arena, parent) else {
                return false;
            };
            let prev_elems = &prev_slice[start as usize..end as usize];
            let cur_elems = match (as_list, arena.get(cur)) {
                (true, NodeKind::List(es)) | (false, NodeKind::Tuple(es)) => es.as_slice(),
                _ => return false,
            };
            cur_elems.len() == prev_elems.len()
                && cur_elems
                    .iter()
                    .zip(prev_elems.iter())
                    .all(|(&a, &b)| arena.nodes_equal(a, b))
        }
        SlotVal::Unset => false,
    }
}

fn slice_equals_slot(
    arena: &Arena,
    parent: NodeId,
    start: u16,
    end: u16,
    as_list: bool,
    slot_val: SlotVal,
) -> bool {
    let Some(cur_all) = children_of(arena, parent) else {
        return false;
    };
    let cur_elems = &cur_all[start as usize..end as usize];
    match slot_val {
        SlotVal::Node(prev) => {
            let prev_elems = match (as_list, arena.get(prev)) {
                (true, NodeKind::List(es)) | (false, NodeKind::Tuple(es)) => es.as_slice(),
                _ => return false,
            };
            cur_elems.len() == prev_elems.len()
                && cur_elems
                    .iter()
                    .zip(prev_elems.iter())
                    .all(|(&a, &b)| arena.nodes_equal(a, b))
        }
        SlotVal::Slice {
            parent: p2,
            start: s2,
            end: e2,
            as_list: l2,
        } => {
            if as_list != l2 {
                return false;
            }
            let Some(prev_all) = children_of(arena, p2) else {
                return false;
            };
            let prev_elems = &prev_all[s2 as usize..e2 as usize];
            cur_elems.len() == prev_elems.len()
                && cur_elems
                    .iter()
                    .zip(prev_elems.iter())
                    .all(|(&a, &b)| arena.nodes_equal(a, b))
        }
        SlotVal::Unset => false,
    }
}

/// Executes compiled [`MatchOp`] bytecode over `arena` starting at `root`.
/// Performs zero heap allocations when `scratch` is reused.
fn exec_match_program(
    ops: &[MatchOp],
    slot_count: usize,
    root: NodeId,
    arena: &Arena,
    scratch: &mut MatchScratch,
) -> bool {
    scratch.reset(slot_count);
    let mut cur = root;

    for op in ops {
        match *op {
            MatchOp::CheckHead { head, is_extern } => match arena.get(cur) {
                NodeKind::Apply {
                    head: h,
                    is_extern: e,
                    ..
                } if *h == head && *e == is_extern => {}
                _ => return false,
            },
            MatchOp::CheckTuple => {
                if !matches!(arena.get(cur), NodeKind::Tuple(_)) {
                    return false;
                }
            }
            MatchOp::CheckList => {
                if !matches!(arena.get(cur), NodeKind::List(_)) {
                    return false;
                }
            }
            MatchOp::CheckVar => {
                if !matches!(arena.get(cur), NodeKind::Var { .. }) {
                    return false;
                }
            }
            MatchOp::CheckArity(arity) => {
                let Some(children) = children_of(arena, cur) else {
                    return false;
                };
                if children.len() != arity as usize {
                    return false;
                }
            }
            MatchOp::CheckMinArity(min_arity) => {
                let Some(children) = children_of(arena, cur) else {
                    return false;
                };
                if children.len() < min_arity as usize {
                    return false;
                }
            }
            MatchOp::CheckLitInt(v) => {
                if !matches!(arena.get(cur), NodeKind::Int(x) if *x == v) {
                    return false;
                }
            }
            MatchOp::CheckLitUint(v) => {
                if !matches!(arena.get(cur), NodeKind::Uint(x) if *x == v) {
                    return false;
                }
            }
            MatchOp::CheckLitDouble(bits) => {
                if !matches!(arena.get(cur), NodeKind::Double(x) if x.to_bits() == bits) {
                    return false;
                }
            }
            MatchOp::CheckLitBool(b) => {
                if !matches!(arena.get(cur), NodeKind::Bool(x) if *x == b) {
                    return false;
                }
            }
            MatchOp::CheckLitStr(s) => {
                if !matches!(arena.get(cur), NodeKind::Str(x) if *x == s) {
                    return false;
                }
            }
            MatchOp::BindSlot(slot) => {
                scratch.slots[slot as usize] = SlotVal::Node(cur);
            }
            MatchOp::CheckEqualSlot(slot) => {
                if !node_equals_slot(arena, cur, scratch.slots[slot as usize]) {
                    return false;
                }
            }
            MatchOp::BindVariadic {
                slot,
                start,
                trailing,
                as_list,
                check_equal,
            } => {
                let Some(children) = children_of(arena, cur) else {
                    return false;
                };
                let len = children.len();
                let start_usize = start as usize;
                let trailing_usize = trailing as usize;
                if start_usize + trailing_usize > len {
                    return false;
                }
                let end = (len - trailing_usize) as u16;
                if check_equal {
                    if !slice_equals_slot(
                        arena,
                        cur,
                        start,
                        end,
                        as_list,
                        scratch.slots[slot as usize],
                    ) {
                        return false;
                    }
                } else {
                    scratch.slots[slot as usize] = SlotVal::Slice {
                        parent: cur,
                        start,
                        end,
                        as_list,
                    };
                }
            }
            MatchOp::EnterChild(idx) => {
                let Some(children) = children_of(arena, cur) else {
                    return false;
                };
                let Some(&child) = children.get(idx as usize) else {
                    return false;
                };
                scratch.stack.push(cur);
                cur = child;
            }
            MatchOp::EnterChildFromEnd(rev_offset) => {
                let Some(children) = children_of(arena, cur) else {
                    return false;
                };
                let rev = rev_offset as usize;
                if rev == 0 || rev > children.len() {
                    return false;
                }
                let child = children[children.len() - rev];
                scratch.stack.push(cur);
                cur = child;
            }
            MatchOp::ExitChild => {
                cur = scratch
                    .stack
                    .pop()
                    .expect("balanced EnterChild / ExitChild in MatchOp program");
            }
        }
    }
    true
}

// ============================================================================
// Normal-Form Epoch Cache & Internal Context
// ============================================================================

/// Per-pass Normal-Form epoch cache indexed directly by [`NodeId`].
///
/// Each distinct pass visited during a `run_pass` call receives a unique non-zero
/// `epoch: u32`. Once a node and all its descendants are proven irreducible in that
/// pass, `epochs[node_id] = epoch` allows subsequent iterations to skip the entire
/// subtree in O(1).
struct NfCache {
    epochs: Vec<u32>,
    pass_epochs: HashMap<SymbolId, u32>,
    next_epoch: u32,
}

impl NfCache {
    fn with_capacity(pass_cap: usize, node_cap: usize) -> Self {
        Self {
            epochs: vec![0; node_cap],
            pass_epochs: HashMap::with_capacity(pass_cap.max(4)),
            next_epoch: 1,
        }
    }

    fn ensure_len(&mut self, len: usize) {
        if self.epochs.len() < len {
            self.epochs.resize(len, 0);
        }
    }

    #[inline]
    fn epoch_for(&mut self, pass: SymbolId) -> u32 {
        if let Some(&ep) = self.pass_epochs.get(&pass) {
            return ep;
        }
        let ep = self.next_epoch;
        self.next_epoch = self.next_epoch.saturating_add(1);
        self.pass_epochs.insert(pass, ep);
        ep
    }

    #[inline]
    fn is_nf(&self, id: NodeId, epoch: u32) -> bool {
        self.epochs.get(id.as_usize()).copied().unwrap_or(0) == epoch
    }

    #[inline]
    fn mark_nf(&mut self, id: NodeId, epoch: u32) {
        let idx = id.as_usize();
        if idx >= self.epochs.len() {
            self.epochs.resize(idx + 1, 0);
        }
        self.epochs[idx] = epoch;
    }
}

#[derive(Copy, Clone, Debug, Default)]
struct RunMetrics {
    nf_skips: u64,
    node_visits: u64,
}

struct RewriteCtx<'a> {
    rules: &'a ProgramRules,
    interner: &'a mut Interner,
    arena: &'a mut Arena,
    config: RewriteConfig,
    step_counter: &'a mut u32,
    local_steps: u32,
    local_hits: HashMap<u32, u32>,
    nf: NfCache,
    scratch: MatchScratch,
    metrics: RunMetrics,
}

#[derive(Copy, Clone, Debug)]
enum NodeTag {
    Quote,
    ForceReduce,
    Apply { head: SymbolId, is_extern: bool },
    Tuple,
    List,
    Index { index: u32 },
    LetBind,
    Atom,
}

impl NodeTag {
    #[inline]
    fn of(kind: &NodeKind) -> Self {
        match kind {
            NodeKind::Quote(_) => NodeTag::Quote,
            NodeKind::ForceReduce { .. } => NodeTag::ForceReduce,
            NodeKind::Apply {
                head, is_extern, ..
            } => NodeTag::Apply {
                head: *head,
                is_extern: *is_extern,
            },
            NodeKind::Tuple(_) => NodeTag::Tuple,
            NodeKind::List(_) => NodeTag::List,
            NodeKind::Index { index, .. } => NodeTag::Index { index: *index },
            NodeKind::LetBind { .. } => NodeTag::LetBind,
            NodeKind::Int(_)
            | NodeKind::Uint(_)
            | NodeKind::Double(_)
            | NodeKind::Bool(_)
            | NodeKind::Str(_)
            | NodeKind::Var { .. }
            | NodeKind::RuleValue(_) => NodeTag::Atom,
        }
    }
}

struct StepRecord {
    step: u32,
    pass: SymbolId,
    rule_name: String,
    rule_line: u32,
    matched_node_id: NodeId,
    replacement_node_id: NodeId,
    matched_pretty: String,
    replacement_pretty: String,
    bindings: Vec<BindingView>,
    guard_eval: Option<String>,
}

impl StepRecord {
    fn empty() -> Self {
        Self {
            step: 0,
            pass: sym::DESUGAR,
            rule_name: String::new(),
            rule_line: 0,
            matched_node_id: NodeId(0),
            replacement_node_id: NodeId(0),
            matched_pretty: String::new(),
            replacement_pretty: String::new(),
            bindings: Vec::new(),
            guard_eval: None,
        }
    }
}

enum StepOutcome {
    Unchanged,
    Rewritten {
        new_node: NodeId,
        record: StepRecord,
    },
    Aborted(RewriteStatus, Diagnostic),
}

struct BranchEvalResult {
    node: NodeId,
    guard_eval: Option<String>,
    extra_bindings: Vec<BindingView>,
}

/// Explicit heap work-stack frame for single-step traced reduction (`step_once`).
enum StepFrame {
    Apply {
        pass: SymbolId,
        epoch: u32,
        orig_id: NodeId,
        span: Span,
        head: SymbolId,
        is_extern: bool,
        child_idx: usize,
        arg_count: usize,
    },
    Tuple {
        pass: SymbolId,
        epoch: u32,
        orig_id: NodeId,
        span: Span,
        child_idx: usize,
        len: usize,
    },
    List {
        pass: SymbolId,
        epoch: u32,
        orig_id: NodeId,
        span: Span,
        child_idx: usize,
        len: usize,
    },
    Index {
        pass: SymbolId,
        epoch: u32,
        orig_id: NodeId,
        span: Span,
        index: u32,
    },
    LetBind {
        pass: SymbolId,
        epoch: u32,
        orig_id: NodeId,
        span: Span,
        result_var: SymbolId,
        inj_len: usize,
        /// `0` = `init`, `1..=inj_len` = `injections[phase - 1]`, `inj_len + 1` = `body`.
        phase: usize,
    },
    ForceReduce {
        orig_id: NodeId,
        span: Span,
        target_pass: Option<SymbolId>,
        eff_pass: SymbolId,
        inner: NodeId,
    },
}

/// Explicit heap work-stack frame for zero-trace iterative normalization (`normalize_fast`).
enum FastFrame {
    Apply {
        pass: SymbolId,
        epoch: u32,
        orig_id: NodeId,
        span: Span,
        head: SymbolId,
        is_extern: bool,
        has_lazy: bool,
        orig_args: Vec<NodeId>,
        new_args: Vec<NodeId>,
        next_idx: usize,
        changed: bool,
    },
    Tuple {
        pass: SymbolId,
        epoch: u32,
        orig_id: NodeId,
        span: Span,
        orig_elems: Vec<NodeId>,
        new_elems: Vec<NodeId>,
        next_idx: usize,
        changed: bool,
    },
    List {
        pass: SymbolId,
        epoch: u32,
        orig_id: NodeId,
        span: Span,
        orig_elems: Vec<NodeId>,
        new_elems: Vec<NodeId>,
        next_idx: usize,
        changed: bool,
    },
    Index {
        pass: SymbolId,
        epoch: u32,
        orig_id: NodeId,
        span: Span,
        orig_target: NodeId,
        index: u32,
    },
    LetBind {
        pass: SymbolId,
        epoch: u32,
        orig_id: NodeId,
        span: Span,
        result_var: SymbolId,
        orig_init: NodeId,
        new_init: NodeId,
        orig_injections: Vec<(SymbolId, u32, NodeId)>,
        new_injections: Vec<(SymbolId, u32, NodeId)>,
        orig_body: NodeId,
        phase: usize,
        changed: bool,
    },
    ForceReduce {
        outer_pass: SymbolId,
        outer_epoch: u32,
        eff_pass: SymbolId,
    },
}

/// Rebuilds the parent spine from a single redex replacement back to the pass root.
fn rebuild_step_spine(
    mut frames: Vec<StepFrame>,
    outcome: StepOutcome,
    ctx: &mut RewriteCtx<'_>,
) -> StepOutcome {
    let StepOutcome::Rewritten {
        mut new_node,
        record,
    } = outcome
    else {
        return outcome;
    };

    while let Some(frame) = frames.pop() {
        let rebuilt = match frame {
            StepFrame::Apply {
                pass,
                orig_id,
                span,
                head,
                is_extern,
                child_idx,
                ..
            } => {
                let mut new_args = match ctx.arena.get(orig_id) {
                    NodeKind::Apply { args, .. } => args.clone(),
                    _ => unreachable!(),
                };
                new_args[child_idx] = new_node;
                alloc_checked(
                    ctx,
                    NodeKind::Apply {
                        head,
                        is_extern,
                        args: new_args,
                    },
                    span,
                    pass,
                    record.rule_line,
                )
            }
            StepFrame::Tuple {
                pass,
                orig_id,
                span,
                child_idx,
                ..
            } => {
                let mut new_es = match ctx.arena.get(orig_id) {
                    NodeKind::Tuple(es) => es.clone(),
                    _ => unreachable!(),
                };
                new_es[child_idx] = new_node;
                alloc_checked(ctx, NodeKind::Tuple(new_es), span, pass, record.rule_line)
            }
            StepFrame::List {
                pass,
                orig_id,
                span,
                child_idx,
                ..
            } => {
                let mut new_es = match ctx.arena.get(orig_id) {
                    NodeKind::List(es) => es.clone(),
                    _ => unreachable!(),
                };
                new_es[child_idx] = new_node;
                alloc_checked(ctx, NodeKind::List(new_es), span, pass, record.rule_line)
            }
            StepFrame::Index {
                pass, span, index, ..
            } => alloc_checked(
                ctx,
                NodeKind::Index {
                    target: new_node,
                    index,
                },
                span,
                pass,
                record.rule_line,
            ),
            StepFrame::LetBind {
                pass,
                orig_id,
                span,
                result_var,
                inj_len,
                phase,
                ..
            } => {
                let (mut init, mut injections, mut body) = match ctx.arena.get(orig_id) {
                    NodeKind::LetBind {
                        init,
                        injections,
                        body,
                        ..
                    } => (*init, injections.clone(), *body),
                    _ => unreachable!(),
                };
                if phase == 0 {
                    init = new_node;
                } else if phase <= inj_len {
                    injections[phase - 1].2 = new_node;
                } else {
                    body = new_node;
                }
                alloc_checked(
                    ctx,
                    NodeKind::LetBind {
                        init,
                        result_var,
                        injections,
                        body,
                    },
                    span,
                    pass,
                    record.rule_line,
                )
            }
            StepFrame::ForceReduce {
                span,
                target_pass,
                eff_pass,
                ..
            } => alloc_checked(
                ctx,
                NodeKind::ForceReduce {
                    target_pass,
                    expr: new_node,
                },
                span,
                eff_pass,
                record.rule_line,
            ),
        };
        match rebuilt {
            Ok(nid) => new_node = nid,
            Err((status, err)) => return StepOutcome::Aborted(status, err),
        }
    }

    StepOutcome::Rewritten { new_node, record }
}

// ============================================================================
// Helper Functions (Budgets, Inline Meta Fallback, Injection RHS Lowering)
// ============================================================================

#[inline]
fn unwrap_fast_outcome(
    outcome: StepOutcome,
    fallback_node: NodeId,
) -> Result<NodeId, (NodeId, RewriteStatus, Diagnostic)> {
    match outcome {
        StepOutcome::Rewritten { new_node, .. } => Ok(new_node),
        StepOutcome::Unchanged => Ok(fallback_node),
        StepOutcome::Aborted(status, err) => Err((fallback_node, status, err)),
    }
}

#[inline]
fn check_step_budget(
    ctx: &RewriteCtx<'_>,
    pass: SymbolId,
    rule_line: u32,
) -> Result<(), (RewriteStatus, Diagnostic)> {
    if *ctx.step_counter >= ctx.config.max_steps {
        let stage = ctx.interner.resolve(pass).to_owned();
        Err((
            RewriteStatus::Timeout,
            Diagnostic {
                message: format!(
                    "rewrite step limit ({}) exceeded in pass @{stage}",
                    ctx.config.max_steps
                ),
                stage,
                line: rule_line,
                col: 0,
            },
        ))
    } else {
        Ok(())
    }
}

#[inline]
fn check_node_budget(
    ctx: &RewriteCtx<'_>,
    pass: SymbolId,
    rule_line: u32,
) -> Result<(), (RewriteStatus, Diagnostic)> {
    if ctx.arena.len() as u32 > ctx.config.max_nodes {
        let stage = ctx.interner.resolve(pass).to_owned();
        Err((
            RewriteStatus::Overflow,
            Diagnostic {
                message: format!(
                    "AST arena node limit ({}) exceeded ({} nodes) in pass @{stage}",
                    ctx.config.max_nodes,
                    ctx.arena.len()
                ),
                stage,
                line: rule_line,
                col: 0,
            },
        ))
    } else {
        Ok(())
    }
}

/// Non-recursive O(1) type inference using already-cached child [`TypeTag`]s.
///
/// Prevents quadratic recursive re-traversal inside `Arena::infer_type` on deep
/// trees of non-extern nodes (such as 1,000-deep `add(1, add(2, ...))` chains)
/// while remaining zero-allocation for arities <= 4.
#[inline]
fn infer_type_o1(arena: &Arena, kind: &NodeKind, externs: &ExternTable) -> TypeTag {
    match kind {
        NodeKind::Int(_) => TypeTag::Int,
        NodeKind::Uint(_) => TypeTag::Uint,
        NodeKind::Double(_) => TypeTag::Double,
        NodeKind::Bool(_) => TypeTag::Bool,
        NodeKind::Str(_) => TypeTag::Str,
        NodeKind::Tuple(_) => TypeTag::Tuple,
        NodeKind::List(_) => TypeTag::List,
        NodeKind::RuleValue(_) => TypeTag::RuleClosure,
        NodeKind::Apply {
            head,
            is_extern,
            args,
        } => {
            if !externs.is_declared(*head, *is_extern) {
                return TypeTag::Unknown;
            }
            if args.len() <= 4 {
                let mut buf = [TypeTag::Unknown; 4];
                for (dst, &a) in buf.iter_mut().zip(args.iter()) {
                    *dst = arena.type_of(a);
                }
                externs.infer_ret_type(*head, *is_extern, &buf[..args.len()])
            } else {
                let arg_types: Vec<TypeTag> = args.iter().map(|&a| arena.type_of(a)).collect();
                externs.infer_ret_type(*head, *is_extern, &arg_types)
            }
        }
        NodeKind::LetBind { body, .. } => arena.type_of(*body),
        NodeKind::Index { target, index } => match arena.get(*target) {
            NodeKind::Tuple(elems) | NodeKind::List(elems) => elems
                .get(*index as usize)
                .map(|&e| arena.type_of(e))
                .unwrap_or(TypeTag::Unknown),
            _ => TypeTag::Unknown,
        },
        NodeKind::ForceReduce { expr, .. } => arena.type_of(*expr),
        NodeKind::Var { .. } | NodeKind::Quote(_) => TypeTag::Unknown,
    }
}

#[inline]
fn alloc_checked(
    ctx: &mut RewriteCtx<'_>,
    kind: NodeKind,
    span: Span,
    pass: SymbolId,
    rule_line: u32,
) -> Result<NodeId, (RewriteStatus, Diagnostic)> {
    if ctx.arena.len() as u32 >= ctx.config.max_nodes {
        let stage = ctx.interner.resolve(pass).to_owned();
        return Err((
            RewriteStatus::Overflow,
            Diagnostic {
                message: format!(
                    "AST arena node limit ({}) exceeded in pass @{stage}",
                    ctx.config.max_nodes
                ),
                stage,
                line: rule_line,
                col: 0,
            },
        ));
    }
    let ty = infer_type_o1(ctx.arena, &kind, &ctx.rules.externs);
    Ok(ctx.arena.alloc_with_type(kind, span, ty))
}

fn meta_err_to_diag(
    err: MetaError,
    pass: SymbolId,
    rule_line: u32,
    interner: &Interner,
) -> (RewriteStatus, Diagnostic) {
    (
        RewriteStatus::RuntimeError,
        Diagnostic {
            stage: interner.resolve(pass).to_owned(),
            message: err.message,
            line: rule_line,
            col: 0,
        },
    )
}

/// Evaluates unhashed `head(x)`, `tail(x)`, `concat(a, b)` inside `Template::Apply`
/// when no rewrite rule defines those heads (interoperating smoothly regardless of whether
/// `rule_parser` emits `Template::MetaEval` or `Template::Apply`).
fn try_inline_meta_apply(
    head: SymbolId,
    arg_ids: &[NodeId],
    span: Span,
    pass: SymbolId,
    rule_line: u32,
    ctx: &mut RewriteCtx<'_>,
) -> Result<Option<NodeId>, (RewriteStatus, Diagnostic)> {
    if head == sym::HEAD && arg_ids.len() == 1 {
        return match ctx.arena.get(arg_ids[0]) {
            NodeKind::Tuple(es) | NodeKind::List(es) => {
                if let Some(&first) = es.first() {
                    Ok(Some(first))
                } else {
                    Err(meta_err_to_diag(
                        MetaError::new("head() called on empty collection"),
                        pass,
                        rule_line,
                        ctx.interner,
                    ))
                }
            }
            _ => Ok(None),
        };
    }
    if head == sym::TAIL && arg_ids.len() == 1 {
        let rest_kind = match ctx.arena.get(arg_ids[0]) {
            NodeKind::Tuple(es) => {
                if es.is_empty() {
                    return Err(meta_err_to_diag(
                        MetaError::new("tail() called on empty Tuple"),
                        pass,
                        rule_line,
                        ctx.interner,
                    ));
                }
                NodeKind::Tuple(es[1..].to_vec())
            }
            NodeKind::List(es) => {
                if es.is_empty() {
                    return Err(meta_err_to_diag(
                        MetaError::new("tail() called on empty List"),
                        pass,
                        rule_line,
                        ctx.interner,
                    ));
                }
                NodeKind::List(es[1..].to_vec())
            }
            _ => return Ok(None),
        };
        let nid = alloc_checked(ctx, rest_kind, span, pass, rule_line)?;
        return Ok(Some(nid));
    }
    if head == sym::CONCAT && arg_ids.len() == 2 {
        let mut tmp_env = MetaEnv::with_capacity(2);
        let l_sym = ctx.interner.intern("__concat_l");
        let r_sym = ctx.interner.intern("__concat_r");
        tmp_env.insert(l_sym, arg_ids[0]);
        tmp_env.insert(r_sym, arg_ids[1]);
        let expr = MetaExpr::Call(sym::CONCAT, vec![MetaExpr::Var(l_sym), MetaExpr::Var(r_sym)]);
        let val = meta_eval::eval_meta(
            &expr,
            &tmp_env,
            ctx.arena,
            ctx.interner,
            &ctx.rules.externs,
        )
        .map_err(|e| meta_err_to_diag(e, pass, rule_line, ctx.interner))?;
        let nid = val.into_node(ctx.arena, span, &ctx.rules.externs);
        check_node_budget(ctx, pass, rule_line)?;
        return Ok(Some(nid));
    }
    Ok(None)
}

fn meta_expr_mentions(expr: &MetaExpr, sym_id: SymbolId) -> bool {
    match expr {
        MetaExpr::Var(s) => *s == sym_id,
        MetaExpr::Call(_, args) => args.iter().any(|a| meta_expr_mentions(a, sym_id)),
        MetaExpr::BinOp(_, l, r) => {
            meta_expr_mentions(l, sym_id) || meta_expr_mentions(r, sym_id)
        }
        MetaExpr::UnaryOp(_, inner) | MetaExpr::Index(inner, _) => {
            meta_expr_mentions(inner, sym_id)
        }
        MetaExpr::Int(_)
        | MetaExpr::Uint(_)
        | MetaExpr::Double(_)
        | MetaExpr::Bool(_)
        | MetaExpr::Str(_)
        | MetaExpr::Otherwise => false,
    }
}

/// Lowers an injection RHS expression inside `Template::LetInject` (e.g. `t[0]`, `t[1]`)
/// into a Target IR [`NodeId`], keeping references to runtime `result_var` symbolic while
/// still allowing compile-time meta expressions that do not depend on `result_var`.
fn lower_injection_rhs(
    expr: &MetaExpr,
    result_var: SymbolId,
    env: &MetaEnv,
    span: Span,
    pass: SymbolId,
    rule_line: u32,
    ctx: &mut RewriteCtx<'_>,
) -> Result<NodeId, (RewriteStatus, Diagnostic)> {
    if !meta_expr_mentions(expr, result_var)
        && let Ok(val) =
            meta_eval::eval_meta(expr, env, ctx.arena, ctx.interner, &ctx.rules.externs)
    {
        let nid = val.into_node(ctx.arena, span, &ctx.rules.externs);
        check_node_budget(ctx, pass, rule_line)?;
        return Ok(nid);
    }

    match expr {
        MetaExpr::Var(s) => {
            if *s == result_var {
                alloc_checked(
                    ctx,
                    NodeKind::Var {
                        name: result_var,
                        binder: None,
                    },
                    span,
                    pass,
                    rule_line,
                )
            } else if let Some(&nid) = env.get(s) {
                Ok(nid)
            } else {
                alloc_checked(
                    ctx,
                    NodeKind::Var {
                        name: *s,
                        binder: None,
                    },
                    span,
                    pass,
                    rule_line,
                )
            }
        }
        MetaExpr::Int(v) => alloc_checked(ctx, NodeKind::Int(*v), span, pass, rule_line),
        MetaExpr::Uint(v) => alloc_checked(ctx, NodeKind::Uint(*v), span, pass, rule_line),
        MetaExpr::Double(v) => alloc_checked(ctx, NodeKind::Double(*v), span, pass, rule_line),
        MetaExpr::Bool(b) => alloc_checked(ctx, NodeKind::Bool(*b), span, pass, rule_line),
        MetaExpr::Str(s) => alloc_checked(ctx, NodeKind::Str(*s), span, pass, rule_line),
        MetaExpr::Index(target, index) => {
            let target_id =
                lower_injection_rhs(target, result_var, env, span, pass, rule_line, ctx)?;
            alloc_checked(
                ctx,
                NodeKind::Index {
                    target: target_id,
                    index: *index,
                },
                span,
                pass,
                rule_line,
            )
        }
        MetaExpr::Call(func, args) => {
            let mut arg_ids = Vec::with_capacity(args.len());
            for a in args {
                arg_ids.push(lower_injection_rhs(
                    a, result_var, env, span, pass, rule_line, ctx,
                )?);
            }
            let is_extern = is_hash_extern(&ctx.rules.externs, *func);
            alloc_checked(
                ctx,
                NodeKind::Apply {
                    head: *func,
                    is_extern,
                    args: arg_ids,
                },
                span,
                pass,
                rule_line,
            )
        }
        other => {
            let val =
                meta_eval::eval_meta(other, env, ctx.arena, ctx.interner, &ctx.rules.externs)
                    .map_err(|e| meta_err_to_diag(e, pass, rule_line, ctx.interner))?;
            let nid = val.into_node(ctx.arena, span, &ctx.rules.externs);
            check_node_budget(ctx, pass, rule_line)?;
            Ok(nid)
        }
    }
}

#[inline]
fn is_hash_extern(externs: &ExternTable, name: SymbolId) -> bool {
    externs.is_declared(name, true) && !externs.is_declared(name, false)
}

// ============================================================================
// Unit Tests (Zero Dependency on `rule_parser`)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir_vm::{IrValue, eval_ir};
    use crate::rule_ir::{AstView, BinOp, ExternSig};

    fn ast_contains_id(view: &AstView, target_id: u32) -> bool {
        view.id == target_id || view.children.iter().any(|c| ast_contains_id(c, target_id))
    }

    fn register_std_externs(rules: &mut ProgramRules) {
        let sigs = [
            (sym::IADD, false, vec![TypeTag::Int, TypeTag::Int], TypeTag::Int),
            (sym::ISUB, false, vec![TypeTag::Int, TypeTag::Int], TypeTag::Int),
            (sym::IMUL, false, vec![TypeTag::Int, TypeTag::Int], TypeTag::Int),
            (sym::UADD, false, vec![TypeTag::Uint, TypeTag::Uint], TypeTag::Uint),
            (sym::DADD, false, vec![TypeTag::Double, TypeTag::Double], TypeTag::Double),
            (sym::MAX, true, vec![TypeTag::Int, TypeTag::Int], TypeTag::Int),
            (sym::MAX, true, vec![TypeTag::Uint, TypeTag::Uint], TypeTag::Uint),
            (sym::MAX, true, vec![TypeTag::Double, TypeTag::Double], TypeTag::Double),
            (sym::SPLIT_HEAD, true, vec![TypeTag::List], TypeTag::Tuple),
            (sym::LEN_LOWER, true, vec![TypeTag::List], TypeTag::Int),
        ];
        for (name, is_hash, param_types, ret_type) in sigs {
            rules.externs.register(ExternSig {
                name,
                is_hash,
                param_types,
                ret_type,
            });
        }
    }

    fn build_add_rules(interner: &mut Interner) -> ProgramRules {
        let mut rules = ProgramRules::new();
        register_std_externs(&mut rules);
        let a = interner.intern("a");
        let b = interner.intern("b");

        // @desugar add_rev = reduce radd(a, b) (
        //   to add(a, radd(head(b), tail(b))) where Len(b) > 1
        //   to add(a, head(b)) where Len(b) == 1
        // )
        rules.rewrite_rules.push(RewriteRule {
            id: RuleId(1),
            name: "add_rev".to_owned(),
            pass: sym::DESUGAR,
            line: 20,
            head: sym::RADD,
            has_lazy_param: false,
            pattern: TreePat::Apply {
                head: sym::RADD,
                is_extern: false,
                args: vec![TreePat::Any(a), TreePat::Any(b)],
            },
            branches: vec![
                RuleBranch {
                    setup_lets: vec![],
                    template: Template::Apply {
                        head: sym::ADD,
                        is_extern: false,
                        args: vec![
                            Template::Var(a),
                            Template::Apply {
                                head: sym::RADD,
                                is_extern: false,
                                args: vec![
                                    Template::MetaEval(MetaExpr::Call(
                                        sym::HEAD,
                                        vec![MetaExpr::Var(b)],
                                    )),
                                    Template::MetaEval(MetaExpr::Call(
                                        sym::TAIL,
                                        vec![MetaExpr::Var(b)],
                                    )),
                                ],
                            },
                        ],
                    },
                    guard: Some(MetaExpr::BinOp(
                        BinOp::Gt,
                        Box::new(MetaExpr::Call(sym::LEN, vec![MetaExpr::Var(b)])),
                        Box::new(MetaExpr::Int(1)),
                    )),
                },
                RuleBranch {
                    setup_lets: vec![],
                    template: Template::Apply {
                        head: sym::ADD,
                        is_extern: false,
                        args: vec![
                            Template::Var(a),
                            Template::MetaEval(MetaExpr::Call(sym::HEAD, vec![MetaExpr::Var(b)])),
                        ],
                    },
                    guard: Some(MetaExpr::BinOp(
                        BinOp::Eq,
                        Box::new(MetaExpr::Call(sym::LEN, vec![MetaExpr::Var(b)])),
                        Box::new(MetaExpr::Int(1)),
                    )),
                },
            ],
        });

        // @lower lower_add = reduce add(a, b) (
        //   to iadd(a, b) where isInt(a) && isInt(b)
        //   to uadd(a, b) where isUint(a) && isUint(b)
        //   to dadd(a, b) where isDouble(a) && isDouble(b)
        // )
        let mk_type_guard = |pred: SymbolId| {
            MetaExpr::BinOp(
                BinOp::And,
                Box::new(MetaExpr::Call(pred, vec![MetaExpr::Var(a)])),
                Box::new(MetaExpr::Call(pred, vec![MetaExpr::Var(b)])),
            )
        };
        rules.rewrite_rules.push(RewriteRule {
            id: RuleId(2),
            name: "lower_add".to_owned(),
            pass: sym::LOWER,
            line: 27,
            head: sym::ADD,
            has_lazy_param: false,
            pattern: TreePat::Apply {
                head: sym::ADD,
                is_extern: false,
                args: vec![TreePat::Any(a), TreePat::Any(b)],
            },
            branches: vec![
                RuleBranch {
                    setup_lets: vec![],
                    template: Template::Apply {
                        head: sym::IADD,
                        is_extern: false,
                        args: vec![Template::Var(a), Template::Var(b)],
                    },
                    guard: Some(mk_type_guard(sym::IS_INT)),
                },
                RuleBranch {
                    setup_lets: vec![],
                    template: Template::Apply {
                        head: sym::UADD,
                        is_extern: false,
                        args: vec![Template::Var(a), Template::Var(b)],
                    },
                    guard: Some(mk_type_guard(sym::IS_UINT)),
                },
                RuleBranch {
                    setup_lets: vec![],
                    template: Template::Apply {
                        head: sym::DADD,
                        is_extern: false,
                        args: vec![Template::Var(a), Template::Var(b)],
                    },
                    guard: Some(mk_type_guard(sym::IS_DOUBLE)),
                },
            ],
        });

        rules
    }

    fn build_maxinum_rules(interner: &mut Interner) -> ProgramRules {
        let mut rules = build_add_rules(interner);
        let x = interner.intern("x");
        let xs = interner.intern("xs");
        let all = interner.intern("all");

        // @desugar maxinum_variadic = reduce maxinum('x, *1(xs)) (
        //   let all = x ++ xs
        //   to maxinum(all) where otherwise
        // )
        rules.rewrite_rules.push(RewriteRule {
            id: RuleId(3),
            name: "maxinum_variadic".to_owned(),
            pass: sym::DESUGAR,
            line: 28,
            head: sym::MAXINUM,
            has_lazy_param: true,
            pattern: TreePat::Apply {
                head: sym::MAXINUM,
                is_extern: false,
                args: vec![
                    TreePat::Lazy(x),
                    TreePat::Variadic {
                        name: xs,
                        min_count: 1,
                    },
                ],
            },
            branches: vec![RuleBranch {
                setup_lets: vec![(
                    all,
                    MetaExpr::BinOp(
                        BinOp::Concat,
                        Box::new(MetaExpr::Var(x)),
                        Box::new(MetaExpr::Var(xs)),
                    ),
                )],
                template: Template::Apply {
                    head: sym::MAXINUM,
                    is_extern: false,
                    args: vec![Template::Var(all)],
                },
                guard: Some(MetaExpr::Otherwise),
            }],
        });

        // @desugar maxinum_iter = reduce maxinum('x) (
        //   to #max(reduce!(head(x)), maxinum(tail(x))) where isIter(x) && Len(x) > 1
        //   to reduce!(head(x)) where isIter(x) && Len(x) == 1
        //   to reduce!(x) where otherwise
        // )
        rules.rewrite_rules.push(RewriteRule {
            id: RuleId(4),
            name: "maxinum_iter".to_owned(),
            pass: sym::DESUGAR,
            line: 35,
            head: sym::MAXINUM,
            has_lazy_param: true,
            pattern: TreePat::Apply {
                head: sym::MAXINUM,
                is_extern: false,
                args: vec![TreePat::Lazy(x)],
            },
            branches: vec![
                RuleBranch {
                    setup_lets: vec![],
                    template: Template::Apply {
                        head: sym::MAX,
                        is_extern: true,
                        args: vec![
                            Template::ForceReduce {
                                target_pass: None,
                                expr: Box::new(Template::MetaEval(MetaExpr::Call(
                                    sym::HEAD,
                                    vec![MetaExpr::Var(x)],
                                ))),
                            },
                            Template::Apply {
                                head: sym::MAXINUM,
                                is_extern: false,
                                args: vec![Template::MetaEval(MetaExpr::Call(
                                    sym::TAIL,
                                    vec![MetaExpr::Var(x)],
                                ))],
                            },
                        ],
                    },
                    guard: Some(MetaExpr::BinOp(
                        BinOp::And,
                        Box::new(MetaExpr::Call(sym::IS_ITER, vec![MetaExpr::Var(x)])),
                        Box::new(MetaExpr::BinOp(
                            BinOp::Gt,
                            Box::new(MetaExpr::Call(sym::LEN, vec![MetaExpr::Var(x)])),
                            Box::new(MetaExpr::Int(1)),
                        )),
                    )),
                },
                RuleBranch {
                    setup_lets: vec![],
                    template: Template::ForceReduce {
                        target_pass: None,
                        expr: Box::new(Template::MetaEval(MetaExpr::Call(
                            sym::HEAD,
                            vec![MetaExpr::Var(x)],
                        ))),
                    },
                    guard: Some(MetaExpr::BinOp(
                        BinOp::And,
                        Box::new(MetaExpr::Call(sym::IS_ITER, vec![MetaExpr::Var(x)])),
                        Box::new(MetaExpr::BinOp(
                            BinOp::Eq,
                            Box::new(MetaExpr::Call(sym::LEN, vec![MetaExpr::Var(x)])),
                            Box::new(MetaExpr::Int(1)),
                        )),
                    )),
                },
                RuleBranch {
                    setup_lets: vec![],
                    template: Template::ForceReduce {
                        target_pass: None,
                        expr: Box::new(Template::Var(x)),
                    },
                    guard: Some(MetaExpr::Otherwise),
                },
            ],
        });

        rules
    }

    #[test]
    fn radd_desugar_and_lower_iadd_with_trace_and_fast_parity() {
        let mut interner = Interner::new();
        let rules = build_add_rules(&mut interner);
        let rewriter = CompiledRewriter::compile(&rules);

        for record_trace in [true, false] {
            let mut arena = Arena::new();
            let n1 = arena.alloc_inferred(NodeKind::Int(1), Span::synthetic(), &rules.externs);
            let n2 = arena.alloc_inferred(NodeKind::Int(2), Span::synthetic(), &rules.externs);
            let n3 = arena.alloc_inferred(NodeKind::Int(3), Span::synthetic(), &rules.externs);
            let tail = arena.alloc_inferred(
                NodeKind::Tuple(vec![n2, n3]),
                Span::synthetic(),
                &rules.externs,
            );
            let root = arena.alloc_inferred(
                NodeKind::Apply {
                    head: sym::RADD,
                    is_extern: false,
                    args: vec![n1, tail],
                },
                Span::synthetic(),
                &rules.externs,
            );

            let cfg = RewriteConfig {
                record_trace,
                ..RewriteConfig::default()
            };
            let mut step_counter = 0;
            let mut trace = Vec::new();
            let mut hits = BTreeMap::new();

            let desugared = rewriter.run_pass(
                sym::DESUGAR,
                root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut step_counter,
                &mut trace,
                &mut hits,
            );
            assert_eq!(desugared.status, RewriteStatus::Converged);
            assert_eq!(desugared.steps, 2);
            assert_eq!(
                arena.pretty_print(desugared.root, &interner),
                "add(1, add(2, 3))"
            );

            let lowered = rewriter.run_pass(
                sym::LOWER,
                desugared.root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut step_counter,
                &mut trace,
                &mut hits,
            );
            assert_eq!(lowered.status, RewriteStatus::Converged);
            assert_eq!(lowered.steps, 2);
            assert_eq!(
                arena.pretty_print(lowered.root, &interner),
                "iadd(1, iadd(2, 3))"
            );
            assert_eq!(arena.type_of(lowered.root), TypeTag::Int);
            assert_eq!(
                eval_ir(&arena, &interner, lowered.root).unwrap(),
                IrValue::Int(6)
            );
            assert_eq!(hits.get("20"), Some(&2));
            assert_eq!(hits.get("27"), Some(&2));

            if record_trace {
                assert_eq!(trace.len(), 4);
                assert_eq!(trace[0].before_pretty, "radd(1, (2, 3))");
                assert_eq!(trace[0].after_pretty, "add(1, radd(2, (3,)))");
                assert_eq!(trace[1].after_pretty, "add(1, add(2, 3))");
                assert_eq!(trace[2].before_pretty, "add(1, add(2, 3))");
                assert_eq!(trace[2].matched_pretty, "add(2, 3)");
                assert_eq!(trace[2].replacement_pretty, "iadd(2, 3)");
                assert_eq!(trace[2].after_pretty, "add(1, iadd(2, 3))");
                assert_eq!(
                    trace[2].guard_eval.as_deref(),
                    Some("isInt(a) && isInt(b) => true")
                );
                assert_eq!(trace[3].after_pretty, "iadd(1, iadd(2, 3))");
                for ev in &trace {
                    assert!(ast_contains_id(&ev.before_ast, ev.matched_node_id));
                    assert!(ast_contains_id(&ev.after_ast, ev.replacement_node_id));
                }
            } else {
                assert!(trace.is_empty());
            }
        }
    }

    #[test]
    fn uadd_and_dadd_typed_lowering() {
        let mut interner = Interner::new();
        let rules = build_add_rules(&mut interner);
        let rewriter = CompiledRewriter::compile(&rules);
        let cfg = RewriteConfig::default();

        // 1u + 2u + 3u -> uadd(1u, uadd(2u, 3u)) => 6u
        {
            let mut arena = Arena::new();
            let u1 = arena.alloc_inferred(NodeKind::Uint(1), Span::synthetic(), &rules.externs);
            let u2 = arena.alloc_inferred(NodeKind::Uint(2), Span::synthetic(), &rules.externs);
            let u3 = arena.alloc_inferred(NodeKind::Uint(3), Span::synthetic(), &rules.externs);
            let tup = arena.alloc_inferred(
                NodeKind::Tuple(vec![u2, u3]),
                Span::synthetic(),
                &rules.externs,
            );
            let root = arena.alloc_inferred(
                NodeKind::Apply {
                    head: sym::RADD,
                    is_extern: false,
                    args: vec![u1, tup],
                },
                Span::synthetic(),
                &rules.externs,
            );
            let mut steps = 0;
            let mut trace = Vec::new();
            let mut hits = BTreeMap::new();
            let d = rewriter.run_pass(
                sym::DESUGAR,
                root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            let l = rewriter.run_pass(
                sym::LOWER,
                d.root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            assert_eq!(l.status, RewriteStatus::Converged);
            assert_eq!(
                arena.pretty_print(l.root, &interner),
                "uadd(1u, uadd(2u, 3u))"
            );
            assert_eq!(arena.type_of(l.root), TypeTag::Uint);
            assert_eq!(
                eval_ir(&arena, &interner, l.root).unwrap(),
                IrValue::Uint(6)
            );
        }

        // 1.5 + 2.5 + 3.0 -> dadd(1.5, dadd(2.5, 3.0)) => 7.0
        {
            let mut arena = Arena::new();
            let d1 =
                arena.alloc_inferred(NodeKind::Double(1.5), Span::synthetic(), &rules.externs);
            let d2 =
                arena.alloc_inferred(NodeKind::Double(2.5), Span::synthetic(), &rules.externs);
            let d3 =
                arena.alloc_inferred(NodeKind::Double(3.0), Span::synthetic(), &rules.externs);
            let tup = arena.alloc_inferred(
                NodeKind::Tuple(vec![d2, d3]),
                Span::synthetic(),
                &rules.externs,
            );
            let root = arena.alloc_inferred(
                NodeKind::Apply {
                    head: sym::RADD,
                    is_extern: false,
                    args: vec![d1, tup],
                },
                Span::synthetic(),
                &rules.externs,
            );
            let mut steps = 0;
            let mut trace = Vec::new();
            let mut hits = BTreeMap::new();
            let d = rewriter.run_pass(
                sym::DESUGAR,
                root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            let l = rewriter.run_pass(
                sym::LOWER,
                d.root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            assert_eq!(l.status, RewriteStatus::Converged);
            assert_eq!(
                arena.pretty_print(l.root, &interner),
                "dadd(1.5, dadd(2.5, 3.0))"
            );
            assert_eq!(arena.type_of(l.root), TypeTag::Double);
            assert_eq!(
                eval_ir(&arena, &interner, l.root).unwrap(),
                IrValue::Double(7.0)
            );
        }
    }

    #[test]
    fn maxinum_lazy_capture_variadic_and_scalar_fallback() {
        let mut interner = Interner::new();
        let rules = build_maxinum_rules(&mut interner);
        let rewriter = CompiledRewriter::compile(&rules);
        assert!(rewriter.has_lazy_rules_for(sym::DESUGAR, sym::MAXINUM));

        // Case 1: maxinum([3, 1 + 8, 2, 7]) verifies lazy capture of unreduced `radd(1, (8,))`!
        {
            let mut arena = Arena::new();
            let n3 = arena.alloc_inferred(NodeKind::Int(3), Span::synthetic(), &rules.externs);
            let n1 = arena.alloc_inferred(NodeKind::Int(1), Span::synthetic(), &rules.externs);
            let n8 = arena.alloc_inferred(NodeKind::Int(8), Span::synthetic(), &rules.externs);
            let n2 = arena.alloc_inferred(NodeKind::Int(2), Span::synthetic(), &rules.externs);
            let n7 = arena.alloc_inferred(NodeKind::Int(7), Span::synthetic(), &rules.externs);
            let t8 = arena.alloc_inferred(NodeKind::Tuple(vec![n8]), Span::synthetic(), &rules.externs);
            let radd_1_8 = arena.alloc_inferred(
                NodeKind::Apply {
                    head: sym::RADD,
                    is_extern: false,
                    args: vec![n1, t8],
                },
                Span::synthetic(),
                &rules.externs,
            );
            let list = arena.alloc_inferred(
                NodeKind::List(vec![n3, radd_1_8, n2, n7]),
                Span::synthetic(),
                &rules.externs,
            );
            let root = arena.alloc_inferred(
                NodeKind::Apply {
                    head: sym::MAXINUM,
                    is_extern: false,
                    args: vec![list],
                },
                Span::synthetic(),
                &rules.externs,
            );

            let cfg = RewriteConfig::default();
            let mut steps = 0;
            let mut trace = Vec::new();
            let mut hits = BTreeMap::new();

            let d = rewriter.run_pass(
                sym::DESUGAR,
                root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            assert_eq!(d.status, RewriteStatus::Converged);
            // First event MUST be `maxinum_iter` capturing `radd(1, (8,))` UNREDUCED!
            assert_eq!(trace[0].rule_name, "maxinum_iter");
            assert!(trace[0].bindings.iter().any(|b| b.name == "x" && b.lazy));
            assert!(trace[0].after_pretty.contains("radd(1, (8,))"));
            assert_eq!(
                arena.pretty_print(d.root, &interner),
                "#max(3, #max(add(1, 8), #max(2, 7)))"
            );

            let l = rewriter.run_pass(
                sym::LOWER,
                d.root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            assert_eq!(l.status, RewriteStatus::Converged);
            assert_eq!(
                arena.pretty_print(l.root, &interner),
                "#max(3, #max(iadd(1, 8), #max(2, 7)))"
            );
            assert_eq!(arena.type_of(l.root), TypeTag::Int);
            assert_eq!(eval_ir(&arena, &interner, l.root).unwrap(), IrValue::Int(9));
        }

        // Case 2: Variadic multi-arg `maxinum(3, 9, 2, 7)` using `let all = x ++ xs`.
        {
            let mut arena = Arena::new();
            let args = [3, 9, 2, 7]
                .map(|v| arena.alloc_inferred(NodeKind::Int(v), Span::synthetic(), &rules.externs))
                .to_vec();
            let root = arena.alloc_inferred(
                NodeKind::Apply {
                    head: sym::MAXINUM,
                    is_extern: false,
                    args,
                },
                Span::synthetic(),
                &rules.externs,
            );

            let cfg = RewriteConfig::default();
            let mut steps = 0;
            let mut trace = Vec::new();
            let mut hits = BTreeMap::new();
            let d = rewriter.run_pass(
                sym::DESUGAR,
                root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            assert_eq!(d.status, RewriteStatus::Converged);
            assert_eq!(trace[0].rule_name, "maxinum_variadic");
            assert!(
                trace[0]
                    .bindings
                    .iter()
                    .any(|b| b.name == "all" && b.value == "(3, 9, 2, 7)")
            );
            assert_eq!(
                arena.pretty_print(d.root, &interner),
                "#max(3, #max(9, #max(2, 7)))"
            );
            assert_eq!(eval_ir(&arena, &interner, d.root).unwrap(), IrValue::Int(9));
        }

        // Case 3: Scalar `maxinum(42)` hits `otherwise` fallback -> `42`.
        {
            let mut arena = Arena::new();
            let n42 = arena.alloc_inferred(NodeKind::Int(42), Span::synthetic(), &rules.externs);
            let root = arena.alloc_inferred(
                NodeKind::Apply {
                    head: sym::MAXINUM,
                    is_extern: false,
                    args: vec![n42],
                },
                Span::synthetic(),
                &rules.externs,
            );

            let cfg = RewriteConfig::default();
            let mut steps = 0;
            let mut trace = Vec::new();
            let mut hits = BTreeMap::new();
            let d = rewriter.run_pass(
                sym::DESUGAR,
                root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            assert_eq!(d.status, RewriteStatus::Converged);
            assert_eq!(arena.pretty_print(d.root, &interner), "42");
            assert_eq!(
                eval_ir(&arena, &interner, d.root).unwrap(),
                IrValue::Int(42)
            );
        }
    }

    #[test]
    fn let_bind_body_rewriting_preserves_binder_hygiene_and_let_inject_template() {
        let mut interner = Interner::new();
        let mut rules = build_add_rules(&mut interner);
        let xs = interner.intern("xs");
        let a = interner.intern("a");
        let b = interner.intern("b");
        let rest = interner.intern("rest");
        let t = interner.intern("t");
        let src = interner.intern("src");
        let t0 = interner.intern("$t0");
        let t1 = interner.intern("$t1");
        let body = interner.intern("body");

        // @lower lower_len = reduce Len(xs) ( to #len(xs) )
        rules.rewrite_rules.push(RewriteRule {
            id: RuleId(10),
            name: "lower_len".to_owned(),
            pass: sym::LOWER,
            line: 30,
            head: sym::LEN,
            has_lazy_param: false,
            pattern: TreePat::Apply {
                head: sym::LEN,
                is_extern: false,
                args: vec![TreePat::Any(xs)],
            },
            branches: vec![RuleBranch {
                setup_lets: vec![],
                template: Template::Apply {
                    head: sym::LEN_LOWER,
                    is_extern: true,
                    args: vec![Template::Var(xs)],
                },
                guard: None,
            }],
        });

        // Add fallback `to iadd(a, b) where otherwise` for Var operands with Unknown static type.
        rules.rewrite_rules[1].branches.push(RuleBranch {
            setup_lets: vec![],
            template: Template::Apply {
                head: sym::IADD,
                is_extern: false,
                args: vec![Template::Var(a), Template::Var(b)],
            },
            guard: Some(MetaExpr::Otherwise),
        });

        // Also add a `@desugar` rule using `Template::LetInject` directly:
        // `desugar_sh = reduce split_head(src, $t0, $t1, body) ( to #split_head(src) as t let ($t0 = t[0], $t1 = t[1]) in body )`
        rules.rewrite_rules.push(RewriteRule {
            id: RuleId(11),
            name: "desugar_sh".to_owned(),
            pass: sym::DESUGAR,
            line: 12,
            head: sym::SPLIT_HEAD,
            has_lazy_param: false,
            pattern: TreePat::Apply {
                head: sym::SPLIT_HEAD,
                is_extern: false,
                args: vec![
                    TreePat::Any(src),
                    TreePat::InjectBinder(t0),
                    TreePat::InjectBinder(t1),
                    TreePat::Any(body),
                ],
            },
            branches: vec![RuleBranch {
                setup_lets: vec![],
                template: Template::LetInject {
                    init: Box::new(Template::Apply {
                        head: sym::SPLIT_HEAD,
                        is_extern: true,
                        args: vec![Template::Var(src)],
                    }),
                    result_var: t,
                    injections: vec![
                        (t0, MetaExpr::Index(Box::new(MetaExpr::Var(t)), 0)),
                        (t1, MetaExpr::Index(Box::new(MetaExpr::Var(t)), 1)),
                    ],
                    body: Box::new(Template::Var(body)),
                },
                guard: None,
            }],
        });

        let rewriter = CompiledRewriter::compile(&rules);
        let mut arena = Arena::new();

        // Build nested shadowing:
        // split_head [10, 20, 30] -> a:b (a + (split_head b -> a:rest (a + Len(rest))))
        let n10 = arena.alloc_inferred(NodeKind::Int(10), Span::synthetic(), &rules.externs);
        let n20 = arena.alloc_inferred(NodeKind::Int(20), Span::synthetic(), &rules.externs);
        let n30 = arena.alloc_inferred(NodeKind::Int(30), Span::synthetic(), &rules.externs);
        let list = arena.alloc_inferred(
            NodeKind::List(vec![n10, n20, n30]),
            Span::synthetic(),
            &rules.externs,
        );
        let var_a = arena.alloc(NodeKind::Var { name: a, binder: None }, Span::synthetic());
        let var_b = arena.alloc(NodeKind::Var { name: b, binder: None }, Span::synthetic());
        let var_rest = arena.alloc(
            NodeKind::Var {
                name: rest,
                binder: None,
            },
            Span::synthetic(),
        );
        let len_rest = arena.alloc(
            NodeKind::Apply {
                head: sym::LEN,
                is_extern: false,
                args: vec![var_rest],
            },
            Span::synthetic(),
        );
        let tup_len = arena.alloc(NodeKind::Tuple(vec![len_rest]), Span::synthetic());
        let inner_radd = arena.alloc(
            NodeKind::Apply {
                head: sym::RADD,
                is_extern: false,
                args: vec![var_a, tup_len],
            },
            Span::synthetic(),
        );
        let inner_sh = arena.alloc(
            NodeKind::Apply {
                head: sym::SPLIT_HEAD,
                is_extern: false,
                args: vec![var_b, var_a, var_rest, inner_radd],
            },
            Span::synthetic(),
        );
        let tup_inner = arena.alloc(NodeKind::Tuple(vec![inner_sh]), Span::synthetic());
        let outer_radd = arena.alloc(
            NodeKind::Apply {
                head: sym::RADD,
                is_extern: false,
                args: vec![var_a, tup_inner],
            },
            Span::synthetic(),
        );
        let root = arena.alloc(
            NodeKind::Apply {
                head: sym::SPLIT_HEAD,
                is_extern: false,
                args: vec![list, var_a, var_b, outer_radd],
            },
            Span::synthetic(),
        );

        let cfg = RewriteConfig::default();
        let mut steps = 0;
        let mut trace = Vec::new();
        let mut hits = BTreeMap::new();

        let d = rewriter.run_pass(
            sym::DESUGAR,
            root,
            &rules,
            &mut interner,
            &mut arena,
            &cfg,
            &mut steps,
            &mut trace,
            &mut hits,
        );
        assert_eq!(d.status, RewriteStatus::Converged);

        let l = rewriter.run_pass(
            sym::LOWER,
            d.root,
            &rules,
            &mut interner,
            &mut arena,
            &cfg,
            &mut steps,
            &mut trace,
            &mut hits,
        );
        assert_eq!(l.status, RewriteStatus::Converged);

        // Verify distinct hygienic binder IDs were preserved through `@desugar` and `@lower`!
        let NodeKind::LetBind {
            injections: outer_inj,
            body: outer_body,
            ..
        } = arena.get(l.root)
        else {
            panic!("expected outer LetBind");
        };
        let outer_a_bid = outer_inj[0].1;
        let NodeKind::Apply {
            head,
            args: outer_args,
            ..
        } = arena.get(*outer_body)
        else {
            panic!("expected outer iadd");
        };
        assert_eq!(*head, sym::IADD);
        assert!(matches!(
            arena.get(outer_args[0]),
            NodeKind::Var { name, binder: Some(bid) } if *name == a && *bid == outer_a_bid
        ));
        let NodeKind::LetBind {
            injections: inner_inj,
            body: inner_body,
            ..
        } = arena.get(outer_args[1])
        else {
            panic!("expected inner LetBind");
        };
        let inner_a_bid = inner_inj[0].1;
        assert_ne!(outer_a_bid, inner_a_bid);
        let NodeKind::Apply {
            args: inner_args, ..
        } = arena.get(*inner_body)
        else {
            panic!("expected inner iadd");
        };
        assert!(matches!(
            arena.get(inner_args[0]),
            NodeKind::Var { name, binder: Some(bid) } if *name == a && *bid == inner_a_bid
        ));

        // 10 + (20 + len([30])) == 31!
        assert_eq!(
            eval_ir(&arena, &interner, l.root).unwrap(),
            IrValue::Int(31)
        );
    }

    #[test]
    fn nonlinear_pattern_equality_and_bytecode_verification() {
        let mut interner = Interner::new();
        let mut rules = ProgramRules::new();
        let x = interner.intern("x");
        let sub = interner.intern("sub");

        // @desugar cancel = reduce sub(x, x) ( to 0 )
        rules.rewrite_rules.push(RewriteRule {
            id: RuleId(1),
            name: "cancel".to_owned(),
            pass: sym::DESUGAR,
            line: 5,
            head: sub,
            has_lazy_param: false,
            pattern: TreePat::Apply {
                head: sub,
                is_extern: false,
                args: vec![TreePat::Any(x), TreePat::Any(x)],
            },
            branches: vec![RuleBranch {
                setup_lets: vec![],
                template: Template::Int(0),
                guard: None,
            }],
        });

        let rewriter = CompiledRewriter::compile(&rules);
        let compiled = rewriter.compiled_rule(RuleId(1)).unwrap();
        assert_eq!(
            compiled.ops,
            vec![
                MatchOp::CheckHead {
                    head: sub,
                    is_extern: false,
                },
                MatchOp::CheckArity(2),
                MatchOp::EnterChild(0),
                MatchOp::BindSlot(0),
                MatchOp::ExitChild,
                MatchOp::EnterChild(1),
                MatchOp::CheckEqualSlot(0),
                MatchOp::ExitChild,
            ]
        );

        let mut arena = Arena::new();
        let n5a = arena.alloc(NodeKind::Int(5), Span::synthetic());
        let n5b = arena.alloc(NodeKind::Int(5), Span::synthetic());
        let n7 = arena.alloc(NodeKind::Int(7), Span::synthetic());
        let same = arena.alloc(
            NodeKind::Apply {
                head: sub,
                is_extern: false,
                args: vec![n5a, n5b],
            },
            Span::synthetic(),
        );
        let diff = arena.alloc(
            NodeKind::Apply {
                head: sub,
                is_extern: false,
                args: vec![n5a, n7],
            },
            Span::synthetic(),
        );

        let cfg = RewriteConfig::default();
        let mut steps = 0;
        let mut trace = Vec::new();
        let mut hits = BTreeMap::new();

        let res_same = rewriter.run_pass(
            sym::DESUGAR,
            same,
            &rules,
            &mut interner,
            &mut arena,
            &cfg,
            &mut steps,
            &mut trace,
            &mut hits,
        );
        assert_eq!(res_same.status, RewriteStatus::Converged);
        assert_eq!(res_same.steps, 1);
        assert_eq!(arena.pretty_print(res_same.root, &interner), "0");

        let res_diff = rewriter.run_pass(
            sym::DESUGAR,
            diff,
            &rules,
            &mut interner,
            &mut arena,
            &cfg,
            &mut steps,
            &mut trace,
            &mut hits,
        );
        assert_eq!(res_diff.status, RewriteStatus::Converged);
        assert_eq!(res_diff.steps, 0);
        assert_eq!(arena.pretty_print(res_diff.root, &interner), "sub(5, 7)");
    }

    #[test]
    fn quote_freeze_cross_pass_force_reduce_and_dynamic_rule_value() {
        let mut interner = Interner::new();
        let mut rules = build_add_rules(&mut interner);
        let x = interner.intern("x");
        let double_op = interner.intern("double_me");
        let custom_pass = interner.intern("custom");

        // Dynamic/custom rule: @custom double_me(x) -> iadd(x, x)
        rules.rewrite_rules.push(RewriteRule {
            id: RuleId(99),
            name: "double_rule".to_owned(),
            pass: custom_pass,
            line: 50,
            head: double_op,
            has_lazy_param: false,
            pattern: TreePat::Apply {
                head: double_op,
                is_extern: false,
                args: vec![TreePat::Any(x)],
            },
            branches: vec![RuleBranch {
                setup_lets: vec![],
                template: Template::Apply {
                    head: sym::IADD,
                    is_extern: false,
                    args: vec![Template::Var(x), Template::Var(x)],
                },
                guard: None,
            }],
        });

        let rewriter = CompiledRewriter::compile(&rules);
        let mut arena = Arena::new();
        let n1 = arena.alloc_inferred(NodeKind::Int(1), Span::synthetic(), &rules.externs);
        let n2 = arena.alloc_inferred(NodeKind::Int(2), Span::synthetic(), &rules.externs);
        let t2 = arena.alloc_inferred(NodeKind::Tuple(vec![n2]), Span::synthetic(), &rules.externs);
        let radd_node = arena.alloc_inferred(
            NodeKind::Apply {
                head: sym::RADD,
                is_extern: false,
                args: vec![n1, t2],
            },
            Span::synthetic(),
            &rules.externs,
        );

        // 1. Quote prevents reduction.
        let quoted = arena.alloc(NodeKind::Quote(radd_node), Span::synthetic());
        let cfg = RewriteConfig::default();
        let mut steps = 0;
        let mut trace = Vec::new();
        let mut hits = BTreeMap::new();
        let res_q = rewriter.run_pass(
            sym::DESUGAR,
            quoted,
            &rules,
            &mut interner,
            &mut arena,
            &cfg,
            &mut steps,
            &mut trace,
            &mut hits,
        );
        assert_eq!(res_q.steps, 0);
        assert_eq!(
            arena.pretty_print(res_q.root, &interner),
            "'radd(1, (2,))"
        );

        // 2. ForceReduce unquotes and triggers reduction in target pass.
        let forced_quote = arena.alloc(
            NodeKind::ForceReduce {
                target_pass: None,
                expr: quoted,
            },
            Span::synthetic(),
        );
        let res_fq = rewriter.run_pass(
            sym::DESUGAR,
            forced_quote,
            &rules,
            &mut interner,
            &mut arena,
            &cfg,
            &mut steps,
            &mut trace,
            &mut hits,
        );
        assert_eq!(arena.pretty_print(res_fq.root, &interner), "add(1, 2)");

        // 3. Cross-pass ForceReduce: invoke `@lower` from inside `@desugar`!
        let forced_lower = arena.alloc(
            NodeKind::ForceReduce {
                target_pass: Some(sym::LOWER),
                expr: res_fq.root,
            },
            Span::synthetic(),
        );
        let res_cross = rewriter.run_pass(
            sym::DESUGAR,
            forced_lower,
            &rules,
            &mut interner,
            &mut arena,
            &cfg,
            &mut steps,
            &mut trace,
            &mut hits,
        );
        assert_eq!(arena.pretty_print(res_cross.root, &interner), "iadd(1, 2)");

        // 4. Direct dynamic RuleValue(99) invocation via ForceReduce!
        let n21 = arena.alloc_inferred(NodeKind::Int(21), Span::synthetic(), &rules.externs);
        let target = arena.alloc(
            NodeKind::Apply {
                head: double_op,
                is_extern: false,
                args: vec![n21],
            },
            Span::synthetic(),
        );
        let rv = arena.alloc(NodeKind::RuleValue(99), Span::synthetic());
        let apply_rv = arena.alloc(
            NodeKind::Apply {
                head: sym::REDUCE,
                is_extern: false,
                args: vec![rv, target],
            },
            Span::synthetic(),
        );
        let forced_rv = arena.alloc(
            NodeKind::ForceReduce {
                target_pass: None,
                expr: apply_rv,
            },
            Span::synthetic(),
        );
        let res_rv = rewriter.run_pass(
            sym::DESUGAR,
            forced_rv,
            &rules,
            &mut interner,
            &mut arena,
            &cfg,
            &mut steps,
            &mut trace,
            &mut hits,
        );
        assert_eq!(arena.pretty_print(res_rv.root, &interner), "iadd(21, 21)");
        assert_eq!(
            eval_ir(&arena, &interner, res_rv.root).unwrap(),
            IrValue::Int(42)
        );
    }

    #[test]
    fn nested_branches_with_setup_lets() {
        let mut interner = Interner::new();
        let mut rules = ProgramRules::new();
        let x = interner.intern("x");
        let n = interner.intern("n");
        let classify = interner.intern("classify");

        rules.rewrite_rules.push(RewriteRule {
            id: RuleId(1),
            name: "classify_iter".to_owned(),
            pass: sym::DESUGAR,
            line: 10,
            head: classify,
            has_lazy_param: false,
            pattern: TreePat::Apply {
                head: classify,
                is_extern: false,
                args: vec![TreePat::Any(x)],
            },
            branches: vec![RuleBranch {
                setup_lets: vec![],
                guard: Some(MetaExpr::Call(sym::IS_ITER, vec![MetaExpr::Var(x)])),
                template: Template::NestedBranches {
                    setup_lets: vec![(n, MetaExpr::Call(sym::LEN, vec![MetaExpr::Var(x)]))],
                    branches: vec![
                        RuleBranch {
                            setup_lets: vec![],
                            template: Template::Int(100),
                            guard: Some(MetaExpr::BinOp(
                                BinOp::Gt,
                                Box::new(MetaExpr::Var(n)),
                                Box::new(MetaExpr::Int(2)),
                            )),
                        },
                        RuleBranch {
                            setup_lets: vec![],
                            template: Template::Int(1),
                            guard: Some(MetaExpr::Otherwise),
                        },
                    ],
                },
            }],
        });

        let rewriter = CompiledRewriter::compile(&rules);
        let mut arena = Arena::new();
        let elems = [1, 2, 3]
            .map(|v| arena.alloc(NodeKind::Int(v), Span::synthetic()))
            .to_vec();
        let list = arena.alloc(NodeKind::List(elems), Span::synthetic());
        let root = arena.alloc(
            NodeKind::Apply {
                head: classify,
                is_extern: false,
                args: vec![list],
            },
            Span::synthetic(),
        );

        let cfg = RewriteConfig::default();
        let mut steps = 0;
        let mut trace = Vec::new();
        let mut hits = BTreeMap::new();
        let res = rewriter.run_pass(
            sym::DESUGAR,
            root,
            &rules,
            &mut interner,
            &mut arena,
            &cfg,
            &mut steps,
            &mut trace,
            &mut hits,
        );
        assert_eq!(res.status, RewriteStatus::Converged);
        assert_eq!(arena.pretty_print(res.root, &interner), "100");
        assert_eq!(
            trace[0].guard_eval.as_deref(),
            Some("isIter(x) => true; n > 2 => true")
        );
    }

    #[test]
    fn nf_epoch_memoization_skips_converged_subtrees_in_o1() {
        let mut interner = Interner::new();
        let rules = build_add_rules(&mut interner);
        let rewriter = CompiledRewriter::compile(&rules);
        let mut arena = Arena::new();

        // Build a large converged subtree (200 already-lowered `iadd` nodes) on the left,
        // and a 40-element `radd` chain on the right of a tuple: (big_converged_tree, radd_chain).
        let mut big_tree = arena.alloc_inferred(NodeKind::Int(1), Span::synthetic(), &rules.externs);
        for i in 0..200 {
            let leaf = arena.alloc_inferred(NodeKind::Int(i), Span::synthetic(), &rules.externs);
            big_tree = arena.alloc_inferred(
                NodeKind::Apply {
                    head: sym::IADD,
                    is_extern: false,
                    args: vec![big_tree, leaf],
                },
                Span::synthetic(),
                &rules.externs,
            );
        }

        let mut tail_elems = Vec::with_capacity(40);
        for i in 1..=40 {
            tail_elems.push(arena.alloc_inferred(
                NodeKind::Int(i),
                Span::synthetic(),
                &rules.externs,
            ));
        }
        let n0 = arena.alloc_inferred(NodeKind::Int(0), Span::synthetic(), &rules.externs);
        let tail_tup = arena.alloc_inferred(
            NodeKind::Tuple(tail_elems),
            Span::synthetic(),
            &rules.externs,
        );
        let radd_node = arena.alloc_inferred(
            NodeKind::Apply {
                head: sym::RADD,
                is_extern: false,
                args: vec![n0, tail_tup],
            },
            Span::synthetic(),
            &rules.externs,
        );
        let root = arena.alloc_inferred(
            NodeKind::Tuple(vec![big_tree, radd_node]),
            Span::synthetic(),
            &rules.externs,
        );

        // Even in traced mode (40 fixpoint outer iterations!), `big_tree` (401 nodes!) must ONLY
        // be traversed ONCE on iteration 1 and skipped in O(1) on all remaining 40 iterations!
        let cfg = RewriteConfig {
            max_steps: 500,
            max_nodes: 50_000,
            record_trace: true,
        };
        let mut steps = 0;
        let mut trace = Vec::new();
        let mut hits = BTreeMap::new();
        let (res, metrics) = rewriter.run_pass_internal(
            sym::DESUGAR,
            root,
            &rules,
            &mut interner,
            &mut arena,
            &cfg,
            &mut steps,
            &mut trace,
            &mut hits,
        );
        assert_eq!(res.status, RewriteStatus::Converged);
        assert_eq!(res.steps, 40);
        // Without NF caching, 41 iterations * 401 nodes in `big_tree` alone would exceed 16,000 visits!
        // With NF caching, total visits stay well under 2,000 and `nf_skips` is high.
        assert!(
            metrics.nf_skips >= 40,
            "expected >= 40 O(1) NF skips, got {}",
            metrics.nf_skips
        );
        assert!(
            metrics.node_visits < 2500,
            "expected NF cache to prevent re-traversing converged 401-node subtree, got {} visits",
            metrics.node_visits
        );
    }

    #[test]
    fn timeout_and_overflow_and_meta_error_guards() {
        let mut interner = Interner::new();
        let x = interner.intern("x");
        let loop_sym = interner.intern("spin");
        let dup_sym = interner.intern("dup");
        let pair_sym = interner.intern("pair");
        let boom_sym = interner.intern("boom");

        // 1. Timeout: `spin(x) -> spin(x)` hits `max_steps`.
        {
            let mut rules = ProgramRules::new();
            rules.rewrite_rules.push(RewriteRule {
                id: RuleId(1),
                name: "infinite_spin".to_owned(),
                pass: sym::DESUGAR,
                line: 7,
                head: loop_sym,
                has_lazy_param: false,
                pattern: TreePat::Apply {
                    head: loop_sym,
                    is_extern: false,
                    args: vec![TreePat::Any(x)],
                },
                branches: vec![RuleBranch {
                    setup_lets: vec![],
                    template: Template::Apply {
                        head: loop_sym,
                        is_extern: false,
                        args: vec![Template::Var(x)],
                    },
                    guard: None,
                }],
            });
            let rewriter = CompiledRewriter::compile(&rules);
            let mut arena = Arena::new();
            let n1 = arena.alloc(NodeKind::Int(1), Span::synthetic());
            let root = arena.alloc(
                NodeKind::Apply {
                    head: loop_sym,
                    is_extern: false,
                    args: vec![n1],
                },
                Span::synthetic(),
            );
            let cfg = RewriteConfig {
                max_steps: 12,
                max_nodes: 50_000,
                record_trace: false,
            };
            let mut steps = 0;
            let mut trace = Vec::new();
            let mut hits = BTreeMap::new();
            let res = rewriter.run_pass(
                sym::DESUGAR,
                root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            assert_eq!(res.status, RewriteStatus::Timeout);
            assert_eq!(res.steps, 12);
            let diag = res.error.expect("expected timeout diagnostic");
            assert_eq!(diag.stage, "desugar");
            assert_eq!(diag.line, 7);
        }

        // 2. Overflow: `dup(x) -> pair(dup(x), dup(x))` hits `max_nodes`.
        {
            let mut rules = ProgramRules::new();
            rules.rewrite_rules.push(RewriteRule {
                id: RuleId(2),
                name: "exponential_dup".to_owned(),
                pass: sym::DESUGAR,
                line: 15,
                head: dup_sym,
                has_lazy_param: false,
                pattern: TreePat::Apply {
                    head: dup_sym,
                    is_extern: false,
                    args: vec![TreePat::Any(x)],
                },
                branches: vec![RuleBranch {
                    setup_lets: vec![],
                    template: Template::Apply {
                        head: pair_sym,
                        is_extern: false,
                        args: vec![
                            Template::Apply {
                                head: dup_sym,
                                is_extern: false,
                                args: vec![Template::Var(x)],
                            },
                            Template::Apply {
                                head: dup_sym,
                                is_extern: false,
                                args: vec![Template::Var(x)],
                            },
                        ],
                    },
                    guard: None,
                }],
            });
            let rewriter = CompiledRewriter::compile(&rules);
            let mut arena = Arena::new();
            let n1 = arena.alloc(NodeKind::Int(1), Span::synthetic());
            let root = arena.alloc(
                NodeKind::Apply {
                    head: dup_sym,
                    is_extern: false,
                    args: vec![n1],
                },
                Span::synthetic(),
            );
            let cfg = RewriteConfig {
                max_steps: 1000,
                max_nodes: 40,
                record_trace: false,
            };
            let mut steps = 0;
            let mut trace = Vec::new();
            let mut hits = BTreeMap::new();
            let res = rewriter.run_pass(
                sym::DESUGAR,
                root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            assert_eq!(res.status, RewriteStatus::Overflow);
            let diag = res.error.expect("expected overflow diagnostic");
            assert!(diag.message.contains("node limit"));
        }

        // 3. RuntimeError: meta division by zero in guard.
        {
            let mut rules = ProgramRules::new();
            rules.rewrite_rules.push(RewriteRule {
                id: RuleId(3),
                name: "div_zero_guard".to_owned(),
                pass: sym::DESUGAR,
                line: 22,
                head: boom_sym,
                has_lazy_param: false,
                pattern: TreePat::Apply {
                    head: boom_sym,
                    is_extern: false,
                    args: vec![TreePat::Any(x)],
                },
                branches: vec![RuleBranch {
                    setup_lets: vec![],
                    template: Template::Var(x),
                    guard: Some(MetaExpr::BinOp(
                        BinOp::Eq,
                        Box::new(MetaExpr::BinOp(
                            BinOp::Div,
                            Box::new(MetaExpr::Int(10)),
                            Box::new(MetaExpr::Int(0)),
                        )),
                        Box::new(MetaExpr::Int(0)),
                    )),
                }],
            });
            let rewriter = CompiledRewriter::compile(&rules);
            let mut arena = Arena::new();
            let n1 = arena.alloc(NodeKind::Int(1), Span::synthetic());
            let root = arena.alloc(
                NodeKind::Apply {
                    head: boom_sym,
                    is_extern: false,
                    args: vec![n1],
                },
                Span::synthetic(),
            );
            let cfg = RewriteConfig::default();
            let mut steps = 0;
            let mut trace = Vec::new();
            let mut hits = BTreeMap::new();
            let res = rewriter.run_pass(
                sym::DESUGAR,
                root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            assert_eq!(res.status, RewriteStatus::RuntimeError);
            let diag = res.error.expect("expected runtime error diagnostic");
            assert!(diag.message.contains("division by zero"));
            assert_eq!(diag.line, 22);
        }
    }

    #[test]
    fn middle_variadic_and_1000_term_fast_rewrite_stress() {
        let mut interner = Interner::new();
        let a = interner.intern("a");
        let mid = interner.intern("mid");
        let z = interner.intern("z");
        let wrap = interner.intern("wrap");
        let out = interner.intern("out");

        // 1. Middle variadic: `wrap(a, *0(mid), z) -> out(z, mid, a)`
        {
            let mut rules = ProgramRules::new();
            rules.rewrite_rules.push(RewriteRule {
                id: RuleId(1),
                name: "middle_var".to_owned(),
                pass: sym::DESUGAR,
                line: 3,
                head: wrap,
                has_lazy_param: false,
                pattern: TreePat::Apply {
                    head: wrap,
                    is_extern: false,
                    args: vec![
                        TreePat::Any(a),
                        TreePat::Variadic {
                            name: mid,
                            min_count: 0,
                        },
                        TreePat::Any(z),
                    ],
                },
                branches: vec![RuleBranch {
                    setup_lets: vec![],
                    template: Template::Apply {
                        head: out,
                        is_extern: false,
                        args: vec![Template::Var(z), Template::Var(mid), Template::Var(a)],
                    },
                    guard: None,
                }],
            });
            let rewriter = CompiledRewriter::compile(&rules);
            assert!(rewriter.has_rules_for_pass(sym::DESUGAR));
            assert!(!rewriter.has_rules_for_pass(sym::LOWER));
            assert_eq!(rewriter.compiled_rule_count(), 1);

            let mut arena = Arena::new();
            let args = [10, 20, 30, 40]
                .map(|v| arena.alloc(NodeKind::Int(v), Span::synthetic()))
                .to_vec();
            let root = arena.alloc(
                NodeKind::Apply {
                    head: wrap,
                    is_extern: false,
                    args,
                },
                Span::synthetic(),
            );
            let cfg = RewriteConfig::default();
            let mut steps = 0;
            let mut trace = Vec::new();
            let mut hits = BTreeMap::new();
            let res = rewriter.run_pass(
                sym::DESUGAR,
                root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            assert_eq!(res.status, RewriteStatus::Converged);
            assert_eq!(
                arena.pretty_print(res.root, &interner),
                "out(40, (20, 30), 10)"
            );
        }

        // 2. 1,000-term `radd(1, (2..=1000))` fast-mode desugar + lower (depth 1,000, stack-safe!)
        {
            let rules = build_add_rules(&mut interner);
            let rewriter = CompiledRewriter::compile(&rules);
            let mut arena = Arena::with_capacity(4096);
            let n1 = arena.alloc_inferred(NodeKind::Int(1), Span::synthetic(), &rules.externs);
            let mut tail = Vec::with_capacity(999);
            for i in 2..=1000_i64 {
                tail.push(arena.alloc_inferred(
                    NodeKind::Int(i),
                    Span::synthetic(),
                    &rules.externs,
                ));
            }
            let tail_tup = arena.alloc_inferred(
                NodeKind::Tuple(tail),
                Span::synthetic(),
                &rules.externs,
            );
            let root = arena.alloc_inferred(
                NodeKind::Apply {
                    head: sym::RADD,
                    is_extern: false,
                    args: vec![n1, tail_tup],
                },
                Span::synthetic(),
                &rules.externs,
            );
            let cfg = RewriteConfig {
                max_steps: 2500,
                max_nodes: 50_000,
                record_trace: false,
            };
            let mut steps = 0;
            let mut trace = Vec::new();
            let mut hits = BTreeMap::new();

            let d = rewriter.run_pass(
                sym::DESUGAR,
                root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            assert_eq!(d.status, RewriteStatus::Converged);
            assert_eq!(d.steps, 999);

            let l = rewriter.run_pass(
                sym::LOWER,
                d.root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            assert_eq!(l.status, RewriteStatus::Converged);
            assert_eq!(l.steps, 999);
            assert_eq!(arena.type_of(l.root), TypeTag::Int);

            // Iteratively verify the 1,000-node lowered right-nested `iadd` spine sums to 500_500.
            let mut sum = 0_i64;
            let mut cur = l.root;
            let mut iadd_count = 0;
            loop {
                match arena.get(cur) {
                    NodeKind::Apply { head, args, .. } if *head == sym::IADD && args.len() == 2 => {
                        iadd_count += 1;
                        let NodeKind::Int(v) = arena.get(args[0]) else {
                            panic!("expected Int lhs in iadd spine");
                        };
                        sum += *v;
                        cur = args[1];
                    }
                    NodeKind::Int(v) => {
                        sum += *v;
                        break;
                    }
                    other => panic!("unexpected node in lowered spine: {other:?}"),
                }
            }
            assert_eq!(iadd_count, 999);
            assert_eq!(sum, 500_500);
        }

        // 3. 60-term sum verified end-to-end with `eval_ir` == 1_830.
        {
            let rules = build_add_rules(&mut interner);
            let rewriter = CompiledRewriter::compile(&rules);
            let mut arena = Arena::with_capacity(512);
            let n1 = arena.alloc_inferred(NodeKind::Int(1), Span::synthetic(), &rules.externs);
            let mut tail = Vec::with_capacity(59);
            for i in 2..=60_i64 {
                tail.push(arena.alloc_inferred(
                    NodeKind::Int(i),
                    Span::synthetic(),
                    &rules.externs,
                ));
            }
            let tail_tup = arena.alloc_inferred(
                NodeKind::Tuple(tail),
                Span::synthetic(),
                &rules.externs,
            );
            let root = arena.alloc_inferred(
                NodeKind::Apply {
                    head: sym::RADD,
                    is_extern: false,
                    args: vec![n1, tail_tup],
                },
                Span::synthetic(),
                &rules.externs,
            );
            let cfg = RewriteConfig {
                max_steps: 500,
                max_nodes: 50_000,
                record_trace: false,
            };
            let mut steps = 0;
            let mut trace = Vec::new();
            let mut hits = BTreeMap::new();
            let d = rewriter.run_pass(
                sym::DESUGAR,
                root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            let l = rewriter.run_pass(
                sym::LOWER,
                d.root,
                &rules,
                &mut interner,
                &mut arena,
                &cfg,
                &mut steps,
                &mut trace,
                &mut hits,
            );
            assert_eq!(l.status, RewriteStatus::Converged);
            assert_eq!(
                eval_ir(&arena, &interner, l.root).unwrap(),
                IrValue::Int(1_830)
            );
        }
    }
}
