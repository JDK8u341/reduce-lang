//! End-to-end integration tests exercising all 4 canonical `.rd` example rule
//! bundles through `Engine::compile` -> `@syntax` -> `@desugar` -> `@lower` -> `IR VM`.

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;

use reduce_core::{Engine, RunConfig, run_reduce, validate_rules};

fn load_example(filename: &str) -> String {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let path = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .join("examples")
        .join(filename);
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read example {}: {e}", path.display()))
}

fn assert_continuous_trace_steps(report: &reduce_core::RunReport) {
    for (idx, ev) in report.trace.iter().enumerate() {
        assert_eq!(
            ev.step,
            (idx as u32) + 1,
            "trace step numbering must be continuous 1-based across syntax + rewrite passes"
        );
    }
}

#[test]
fn e2e_01_overloaded_add_int_uint_double() {
    let rules = load_example("01_overloaded_add.rd");
    let validation = validate_rules(&rules);
    assert!(validation.ok, "validation errors: {:?}", validation.errors);
    assert_eq!(validation.rules.len(), 3);

    let engine = Engine::compile(&rules).expect("compile 01_overloaded_add.rd");
    let cfg = RunConfig::default();

    // Int: 1 + 2 + 3 -> radd(1, (2, 3)) -> add(1, add(2, 3)) -> iadd(1, iadd(2, 3)) => 6 : Int
    let rep_int = engine.run("1 + 2 + 3", &cfg);
    assert!(rep_int.ok, "errors: {:?}", rep_int.errors);
    assert_eq!(rep_int.status, "converged");
    assert_eq!(rep_int.final_pretty, "iadd(1, iadd(2, 3))");
    assert_eq!(rep_int.passes.len(), 3);
    assert_eq!(rep_int.passes[0].name, "syntax");
    assert_eq!(rep_int.passes[0].output_pretty, "radd(1, (2, 3))");
    assert_eq!(rep_int.passes[1].name, "desugar");
    assert_eq!(rep_int.passes[1].output_pretty, "add(1, add(2, 3))");
    assert_eq!(rep_int.passes[2].name, "lower");
    assert_eq!(rep_int.passes[2].output_pretty, "iadd(1, iadd(2, 3))");
    assert_continuous_trace_steps(&rep_int);
    assert!(!rep_int.rule_hits.is_empty());

    let ir = rep_int.ir_result.as_ref().expect("ir_result");
    assert!(ir.ok);
    assert_eq!(ir.value.as_deref(), Some("6"));
    assert_eq!(ir.type_tag.as_deref(), Some("Int"));

    // Uint: 1u + 2u + 3u -> uadd(1u, uadd(2u, 3u)) => 6u : Uint
    let rep_uint = engine.run("1u + 2u + 3u", &cfg);
    assert!(rep_uint.ok, "errors: {:?}", rep_uint.errors);
    assert_eq!(rep_uint.final_pretty, "uadd(1u, uadd(2u, 3u))");
    let ir_u = rep_uint.ir_result.as_ref().expect("ir_result");
    assert!(ir_u.ok);
    assert_eq!(ir_u.value.as_deref(), Some("6u"));
    assert_eq!(ir_u.type_tag.as_deref(), Some("Uint"));

    // Double: 1.5 + 2.5 + 3.0 -> dadd(1.5, dadd(2.5, 3.0)) => 7.0 : Double
    let rep_dbl = engine.run("1.5 + 2.5 + 3.0", &cfg);
    assert!(rep_dbl.ok, "errors: {:?}", rep_dbl.errors);
    assert_eq!(rep_dbl.final_pretty, "dadd(1.5, dadd(2.5, 3.0))");
    let ir_d = rep_dbl.ir_result.as_ref().expect("ir_result");
    assert!(ir_d.ok);
    assert_eq!(ir_d.value.as_deref(), Some("7.0"));
    assert_eq!(ir_d.type_tag.as_deref(), Some("Double"));
}

