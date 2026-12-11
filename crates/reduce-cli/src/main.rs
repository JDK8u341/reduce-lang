//! Native CLI and high-precision benchmark suite for REDUCE (`reduce-lang`).

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::hint::black_box;
use std::io::{self, Write};
use std::process::ExitCode;
use std::time::Instant;

use reduce_core::intern::sym;
use reduce_core::rewriter::{RewriteConfig, RewriteStatus};
use reduce_core::{
    Arena, BindingView, Diagnostic, Engine, RunConfig, RunReport, TraceEvent, ValidationReport,
    run_reduce, validate_rules,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

const BENCH_RULES_ADD: &str = include_str!("../../../examples/01_overloaded_add.rd");
const BENCH_RULES_MIXFIX: &str = include_str!("../../../examples/04_custom_mixfix.rd");

const DEFAULT_MAX_STEPS: u32 = 2048;
const DEFAULT_MAX_NODES: u32 = 50_000;
const DEFAULT_BENCH_TERMS: usize = 1000;
const DEFAULT_BENCH_ITERS: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Command {
    Help {
        topic: Option<String>,
    },
    Version,
    Run {
        rules_path: String,
        expr: String,
        max_steps: u32,
        max_nodes: u32,
        no_vm: bool,
        json: bool,
    },
    Trace {
        rules_path: String,
        expr: String,
        max_steps: u32,
        max_nodes: u32,
        no_vm: bool,
    },
    Check {
        rules_path: String,
        json: bool,
    },
    Bench {
        terms: usize,
        iters: usize,
    },
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    match execute_cli(&args, &mut stdout, &mut stderr) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(msg) => {
            let _ = writeln!(stderr, "error: {msg}");
            ExitCode::from(2)
        }
    }
}

fn execute_cli<W1: Write, W2: Write>(
    args: &[String],
    out: &mut W1,
    err: &mut W2,
) -> Result<bool, String> {
    let cmd = parse_args(args)?;
    match cmd {
        Command::Help { topic } => {
            write_help(topic.as_deref(), out).map_err(|e| e.to_string())?;
            Ok(true)
        }
        Command::Version => {
            writeln!(out, "reduce {VERSION}").map_err(|e| e.to_string())?;
            Ok(true)
        }
        Command::Run {
            rules_path,
            expr,
            max_steps,
            max_nodes,
            no_vm,
            json,
        } => cmd_run(&rules_path, &expr, max_steps, max_nodes, no_vm, json, out),
        Command::Trace {
            rules_path,
            expr,
            max_steps,
            max_nodes,
            no_vm,
        } => cmd_trace(&rules_path, &expr, max_steps, max_nodes, no_vm, out),
        Command::Check { rules_path, json } => cmd_check(&rules_path, json, out),
        Command::Bench { terms, iters } => {
            let _ = err;
            cmd_bench(terms, iters, out)
        }
    }
}

// ============================================================================
// Std-Only Argument Parser
// ============================================================================

fn parse_args(args: &[String]) -> Result<Command, String> {
    if args.is_empty() {
        return Ok(Command::Help { topic: None });
    }

    match args[0].as_str() {
        "-h" | "--help" => Ok(Command::Help { topic: None }),
        "help" => Ok(Command::Help {
            topic: args.get(1).cloned(),
        }),
        "-V" | "--version" | "version" => Ok(Command::Version),
        "run" => parse_run_args(&args[1..]),
        "trace" => parse_trace_args(&args[1..]),
        "check" => parse_check_args(&args[1..]),
        "bench" => parse_bench_args(&args[1..]),
        other => Err(format!(
            "unknown subcommand `{other}` (run `reduce --help` for usage)"
        )),
    }
}

fn parse_run_args(args: &[String]) -> Result<Command, String> {
    let mut rules_path: Option<String> = None;
    let mut expr: Option<String> = None;
    let mut max_steps = DEFAULT_MAX_STEPS;
    let mut max_nodes = DEFAULT_MAX_NODES;
    let mut no_vm = false;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => {
                return Ok(Command::Help {
                    topic: Some("run".to_owned()),
                });
            }
            "--expr" | "-e" => {
                let val = next_value(args, &mut i, arg)?;
                expr = Some(val.to_owned());
            }
            "--max-steps" => {
                let val = next_value(args, &mut i, arg)?;
                max_steps = parse_u32_positive(val, "--max-steps")?;
            }
            "--max-nodes" => {
                let val = next_value(args, &mut i, arg)?;
                max_nodes = parse_u32_positive(val, "--max-nodes")?;
            }
            "--no-vm" => no_vm = true,
            "--json" => json = true,
            _ if arg.starts_with("--expr=") => {
                expr = Some(arg["--expr=".len()..].to_owned());
            }
            _ if arg.starts_with("--max-steps=") => {
                max_steps = parse_u32_positive(&arg["--max-steps=".len()..], "--max-steps")?;
            }
            _ if arg.starts_with("--max-nodes=") => {
                max_nodes = parse_u32_positive(&arg["--max-nodes=".len()..], "--max-nodes")?;
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown flag `{arg}` for `reduce run`"));
            }
            _ => {
                if rules_path.is_some() {
                    return Err(format!("unexpected positional argument `{arg}`"));
                }
                rules_path = Some(arg.to_owned());
            }
        }
        i += 1;
    }

    let rules_path = rules_path
        .ok_or_else(|| "missing <rules.rd> path (usage: reduce run <rules.rd> --expr \"<expr>\")".to_owned())?;
    let expr = expr
        .ok_or_else(|| "missing `--expr \"<expr>\"` (usage: reduce run <rules.rd> --expr \"<expr>\")".to_owned())?;

    Ok(Command::Run {
        rules_path,
        expr,
        max_steps,
        max_nodes,
        no_vm,
        json,
    })
}

