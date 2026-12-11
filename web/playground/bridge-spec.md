# WEAVE Phase 2 × REDUCE WASM Bridge Specification (`EngineAdapter`)

> **《织式 · WEAVE》第二期「编译器篇」与 `reduce-wasm` 桥接契约规范**  
> Defines the exact `EngineAdapter` interface and lossless projection algorithms mapping `reduce-wasm`'s `RunReport` / `ValidationReport` onto `weave.html`'s `WeaveEngine` contract.

---

## 1. 设计目标与架构定位

`weave.html` 是零依赖、单文件运行的 **Phase 1 启蒙引擎**（内置纯 JS `WeaveEngine`，面向括号序列与 `$x` / `..xs` 局部重写）；而 `reduce-lang` 是同源 Rust 编译到 `wasm32-unknown-unknown` 的 **正统工业级编译期 AST 降级引擎**（`reduce-wasm`）。

本规范的目标是定义一层极薄的 **`EngineAdapter` 桥接协议**，使得：

1. **Phase 1 零破坏**：`weave.html` 现有的 14 个启蒙关卡与 5 个沙盒奇观继续 100% 离线同步运行在 `WeaveEngine` 上，零额外依赖；
2. **Phase 2 无缝接入**：WEAVE 新增「编译器篇」章节（如“手写开放中缀 `+`”、“词法注入 `split_head`”、“惰性宏展开 `maxinum`”、“类型守卫 IR 降级”）时，只需为关卡声明 `engine: 'reduce-wasm'`，即可直接复用 `weave.html` 的编辑器高亮、行号热力计数、播放动画时间轴、绑定显微镜、音效系统与过关判定！
3. **渐进增强（Progressive Enhancement）**：所有 REDUCE 独有能力（多阶段 Pass 管道条、`TypeTag` 徽章、`#extern` 标记、`where` 守卫求值详情、`binder#id` 作用域标签、Tiny IR VM 结果、微秒级性能统计）通过标准可选扩展字段 `_reduce` 挂载在返回对象上，兼容旧 UI 的同时支持新版剧场组件无痛渲染。

```mermaid
flowchart LR
    UI["weave.html UI (Editor / Theatre / Timeline / Audio / Campaign)"] --> Router["EngineRegistry.get(level.engine)"]
    Router -->|"'weave-js' (Phase 1)"| WJS["WeaveEngineAdapter (内置纯 JS WeaveEngine)"]
    Router -->|"'reduce-wasm' (Phase 2)"| RWASM["ReduceWasmAdapter (本契约实现)"]
    RWASM --> Bridge["./pkg/reduce_wasm.js (run_reduce / validate_rules / version)"]
    Bridge --> Core["crates/reduce-core (Rust -> wasm32-unknown-unknown)"]
```

---

## 2. `reduce-wasm` 导出契约与 `WeaveEngine` 原生契约对照

### 2.1 `reduce-wasm` 原始导出（`./pkg/reduce_wasm.js` / `./pkg/reduce_wasm.d.ts`）

通过 `.\scripts\build-wasm.ps1` 构建（仅需 `rustup target add wasm32-unknown-unknown`，无需安装 `wasm-pack` 或 `wasm-bindgen-cli`），直接产出约 **370.7 KB** 的 `web/playground/pkg/reduce_wasm.wasm` 与零依赖标准 ESM 封装 `web/playground/pkg/reduce_wasm.js`（内部经由 `env.host_now_us` 注入浏览器 `performance.now()` 微秒时钟）：

```ts
export type WasmInitInput =
  | string
  | URL
  | Response
  | WebAssembly.Module
  | BufferSource
  | Promise<Response | BufferSource | WebAssembly.Module>;

export default function init(wasmInput?: WasmInitInput): Promise<WebAssembly.Exports>;
export function version(): string;
export function validate_rules(rulesSrc: string): string; // JSON -> ValidationReport
export function run_reduce(rulesSrc: string, exprSrc: string, maxSteps?: number): string; // JSON -> RunReport
```

关键 Rust 序列化结构（定义于 `crates/reduce-core/src/rule_ir.rs`）：