#[test]
fn e2e_02_split_head_inject_and_nested_shadowing() {
    let rules = load_example("02_split_head_inject.rd");
    let engine = Engine::compile(&rules).expect("compile 02_split_head_inject.rd");
    let cfg = RunConfig::default();

    // Primary example: split_head [10, 20, 30] -> a:b (a + Len(b)) => 12 : Int
    let rep = engine.run("split_head [10, 20, 30] -> a:b (a + Len(b))", &cfg);
    assert!(rep.ok, "errors: {:?}", rep.errors);
    assert_eq!(rep.status, "converged");
    assert_continuous_trace_steps(&rep);
    assert!(
        rep.trace
            .iter()
            .any(|ev| ev.pass == "syntax" && ev.bindings.iter().any(|b| b.injected)),
        "expected @syntax trace event with injected binder bindings"
    );
    let final_ast = rep.final_ast.as_ref().expect("final_ast");
    assert_eq!(final_ast.kind, "LetBind");

    let ir = rep.ir_result.as_ref().expect("ir_result");
    assert!(ir.ok, "vm error: {:?}", ir.error);
    assert_eq!(ir.value.as_deref(), Some("12"));
    assert_eq!(ir.type_tag.as_deref(), Some("Int"));

    // Nested shadowing: outer `a = 10`, inner `a = 20`, `rest = [30]` => 10 + (20 + 1) = 31 : Int
    let nested_expr =
        "split_head [10, 20, 30] -> a:b (a + (split_head b -> a:rest (a + Len(rest))))";
    let rep_nested = engine.run(nested_expr, &cfg);
    assert!(rep_nested.ok, "errors: {:?}", rep_nested.errors);
    let ir_n = rep_nested.ir_result.as_ref().expect("ir_result");
    assert!(ir_n.ok, "vm error: {:?}", ir_n.error);
    assert_eq!(ir_n.value.as_deref(), Some("31"));
    assert_eq!(ir_n.type_tag.as_deref(), Some("Int"));
}

#[test]
fn e2e_03_maxinum_lazy_capture_and_deferred_reduction() {
    let rules = load_example("03_maxinum_lazy.rd");
    let engine = Engine::compile(&rules).expect("compile 03_maxinum_lazy.rd");
    let cfg = RunConfig::default();

    // List input: maxinum([3, 9, 2, 7]) -> #max(3, #max(9, #max(2, 7))) => 9 : Int
    let rep = engine.run("maxinum([3, 9, 2, 7])", &cfg);
    assert!(rep.ok, "errors: {:?}", rep.errors);
    assert_eq!(rep.final_pretty, "#max(3, #max(9, #max(2, 7)))");
    assert_continuous_trace_steps(&rep);
    let ir = rep.ir_result.as_ref().expect("ir_result");
    assert!(ir.ok);
    assert_eq!(ir.value.as_deref(), Some("9"));
    assert_eq!(ir.type_tag.as_deref(), Some("Int"));

    // Variadic call: maxinum(3, 9, 2, 7) -> let all = x ++ xs -> 9 : Int
    let rep_var = engine.run("maxinum(3, 9, 2, 7)", &cfg);
    assert!(rep_var.ok, "errors: {:?}", rep_var.errors);
    assert_eq!(rep_var.final_pretty, "#max(3, #max(9, #max(2, 7)))");
    assert_eq!(
        rep_var.ir_result.as_ref().and_then(|r| r.value.as_deref()),
        Some("9")
    );

    // Scalar fallback: maxinum(42) -> 42 => 42 : Int
    let rep_scalar = engine.run("maxinum(42)", &cfg);
    assert!(rep_scalar.ok, "errors: {:?}", rep_scalar.errors);
    assert_eq!(rep_scalar.final_pretty, "42");
    assert_eq!(
        rep_scalar.ir_result.as_ref().and_then(|r| r.value.as_deref()),
        Some("42")
    );

    // Deferred arithmetic inside lazy capture: maxinum([3, 1 + 8, 2, 7])
    // Verify `maxinum_iter` fires BEFORE `add_rev` reduces `1 + 8` inside the list!
    let rep_lazy = engine.run("maxinum([3, 1 + 8, 2, 7])", &cfg);
    assert!(rep_lazy.ok, "errors: {:?}", rep_lazy.errors);
    assert_eq!(rep_lazy.final_pretty, "#max(3, #max(iadd(1, 8), #max(2, 7)))");
    assert_eq!(
        rep_lazy.ir_result.as_ref().and_then(|r| r.value.as_deref()),
        Some("9")
    );
    let first_desugar = rep_lazy
        .trace
        .iter()
        .find(|ev| ev.pass == "desugar")
        .expect("expected @desugar trace event");
    assert_eq!(
        first_desugar.rule_name, "maxinum_iter",
        "lazy 'x capture must intercept maxinum([3, radd(1, (8,)), 2, 7]) before inner radd reduces"
    );
    assert!(first_desugar.bindings.iter().any(|b| b.lazy));
}