fn parse_trace_args(args: &[String]) -> Result<Command, String> {
    let mut rules_path: Option<String> = None;
    let mut expr: Option<String> = None;
    let mut max_steps = DEFAULT_MAX_STEPS;
    let mut max_nodes = DEFAULT_MAX_NODES;
    let mut no_vm = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => {
                return Ok(Command::Help {
                    topic: Some("trace".to_owned()),
                });
            }
            "--expr" | "-e" => {
                let val = next_value(args, &mut i, arg)?;
                expr = Some(val.to_owned());
            }
            "--max-steps" => {
                let val = next_value(args, &mut i, arg)?;
                max_steps = parse_u32_positive(val, "--max-steps")?;
            }
            "--max-nodes" => {
                let val = next_value(args, &mut i, arg)?;
                max_nodes = parse_u32_positive(val, "--max-nodes")?;
            }
            "--no-vm" => no_vm = true,
            _ if arg.starts_with("--expr=") => {
                expr = Some(arg["--expr=".len()..].to_owned());
            }
            _ if arg.starts_with("--max-steps=") => {
                max_steps = parse_u32_positive(&arg["--max-steps=".len()..], "--max-steps")?;
            }
            _ if arg.starts_with("--max-nodes=") => {
                max_nodes = parse_u32_positive(&arg["--max-nodes=".len()..], "--max-nodes")?;
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown flag `{arg}` for `reduce trace`"));
            }
            _ => {
                if rules_path.is_some() {
                    return Err(format!("unexpected positional argument `{arg}`"));
                }
                rules_path = Some(arg.to_owned());
            }
        }
        i += 1;
    }

    let rules_path = rules_path.ok_or_else(|| {
        "missing <rules.rd> path (usage: reduce trace <rules.rd> --expr \"<expr>\")".to_owned()
    })?;
    let expr = expr.ok_or_else(|| {
        "missing `--expr \"<expr>\"` (usage: reduce trace <rules.rd> --expr \"<expr>\")".to_owned()
    })?;

    Ok(Command::Trace {
        rules_path,
        expr,
        max_steps,
        max_nodes,
        no_vm,
    })
}

fn parse_check_args(args: &[String]) -> Result<Command, String> {
    let mut rules_path: Option<String> = None;
    let mut json = false;

    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                return Ok(Command::Help {
                    topic: Some("check".to_owned()),
                });
            }
            "--json" => json = true,
            s if s.starts_with('-') => {
                return Err(format!("unknown flag `{s}` for `reduce check`"));
            }
            s => {
                if rules_path.is_some() {
                    return Err(format!("unexpected positional argument `{s}`"));
                }
                rules_path = Some(s.to_owned());
            }
        }
    }

    let rules_path = rules_path
        .ok_or_else(|| "missing <rules.rd> path (usage: reduce check <rules.rd>)".to_owned())?;
    Ok(Command::Check { rules_path, json })
}

fn parse_bench_args(args: &[String]) -> Result<Command, String> {
    let mut terms = DEFAULT_BENCH_TERMS;
    let mut iters = DEFAULT_BENCH_ITERS;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => {
                return Ok(Command::Help {
                    topic: Some("bench".to_owned()),
                });
            }
            "--terms" => {
                let val = next_value(args, &mut i, arg)?;
                terms = parse_usize_min(val, "--terms", 2)?;
            }
            "--iters" => {
                let val = next_value(args, &mut i, arg)?;
                iters = parse_usize_min(val, "--iters", 1)?;
            }
            _ if arg.starts_with("--terms=") => {
                terms = parse_usize_min(&arg["--terms=".len()..], "--terms", 2)?;
            }
            _ if arg.starts_with("--iters=") => {
                iters = parse_usize_min(&arg["--iters=".len()..], "--iters", 1)?;
            }
            _ => {
                return Err(format!("unknown argument `{arg}` for `reduce bench`"));
            }
        }
        i += 1;
    }

    Ok(Command::Bench { terms, iters })
}

fn next_value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    *i += 1;
    args.get(*i)
        .map(String::as_str)
        .ok_or_else(|| format!("flag `{flag}` requires a value"))
}

fn parse_u32_positive(raw: &str, flag: &str) -> Result<u32, String> {
    let parsed: u32 = raw
        .parse()
        .map_err(|_| format!("invalid integer `{raw}` for `{flag}`"))?;
    if parsed == 0 {
        return Err(format!("`{flag}` must be greater than 0"));
    }
    Ok(parsed)
}

fn parse_usize_min(raw: &str, flag: &str, min: usize) -> Result<usize, String> {
    let parsed: usize = raw
        .parse()
        .map_err(|_| format!("invalid integer `{raw}` for `{flag}`"))?;
    if parsed < min {
        return Err(format!("`{flag}` must be at least {min}"));
    }
    Ok(parsed)
}

// ============================================================================
// Help Text
// ============================================================================