```ts
export interface AstView {
  id: number;
  kind: string;           // "Int" | "Uint" | "Double" | "Bool" | "Str" | "Var" | "Tuple" | "List" | "Apply" | "LetBind" | "Index" | "Quote" | "ForceReduce" | "RuleValue"
  label: string;          // e.g. "iadd", "radd", "1", "#split_head", "let"
  type_tag: string;       // "Int" | "Uint" | "Double" | "Bool" | "Str" | "Tuple" | "List" | "Unknown" | ...
  is_extern: boolean;
  binder_id: number | null;
  children: AstView[];
}

export interface Diagnostic {
  stage: 'rules' | 'syntax' | 'rewrite' | 'vm' | string;
  message: string;
  line: number;           // 1-based
  col: number;            // 1-based
}

export interface BindingView {
  name: string;
  value: string;
  lazy: boolean;
  injected: boolean;
}

export interface TraceEvent {
  step: number;           // 1-based
  pass: string;           // "syntax" | "desugar" | "lower" | custom
  rule_name: string;
  rule_line: number;      // 1-based
  matched_node_id: number;
  replacement_node_id: number;
  matched_pretty: string;
  replacement_pretty: string;
  before_pretty: string;
  after_pretty: string;
  before_ast: AstView;
  after_ast: AstView;
  bindings: BindingView[];
  guard_eval: string | null;
}

export interface PassSnapshot {
  name: string;
  steps: number;
  duration_us: number;
  output_pretty: string;
  ast: AstView;
}

export interface IrResultView {
  ok: boolean;
  value: string | null;
  type_tag: string | null;
  error: string | null;
}

export interface RunStats {
  total_steps: number;
  arena_nodes: number;
  parse_us: number;
  rewrite_us: number;
  vm_us: number;
  total_us: number;
}

export interface RunReport {
  ok: boolean;
  status: string;
  errors: Diagnostic[];
  passes: PassSnapshot[];
  trace: TraceEvent[];
  final_pretty: string;
  final_ast: AstView | null;
  ir_result: IrResultView | null;
  rule_hits: Record<string, number>; // JSON object key = 1-based line number string
  stats: RunStats;
}

export interface RuleSummary {
  name: string;
  pass: string;
  line: number;
  kind: 'syntax' | 'rewrite';
  anchors: string[];
}

export interface ValidationReport {
  ok: boolean;
  errors: Diagnostic[];
  rules: RuleSummary[];
}
```

### 2.2 `weave.html` `WeaveEngine` 原生接口（实测于 `weave.html` L1677–L1899）

`WeaveUI` 直接依赖以下 6 个方法与严格返回结构：

```ts
export type WeaveNode =
  | { type: 'atom'; val: string; _ast?: AstView }
  | { type: 'group'; items: WeaveNode[]; _ast?: AstView };

export interface WeaveRuleMeta {
  id: number;             // 供 WeaveAudio.playRule(st.rule.id) 发声
  line: number;           // 供编辑器活跃行高亮 & 时间轴 L{line} 显示
  raw: string;            // 供 firedTag 显示 `L${line}: ${raw}`
  arrow: '->' | '~>' | '!>' | '=>' | 'to';
  pass?: string;          // Phase 2 扩展
  name?: string;          // Phase 2 扩展
}

export interface WeaveBindingVal {
  kind: 'single' | 'seq';
  node?: WeaveNode;
  nodes?: WeaveNode[];
  lazy?: boolean;         // Phase 2 扩展：惰性捕获 'x
  injected?: boolean;     // Phase 2 扩展：后置注入 $t0 / $t1
}

export interface WeaveStep {
  step: number;           // 1-based
  rule: WeaveRuleMeta;
  before: WeaveNode[];
  after: WeaveNode[];
  path: number[];         // 供 renderNodesHtml 高亮定位的嵌套 group 路径
  start: number;          // 高亮起始下标（含）
  end: number;            // 匹配结束下标（不含，step 0 预览用）
  spawnEnd: number;       // 替换后新节点结束下标（不含，step k 显示用）
  matchedStr: string;
  replacementStr: string;
  env: Record<string, WeaveBindingVal>;
  burnedSoFar: Set<number>;
  _reduce?: {
    pass: string;
    guardEval: string | null;
    matchedNodeId: number;
    replacementNodeId: number;
    beforeAst: AstView;
    afterAst: AstView;
  };
}

export interface WeaveRunResult {
  ok: boolean;
  status:
    | 'converged'
    | 'halted_explicit'
    | 'parse_error'
    | 'input_error'
    | 'runtime_error'
    | 'overflow'
    | 'timeout';
  errors?: Array<{ line: number; msg: string; stage?: string; col?: number }>;
  runtimeError: string | null;
  output: string;         // 供关卡比对 `res.output === c.expected`
  initialNodes: WeaveNode[];
  finalNodes: WeaveNode[];
  steps: WeaveStep[];
  ruleHits: Record<number, number>;
  burnedLines: Set<number>;
  ruleCount: number;
  _reduce?: {
    passes: PassSnapshot[];
    finalPretty: string;
    finalAst: AstView | null;
    irResult: IrResultView | null;
    stats: RunStats;
  };
}
```

