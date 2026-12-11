//! Unified REDUCE compilation & execution pipeline facade.
//!
//! Orchestrates all stages from rule compilation (`rule_parser`), open dynamic syntax
//! parsing (`syntax_engine`), staged AST rewriting (`rewriter`), and Target IR VM
//! verification (`ir_vm`) into a single [`RunReport`].
//!
//! WASM-safe: `std::time::Instant` is strictly gated behind `#[cfg(not(target_arch = "wasm32"))]`,
//! and [`Engine::run_with_timer`] / [`run_reduce_with_timer`] allow `reduce-wasm` to inject
//! browser `performance.now()` microsecond clocks.

use std::collections::BTreeMap;

use crate::ast::Arena;
use crate::intern::{Interner, sym};
use crate::ir_vm;
use crate::rewriter::{CompiledRewriter, RewriteConfig, RewriteStatus};
use crate::rule_ir::{
    Diagnostic, IrResultView, PassSnapshot, ProgramRules, RunReport, RunStats, TraceEvent,
    ValidationReport,
};
use crate::rule_parser;
use crate::syntax_engine::DynamicSyntaxEngine;

/// Execution configuration for [`Engine::run`] and [`run_reduce`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct RunConfig {
    /// Maximum total rewrite steps across all passes before terminating with `"timeout"`.
    pub max_steps: u32,
    /// Maximum Arena node count before terminating with `"overflow"`.
    pub max_nodes: u32,
    /// When `true`, records per-step [`TraceEvent`] snapshots, per-pass `output_pretty` / `AstView`,
    /// and `final_pretty` / `final_ast`. Set to `false` in benchmarks for maximum raw Rust throughput
    /// (still populates `ir_result`, `rule_hits`, `passes[i].steps/duration_us`, and `stats`).
    pub record_trace: bool,
    /// When `true`, executes the lowered AST through the Target IR VM after convergence.
    pub eval_ir: bool,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            max_steps: 2048,
            max_nodes: 50_000,
            record_trace: true,
            eval_ir: true,
        }
    }
}

/// Precompiled REDUCE engine ready to run arbitrary expressions without reparsing rules.
#[derive(Clone, Debug)]
pub struct Engine {
    base_interner: Interner,
    rules: ProgramRules,
    syntax: DynamicSyntaxEngine,
    rewriter: CompiledRewriter,
}

impl Engine {
    /// Parses and compiles a REDUCE `.rd` rule file into an executable [`Engine`].
    pub fn compile(rules_src: &str) -> Result<Self, Vec<Diagnostic>> {
        let mut interner = Interner::new();
        let rules = rule_parser::parse_rules(rules_src, &mut interner)?;
        let syntax = DynamicSyntaxEngine::compile(&rules, &interner);
        let rewriter = CompiledRewriter::compile(&rules);
        Ok(Self {
            base_interner: interner,
            rules,
            syntax,
            rewriter,
        })
    }

    /// Validates a REDUCE `.rd` rule file and returns rule summaries or diagnostics.
    pub fn validate(rules_src: &str) -> ValidationReport {
        validate_rules(rules_src)
    }

    /// Borrows the compiled [`ProgramRules`].
    #[inline]
    pub fn rules(&self) -> &ProgramRules {
        &self.rules
    }

    /// Borrows the baseline [`Interner`] populated during rule compilation.
    #[inline]
    pub fn interner(&self) -> &Interner {
        &self.base_interner
    }

    /// Borrows the compiled [`DynamicSyntaxEngine`].
    #[inline]
    pub fn syntax_engine(&self) -> &DynamicSyntaxEngine {
        &self.syntax
    }

    /// Borrows the compiled [`CompiledRewriter`].
    #[inline]
    pub fn rewriter(&self) -> &CompiledRewriter {
        &self.rewriter
    }