fn write_help<W: Write>(topic: Option<&str>, out: &mut W) -> io::Result<()> {
    match topic {
        Some("run") => writeln!(
            out,
            "Usage: reduce run <rules.rd> --expr \"<expr>\" [--max-steps N] [--max-nodes N] [--no-vm] [--json]\n\
             \n\
             Compile rules, parse & rewrite expression across all passes, and evaluate Target IR.\n\
             \n\
             Options:\n\
               -e, --expr <EXPR>     Target expression to compile and reduce\n\
                   --max-steps <N>   Maximum rewrite steps (default: {DEFAULT_MAX_STEPS})\n\
                   --max-nodes <N>   Maximum Arena AST nodes (default: {DEFAULT_MAX_NODES})\n\
                   --no-vm           Skip Target IR VM evaluation\n\
                   --json            Emit raw RunReport JSON\n\
               -h, --help            Show this help message"
        ),
        Some("trace") => writeln!(
            out,
            "Usage: reduce trace <rules.rd> --expr \"<expr>\" [--max-steps N] [--max-nodes N] [--no-vm]\n\
             \n\
             Print every step of the rewrite trace with matched/replacement subtrees,\n\
             bindings ('lazy and $injected markers), `where` guard evaluation, and IR VM result.\n\
             \n\
             Options:\n\
               -e, --expr <EXPR>     Target expression to compile and trace\n\
                   --max-steps <N>   Maximum rewrite steps (default: {DEFAULT_MAX_STEPS})\n\
                   --max-nodes <N>   Maximum Arena AST nodes (default: {DEFAULT_MAX_NODES})\n\
                   --no-vm           Skip Target IR VM evaluation\n\
               -h, --help            Show this help message"
        ),
        Some("check") => writeln!(
            out,
            "Usage: reduce check <rules.rd> [--json]\n\
             \n\
             Validate a REDUCE rule file and display compiled rule summary table or diagnostics.\n\
             \n\
             Options:\n\
                   --json            Emit raw ValidationReport JSON\n\
               -h, --help            Show this help message"
        ),
        Some("bench") => writeln!(
            out,
            "Usage: reduce bench [--terms N] [--iters M]\n\
             \n\
             Run high-precision throughput & latency benchmarks for the Open Dynamic Syntax\n\
             Parser, Bytecode AST Rewriter (fast & traced paths), and End-to-End IR VM.\n\
             \n\
             Options:\n\
                   --terms <N>       Number of terms per benchmark expression (default: {DEFAULT_BENCH_TERMS})\n\
                   --iters <M>       Measured iterations per benchmark (default: {DEFAULT_BENCH_ITERS})\n\
               -h, --help            Show this help message"
        ),
        _ => writeln!(
            out,
            "reduce {VERSION} — REDUCE compile-time AST term-rewriting engine CLI\n\
             \n\
             Usage:\n\
               reduce run   <rules.rd> --expr \"<expr>\" [--max-steps N] [--no-vm] [--json]\n\
               reduce trace <rules.rd> --expr \"<expr>\" [--max-steps N] [--no-vm]\n\
               reduce check <rules.rd> [--json]\n\
               reduce bench [--terms {DEFAULT_BENCH_TERMS}] [--iters {DEFAULT_BENCH_ITERS}]\n\
               reduce --version | --help\n\
             \n\
             Run `reduce help <subcommand>` for detailed options."
        ),
    }
}

// ============================================================================
// Subcommand: `reduce run`
// ============================================================================

fn cmd_run<W: Write>(
    rules_path: &str,
    expr: &str,
    max_steps: u32,
    max_nodes: u32,
    no_vm: bool,
    json: bool,
    out: &mut W,
) -> Result<bool, String> {
    let rules_src = fs::read_to_string(rules_path)
        .map_err(|e| format!("failed to read rules file `{rules_path}`: {e}"))?;
    let config = RunConfig {
        max_steps,
        max_nodes,
        record_trace: true,
        eval_ir: !no_vm,
    };
    let report = run_reduce(&rules_src, expr, &config);

    if json {
        let payload = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize RunReport: {e}"))?;
        writeln!(out, "{payload}").map_err(|e| e.to_string())?;
    } else {
        format_run_report(&report, rules_path, expr, no_vm, out).map_err(|e| e.to_string())?;
    }

    Ok(report.ok)
}

fn format_run_report<W: Write>(
    report: &RunReport,
    rules_path: &str,
    expr: &str,
    no_vm: bool,
    out: &mut W,
) -> io::Result<()> {
    let state_label = if report.ok { "ok" } else { "error" };
    writeln!(out, "REDUCE Run Report")?;
    writeln!(out, "  rules  : {rules_path}")?;
    writeln!(out, "  expr   : {expr}")?;
    writeln!(
        out,
        "  status : {} ({}) | steps: {} | arena nodes: {}",
        report.status, state_label, report.stats.total_steps, report.stats.arena_nodes
    )?;

    if !report.passes.is_empty() {
        writeln!(out, "Passes:")?;
        let pass_width = report
            .passes
            .iter()
            .map(|p| p.name.len() + 1)
            .max()
            .unwrap_or(8);
        for pass in &report.passes {
            let label = format!("@{}", pass.name);
            writeln!(
                out,
                "  {label:<pass_width$}  ({:>4} steps, {:>5} us) => {}",
                pass.steps, pass.duration_us, pass.output_pretty
            )?;
        }
    }

    if !report.final_pretty.is_empty() {
        writeln!(out, "Final IR:")?;
        writeln!(out, "  {}", report.final_pretty)?;
    }

    writeln!(out, "IR VM Result:")?;
    if no_vm {
        writeln!(out, "  (skipped via --no-vm)")?;
    } else if let Some(ir) = &report.ir_result {
        if ir.ok {
            let val = ir.value.as_deref().unwrap_or("()");
            let ty = ir.type_tag.as_deref().unwrap_or("Unknown");
            writeln!(out, "  {val} : {ty}")?;
        } else {
            let msg = ir.error.as_deref().unwrap_or("unknown VM error");
            writeln!(out, "  ERROR: {msg}")?;
        }
    } else {
        writeln!(out, "  (not evaluated)")?;
    }

    if !report.errors.is_empty() {
        writeln!(out, "Diagnostics:")?;
        for diag in &report.errors {
            write_diagnostic(diag, out)?;
        }
    }

    writeln!(
        out,
        "Timing:\n  parse {} us | rewrite {} us | vm {} us | total {} us",
        report.stats.parse_us,
        report.stats.rewrite_us,
        report.stats.vm_us,
        report.stats.total_us
    )?;
    Ok(())
}

// ============================================================================
// Subcommand: `reduce trace`
// ============================================================================

fn cmd_trace<W: Write>(
    rules_path: &str,
    expr: &str,
    max_steps: u32,
    max_nodes: u32,
    no_vm: bool,
    out: &mut W,
) -> Result<bool, String> {
    let rules_src = fs::read_to_string(rules_path)
        .map_err(|e| format!("failed to read rules file `{rules_path}`: {e}"))?;
    let config = RunConfig {
        max_steps,
        max_nodes,
        record_trace: true,
        eval_ir: !no_vm,
    };
    let report = run_reduce(&rules_src, expr, &config);
    format_trace_report(&report, rules_path, expr, no_vm, out).map_err(|e| e.to_string())?;
    Ok(report.ok)
}