---

## 3. 统一 `EngineAdapter` 接口契约

```ts
export interface EngineCapabilities {
  multiPass: boolean;          // 是否支持 @syntax / @desugar / @lower 分阶段管道
  astInspector: boolean;       // 是否产出带 TypeTag/BinderId 的 AstView 树
  irVmEvaluation: boolean;     // 是否支持 Target IR VM 求值验证
  lazyCapture: boolean;        // 是否支持 'x 惰性绑定徽章
  onceBurnRules: boolean;      // 是否支持 ~> 一次性规则（WEAVE 特有）
}

export interface EngineAdapter {
  readonly id: 'weave-js' | 'reduce-wasm';
  readonly name: string;
  readonly capabilities: EngineCapabilities;

  /** 异步初始化（weave-js 立即 resolve；reduce-wasm 懒加载并缓存 WASM 实例） */
  init(): Promise<{ ready: boolean; version: string; error?: string }>;
  isReady(): boolean;

  /** 对应 WeaveEngine.parseProgram(source)，驱动实时语法检查与规则计数 */
  parseProgram(source: string): {
    rules: Array<{ id: number; line: number; raw: string; name?: string; pass?: string }>;
    errors: Array<{ line: number; msg: string; stage?: string; col?: number }>;
  };

  /** 对应 WeaveEngine.parseExpr(inputStr)，驱动运行前初始表达式预览 */
  parseExpr(inputStr: string): WeaveNode[];

  /** 对应 WeaveEngine.runProgram(source, inputStr, maxSteps)，核心执行与 Trace 桥接 */
  runProgram(source: string, inputStr: string, maxSteps?: number): WeaveRunResult;

  /** 格式化辅助，保持与 WeaveUI 完全兼容 */
  formatNode(node: WeaveNode): string;
  formatNodes(nodes: WeaveNode[]): string;
  isIntStr(s: string): boolean;
}
```

---

## 4. 核心字段映射与无损投影算法

### 4.1 状态码与错误诊断映射

| `RunReport.status` / 错误阶段 | `WeaveRunResult.status` | `ok` | `errors` / `runtimeError` 处理 |
| :--- | :--- | :--- | :--- |
| `"converged"`（且 `ir_result?.ok !== false`） | `"converged"` | `true` | `runtimeError = null` |
| `"rule_error"`（规则编译失败）或 `errors[0].stage === "rules"` | `"parse_error"` | `false` | `errors = report.errors.map(e => ({ line: e.line, msg: e.message, stage: e.stage, col: e.col }))` |
| `"parse_error"`（目标表达式 `@syntax` 失败）或 `errors[0].stage === "syntax"` | `"input_error"` | `false` | `runtimeError = "源码解析错误：" + formatDiag(errors[0])` |
| `"timeout"` / `"step_limit"` | `"timeout"` | `false` | `runtimeError = "超过最大规约步数上限，请检查是否存在无限递归规则。"` |
| `"overflow"` / `"node_limit"` | `"overflow"` | `false` | `runtimeError = "Arena AST 节点数超过上限，请检查是否存在无限增殖。"` |
| `"runtime_error"` / `"vm_error"` 或 `ir_result?.ok === false` | `"runtime_error"` | `false` | `runtimeError = ir_result?.error ?? formatDiag(errors[0])` |

### 4.2 `AstView` → `WeaveNode[]` 投影与 `(path, start, end)` 高亮坐标计算

`weave.html` 的剧场渲染器 `renderNodesHtml(nodes, depth, highlightInfo, curPath)` 通过 `{ path, start, end, cls }` 高亮当前匹配或刚生成的子树。

由于 `AstView` 是带唯一 `id: number` 的有根 AST，我们可以用**单遍递归投影函数**同时完成：
1. 将任意 `AstView` 投影为可读的 `WeaveNode`（原子或括号分组）；
2. 在投影过程中精确捕捉 `node.id === targetNodeId` 对应的 `{ path, start, end }` 坐标！