#[test]
fn e2e_04_custom_mixfix_precedence_and_lowering() {
    let rules = load_example("04_custom_mixfix.rd");
    let engine = Engine::compile(&rules).expect("compile 04_custom_mixfix.rd");
    let cfg = RunConfig::default();

    // Ternary mixfix: 1 < 2 ? 10 + 20 : 99 => 30 : Int
    let rep1 = engine.run("1 < 2 ? 10 + 20 : 99", &cfg);
    assert!(rep1.ok, "errors: {:?}", rep1.errors);
    assert_eq!(rep1.final_pretty, "select(ilt(1, 2), iadd(10, 20), 99)");
    assert_continuous_trace_steps(&rep1);
    assert_eq!(
        rep1.ir_result.as_ref().and_then(|r| r.value.as_deref()),
        Some("30")
    );

    // Prefix mixfix: if 1 < 2 then 10 else 20 => 10 : Int
    let rep2 = engine.run("if 1 < 2 then 10 else 20", &cfg);
    assert!(rep2.ok, "errors: {:?}", rep2.errors);
    assert_eq!(rep2.final_pretty, "select(ilt(1, 2), 10, 20)");
    assert_eq!(
        rep2.ir_result.as_ref().and_then(|r| r.value.as_deref()),
        Some("10")
    );

    // Custom high-precedence infix `<*>`: 2 <*> 3 + 4 => iadd(imul(2, 3), 4) => 10 : Int
    let rep3 = engine.run("2 <*> 3 + 4", &cfg);
    assert!(rep3.ok, "errors: {:?}", rep3.errors);
    assert_eq!(rep3.final_pretty, "iadd(imul(2, 3), 4)");
    assert_eq!(
        rep3.ir_result.as_ref().and_then(|r| r.value.as_deref()),
        Some("10")
    );

    // Combined: if 5 == 5 then 2 <*> 3 + 4 else 0 => 10 : Int
    let rep4 = engine.run("if 5 == 5 then 2 <*> 3 + 4 else 0", &cfg);
    assert!(rep4.ok, "errors: {:?}", rep4.errors);
    assert_eq!(
        rep4.final_pretty,
        "select(ieq(5, 5), iadd(imul(2, 3), 4), 0)"
    );
    assert_eq!(
        rep4.ir_result.as_ref().and_then(|r| r.value.as_deref()),
        Some("10")
    );
}

#[test]
fn e2e_deep_300_term_sum_stress_test() {
    let rules = load_example("01_overloaded_add.rd");
    let engine = Engine::compile(&rules).expect("compile 01_overloaded_add.rd");

    let expr = std::iter::repeat_n("1", 300).collect::<Vec<_>>().join(" + ");
    let fast_cfg = RunConfig {
        max_steps: 4096,
        max_nodes: 100_000,
        record_trace: false,
        eval_ir: true,
    };
    let rep = engine.run(&expr, &fast_cfg);
    assert!(rep.ok, "errors: {:?}", rep.errors);
    assert_eq!(rep.status, "converged");
    let ir = rep.ir_result.as_ref().expect("ir_result");
    assert!(ir.ok, "vm error: {:?}", ir.error);
    assert_eq!(ir.value.as_deref(), Some("300"));
    assert_eq!(ir.type_tag.as_deref(), Some("Int"));
    assert!(rep.stats.total_steps >= 598);
}