fn format_trace_report<W: Write>(
    report: &RunReport,
    rules_path: &str,
    expr: &str,
    no_vm: bool,
    out: &mut W,
) -> io::Result<()> {
    writeln!(
        out,
        "REDUCE Rewrite Trace ({} steps) — {} :: {}",
        report.trace.len(),
        rules_path,
        expr
    )?;

    if report.trace.is_empty() {
        writeln!(out, "  (no rewrite steps recorded)")?;
    } else {
        for ev in &report.trace {
            format_trace_event(ev, out)?;
        }
    }

    if !report.errors.is_empty() {
        writeln!(out, "\nDiagnostics:")?;
        for diag in &report.errors {
            write_diagnostic(diag, out)?;
        }
    }

    writeln!(out, "\nSummary:")?;
    writeln!(
        out,
        "  status   : {} ({})",
        report.status,
        if report.ok { "ok" } else { "error" }
    )?;
    if !report.final_pretty.is_empty() {
        writeln!(out, "  final IR : {}", report.final_pretty)?;
    }
    if no_vm {
        writeln!(out, "  IR VM    : (skipped via --no-vm)")?;
    } else if let Some(ir) = &report.ir_result {
        if ir.ok {
            writeln!(
                out,
                "  IR VM    : {} : {}",
                ir.value.as_deref().unwrap_or("()"),
                ir.type_tag.as_deref().unwrap_or("Unknown")
            )?;
        } else {
            writeln!(
                out,
                "  IR VM    : ERROR: {}",
                ir.error.as_deref().unwrap_or("unknown VM error")
            )?;
        }
    }
    writeln!(
        out,
        "  stats    : {} steps | {} arena nodes | parse {} us | rewrite {} us | vm {} us | total {} us",
        report.stats.total_steps,
        report.stats.arena_nodes,
        report.stats.parse_us,
        report.stats.rewrite_us,
        report.stats.vm_us,
        report.stats.total_us
    )?;
    if !report.rule_hits.is_empty() {
        let mut hits: Vec<(u32, u32)> = report
            .rule_hits
            .iter()
            .filter_map(|(k, &v)| k.parse::<u32>().ok().map(|line| (line, v)))
            .collect();
        hits.sort_by_key(|&(line, _)| line);
        let summary: Vec<String> = hits
            .into_iter()
            .map(|(line, cnt)| format!("L{line}x{cnt}"))
            .collect();
        writeln!(out, "  hits     : {}", summary.join(", "))?;
    }

    Ok(())
}

fn format_trace_event<W: Write>(ev: &TraceEvent, out: &mut W) -> io::Result<()> {
    writeln!(
        out,
        "\n[{}] @{} {} (line {})",
        ev.step, ev.pass, ev.rule_name, ev.rule_line
    )?;
    writeln!(
        out,
        "    rewrite  : {} -> {}",
        ev.matched_pretty, ev.replacement_pretty
    )?;
    if ev.before_pretty != ev.matched_pretty || ev.after_pretty != ev.replacement_pretty {
        writeln!(out, "    tree     : {} => {}", ev.before_pretty, ev.after_pretty)?;
    }
    if !ev.bindings.is_empty() {
        let formatted: Vec<String> = ev.bindings.iter().map(format_binding).collect();
        writeln!(out, "    bindings : {}", formatted.join(", "))?;
    }
    if let Some(guard) = &ev.guard_eval {
        writeln!(out, "    where    : {guard}")?;
    }
    Ok(())
}

fn format_binding(b: &BindingView) -> String {
    let mut display_name = b.name.clone();
    let mut tags: Vec<&str> = Vec::new();
    if b.lazy {
        if !display_name.starts_with('\'') {
            display_name.insert(0, '\'');
        }
        tags.push("lazy");
    }
    if b.injected {
        if !display_name.starts_with('$') {
            display_name.insert(0, '$');
        }
        tags.push("injected");
    }
    if tags.is_empty() {
        format!("{display_name} = {}", b.value)
    } else {
        format!("{display_name} = {} [{}]", b.value, tags.join(", "))
    }
}

// ============================================================================
// Subcommand: `reduce check`
// ============================================================================

fn cmd_check<W: Write>(rules_path: &str, json: bool, out: &mut W) -> Result<bool, String> {
    let rules_src = fs::read_to_string(rules_path)
        .map_err(|e| format!("failed to read rules file `{rules_path}`: {e}"))?;
    let report = validate_rules(&rules_src);

    if json {
        let payload = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize ValidationReport: {e}"))?;
        writeln!(out, "{payload}").map_err(|e| e.to_string())?;
    } else {
        format_check_report(&report, rules_path, out).map_err(|e| e.to_string())?;
    }

    Ok(report.ok)
}