**投影规则**：
- 叶节点（`Int` / `Uint` / `Double` / `Bool` / `Str` / `Var`）：投影为 `{ type: 'atom', val: displayLabel, _ast: node }`（其中带 `binder_id` 的 `Var` 可保留原始名或标注 `name#id`）。
- 复合节点（`Apply` / `Tuple` / `List` / `LetBind` / `Index` / `Quote` / `ForceReduce`）：投影为 `{ type: 'group', items: [headAtom?, ...projectedChildren], _ast: node }`。
  - 例如 `Apply("iadd", [Int(2), Int(3)])` → `(iadd 2 3)`；
  - `Tuple([Int(2), Int(3)])` → `(tuple 2 3)` 或 `(2 3)`；
  - `LetBind` → `(let init body)`。
- 根节点始终包装在顶层数组 `[projectedRoot]` 中。因此：
  - 若 `targetNodeId === root.id`，坐标为 `{ path: [], start: 0, end: 1 }`；
  - 若 `targetNodeId` 位于某 `group` 的第 `k` 个子项且该 `group` 路径为 `p`，则坐标为 `{ path: p, start: k, end: k + 1 }`。

这样，`weave.html` 原有的 `ex-matched`（匹配红框）与 `ex-spawned`（新生成绿框）动画特效无需修改一行渲染代码即可精确落到对应 AST 子树上！

### 4.3 `TraceEvent.bindings` → `WeaveStep.env` 映射

| `BindingView` | 转换后的 `WeaveBindingVal` | 说明 |
| :--- | :--- | :--- |
| `{ name: "a", value: "1", lazy: false, injected: false }` | `a: { kind: 'single', node: { type: 'atom', val: '1' }, lazy: false, injected: false }` | 常规绑定 |
| `{ name: "add_syms", value: "(2, 3)", lazy: false, injected: false }` | `add_syms: { kind: 'seq', nodes: parsePrettyItems("(2, 3)"), lazy: false, injected: false }` | 元组/变参切片映射为 `seq` 胶囊 |
| `{ name: "x", value: "[3, 9, 2, 7]", lazy: true, injected: false }` | `"'x": { kind: 'single', node: ..., lazy: true, injected: false }` | 保留 `'` 前缀提示惰性冻结捕获 |
| `{ name: "$t0", value: "a", lazy: false, injected: true }` | `"$t0": { kind: 'single', node: { type: 'atom', val: 'a' }, lazy: false, injected: true }` | 提示后置词法绑定注入 |

### 4.4 `rule.id` 稳定映射与 `ruleHits` 键类型转换

- `WeaveAudio.playRule(st.rule.id)` 根据整数 `rule.id` 选择音阶频率。适配器为每条规则按 `(rule_line, rule_name)` 分配稳定的 1-based 序号，保证同一条规则每次触发播放相同音高。
- `RunReport.rule_hits` 在 JSON 中是 `Record<string, number>`（如 `{ "14": 2 }`），适配器将其转换为 `Record<number, number>`（`hits[Number(lineStr)] = count`），直接匹配 `weave.html` 行号槽位 `hits[ln]`。
- `burnedLines` 与 `burnedSoFar` 在 REDUCE 中固定为空 `new Set()`（REDUCE 无一次性自毁箭头 `~>`）。

---

## 5. WEAVE Phase 2「编译器篇」关卡数据扩展 Schema

为保持与 `WeaveLevels.LEVELS`（`weave.html` L1908）100% 向后兼容，Phase 2 关卡仅追加**可选字段**（未声明 `engine` 时默认 `'weave-js'`）：

```ts
export interface CompilerCampaignLevel {
  id: number;                          // 例如 15..20（承接 Phase 1 的 1..14 关）
  chapter: string;                     // '第五章 · 编译器篇（REDUCE）'
  title: string;
  en: string;
  engine: 'reduce-wasm';               // 触发 ReduceWasmAdapter
  checkMode: 'pretty' | 'ir_value' | 'both';
  requiredPasses?: string[];           // 例如 ['syntax', 'desugar', 'lower']
  parRules: number;
  parSteps: number;
  syntax: { sym: string; title: string; desc: string; demo: string };
  brief: string;
  starter: string;                     // 预置 extern 声明 + 规则脚手架
  cases: Array<{
    input: string;                     // 目标源码表达式，如 "1 + 2 + 3"
    expected: string;                  // 期望收敛 IR 形态，如 "iadd(1, iadd(2, 3))"
    expectedIrValue?: string;          // 可选：期望 VM 求值结果，如 "6"
    expectedIrType?: string;           // 可选：期望 VM 结果类型，如 "Int"
  }>;
  hints: string[];
  quote: string;
}
```