    /// Runs `expr_src` through `@syntax`, all rewrite passes, and (optionally) the Target IR VM
    /// using the default platform timer (monotonic `Instant` on native, `0` on `wasm32`).
    pub fn run(&self, expr_src: &str, config: &RunConfig) -> RunReport {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let origin = std::time::Instant::now();
            let timer = move || origin.elapsed().as_micros() as u64;
            self.run_with_timer(expr_src, config, &timer)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let timer = || 0u64;
            self.run_with_timer(expr_src, config, &timer)
        }
    }

    /// Runs `expr_src` using a caller-supplied monotonic microsecond clock `now_us`
    /// (ideal for injecting `performance.now()` on `wasm32`).
    pub fn run_with_timer(
        &self,
        expr_src: &str,
        config: &RunConfig,
        now_us: &dyn Fn() -> u64,
    ) -> RunReport {
        let total_start = now_us();
        let mut interner = self.base_interner.clone();
        let mut arena = Arena::with_capacity(256);
        let mut trace: Vec<TraceEvent> = Vec::new();
        let mut rule_hits: BTreeMap<String, u32> = BTreeMap::new();
        let mut passes: Vec<PassSnapshot> = Vec::new();

        // --------------------------------------------------------------------
        // Stage 1: Layer 0 + Layer 1 (@syntax)
        // --------------------------------------------------------------------
        let parse_start = now_us();
        let parse_out = match self.syntax.parse_expr(
            expr_src,
            &self.rules,
            &mut interner,
            &mut arena,
            &mut trace,
            &mut rule_hits,
            config.record_trace,
        ) {
            Ok(out) => out,
            Err(errors) => {
                let parse_us = now_us().saturating_sub(parse_start);
                let total_us = now_us().saturating_sub(total_start);
                return RunReport {
                    ok: false,
                    status: "parse_error".to_owned(),
                    errors,
                    passes,
                    trace,
                    final_pretty: String::new(),
                    final_ast: None,
                    ir_result: None,
                    rule_hits,
                    stats: RunStats {
                        total_steps: 0,
                        arena_nodes: arena.len() as u32,
                        parse_us,
                        rewrite_us: 0,
                        vm_us: 0,
                        total_us,
                    },
                };
            }
        };
        let parse_us = now_us().saturating_sub(parse_start);

        let mut cur_root = parse_out.root;
        let mut step_counter: u32 = if config.record_trace {
            trace.len() as u32
        } else {
            parse_out.steps
        };

        if config.record_trace {
            passes.push(PassSnapshot {
                name: interner.resolve(sym::SYNTAX).to_owned(),
                steps: parse_out.steps,
                duration_us: parse_us,
                output_pretty: arena.pretty_print(cur_root, &interner),
                ast: arena.to_ast_view(cur_root, &interner),
            });
        } else {
            passes.push(PassSnapshot {
                name: interner.resolve(sym::SYNTAX).to_owned(),
                steps: parse_out.steps,
                duration_us: parse_us,
                output_pretty: String::new(),
                ast: shallow_ast_placeholder(cur_root.as_u32()),
            });
        }

        // --------------------------------------------------------------------
        // Stage 2: Layer 2 + Layer 3 (@desugar, @lower, custom passes)
        // --------------------------------------------------------------------
        let rewrite_start = now_us();
        let rewrite_cfg = RewriteConfig {
            max_steps: config.max_steps,
            max_nodes: config.max_nodes,
            record_trace: config.record_trace,
        };

        for &pass_sym in &self.rules.passes {
            if pass_sym == sym::SYNTAX {
                continue;
            }
            let pass_start = now_us();
            let pass_res = self.rewriter.run_pass(
                pass_sym,
                cur_root,
                &self.rules,
                &mut interner,
                &mut arena,
                &rewrite_cfg,
                &mut step_counter,
                &mut trace,
                &mut rule_hits,
            );
            let pass_us = now_us().saturating_sub(pass_start);
            cur_root = pass_res.root;

            let pass_name = interner.resolve(pass_sym).to_owned();
            if config.record_trace {
                passes.push(PassSnapshot {
                    name: pass_name,
                    steps: pass_res.steps,
                    duration_us: pass_us,
                    output_pretty: arena.pretty_print(cur_root, &interner),
                    ast: arena.to_ast_view(cur_root, &interner),
                });
            } else {
                passes.push(PassSnapshot {
                    name: pass_name,
                    steps: pass_res.steps,
                    duration_us: pass_us,
                    output_pretty: String::new(),
                    ast: shallow_ast_placeholder(cur_root.as_u32()),
                });
            }

            if pass_res.status != RewriteStatus::Converged {
                let rewrite_us = now_us().saturating_sub(rewrite_start);
                let total_us = now_us().saturating_sub(total_start);
                let errors: Vec<Diagnostic> = pass_res.error.into_iter().collect();
                let (final_pretty, final_ast) = if config.record_trace {
                    (
                        arena.pretty_print(cur_root, &interner),
                        Some(arena.to_ast_view(cur_root, &interner)),
                    )
                } else {
                    (String::new(), None)
                };
                return RunReport {
                    ok: false,
                    status: pass_res.status.as_str().to_owned(),
                    errors,
                    passes,
                    trace,
                    final_pretty,
                    final_ast,
                    ir_result: None,
                    rule_hits,
                    stats: RunStats {
                        total_steps: step_counter,
                        arena_nodes: arena.len() as u32,
                        parse_us,
                        rewrite_us,
                        vm_us: 0,
                        total_us,
                    },
                };
            }
        }
        let rewrite_us = now_us().saturating_sub(rewrite_start);

        // --------------------------------------------------------------------
        // Stage 3: Target IR VM Evaluation
        // --------------------------------------------------------------------
        let mut vm_us = 0u64;
        let mut ir_result: Option<IrResultView> = None;
        let mut errors: Vec<Diagnostic> = Vec::new();
        let mut ok = true;
        let mut status = "converged".to_owned();

        if config.eval_ir {
            let vm_start = now_us();
            match ir_vm::eval_ir(&arena, &interner, cur_root) {
                Ok(val) => {
                    ir_result = Some(IrResultView {
                        ok: true,
                        value: Some(val.display_string()),
                        type_tag: Some(val.type_tag_name().to_owned()),
                        error: None,
                    });
                }
                Err(err) => {
                    ir_result = Some(IrResultView {
                        ok: false,
                        value: None,
                        type_tag: None,
                        error: Some(err.message.clone()),
                    });
                    errors.push(Diagnostic {
                        stage: "vm".to_owned(),
                        message: err.message,
                        line: err.span.line,
                        col: err.span.col,
                    });
                    ok = false;
                    status = "runtime_error".to_owned();
                }
            }
            vm_us = now_us().saturating_sub(vm_start);
        }

        let (final_pretty, final_ast) = if config.record_trace {
            (
                arena.pretty_print(cur_root, &interner),
                Some(arena.to_ast_view(cur_root, &interner)),
            )
        } else {
            (String::new(), None)
        };
        let total_us = now_us().saturating_sub(total_start);

        RunReport {
            ok,
            status,
            errors,
            passes,
            trace,
            final_pretty,
            final_ast,
            ir_result,
            rule_hits,
            stats: RunStats {
                total_steps: step_counter,
                arena_nodes: arena.len() as u32,
                parse_us,
                rewrite_us,
                vm_us,
                total_us,
            },
        }
    }
}