fn format_check_report<W: Write>(
    report: &ValidationReport,
    rules_path: &str,
    out: &mut W,
) -> io::Result<()> {
    if !report.ok {
        writeln!(
            out,
            "REDUCE Rule Check: FAILED ({} errors) — {rules_path}",
            report.errors.len()
        )?;
        for diag in &report.errors {
            write_diagnostic(diag, out)?;
        }
        return Ok(());
    }

    writeln!(
        out,
        "REDUCE Rule Check: OK ({} rules) — {rules_path}",
        report.rules.len()
    )?;
    if report.rules.is_empty() {
        writeln!(out, "  (no syntax or rewrite rules declared)")?;
        return Ok(());
    }

    let line_w = report
        .rules
        .iter()
        .map(|r| r.line.to_string().len())
        .max()
        .unwrap_or(4)
        .max(4);
    let pass_w = report
        .rules
        .iter()
        .map(|r| r.pass.len() + 1)
        .max()
        .unwrap_or(4)
        .max(4);
    let kind_w = report
        .rules
        .iter()
        .map(|r| r.kind.len())
        .max()
        .unwrap_or(4)
        .max(4);
    let name_w = report
        .rules
        .iter()
        .map(|r| r.name.len())
        .max()
        .unwrap_or(4)
        .max(4);

    writeln!(
        out,
        "  {:<line_w$}  {:<pass_w$}  {:<kind_w$}  {:<name_w$}  ANCHORS",
        "LINE", "PASS", "KIND", "NAME"
    )?;
    writeln!(
        out,
        "  {}  {}  {}  {}  -------",
        "-".repeat(line_w),
        "-".repeat(pass_w),
        "-".repeat(kind_w),
        "-".repeat(name_w)
    )?;

    for r in &report.rules {
        let pass = format!("@{}", r.pass);
        let anchors = if r.anchors.is_empty() {
            "-".to_owned()
        } else {
            r.anchors
                .iter()
                .map(|a| format!("[{a}]"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        writeln!(
            out,
            "  {:>line_w$}  {:<pass_w$}  {:<kind_w$}  {:<name_w$}  {}",
            r.line, pass, r.kind, r.name, anchors
        )?;
    }
    Ok(())
}

fn write_diagnostic<W: Write>(diag: &Diagnostic, out: &mut W) -> io::Result<()> {
    if diag.line > 0 {
        writeln!(
            out,
            "  [{}] line {}:{}: {}",
            diag.stage, diag.line, diag.col, diag.message
        )
    } else {
        writeln!(out, "  [{}] {}", diag.stage, diag.message)
    }
}

// ============================================================================
// Subcommand: `reduce bench`
// ============================================================================

#[derive(Clone, Debug)]
struct BenchTiming {
    median_ns: f64,
    mean_ns: f64,
    min_ns: f64,
    max_ns: f64,
}

impl BenchTiming {
    fn from_samples(mut samples_ns: Vec<u128>) -> Self {
        samples_ns.sort_unstable();
        let n = samples_ns.len().max(1);
        let median_ns = if n % 2 == 1 {
            samples_ns[n / 2] as f64
        } else {
            (samples_ns[n / 2 - 1] as f64 + samples_ns[n / 2] as f64) * 0.5
        };
        let sum: f64 = samples_ns.iter().map(|&v| v as f64).sum();
        Self {
            median_ns,
            mean_ns: sum / (n as f64),
            min_ns: samples_ns[0] as f64,
            max_ns: samples_ns[n - 1] as f64,
        }
    }

    fn median_us(&self) -> f64 {
        self.median_ns / 1_000.0
    }

    fn mean_us(&self) -> f64 {
        self.mean_ns / 1_000.0
    }

    fn min_us(&self) -> f64 {
        self.min_ns / 1_000.0
    }

    fn max_us(&self) -> f64 {
        self.max_ns / 1_000.0
    }

    fn median_secs(&self) -> f64 {
        (self.median_ns / 1_000_000_000.0).max(1e-12)
    }
}

fn build_add_chain(terms: usize) -> (String, i64) {
    let mut out = String::with_capacity(terms * 6);
    let mut sum: i64 = 0;
    for k in 1..=terms {
        if k > 1 {
            out.push_str(" + ");
        }
        let val = k as i64;
        out.push_str(&val.to_string());
        sum += val;
    }
    (out, sum)
}

fn build_mixfix_chain(terms: usize) -> (String, usize, i64) {
    // Each mixfix group carries 5 numeric literals + multiple custom anchors (`if/then/else`, `?:`, `<`, `<*>`).
    let groups = (terms / 5).max(2);
    let actual_terms = groups * 5;
    let mut out = String::with_capacity(groups * 34);
    let mut expected: i64 = 0;
    for g in 0..groups {
        if g > 0 {
            out.push_str(" + ");
        }
        if g % 2 == 0 {
            out.push_str("(if 1 < 2 then 2 <*> 3 else 0)");
            expected += 6;
        } else {
            out.push_str("(1 < 2 ? 3 <*> 4 : 99)");
            expected += 12;
        }
    }
    (out, actual_terms, expected)
}

fn cmd_bench<W: Write>(terms: usize, iters: usize, out: &mut W) -> Result<bool, String> {
    let add_engine = Engine::compile(BENCH_RULES_ADD)
        .map_err(|es| format!("failed to compile 01_overloaded_add.rd: {es:?}"))?;
    let mixfix_engine = Engine::compile(BENCH_RULES_MIXFIX)
        .map_err(|es| format!("failed to compile 04_custom_mixfix.rd: {es:?}"))?;

    let (add_expr, add_expected) = build_add_chain(terms);
    let (mixfix_expr, mixfix_terms, mixfix_expected) = build_mixfix_chain(terms);
    let trace_terms = terms.min(64);
    let (trace_add_expr, _) = build_add_chain(trace_terms);

    let max_steps = ((terms as u32).saturating_mul(16)).max(16_384);
    let max_nodes = ((terms as u32).saturating_mul(64)).max(256_000);
    let warmup = iters.clamp(1, 3);

    writeln!(
        out,
        "REDUCE Benchmark Suite (terms={terms}, iters={iters}, warmup={warmup})"
    )
    .map_err(|e| e.to_string())?;
    writeln!(out, "{}", "=".repeat(78)).map_err(|e| e.to_string())?;

    // ------------------------------------------------------------------------
    // 1. Open Dynamic Syntax Parser Throughput
    // ------------------------------------------------------------------------
    let add_parse = bench_syntax_parser(&add_engine, &add_expr, warmup, iters)?;
    let mixfix_parse = bench_syntax_parser(&mixfix_engine, &mixfix_expr, warmup, iters)?;

    writeln!(out, "\n[1] Open Dynamic Syntax Parser (@syntax AnchorTrie + Pratt-Mixfix)")
        .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "  01_overloaded_add ({terms} terms, {} bytes): {:>8.1} us median ({:>8.1} us mean) | {:>7.2} MB/s | {:>10.0} terms/s",
        add_expr.len(),
        add_parse.median_us(),
        add_parse.mean_us(),
        (add_expr.len() as f64 / (1024.0 * 1024.0)) / add_parse.median_secs(),
        (terms as f64) / add_parse.median_secs()
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "  04_custom_mixfix  ({mixfix_terms} terms, {} bytes): {:>8.1} us median ({:>8.1} us mean) | {:>7.2} MB/s | {:>10.0} terms/s",
        mixfix_expr.len(),
        mixfix_parse.median_us(),
        mixfix_parse.mean_us(),
        (mixfix_expr.len() as f64 / (1024.0 * 1024.0)) / mixfix_parse.median_secs(),
        (mixfix_terms as f64) / mixfix_parse.median_secs()
    )
    .map_err(|e| e.to_string())?;

    // ------------------------------------------------------------------------
    // 2. Bytecode AST Rewriter (@desugar + @lower) Throughput
    // ------------------------------------------------------------------------
    let (rw_add_fast_t, rw_add_fast_steps) =
        bench_rewriter(&add_engine, &add_expr, max_steps, max_nodes, false, warmup, iters)?;
    let (rw_mix_fast_t, rw_mix_fast_steps) = bench_rewriter(
        &mixfix_engine,
        &mixfix_expr,
        max_steps,
        max_nodes,
        false,
        warmup,
        iters,
    )?;
    let (rw_add_trace_t, rw_add_trace_steps) = bench_rewriter(
        &add_engine,
        &trace_add_expr,
        max_steps,
        max_nodes,
        true,
        warmup,
        iters,
    )?;

    writeln!(out, "\n[2] Bytecode AST Rewriter (@desugar + @lower + NF Epoch Cache)")
        .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "  fast path  (record_trace=false, 01_add,    {terms:>4} terms, {rw_add_fast_steps:>4} steps): {:>8.1} us median ({:>8.1} us mean) | {:>10.0} rewrites/s",
        rw_add_fast_t.median_us(),
        rw_add_fast_t.mean_us(),
        (rw_add_fast_steps as f64) / rw_add_fast_t.median_secs()
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "  fast path  (record_trace=false, 04_mixfix, {mixfix_terms:>4} terms, {rw_mix_fast_steps:>4} steps): {:>8.1} us median ({:>8.1} us mean) | {:>10.0} rewrites/s",
        rw_mix_fast_t.median_us(),
        rw_mix_fast_t.mean_us(),
        (rw_mix_fast_steps as f64) / rw_mix_fast_t.median_secs()
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "  trace path (record_trace=true,  01_add,    {trace_terms:>4} terms, {rw_add_trace_steps:>4} steps): {:>8.1} us median ({:>8.1} us mean) | {:>10.0} rewrites/s",
        rw_add_trace_t.median_us(),
        rw_add_trace_t.mean_us(),
        (rw_add_trace_steps as f64) / rw_add_trace_t.median_secs()
    )
    .map_err(|e| e.to_string())?;

    // ------------------------------------------------------------------------
    // 3. End-to-End Parse + Rewrite + Iterative IR VM Latency
    // ------------------------------------------------------------------------
    let e2e_add = bench_e2e(
        &add_engine,
        &add_expr,
        &add_expected.to_string(),
        max_steps,
        max_nodes,
        warmup,
        iters,
    )?;
    let e2e_mix = bench_e2e(
        &mixfix_engine,
        &mixfix_expr,
        &mixfix_expected.to_string(),
        max_steps,
        max_nodes,
        warmup,
        iters,
    )?;

    writeln!(out, "\n[3] End-to-End Pipeline (Parse + Rewrite + Iterative IR VM)")
        .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "  01_overloaded_add ({terms:>4} terms, sum={add_expected}): median {:>8.1} us | mean {:>8.1} us | min {:>7.1} us | max {:>8.1} us (parse {:>5} / rewrite {:>5} / vm {:>4} us, {} nodes)",
        e2e_add.timing.median_us(),
        e2e_add.timing.mean_us(),
        e2e_add.timing.min_us(),
        e2e_add.timing.max_us(),
        e2e_add.last_parse_us,
        e2e_add.last_rewrite_us,
        e2e_add.last_vm_us,
        e2e_add.arena_nodes
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "  04_custom_mixfix  ({mixfix_terms:>4} terms, sum={mixfix_expected}): median {:>8.1} us | mean {:>8.1} us | min {:>7.1} us | max {:>8.1} us (parse {:>5} / rewrite {:>5} / vm {:>4} us, {} nodes)",
        e2e_mix.timing.median_us(),
        e2e_mix.timing.mean_us(),
        e2e_mix.timing.min_us(),
        e2e_mix.timing.max_us(),
        e2e_mix.last_parse_us,
        e2e_mix.last_rewrite_us,
        e2e_mix.last_vm_us,
        e2e_mix.arena_nodes
    )
    .map_err(|e| e.to_string())?;

    Ok(true)
}