#[test]
fn e2e_custom_timer_and_error_statuses() {
    let rules = load_example("01_overloaded_add.rd");
    let engine = Engine::compile(&rules).expect("compile rules");

    let clock = Cell::new(0u64);
    let timer = || {
        let cur = clock.get();
        clock.set(cur + 10);
        cur
    };
    let rep = engine.run_with_timer("1 + 2", &RunConfig::default(), &timer);
    assert!(rep.ok);
    assert!(rep.stats.total_us > 0);
    assert!(rep.stats.parse_us > 0);

    // Invalid rule syntax -> rule_error
    let bad_rules = run_reduce("@syntax(prec=abc) ???", "1 + 2", &RunConfig::default());
    assert!(!bad_rules.ok);
    assert_eq!(bad_rules.status, "rule_error");
    assert!(!bad_rules.errors.is_empty());

    // Invalid expression -> parse_error
    let bad_expr = engine.run("1 + + )", &RunConfig::default());
    assert!(!bad_expr.ok);
    assert_eq!(bad_expr.status, "parse_error");
    assert!(!bad_expr.errors.is_empty());

    // Unlowered operator reaching IR VM -> runtime_error (still preserves trace & passes!)
    let unlowered = engine.run("1 + \"oops\"", &RunConfig::default());
    assert!(!unlowered.ok);
    assert_eq!(unlowered.status, "runtime_error");
    assert!(!unlowered.passes.is_empty());
    assert_eq!(unlowered.ir_result.as_ref().map(|r| r.ok), Some(false));
    assert!(unlowered.errors.iter().any(|e| e.stage == "vm"));
}

#[cfg(feature = "serde")]
#[test]
fn e2e_json_report_matches_exact_playground_schema() {
    let rules = load_example("01_overloaded_add.rd");
    let rep = run_reduce(&rules, "1 + 2 + 3", &RunConfig::default());
    assert!(rep.ok);

    let json = serde_json::to_string(&rep).expect("serialize RunReport");
    let v: serde_json::Value = serde_json::from_str(&json).expect("parse JSON");
    let obj = v.as_object().expect("top-level JSON object");

    for key in [
        "ok",
        "status",
        "errors",
        "passes",
        "trace",
        "final_pretty",
        "final_ast",
        "ir_result",
        "rule_hits",
        "stats",
    ] {
        assert!(obj.contains_key(key), "missing required RunReport key '{key}'");
    }

    assert_eq!(v["ok"], true);
    assert_eq!(v["status"], "converged");
    assert_eq!(v["final_pretty"], "iadd(1, iadd(2, 3))");
    assert_eq!(v["ir_result"]["ok"], true);
    assert_eq!(v["ir_result"]["value"], "6");
    assert_eq!(v["ir_result"]["type_tag"], "Int");

    // Verify TraceEvent keys on first event
    let ev0 = v["trace"][0].as_object().expect("trace[0]");
    for key in [
        "step",
        "pass",
        "rule_name",
        "rule_line",
        "matched_node_id",
        "replacement_node_id",
        "matched_pretty",
        "replacement_pretty",
        "before_pretty",
        "after_pretty",
        "before_ast",
        "after_ast",
        "bindings",
        "guard_eval",
    ] {
        assert!(ev0.contains_key(key), "missing TraceEvent key '{key}'");
    }

    // Verify AstView keys on final_ast
    let ast0 = v["final_ast"].as_object().expect("final_ast");
    for key in [
        "id",
        "kind",
        "label",
        "type_tag",
        "is_extern",
        "binder_id",
        "children",
    ] {
        assert!(ast0.contains_key(key), "missing AstView key '{key}'");
    }

    // Verify RunStats keys
    let stats0 = v["stats"].as_object().expect("stats");
    for key in [
        "total_steps",
        "arena_nodes",
        "parse_us",
        "rewrite_us",
        "vm_us",
        "total_us",
    ] {
        assert!(stats0.contains_key(key), "missing RunStats key '{key}'");
    }
}