/// Convenience one-shot helper compiling `rules_src` and executing `expr_src`.
pub fn run_reduce(rules_src: &str, expr_src: &str, config: &RunConfig) -> RunReport {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let origin = std::time::Instant::now();
        let timer = move || origin.elapsed().as_micros() as u64;
        run_reduce_with_timer(rules_src, expr_src, config, &timer)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let timer = || 0u64;
        run_reduce_with_timer(rules_src, expr_src, config, &timer)
    }
}

/// Convenience one-shot helper with an injected monotonic microsecond clock `now_us`.
pub fn run_reduce_with_timer(
    rules_src: &str,
    expr_src: &str,
    config: &RunConfig,
    now_us: &dyn Fn() -> u64,
) -> RunReport {
    let start = now_us();
    match Engine::compile(rules_src) {
        Ok(engine) => engine.run_with_timer(expr_src, config, now_us),
        Err(errors) => RunReport {
            ok: false,
            status: "rule_error".to_owned(),
            errors,
            passes: Vec::new(),
            trace: Vec::new(),
            final_pretty: String::new(),
            final_ast: None,
            ir_result: None,
            rule_hits: BTreeMap::new(),
            stats: RunStats {
                total_steps: 0,
                arena_nodes: 0,
                parse_us: 0,
                rewrite_us: 0,
                vm_us: 0,
                total_us: now_us().saturating_sub(start),
            },
        },
    }
}

/// Validates REDUCE rule source text and returns rule summaries or diagnostics.
pub fn validate_rules(rules_src: &str) -> ValidationReport {
    let mut interner = Interner::new();
    match rule_parser::parse_rules(rules_src, &mut interner) {
        Ok(rules) => ValidationReport {
            ok: true,
            errors: Vec::new(),
            rules: rule_parser::summarize_rules(&rules, &interner),
        },
        Err(errors) => ValidationReport {
            ok: false,
            errors,
            rules: Vec::new(),
        },
    }
}

fn shallow_ast_placeholder(id: u32) -> crate::rule_ir::AstView {
    crate::rule_ir::AstView {
        id,
        kind: "Omitted".to_owned(),
        label: "<trace disabled>".to_owned(),
        type_tag: "Unknown".to_owned(),
        is_extern: false,
        binder_id: None,
        children: Vec::new(),
    }
}