fn bench_syntax_parser(
    engine: &Engine,
    expr: &str,
    warmup: usize,
    iters: usize,
) -> Result<BenchTiming, String> {
    let mut samples = Vec::with_capacity(iters);
    for run_idx in 0..(warmup + iters) {
        let mut interner = engine.interner().clone();
        let mut arena = Arena::with_capacity(2048);
        let mut trace = Vec::new();
        let mut hits = BTreeMap::new();

        let start = Instant::now();
        let parsed = engine
            .syntax_engine()
            .parse_expr(
                black_box(expr),
                engine.rules(),
                &mut interner,
                &mut arena,
                &mut trace,
                &mut hits,
                false,
            )
            .map_err(|es| format!("syntax benchmark parse failed: {es:?}"))?;
        let elapsed = start.elapsed().as_nanos();
        black_box(parsed.root);

        if run_idx >= warmup {
            samples.push(elapsed);
        }
    }
    Ok(BenchTiming::from_samples(samples))
}

fn bench_rewriter(
    engine: &Engine,
    expr: &str,
    max_steps: u32,
    max_nodes: u32,
    record_trace: bool,
    warmup: usize,
    iters: usize,
) -> Result<(BenchTiming, u32), String> {
    // Parse once outside the rewriter benchmark loop so we isolate pure AST rewriting.
    let mut base_interner = engine.interner().clone();
    let mut base_arena = Arena::with_capacity(2048);
    let mut init_trace = Vec::new();
    let mut init_hits = BTreeMap::new();
    let parsed = engine
        .syntax_engine()
        .parse_expr(
            expr,
            engine.rules(),
            &mut base_interner,
            &mut base_arena,
            &mut init_trace,
            &mut init_hits,
            false,
        )
        .map_err(|es| format!("rewriter benchmark pre-parse failed: {es:?}"))?;

    let rw_cfg = RewriteConfig {
        max_steps,
        max_nodes,
        record_trace,
    };

    let mut samples = Vec::with_capacity(iters);
    let mut steps_per_run = 0u32;

    for run_idx in 0..(warmup + iters) {
        let mut interner = base_interner.clone();
        let mut arena = base_arena.clone();
        let mut trace = Vec::new();
        let mut hits = BTreeMap::new();
        let mut cur_root = parsed.root;
        let mut step_counter = 0u32;

        let start = Instant::now();
        for &pass_sym in &engine.rules().passes {
            if pass_sym == sym::SYNTAX {
                continue;
            }
            let res = engine.rewriter().run_pass(
                pass_sym,
                cur_root,
                engine.rules(),
                &mut interner,
                &mut arena,
                &rw_cfg,
                &mut step_counter,
                &mut trace,
                &mut hits,
            );
            if res.status != RewriteStatus::Converged {
                return Err(format!(
                    "rewriter benchmark did not converge: status={:?}, err={:?}",
                    res.status, res.error
                ));
            }
            cur_root = res.root;
        }
        let elapsed = start.elapsed().as_nanos();
        black_box((cur_root, trace.len()));
        steps_per_run = step_counter;

        if run_idx >= warmup {
            samples.push(elapsed);
        }
    }

    Ok((BenchTiming::from_samples(samples), steps_per_run))
}