**过关校验公式**（在 `executeProgram` 中扩展 3 行即可）：

```js
function checkCasePass(level, testCase, res) {
  if (!res.ok) return false;
  const mode = level.checkMode || 'pretty';
  const astOk = res.output.trim() === testCase.expected.trim();
  const ir = res._reduce && res._reduce.irResult;
  const irOk = !testCase.expectedIrValue || (
    ir && ir.ok &&
    ir.value === testCase.expectedIrValue &&
    (!testCase.expectedIrType || ir.type_tag === testCase.expectedIrType)
  );
  if (mode === 'ir_value') return Boolean(irOk);
  if (mode === 'both') return astOk && Boolean(irOk);
  return astOk;
}
```

---

## 6. 参考适配器实现骨架 (`ReduceWasmAdapter`)

下方代码可直接作为 WEAVE Phase 2 接入时的标准桥接模块（零第三方依赖）：

```js
// reduce-weave-adapter.js
export function createReduceWasmAdapter(wasmModuleUrl = './pkg/reduce_wasm.js') {
  let wasmMod = null;
  let wasmVersion = 'uninitialized';

  function isIntStr(s) {
    return /^-?\d+$/.test(s);
  }

  function formatNode(n) {
    return n.type === 'atom' ? n.val : `(${n.items.map(formatNode).join(' ')})`;
  }

  function formatNodes(nodes) {
    return nodes.map(formatNode).join(' ');
  }

  /** 将 AstView 投影为 WeaveNode，并定位 targetId 的 (path, start, end) */
  function projectAst(ast, targetId, parentPath, indexInParent, hitOut) {
    const isHit = ast.id === targetId;
    if (isHit && !hitOut.found) {
      hitOut.found = true;
      hitOut.path = parentPath.slice();
      hitOut.start = indexInParent;
      hitOut.end = indexInParent + 1;
    }

    if (!ast.children || ast.children.length === 0) {
      const val = ast.binder_id != null ? `${ast.label}#${ast.binder_id}` : ast.label;
      return { type: 'atom', val, _ast: ast };
    }

    const items = [];
    const childPath = parentPath.concat(indexInParent);
    let offset = 0;

    if (ast.kind !== 'Tuple' && ast.kind !== 'List') {
      items.push({ type: 'atom', val: ast.label, _ast: ast });
      offset = 1;
    } else if (ast.kind === 'List') {
      items.push({ type: 'atom', val: 'list', _ast: ast });
      offset = 1;
    }

    ast.children.forEach((ch, idx) => {
      items.push(projectAst(ch, targetId, childPath, idx + offset, hitOut));
    });
    return { type: 'group', items, _ast: ast };
  }

  function projectRoot(ast, targetId) {
    if (!ast) return { nodes: [], hit: { path: [], start: 0, end: 0 } };
    const hit = { found: false, path: [], start: 0, end: 1 };
    const rootNode = projectAst(ast, targetId, [], 0, hit);
    return { nodes: [rootNode], hit };
  }

  function mapBindings(bindings = []) {
    const env = {};
    for (const b of bindings) {
      const key = b.lazy && !b.name.startsWith("'") ? `'${b.name}` : b.name;
      const isTupleLike = b.value.startsWith('(') && b.value.endsWith(')');
      if (isTupleLike) {
        const inner = b.value.slice(1, -1).trim();
        const parts = inner ? inner.split(',').map(s => s.trim()).filter(Boolean) : [];
        env[key] = {
          kind: 'seq',
          nodes: parts.map(v => ({ type: 'atom', val: v })),
          lazy: b.lazy,
          injected: b.injected
        };
      } else {
        env[key] = {
          kind: 'single',
          node: { type: 'atom', val: b.value },
          lazy: b.lazy,
          injected: b.injected
        };
      }
    }
    return env;
  }

  function mapStatus(report) {
    if (report.status === 'rule_error') return 'parse_error';
    if (report.status === 'parse_error') return 'input_error';
    if (report.errors && report.errors.length > 0) {
      const stage = report.errors[0].stage;
      if (stage === 'rules') return 'parse_error';
      if (stage === 'syntax') return 'input_error';
      return 'runtime_error';
    }
    if (report.ir_result && !report.ir_result.ok) return 'runtime_error';
    if (report.status === 'step_limit' || report.status === 'timeout') return 'timeout';
    if (report.status === 'node_limit' || report.status === 'overflow') return 'overflow';
    if (report.status === 'converged') return 'converged';
    return report.ok ? 'converged' : 'runtime_error';
  }

  return {
    id: 'reduce-wasm',
    name: 'REDUCE Compiler Engine (Rust/WASM)',
    capabilities: {
      multiPass: true,
      astInspector: true,
      irVmEvaluation: true,
      lazyCapture: true,
      onceBurnRules: false
    },

    async init() {
      if (wasmMod) return { ready: true, version: wasmVersion };
      try {
        const mod = await import(wasmModuleUrl);
        if (typeof mod.default === 'function') await mod.default();
        wasmMod = mod;
        wasmVersion = typeof mod.version === 'function' ? mod.version() : '0.1.0';
        return { ready: true, version: wasmVersion };
      } catch (err) {
        return {
          ready: false,
          version: 'unavailable',
          error: `REDUCE WASM 未就绪（请先运行 scripts/build-wasm.ps1）：${err.message}`
        };
      }
    },

    isReady() {
      return wasmMod !== null;
    },

    parseProgram(source) {
      if (!wasmMod) {
        return { rules: [], errors: [{ line: 1, msg: 'REDUCE WASM 尚未初始化' }] };
      }
      const rep = JSON.parse(wasmMod.validate_rules(source));
      const srcLines = source.replace(/\r/g, '').split('\n');
      return {
        rules: (rep.rules || []).map((r, idx) => ({
          id: idx + 1,
          line: r.line,
          raw: (srcLines[r.line - 1] || r.name).trim(),
          name: r.name,
          pass: r.pass
        })),
        errors: (rep.errors || []).map(e => ({
          line: e.line || 1,
          msg: e.message,
          stage: e.stage,
          col: e.col || 1
        }))
      };
    },

    parseExpr(inputStr) {
      const trimmed = (inputStr || '').trim();
      return trimmed ? [{ type: 'atom', val: trimmed }] : [];
    },

    runProgram(source, inputStr, maxSteps = 2000) {
      if (!wasmMod) {
        return {
          ok: false,
          status: 'runtime_error',
          runtimeError: 'REDUCE WASM 引擎未加载，无法运行编译器关卡。',
          output: '',
          initialNodes: [],
          finalNodes: [],
          steps: [],
          ruleHits: {},
          burnedLines: new Set(),
          ruleCount: 0
        };
      }

      const report = JSON.parse(wasmMod.run_reduce(source, inputStr, maxSteps));
      const status = mapStatus(report);
      const srcLines = source.replace(/\r/g, '').split('\n');

      if (status === 'parse_error') {
        return {
          ok: false,
          status: 'parse_error',
          errors: (report.errors || []).map(e => ({
            line: e.line || 1,
            msg: e.message,
            stage: e.stage,
            col: e.col || 1
          })),
          runtimeError: null,
          output: '',
          initialNodes: [],
          finalNodes: [],
          steps: [],
          ruleHits: {},
          burnedLines: new Set(),
          ruleCount: 0
        };
      }

      const ruleIdMap = new Map();
      let nextRuleId = 1;
      const getRuleId = (line, name) => {
        const k = `${line}:${name}`;
        if (!ruleIdMap.has(k)) ruleIdMap.set(k, nextRuleId++);
        return ruleIdMap.get(k);
      };

      const steps = (report.trace || []).map(ev => {
        const beforeProj = projectRoot(ev.before_ast, ev.matched_node_id);
        const afterProj = projectRoot(ev.after_ast, ev.replacement_node_id);
        // 原位子树替换下 beforeProj.hit 与 afterProj.hit 的 path/start 始终一致；
        // 统一取 afterProj.hit（未命中时回退根节点 [0, 1)），保证 start <= end 且 start <= spawnEnd，
        // 避免 weave.html 的 renderNodesHtml 出现未闭合高亮 <span>；
        // Phase 2 增强 UI 可直接读取 _reduce.beforeHit / _reduce.afterHit 做双树精确高亮。
        const hit = afterProj.hit.found ? afterProj.hit : { path: [], start: 0, end: 1 };

        return {
          step: ev.step,
          rule: {
            id: getRuleId(ev.rule_line, ev.rule_name),
            line: ev.rule_line,
            raw: `[${ev.pass}] ${ev.rule_name} · ${(srcLines[ev.rule_line - 1] || '').trim()}`,
            arrow: 'to',
            pass: ev.pass,
            name: ev.rule_name
          },
          before: beforeProj.nodes,
          after: afterProj.nodes,
          path: hit.path,
          start: hit.start,
          end: hit.end,
          spawnEnd: hit.end,
          matchedStr: ev.matched_pretty,
          replacementStr: ev.replacement_pretty,
          env: mapBindings(ev.bindings),
          burnedSoFar: new Set(),
          _reduce: {
            pass: ev.pass,
            guardEval: ev.guard_eval,
            matchedNodeId: ev.matched_node_id,
            replacementNodeId: ev.replacement_node_id,
            beforeAst: ev.before_ast,
            afterAst: ev.after_ast,
            beforeHit: beforeProj.hit,
            afterHit: afterProj.hit
          }
        };
      });

      const initialAst = steps.length > 0 ? steps[0]._reduce.beforeAst : report.final_ast;
      const initialNodes = projectRoot(initialAst, -1).nodes;
      const finalNodes = projectRoot(report.final_ast, -1).nodes;

      const ruleHits = {};
      for (const [ln, cnt] of Object.entries(report.rule_hits || {})) {
        ruleHits[Number(ln)] = cnt;
      }

      let runtimeError = null;
      if (status !== 'converged') {
        if (report.ir_result && !report.ir_result.ok && report.ir_result.error) {
          runtimeError = `IR VM 错误：${report.ir_result.error}`;
        } else if (report.errors && report.errors.length > 0) {
          const e = report.errors[0];
          runtimeError = `[${e.stage}] 第 ${e.line} 行：${e.message}`;
        }
      }

      const validation = this.parseProgram(source);

      return {
        ok: status === 'converged',
        status,
        runtimeError,
        output: report.final_pretty || '',
        initialNodes,
        finalNodes,
        steps,
        ruleHits,
        burnedLines: new Set(),
        ruleCount: validation.rules.length,
        _reduce: {
          passes: report.passes || [],
          finalPretty: report.final_pretty || '',
          finalAst: report.final_ast || null,
          irResult: report.ir_result || null,
          stats: report.stats
        }
      };
    },

    formatNode,
    formatNodes,
    isIntStr
  };
}
```

---

## 7. 集成检查清单（WEAVE Phase 2 实施指引）

1. **懒加载隔离**：在 `weave.html` 启动时绝不阻塞主线程下载 `.wasm`；仅在用户首次点开「第五章 · 编译器篇」关卡时调用 `await reduceAdapter.init()`。
2. **离线友好降级**：若 `weave.html` 以 `file://` 协议直接双击打开且浏览器拦截 `fetch('./pkg/reduce_wasm.wasm')`，展示友好提示卡片引导启动本地 HTTP 服务或切换回单文件 Phase 1 关卡；由于 `reduce_wasm.wasm` 仅 ~370.7 KB 且无外部 `wasm-bindgen` 胶水依赖，未来亦可直接通过 Base64 内联 `init(wasmBytes)` 保持单文件发行能力。
3. **预览高亮一致性**：`weave.html` 在 `activeStepIdx === 0` 时使用 `steps[0].{ path, start, end }` 预览第一拍将匹配的区域，在第 `k` 步（`k >= 1`）使用 `{ path, start, spawnEnd }` 高亮替换产物。适配器确保 `start <= end` 与 `start <= spawnEnd` 恒成立（杜绝 `renderNodesHtml` 产生未闭合高亮 `<span>`），并在 `_reduce.{ beforeHit, afterHit }` 保留双树精确坐标供 Phase 2 增强剧场使用。
4. **单源真值测试**：Phase 2 集成时，应使用 `examples/01..04.rd` 作为端到端回归用例，断言 `ReduceWasmAdapter.runProgram` 产出的 `output`、`steps.length`、`_reduce.irResult.value` 与原生 `reduce-cli` 100% 字节级一致。