struct E2eBenchResult {
    timing: BenchTiming,
    last_parse_us: u64,
    last_rewrite_us: u64,
    last_vm_us: u64,
    arena_nodes: u32,
}

fn bench_e2e(
    engine: &Engine,
    expr: &str,
    expected_val: &str,
    max_steps: u32,
    max_nodes: u32,
    warmup: usize,
    iters: usize,
) -> Result<E2eBenchResult, String> {
    let cfg = RunConfig {
        max_steps,
        max_nodes,
        record_trace: false,
        eval_ir: true,
    };

    let mut samples = Vec::with_capacity(iters);
    let mut last_parse_us = 0u64;
    let mut last_rewrite_us = 0u64;
    let mut last_vm_us = 0u64;
    let mut arena_nodes = 0u32;

    for run_idx in 0..(warmup + iters) {
        let start = Instant::now();
        let report = engine.run(black_box(expr), &cfg);
        let elapsed = start.elapsed().as_nanos();

        if !report.ok {
            return Err(format!(
                "end-to-end benchmark failed: status={}, errors={:?}",
                report.status, report.errors
            ));
        }
        let actual_val = report
            .ir_result
            .as_ref()
            .and_then(|r| r.value.as_deref())
            .unwrap_or("");
        if actual_val != expected_val {
            return Err(format!(
                "end-to-end benchmark checksum mismatch: expected {expected_val}, got {actual_val}"
            ));
        }

        last_parse_us = report.stats.parse_us;
        last_rewrite_us = report.stats.rewrite_us;
        last_vm_us = report.stats.vm_us;
        arena_nodes = report.stats.arena_nodes;
        black_box(report.stats.total_steps);

        if run_idx >= warmup {
            samples.push(elapsed);
        }
    }

    Ok(E2eBenchResult {
        timing: BenchTiming::from_samples(samples),
        last_parse_us,
        last_rewrite_us,
        last_vm_us,
        arena_nodes,
    })
}

// ============================================================================
// Unit & CLI Integration Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn example_path(name: &str) -> String {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("examples")
            .join(name)
            .to_string_lossy()
            .into_owned()
    }

    fn run_cli(args: &[&str]) -> (Result<bool, String>, String, String) {
        let argv: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let res = execute_cli(&argv, &mut out, &mut err);
        (
            res,
            String::from_utf8(out).expect("valid utf8 stdout"),
            String::from_utf8(err).expect("valid utf8 stderr"),
        )
    }

    #[test]
    fn parses_run_trace_check_bench_arguments() {
        let run_cmd = parse_args(&[
            "run".into(),
            "rules.rd".into(),
            "--expr".into(),
            "1 + 2".into(),
            "--max-steps".into(),
            "500".into(),
            "--no-vm".into(),
            "--json".into(),
        ])
        .expect("parse run");
        assert_eq!(
            run_cmd,
            Command::Run {
                rules_path: "rules.rd".into(),
                expr: "1 + 2".into(),
                max_steps: 500,
                max_nodes: DEFAULT_MAX_NODES,
                no_vm: true,
                json: true,
            }
        );

        let trace_cmd = parse_args(&[
            "trace".into(),
            "--expr=maxinum(1, 2)".into(),
            "ex.rd".into(),
            "--max-steps=128".into(),
        ])
        .expect("parse trace");
        assert_eq!(
            trace_cmd,
            Command::Trace {
                rules_path: "ex.rd".into(),
                expr: "maxinum(1, 2)".into(),
                max_steps: 128,
                max_nodes: DEFAULT_MAX_NODES,
                no_vm: false,
            }
        );

        let check_cmd = parse_args(&["check".into(), "ex.rd".into()]).expect("parse check");
        assert_eq!(
            check_cmd,
            Command::Check {
                rules_path: "ex.rd".into(),
                json: false,
            }
        );

        let bench_cmd = parse_args(&[
            "bench".into(),
            "--terms".into(),
            "250".into(),
            "--iters=5".into(),
        ])
        .expect("parse bench");
        assert_eq!(
            bench_cmd,
            Command::Bench {
                terms: 250,
                iters: 5,
            }
        );
    }

    #[test]
    fn cli_run_example_01_human_and_json() {
        let path = example_path("01_overloaded_add.rd");

        let (res, out, _) = run_cli(&["run", &path, "--expr", "1 + 2 + 3"]);
        assert_eq!(res, Ok(true));
        assert!(out.contains("status : converged (ok)"), "out={out}");
        assert!(out.contains("@syntax"), "out={out}");
        assert!(out.contains("@desugar"), "out={out}");
        assert!(out.contains("@lower"), "out={out}");
        assert!(out.contains("iadd(1, iadd(2, 3))"), "out={out}");
        assert!(out.contains("6 : Int"), "out={out}");

        let (res_json, out_json, _) = run_cli(&["run", &path, "--expr", "1 + 2 + 3", "--json"]);
        assert_eq!(res_json, Ok(true));
        let parsed: serde_json::Value = serde_json::from_str(&out_json).expect("valid JSON");
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["final_pretty"], "iadd(1, iadd(2, 3))");
        assert_eq!(parsed["ir_result"]["value"], "6");
        assert_eq!(parsed["ir_result"]["type_tag"], "Int");

        let (res_novm, out_novm, _) = run_cli(&["run", &path, "--expr", "1 + 2", "--no-vm"]);
        assert_eq!(res_novm, Ok(true));
        assert!(out_novm.contains("(skipped via --no-vm)"), "out={out_novm}");
    }

    #[test]
    fn cli_trace_marks_lazy_and_injected_bindings() {
        let p2 = example_path("02_split_head_inject.rd");
        let (res2, out2, _) = run_cli(&[
            "trace",
            &p2,
            "--expr",
            "split_head [10, 20, 30] -> a:b (a + Len(b))",
        ]);
        assert_eq!(res2, Ok(true));
        assert!(out2.contains("[injected]"), "out={out2}");
        assert!(out2.contains("12 : Int"), "out={out2}");

        let p3 = example_path("03_maxinum_lazy.rd");
        let (res3, out3, _) = run_cli(&["trace", &p3, "--expr", "maxinum([3, 9, 2, 7])"]);
        assert_eq!(res3, Ok(true));
        assert!(out3.contains("[lazy]"), "out={out3}");
        assert!(out3.contains("where"), "out={out3}");
        assert!(out3.contains("9 : Int"), "out={out3}");
    }

    #[test]
    fn cli_check_reports_rules_table() {
        let p4 = example_path("04_custom_mixfix.rd");
        let (res, out, _) = run_cli(&["check", &p4]);
        assert_eq!(res, Ok(true));
        assert!(out.contains("REDUCE Rule Check: OK"), "out={out}");
        assert!(out.contains("if_expr"), "out={out}");
        assert!(out.contains("[if]"), "out={out}");
        assert!(out.contains("[<*>]"), "out={out}");
    }

    #[test]
    fn cli_run_all_four_examples_and_errors() {
        let p1 = example_path("01_overloaded_add.rd");
        let (r1u, o1u, _) = run_cli(&["run", &p1, "--expr", "1u + 2u + 3u"]);
        assert_eq!(r1u, Ok(true));
        assert!(o1u.contains("6u : Uint"), "out={o1u}");

        let (r1d, o1d, _) = run_cli(&["run", &p1, "--expr", "1.5 + 2.5 + 3.0"]);
        assert_eq!(r1d, Ok(true));
        assert!(o1d.contains("7.0 : Double"), "out={o1d}");

        let p2 = example_path("02_split_head_inject.rd");
        let (r2, o2, _) = run_cli(&[
            "run",
            &p2,
            "--expr",
            "split_head [10, 20, 30] -> a:b (a + (split_head b -> a:rest (a + Len(rest))))",
        ]);
        assert_eq!(r2, Ok(true));
        assert!(o2.contains("31 : Int"), "out={o2}");

        let p3 = example_path("03_maxinum_lazy.rd");
        let (r3, o3, _) = run_cli(&["run", &p3, "--expr", "maxinum([3, 1 + 8, 2, 7])"]);
        assert_eq!(r3, Ok(true));
        assert!(o3.contains("9 : Int"), "out={o3}");

        let p4 = example_path("04_custom_mixfix.rd");
        let (r4, o4, _) = run_cli(&["run", &p4, "--expr", "1 < 2 ? 10 + 20 : 99"]);
        assert_eq!(r4, Ok(true));
        assert!(o4.contains("select(ilt(1, 2), iadd(10, 20), 99)"), "out={o4}");
        assert!(o4.contains("30 : Int"), "out={o4}");

        // Invalid expression returns Ok(false) (non-zero exit code).
        let (r_err, o_err, _) = run_cli(&["run", &p1, "--expr", "1 +"]);
        assert_eq!(r_err, Ok(false));
        assert!(o_err.contains("(error)"), "out={o_err}");
    }

    #[test]
    fn cli_bench_small_smoke_test() {
        let (res, out, _) = run_cli(&["bench", "--terms", "25", "--iters", "2"]);
        assert_eq!(res, Ok(true));
        assert!(out.contains("Open Dynamic Syntax Parser"), "out={out}");
        assert!(out.contains("Bytecode AST Rewriter"), "out={out}");
        assert!(out.contains("End-to-End Pipeline"), "out={out}");
        assert!(out.contains("sum=325"), "out={out}");
    }
}
