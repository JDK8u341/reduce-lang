// ============================================================================
// REDUCE · 归式 — Compiler Edition Web Playground
// Campaign 12-Level Tutorial, Rust/WASM Bridge, Syntax Studio & AST Theatre
// ============================================================================

import { CAMPAIGN_LEVELS } from './levels.js';

const CAMPAIGN_STORAGE_KEY = 'reduce_campaign_v1';

const PRESETS = [
  {
    id: '01_overloaded_add',
    index: '01',
    label: '01 重载加法 1+2+3',
    filename: '01_overloaded_add.rd',
    desc: '开放中缀 [+] 变参收集 → 右结合折叠 → 按静态类型标签降级至 iadd / uadd / dadd',
    defaultExpr: '1 + 2 + 3',
    samples: [
      '1 + 2 + 3',
      '1u + 2u + 3u',
      '1.5 + 2.5 + 3.0',
    ],
    rules: `// REDUCE Example 01: Open Infix \`+\` Overloading & Right-Associative Variadic Fold
// Try expressions:
//   1 + 2 + 3          -> iadd(1, iadd(2, 3))          => 6 : Int
//   1u + 2u + 3u       -> uadd(1u, uadd(2u, 3u))       => 6u : Uint
//   1.5 + 2.5 + 3.0    -> dadd(1.5, dadd(2.5, 3.0))    => 7.0 : Double

extern iadd(Int, Int) -> Int
extern uadd(Uint, Uint) -> Uint
extern dadd(Double, Double) -> Double

// Layer 1 (@syntax): Open infix \`+\` collecting flat N-ary tail \`*1(add_syms)\`.
// For \`1 + 2 + 3\`, \`a = 1\` and \`add_syms = (2, 3)\`.
@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

// Layer 2 (@desugar): Right-recursive fold from flat tuple to binary \`add\`.
@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

// Layer 3 (@lower): Bottom-up type-directed lowering using cached TypeTags.
@lower
lower_add = reduce add(a, b) (
  to iadd(a, b) where isInt(a) && isInt(b)
  to uadd(a, b) where isUint(a) && isUint(b)
  to dadd(a, b) where isDouble(a) && isDouble(b)
)
`,
  },
  {
    id: '02_split_head_inject',
    index: '02',
    label: '02 上下文注入 split_head',
    filename: '02_split_head_inject.rd',
    desc: '结构化锚点 {($t0):($t1)} 与后置词法作用域注入 as t let ($t0 = t[0], $t1 = t[1]) in body',
    defaultExpr: 'split_head [10, 20, 30] -> a:b (a + Len(b))',
    samples: [
      'split_head [10, 20, 30] -> a:b (a + Len(b))',
      'split_head [10, 20, 30] -> a:b (a + (split_head b -> a:rest (a + Len(rest))))',
    ],
    rules: `// REDUCE Example 02: Hygienic Post-Injection Lexical Binding (\`split_head\`)
// Try expressions:
//   split_head [10, 20, 30] -> a:b (a + Len(b))                                      => 12 : Int
//   split_head [10, 20, 30] -> a:b (a + (split_head b -> a:rest (a + Len(rest))))    => 31 : Int

extern #split_head(List) -> Tuple
extern #len(List) -> Int
extern iadd(Int, Int) -> Int

// Layer 1 (@syntax): Open mixfix \`split_head src -> a:b body\` with structured binder group \`{($t0):($t1)}\`.
@syntax(prec=5, assoc=right)
sym += split_head_sym = reduce [split_head] src [->] {($t0):($t1)} body (
  to #split_head(src) as t let ($t0 = t[0], $t1 = t[1]) in body
)

@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

// Layer 2 (@desugar): Fold variadic \`radd\` to binary \`add\`.
@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

// Layer 3 (@lower): Lower \`Len\` and \`add\` to Target IR primitives.
@lower
lower_len = reduce Len(xs) (
  to #len(xs)
)

@lower
lower_add = reduce add(a, b) (
  to iadd(a, b) where isInt(a) && isInt(b)
  to iadd(a, b) where otherwise
)
`,
  },
  {
    id: '03_maxinum_lazy',
    index: '03',
    label: '03 惰性递归 maxinum',
    filename: '03_maxinum_lazy.rd',
    desc: "惰性捕获 'x、变参元拼接 ++ 与显式 reduce! 递归规约",
    defaultExpr: 'maxinum([3, 9, 2, 7])',
    samples: [
      'maxinum([3, 9, 2, 7])',
      'maxinum(3, 9, 2, 7)',
      'maxinum([3, 1 + 8, 2, 7])',
      'maxinum(42)',
    ],
    rules: `// REDUCE Example 03: Lazy AST Capture (\`'x\`), Variadic Meta-Concat (\`++\`), and Explicit \`reduce!\`
// Try expressions:
//   maxinum([3, 9, 2, 7])          -> #max(3, #max(9, #max(2, 7)))       => 9 : Int
//   maxinum(3, 9, 2, 7)            -> #max(3, #max(9, #max(2, 7)))       => 9 : Int
//   maxinum([3, 1 + 8, 2, 7])      -> #max(3, #max(iadd(1, 8), #max(2, 7))) => 9 : Int
//   maxinum(42)                    -> 42                                 => 42 : Int

extern #max(Int, Int) -> Int
extern #max(Uint, Uint) -> Uint
extern #max(Double, Double) -> Double
extern iadd(Int, Int) -> Int
extern dadd(Double, Double) -> Double

// Optional \`+\` syntax so expressions inside lazy \`maxinum([3, 1 + 8, 2, 7])\` demonstrate deferred reduction.
@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

// Multi-argument \`maxinum('x, *1(xs))\` uses compile-time \`let all = x ++ xs\` to pack into a Tuple.
@desugar
maxinum_variadic = reduce maxinum('x, *1(xs)) (
  let all = x ++ xs
  to maxinum(all) where otherwise
)

// Lazy capture \`'x\` intercepts before bottom-up child reduction; \`reduce!(...)\` triggers reduction on demand.
@desugar
maxinum_iter = reduce maxinum('x) (
  to #max(reduce!(head(x)), maxinum(tail(x))) where isIter(x) && Len(x) > 1
  to reduce!(head(x)) where isIter(x) && Len(x) == 1
  to reduce!(x) where otherwise
)

@lower
lower_add = reduce add(a, b) (
  to iadd(a, b) where isInt(a) && isInt(b)
  to dadd(a, b) where isDouble(a) && isDouble(b)
)
`,
  },
  {
    id: '04_custom_mixfix',
    index: '04',
    label: '04 自定义 Mixfix',
    filename: '04_custom_mixfix.rd',
    desc: '零硬编码开放语法：if..then..else、三元 ? :、比较 < > == 与自定义运算符 [<*>]',
    defaultExpr: '1 < 2 ? 10 + 20 : 99',
    samples: [
      '1 < 2 ? 10 + 20 : 99',
      'if 1 < 2 then 10 <*> 3 else 99',
      'if 5 == 5 then 2 <*> 3 + 4 else 0',
    ],
    rules: `// REDUCE Example 04: User-Defined Open Mixfix Syntax (\`if ... then ... else\`, \`? :\`, \`<*>\`)
// Try expressions:
//   1 < 2 ? 10 + 20 : 99               -> select(ilt(1, 2), iadd(10, 20), 99)       => 30 : Int
//   if 1 < 2 then 10 <*> 3 else 99     -> select(ilt(1, 2), imul(10, 3), 99)        => 30 : Int
//   if 5 == 5 then 2 <*> 3 + 4 else 0  -> select(ieq(5, 5), iadd(imul(2, 3), 4), 0) => 10 : Int

extern iadd(Int, Int) -> Int
extern isub(Int, Int) -> Int
extern imul(Int, Int) -> Int
extern dadd(Double, Double) -> Double
extern dmul(Double, Double) -> Double
extern ilt(Int, Int) -> Bool
extern igt(Int, Int) -> Bool
extern ieq(Int, Int) -> Bool
extern select(Bool, Int, Int) -> Int
extern select(Bool, Double, Double) -> Double

// Layer 1 (@syntax): Layered precedences for prefix mixfix, ternary mixfix, comparisons, \`+\`, and \`<*>\`.
@syntax(prec=3, assoc=right)
sym += if_expr = reduce [if] cond [then] t [else] f (
  to cond_if(cond, t, f)
)

@syntax(prec=4, assoc=right)
sym += ternary_expr = reduce cond [?] t [:] f (
  to cond_if(cond, t, f)
)

@syntax(prec=6, assoc=nonassoc)
sym += lt_sym = reduce a [<] b (
  to lt(a, b)
)

@syntax(prec=6, assoc=nonassoc)
sym += gt_sym = reduce a [>] b (
  to gt(a, b)
)

@syntax(prec=6, assoc=nonassoc)
sym += eq_sym = reduce a [==] b (
  to eq(a, b)
)

@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

@syntax(prec=15, assoc=left)
sym += star_sym = reduce a [<*>] b (
  to mul(a, b)
)

// Layer 2 (@desugar): Right-associative fold for \`+\`.
@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

// Layer 3 (@lower): Type-directed lowering to Target IR.
@lower
lower_add = reduce add(a, b) (
  to iadd(a, b) where isInt(a) && isInt(b)
  to dadd(a, b) where isDouble(a) && isDouble(b)
)

@lower
lower_mul = reduce mul(a, b) (
  to imul(a, b) where isInt(a) && isInt(b)
  to dmul(a, b) where isDouble(a) && isDouble(b)
)

@lower
lower_lt = reduce lt(a, b) (
  to ilt(a, b) where isInt(a) && isInt(b)
)

@lower
lower_gt = reduce gt(a, b) (
  to igt(a, b) where isInt(a) && isInt(b)
)

@lower
lower_eq = reduce eq(a, b) (
  to ieq(a, b) where isInt(a) && isInt(b)
)

@lower
lower_cond = reduce cond_if(c, t, f) (
  to select(c, t, f) where isBool(c)
)
`,
  },
];

// ============================================================================
// Campaign Persistence (localStorage: reduce_campaign_v1)
// ============================================================================

function loadCampaignSave() {
  const defaultId = CAMPAIGN_LEVELS[0]?.id ?? 1;
  try {
    const raw = localStorage.getItem(CAMPAIGN_STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw);
      if (parsed && typeof parsed === 'object') {
        return {
          currentLevelId: Number(parsed.currentLevelId) || defaultId,
          collapsedTutorial: Boolean(parsed.collapsedTutorial),
          cleared: parsed.cleared && typeof parsed.cleared === 'object' ? parsed.cleared : {},
          code: parsed.code && typeof parsed.code === 'object' ? parsed.code : {},
        };
      }
    }
  } catch {
    // Ignore private-mode or quota storage errors
  }
  return {
    currentLevelId: defaultId,
    collapsedTutorial: false,
    cleared: {},
    code: {},
  };
}

function persistCampaignSave() {
  try {
    localStorage.setItem(CAMPAIGN_STORAGE_KEY, JSON.stringify(state.save));
  } catch {
    // Ignore storage errors
  }
}

// ============================================================================
// Application State
// ============================================================================

const initialSave = loadCampaignSave();
const initialLevelIdx = Math.max(
  0,
  CAMPAIGN_LEVELS.findIndex((lvl) => lvl.id === initialSave.currentLevelId)
);

const state = {
  wasm: null,
  wasmStatus: 'loading', // 'loading' | 'ready' | 'missing'
  wasmVersion: 'v0.1.0',
  wasmError: null,

  // Mode: 'campaign' (DEFAULT) | 'sandbox'
  mode: 'campaign',
  save: initialSave,

  // Campaign state
  levelIdx: initialLevelIdx,
  hintsRevealed: 0,
  testResults: [], // [{ test, report, eval: { pass, reason } }]
  activeTestIdx: 0,
  campaignRunSummary: null, // { allPass, passCount, totalCount, totalUs, ruleCount, primarySteps }

  // Sandbox state
  presetId: PRESETS[0].id,
  sandboxDraft: null, // { rules, expr } preserved across mode switches

  // Active RunReport (in Campaign Mode = active testcase's report; in Sandbox = custom expr report)
  report: null,

  // Selection:
  // { kind: 'step', index: number } | { kind: 'pass', passIndex: number } | { kind: 'final' } | null
  selection: null,
  viewMode: 'ast',      // 'ast' | 'diff'
  astLayout: 'dual',    // 'dual' | 'after' | 'before'
  collapsedNodes: new Set(),

  // Playback
  playing: false,
  playSpeedMs: 750,
  playTimer: null,
};

// ============================================================================
// DOM References
// ============================================================================

const dom = {
  // Mode tabs
  tabCampaign: document.getElementById('tabCampaign'),
  tabSandbox: document.getElementById('tabSandbox'),
  campaignProgressPill: document.getElementById('campaignProgressPill'),

  // WASM status & top actions
  wasmPill: document.getElementById('wasmPill'),
  wasmStatusText: document.getElementById('wasmStatusText'),
  wasmTiming: document.getElementById('wasmTiming'),
  btnRetryWasm: document.getElementById('btnRetryWasm'),

  btnRun: document.getElementById('btnRun'),
  labelRunBtn: document.getElementById('labelRunBtn'),
  btnPlayTop: document.getElementById('btnPlayTop'),
  labelPlayTop: document.getElementById('labelPlayTop'),
  btnReset: document.getElementById('btnReset'),

  // Subbar (Campaign vs Sandbox + Shared Arena Meta)
  campaignSubbar: document.getElementById('campaignSubbar'),
  btnPrevLevel: document.getElementById('btnPrevLevel'),
  levelStrip: document.getElementById('levelStrip'),
  btnNextLevel: document.getElementById('btnNextLevel'),
  btnOpenLevelDrawer: document.getElementById('btnOpenLevelDrawer'),

  sandboxSubbar: document.getElementById('sandboxSubbar'),
  presetStrip: document.getElementById('presetStrip'),
  metaSteps: document.getElementById('metaSteps'),
  metaNodes: document.getElementById('metaNodes'),
  metaTotalTime: document.getElementById('metaTotalTime'),

  // Campaign Mission & Tutorial Card
  missionCard: document.getElementById('missionCard'),
  missionChapter: document.getElementById('missionChapter'),
  missionTitle: document.getElementById('missionTitle'),
  missionEn: document.getElementById('missionEn'),
  missionClearedBadge: document.getElementById('missionClearedBadge'),
  missionParPill: document.getElementById('missionParPill'),
  btnToggleTutorial: document.getElementById('btnToggleTutorial'),
  missionBody: document.getElementById('missionBody'),
  missionFooter: document.getElementById('missionFooter'),
  syntaxSpotlight: document.getElementById('syntaxSpotlight'),
  syntaxSym: document.getElementById('syntaxSym'),
  syntaxTitle: document.getElementById('syntaxTitle'),
  syntaxDesc: document.getElementById('syntaxDesc'),
  syntaxExIn: document.getElementById('syntaxExIn'),
  syntaxExOut: document.getElementById('syntaxExOut'),
  syntaxNote: document.getElementById('syntaxNote'),
  missionGoal: document.getElementById('missionGoal'),
  btnRevealHint: document.getElementById('btnRevealHint'),
  btnResetLevel: document.getElementById('btnResetLevel'),
  btnShowSolution: document.getElementById('btnShowSolution'),
  hintList: document.getElementById('hintList'),

  // Rules Editor
  rulesFilename: document.getElementById('rulesFilename'),
  ruleStatsPill: document.getElementById('ruleStatsPill'),
  snippetChips: document.getElementById('snippetChips'),
  rulesGutter: document.getElementById('rulesGutter'),
  rulesHighlight: document.getElementById('rulesHighlight'),
  rulesInput: document.getElementById('rulesInput'),
  diagBanner: document.getElementById('diagBanner'),

  // Sandbox Target Expression Card
  exprCard: document.getElementById('exprCard'),
  presetDesc: document.getElementById('presetDesc'),
  maxStepsInput: document.getElementById('maxStepsInput'),
  sampleChips: document.getElementById('sampleChips'),
  exprInput: document.getElementById('exprInput'),

  // Pipeline & VM Banner
  pipelineStages: document.getElementById('pipelineStages'),
  vmResultBanner: document.getElementById('vmResultBanner'),
  vmStatusTag: document.getElementById('vmStatusTag'),
  vmValueText: document.getElementById('vmValueText'),
  vmTypeTag: document.getElementById('vmTypeTag'),

  // Campaign Testcase Bar & Victory Banner
  testsCard: document.getElementById('testsCard'),
  testsSummaryPill: document.getElementById('testsSummaryPill'),
  testCaseStrip: document.getElementById('testCaseStrip'),
  activeTestExpr: document.getElementById('activeTestExpr'),
  testDetailRow: document.getElementById('testDetailRow'),
  testDetailBadge: document.getElementById('testDetailBadge'),
  testDetailReason: document.getElementById('testDetailReason'),
  victoryBanner: document.getElementById('victoryBanner'),
  victoryText: document.getElementById('victoryText'),
  victoryParTag: document.getElementById('victoryParTag'),
  btnVictoryNext: document.getElementById('btnVictoryNext'),

  // Stage & Microscope
  stageFocusBadge: document.getElementById('stageFocusBadge'),
  stageStepCaption: document.getElementById('stageStepCaption'),
  astLayoutSwitch: document.getElementById('astLayoutSwitch'),
  astFoldActions: document.getElementById('astFoldActions'),
  btnExpandAll: document.getElementById('btnExpandAll'),
  btnCollapseAll: document.getElementById('btnCollapseAll'),
  microscopeBar: document.getElementById('microscopeBar'),
  stageViewport: document.getElementById('stageViewport'),

  // Timeline
  btnFirst: document.getElementById('btnFirst'),
  btnPrev: document.getElementById('btnPrev'),
  btnPlayBottom: document.getElementById('btnPlayBottom'),
  btnNext: document.getElementById('btnNext'),
  btnLast: document.getElementById('btnLast'),
  stepCounter: document.getElementById('stepCounter'),
  timelineTrack: document.getElementById('timelineTrack'),

  // Level Directory Drawer Modal
  levelDrawerBackdrop: document.getElementById('levelDrawerBackdrop'),
  drawerProgressPill: document.getElementById('drawerProgressPill'),
  btnCloseLevelDrawer: document.getElementById('btnCloseLevelDrawer'),
  levelDrawerBody: document.getElementById('levelDrawerBody'),
};

// ============================================================================
// Utilities
// ============================================================================

function escapeHtml(str) {
  return String(str ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function formatInlineCode(str) {
  const escaped = escapeHtml(str ?? '');
  return escaped.replace(/`([^`]+)`/g, '<code class="inline-code">$1</code>');
}

function formatUs(us) {
  if (us === null || us === undefined || Number.isNaN(Number(us))) return '—';
  const n = Number(us);
  if (n >= 10000) return `${(n / 1000).toFixed(1)}ms`;
  if (n >= 1000) return `${(n / 1000).toFixed(2)}ms`;
  return `${Math.round(n)}µs`;
}

function normalizeVersion(v) {
  const s = String(v || '0.1.0').trim();
  return s.startsWith('v') ? s : `v${s}`;
}

function passClass(passName) {
  const name = String(passName || '').replace(/^@/, '').toLowerCase();
  if (name === 'syntax') return 'syntax';
  if (name === 'desugar') return 'desugar';
  if (name === 'lower') return 'lower';
  if (name === 'vm' || name === 'ir_vm') return 'vm';
  return 'custom';
}

function formatPassLabel(passName) {
  const name = String(passName || '');
  if (!name) return '@pass';
  if (name.startsWith('@') || name.toUpperCase() === 'IR VM') return name;
  return `@${name}`;
}

function typeTagClass(typeTag) {
  const t = String(typeTag || 'Unknown').toLowerCase();
  if (t === 'int') return 't-int';
  if (t === 'uint') return 't-uint';
  if (t === 'double' || t === 'float') return 't-double';
  if (t === 'bool') return 't-bool';
  if (t === 'str' || t === 'string') return 't-str';
  if (t === 'list' || t === 'tuple') return 't-coll';
  if (t === 'unknown' || !t) return 't-unk';
  return '';
}

function nodeKindClass(kind) {
  const k = String(kind || '').toLowerCase();
  if (k === 'apply') return 'kind-apply';
  if (k === 'letbind') return 'kind-letbind';
  if (k === 'var') return 'kind-var';
  if (k === 'int' || k === 'uint' || k === 'double' || k === 'bool' || k === 'str') return 'kind-lit';
  if (k === 'tuple' || k === 'list') return 'kind-collection';
  return 'kind-special';
}

function truncateText(text, maxLen = 34) {
  const s = String(text ?? '');
  return s.length > maxLen ? `${s.slice(0, maxLen - 1)}…` : s;
}

function countReduceRules(code) {
  const lines = String(code ?? '').split('\n');
  let count = 0;
  for (const rawLine of lines) {
    const commentIdx = rawLine.indexOf('//');
    const clean = commentIdx >= 0 ? rawLine.slice(0, commentIdx) : rawLine;
    // Match `reduce` declarations (excluding `reduce!`)
    const matches = clean.match(/(?<![A-Za-z0-9_])reduce(?![A-Za-z0-9_!])/g);
    if (matches) count += matches.length;
  }
  return count;
}

function formatLevelFilename(level) {
  if (!level) return 'level_01.rd';
  const num = String(level.id).padStart(2, '0');
  const slug = String(level.en || 'level')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '');
  return `L${num}_${slug || 'campaign'}.rd`;
}

function shortChapterTag(chapterStr) {
  const s = String(chapterStr || '').trim();
  const idx = s.indexOf('·');
  return idx > 0 ? s.slice(0, idx).trim() : s;
}

function getCurrentLevel() {
  return CAMPAIGN_LEVELS[state.levelIdx] || CAMPAIGN_LEVELS[0];
}

function getClearedCount() {
  return CAMPAIGN_LEVELS.reduce((acc, lvl) => acc + (state.save.cleared[lvl.id] ? 1 : 0), 0);
}

function pickDefaultSelection(report, activeTest = null) {
  if (!report) return null;
  const trace = Array.isArray(report.trace) ? report.trace : [];
  if (trace.length > 0) {
    if (activeTest?.expectBindingKind === 'injected') {
      const idx = trace.findIndex(
        (step) => Array.isArray(step.bindings) && step.bindings.some((b) => b.injected === true)
      );
      if (idx !== -1) return { kind: 'step', index: idx };
    } else if (activeTest?.expectBindingKind === 'lazy') {
      const idx = trace.findIndex(
        (step) => Array.isArray(step.bindings) && step.bindings.some((b) => b.lazy === true)
      );
      if (idx !== -1) return { kind: 'step', index: idx };
    }
    return { kind: 'step', index: 0 };
  }
  if (report.final_ast) return { kind: 'final' };
  if (Array.isArray(report.passes) && report.passes.length > 0) {
    return { kind: 'pass', passIndex: report.passes.length - 1 };
  }
  return null;
}

// ============================================================================
// Single-Pass Lexical Syntax Highlighter for REDUCE Rules
// ============================================================================

const KW_PRIMARY = new Set(['reduce', 'to']);
const KW_CONTROL = new Set(['where', 'let', 'in', 'as', 'otherwise']);
const META_FUNCS = new Set([
  'isInt', 'isUint', 'isDouble', 'isBool', 'isIter', 'isTuple', 'isList', 'isAtom',
  'Len', 'head', 'tail', 'concat', 'prec', 'assoc', 'left', 'right', 'nonassoc',
]);
const TYPE_TAGS = new Set([
  'Int', 'Uint', 'Double', 'Bool', 'Str', 'Tuple', 'List', 'RuleClosure', 'Unknown',
]);

function tokenizeReduceLine(line) {
  const tokens = [];
  const len = line.length;
  let i = 0;

  const isIdentStart = (ch) => /[A-Za-z_]/.test(ch);
  const isIdentCont = (ch) => /[A-Za-z0-9_]/.test(ch);

  while (i < len) {
    const ch = line[i];
    const next = i + 1 < len ? line[i + 1] : '';

    // Whitespace
    if (ch === ' ' || ch === '\t') {
      let j = i + 1;
      while (j < len && (line[j] === ' ' || line[j] === '\t')) j++;
      tokens.push({ type: null, text: line.slice(i, j) });
      i = j;
      continue;
    }

    // Line comment //
    if (ch === '/' && next === '/') {
      tokens.push({ type: 'comment', text: line.slice(i) });
      break;
    }

    // String literal "..."
    if (ch === '"') {
      let j = i + 1;
      while (j < len) {
        if (line[j] === '\\' && j + 1 < len) {
          j += 2;
        } else if (line[j] === '"') {
          j++;
          break;
        } else {
          j++;
        }
      }
      tokens.push({ type: 'str', text: line.slice(i, j) });
      i = j;
      continue;
    }

    // Pass directive @syntax / @desugar / @lower / @custom
    if (ch === '@' && isIdentStart(next)) {
      let j = i + 2;
      while (j < len && isIdentCont(line[j])) j++;
      tokens.push({ type: 'pass', text: line.slice(i, j) });
      i = j;
      continue;
    }

    // Lazy capture 'x
    if (ch === "'" && isIdentStart(next)) {
      let j = i + 2;
      while (j < len && isIdentCont(line[j])) j++;
      tokens.push({ type: 'lazy', text: line.slice(i, j) });
      i = j;
      continue;
    }

    // Injected context variable $t0 / $t1 / $name
    if (ch === '$' && isIdentStart(next)) {
      let j = i + 2;
      while (j < len && isIdentCont(line[j])) j++;
      tokens.push({ type: 'inject', text: line.slice(i, j) });
      i = j;
      continue;
    }

    // Extern hash symbol #split_head / #max
    if (ch === '#' && isIdentStart(next)) {
      let j = i + 2;
      while (j < len && isIdentCont(line[j])) j++;
      tokens.push({ type: 'hash', text: line.slice(i, j) });
      i = j;
      continue;
    }

    // Variadic *0 / *1
    if (ch === '*' && (next === '0' || next === '1')) {
      tokens.push({ type: 'variadic', text: line.slice(i, i + 2) });
      i += 2;
      continue;
    }

    // Syntax anchor [...] (distinguished from t[0] index access)
    if (ch === '[') {
      const prevCh = i > 0 ? line[i - 1] : '';
      const closeIdx = line.indexOf(']', i + 1);
      if (closeIdx !== -1) {
        const inner = line.slice(i + 1, closeIdx);
        const isIndexAccess = isIdentCont(prevCh) && /^\d+$/.test(inner.trim());
        if (!isIndexAccess) {
          tokens.push({ type: 'anchor', text: line.slice(i, closeIdx + 1) });
          i = closeIdx + 1;
          continue;
        }
      }
      tokens.push({ type: 'punct', text: '[' });
      i++;
      continue;
    }

    // Open overloading operator +=
    if (ch === '+' && next === '=') {
      tokens.push({ type: 'overload', text: '+=' });
      i += 2;
      continue;
    }

    // Multi-char operators
    const two = ch + next;
    if (
      two === '->' || two === '=>' || two === '++' || two === '&&' ||
      two === '||' || two === '==' || two === '!=' || two === '<=' || two === '>='
    ) {
      tokens.push({ type: 'op', text: two });
      i += 2;
      continue;
    }

    // Numbers: 3.14, 42u, 42
    if (/[0-9]/.test(ch)) {
      let j = i + 1;
      while (j < len && /[0-9]/.test(line[j])) j++;
      if (j < len && line[j] === '.' && j + 1 < len && /[0-9]/.test(line[j + 1])) {
        j++;
        while (j < len && /[0-9]/.test(line[j])) j++;
      } else if (j < len && (line[j] === 'u' || line[j] === 'U')) {
        j++;
      }
      tokens.push({ type: 'num', text: line.slice(i, j) });
      i = j;
      continue;
    }

    // Identifiers, keywords, reduce!, sym +=
    if (isIdentStart(ch)) {
      let j = i + 1;
      while (j < len && isIdentCont(line[j])) j++;
      // Check reduce!
      if (line.slice(i, j) === 'reduce' && j < len && line[j] === '!') {
        tokens.push({ type: 'kw', text: 'reduce!' });
        i = j + 1;
        continue;
      }
      const word = line.slice(i, j);
      // Lookahead for "<ident> +="
      let k = j;
      while (k < len && (line[k] === ' ' || line[k] === '\t')) k++;
      const followedByPlusEq = line.slice(k, k + 2) === '+=';

      let type = null;
      if (word === 'extern') type = 'extern';
      else if (followedByPlusEq) type = 'overload';
      else if (KW_PRIMARY.has(word)) type = 'kw';
      else if (KW_CONTROL.has(word)) type = 'kw2';
      else if (META_FUNCS.has(word)) type = 'meta';
      else if (TYPE_TAGS.has(word)) type = 'type';

      tokens.push({ type, text: word });
      i = j;
      continue;
    }

    // Single-char operators & punctuation
    if ('=<>+-*/!'.includes(ch)) {
      tokens.push({ type: 'op', text: ch });
      i++;
      continue;
    }
    if ('(){}[],:;'.includes(ch)) {
      tokens.push({ type: 'punct', text: ch });
      i++;
      continue;
    }

    tokens.push({ type: null, text: ch });
    i++;
  }

  return tokens;
}

function renderHighlightedLine(line) {
  if (!line.length) return '&nbsp;';
  const toks = tokenizeReduceLine(line);
  let out = '';
  for (const t of toks) {
    const safe = escapeHtml(t.text);
    out += t.type ? `<span class="tok-${t.type}">${safe}</span>` : safe;
  }
  return out;
}

// ============================================================================
// WASM Loader & Engine Invocation
// ============================================================================

async function loadWasmModule(bustCache = false) {
  state.wasmStatus = 'loading';
  state.wasmError = null;
  renderWasmStatus();

  try {
    const specifier = bustCache
      ? `./pkg/reduce_wasm.js?t=${Date.now()}`
      : './pkg/reduce_wasm.js';
    const mod = await import(specifier);
    if (typeof mod.default === 'function') {
      await mod.default();
    }
    if (typeof mod.run_reduce !== 'function') {
      throw new Error('WASM 模块缺少 run_reduce(rules, expr, maxSteps) 导出函数');
    }

    state.wasm = mod;
    state.wasmStatus = 'ready';
    if (typeof mod.version === 'function') {
      try {
        state.wasmVersion = normalizeVersion(mod.version());
      } catch {
        state.wasmVersion = 'v0.1.0';
      }
    } else {
      state.wasmVersion = 'v0.1.0';
    }
    renderWasmStatus();
    return true;
  } catch (err) {
    state.wasm = null;
    state.wasmStatus = 'missing';
    state.wasmError = err && err.message ? err.message : String(err);
    renderWasmStatus();
    return false;
  }
}

function renderWasmStatus() {
  const pill = dom.wasmPill;
  pill.classList.remove('is-loading', 'is-ready', 'is-missing');

  if (state.wasmStatus === 'loading') {
    pill.classList.add('is-loading');
    dom.wasmStatusText.textContent = '正在加载 Rust/WASM 内核…';
    dom.wasmTiming.hidden = true;
    dom.btnRetryWasm.hidden = true;
    return;
  }

  if (state.wasmStatus === 'missing') {
    pill.classList.add('is-missing');
    dom.wasmStatusText.textContent = 'WASM 未构建 / 请运行 scripts/build-wasm.ps1';
    pill.title = state.wasmError
      ? `WASM 加载失败: ${state.wasmError}`
      : '请运行 scripts/build-wasm.ps1 构建 web/playground/pkg/';
    dom.wasmTiming.hidden = true;
    dom.btnRetryWasm.hidden = false;
    return;
  }

  pill.classList.add('is-ready');
  dom.wasmStatusText.textContent = `Rust/WASM · ${state.wasmVersion}`;
  dom.btnRetryWasm.hidden = true;

  const stats = state.report?.stats;
  if (stats) {
    dom.wasmTiming.hidden = false;
    dom.wasmTiming.innerHTML = [
      `<span class="t-seg"><span class="t-lbl">parse</span><span class="t-val">${formatUs(stats.parse_us)}</span></span>`,
      `<span class="t-seg"><span class="t-lbl">rewrite</span><span class="t-val">${formatUs(stats.rewrite_us)}</span></span>`,
      `<span class="t-seg"><span class="t-lbl">vm</span><span class="t-val">${formatUs(stats.vm_us)}</span></span>`,
    ].join('');
    pill.title = `总耗时 ${formatUs(stats.total_us)} | Arena ${stats.arena_nodes ?? 0} 节点 | ${stats.total_steps ?? 0} 步`;
  } else {
    dom.wasmTiming.hidden = true;
    pill.title = `Rust/WASM 内核已就绪 (${state.wasmVersion})`;
  }
}

function invokeWasmRun(rulesSrc, exprSrc, maxSteps) {
  try {
    const raw = state.wasm.run_reduce(rulesSrc, exprSrc, maxSteps);
    return typeof raw === 'string' ? JSON.parse(raw) : raw;
  } catch (err) {
    return {
      ok: false,
      status: 'error',
      errors: [
        {
          stage: 'wasm',
          message: `WASM 执行异常: ${err && err.message ? err.message : String(err)}`,
          line: 1,
          col: 1,
        },
      ],
      passes: [],
      trace: [],
      final_pretty: '',
      final_ast: null,
      ir_result: null,
      rule_hits: {},
      stats: { total_steps: 0, arena_nodes: 0, parse_us: 0, rewrite_us: 0, vm_us: 0, total_us: 0 },
    };
  }
}

// ============================================================================
// Campaign Testcase Evaluator & Multi-Testcase Runner
// ============================================================================

function evaluateTestCase(report, tc) {
  if (!report) {
    return { pass: false, reason: '尚未运行测试' };
  }

  if (report.ok !== true) {
    const firstErr = Array.isArray(report.errors) ? report.errors[0] : null;
    if (firstErr) {
      const loc = firstErr.line ? ` L${firstErr.line}` : '';
      return {
        pass: false,
        reason: `编译错误 (${firstErr.stage || 'error'}${loc}): ${firstErr.message || '语法或规约错误'}`,
      };
    }
    return { pass: false, reason: `编译未通过 (${report.status || 'error'})` };
  }

  if (!report.ir_result || report.ir_result.ok !== true) {
    const vmErr = report.ir_result?.error || 'IR 虚拟机无法求值（可能存在未降级的自定义节点）';
    return { pass: false, reason: `IR 求值失败：${vmErr}` };
  }

  const actualVal = String(report.ir_result.value ?? '');
  const actualType = String(report.ir_result.type_tag ?? '');
  const expVal = tc.expectValue !== undefined && tc.expectValue !== null ? String(tc.expectValue) : null;
  const expType = tc.expectType ? String(tc.expectType) : null;

  if ((expVal !== null && actualVal !== expVal) || (expType && actualType !== expType)) {
    const expStr = expType ? `${expVal ?? '*'} : ${expType}` : String(expVal ?? '');
    const actStr = actualType ? `${actualVal} : ${actualType}` : actualVal;
    return { pass: false, reason: `期望 ${expStr}，实际 ${actStr}` };
  }

  const finalPretty = String(report.final_pretty ?? '');

  if (tc.expectIrContains) {
    const needles = Array.isArray(tc.expectIrContains) ? tc.expectIrContains : [tc.expectIrContains];
    for (const needle of needles) {
      if (needle && !finalPretty.includes(needle)) {
        return {
          pass: false,
          reason: `目标 IR 缺少预期节点 ${needle}（当前：${truncateText(finalPretty, 44)}）`,
        };
      }
    }
  }

  if (tc.expectIrNotContains) {
    const forbidden = Array.isArray(tc.expectIrNotContains) ? tc.expectIrNotContains : [tc.expectIrNotContains];
    for (const item of forbidden) {
      if (item && finalPretty.includes(item)) {
        return { pass: false, reason: `IR 仍包含未降级的 ${item}` };
      }
    }
  }

  if (tc.expectBindingKind === 'injected') {
    const hasInjected = (report.trace || []).some(
      (step) => Array.isArray(step.bindings) && step.bindings.some((b) => b.injected === true)
    );
    if (!hasInjected) {
      return { pass: false, reason: '未检测到后置上下文注入绑定 ($t0 / $t1)' };
    }
  } else if (tc.expectBindingKind === 'lazy') {
    const hasLazy = (report.trace || []).some(
      (step) => Array.isArray(step.bindings) && step.bindings.some((b) => b.lazy === true)
    );
    if (!hasLazy) {
      return { pass: false, reason: "未检测到惰性捕获 'x" };
    }
  }

  if (typeof tc.expectMinSteps === 'number' && tc.expectMinSteps > 0) {
    const totalSteps = Number(report.stats?.total_steps ?? (report.trace?.length || 0));
    if (totalSteps < tc.expectMinSteps) {
      return {
        pass: false,
        reason: `期望至少 ${tc.expectMinSteps} 步规约，实际仅 ${totalSteps} 步`,
      };
    }
  }

  return {
    pass: true,
    reason: `收敛为 ${actualVal}${actualType ? ` : ${actualType}` : ''}`,
  };
}

function runCompilation() {
  stopPlayback();

  if (state.wasmStatus !== 'ready' || !state.wasm) {
    state.report = null;
    state.selection = null;
    state.testResults = [];
    state.campaignRunSummary = null;
    renderAll();
    return;
  }

  if (state.mode === 'campaign') {
    runCampaignTests();
    return;
  }

  // Sandbox Mode: run single target expression
  const rulesSrc = dom.rulesInput.value;
  const exprSrc = dom.exprInput.value;
  const maxStepsRaw = parseInt(dom.maxStepsInput.value, 10);
  const maxSteps = Number.isFinite(maxStepsRaw) && maxStepsRaw > 0 ? maxStepsRaw : 512;

  const report = invokeWasmRun(rulesSrc, exprSrc, maxSteps);
  state.report = report;
  state.collapsedNodes.clear();
  state.selection = pickDefaultSelection(report);

  renderAll();
  syncActiveRuleLineScroll();
}

function runCampaignTests() {
  const level = getCurrentLevel();
  if (!level) return;

  const rulesSrc = dom.rulesInput.value;
  if (rulesSrc !== level.starterRules) {
    state.save.code[level.id] = rulesSrc;
  } else {
    delete state.save.code[level.id];
  }
  persistCampaignSave();

  const maxSteps = 1024;
  const tests = Array.isArray(level.tests) ? level.tests : [];
  let passCount = 0;
  let totalUs = 0;
  let firstFailIdx = -1;

  const results = tests.map((tc, idx) => {
    const report = invokeWasmRun(rulesSrc, tc.expr, maxSteps);
    const evalRes = evaluateTestCase(report, tc);
    totalUs += Number(report?.stats?.total_us || 0);
    if (evalRes.pass) {
      passCount++;
    } else if (firstFailIdx === -1) {
      firstFailIdx = idx;
    }
    return { test: tc, report, eval: evalRes };
  });

  const allPass = tests.length > 0 && passCount === tests.length;
  const ruleCount = countReduceRules(rulesSrc);
  const primarySteps = Number(results[0]?.report?.stats?.total_steps ?? 0);

  state.testResults = results;
  state.campaignRunSummary = {
    allPass,
    passCount,
    totalCount: tests.length,
    totalUs,
    ruleCount,
    primarySteps,
  };

  // Default active test case: first failing test, or test 0 if all pass
  state.activeTestIdx = firstFailIdx !== -1 ? firstFailIdx : 0;
  const activeEntry = results[state.activeTestIdx];
  state.report = activeEntry ? activeEntry.report : null;
  state.collapsedNodes.clear();
  state.selection = pickDefaultSelection(state.report, activeEntry?.test);

  if (allPass) {
    const prev = state.save.cleared[level.id];
    state.save.cleared[level.id] = {
      bestRules: prev ? Math.min(prev.bestRules, ruleCount) : ruleCount,
      bestSteps: prev ? Math.min(prev.bestSteps, primarySteps) : primarySteps,
      totalUs: Math.round(totalUs),
    };
    persistCampaignSave();
  }

  renderAll();
  syncActiveRuleLineScroll();
}

function selectTestCase(idx) {
  if (state.mode !== 'campaign' || !state.testResults.length) return;
  stopPlayback();
  const clamped = Math.max(0, Math.min(state.testResults.length - 1, idx));
  state.activeTestIdx = clamped;
  const entry = state.testResults[clamped];
  state.report = entry ? entry.report : null;
  state.collapsedNodes.clear();
  state.selection = pickDefaultSelection(state.report, entry?.test);
  renderAll();
  syncActiveRuleLineScroll();
}

// ============================================================================
// Mode Switching & Campaign Level Navigation
// ============================================================================

function syncModeChrome() {
  const isCampaign = state.mode === 'campaign';

  dom.tabCampaign.classList.toggle('active', isCampaign);
  dom.tabCampaign.setAttribute('aria-selected', String(isCampaign));
  dom.tabSandbox.classList.toggle('active', !isCampaign);
  dom.tabSandbox.setAttribute('aria-selected', String(!isCampaign));

  dom.campaignSubbar.hidden = !isCampaign;
  dom.sandboxSubbar.hidden = isCampaign;
  dom.missionCard.hidden = !isCampaign;
  dom.exprCard.hidden = isCampaign;
  dom.testsCard.hidden = !isCampaign;

  dom.labelRunBtn.textContent = isCampaign ? '运行测试' : '运行编译';
  dom.btnReset.title = isCampaign
    ? '恢复本关初始模板代码'
    : '恢复当前范例的默认规则与表达式';
}

function setMode(nextMode, autoRun = true) {
  if (nextMode !== 'campaign' && nextMode !== 'sandbox') return;
  stopPlayback();

  if (state.mode === 'sandbox' && nextMode === 'campaign') {
    state.sandboxDraft = {
      rules: dom.rulesInput.value,
      expr: dom.exprInput.value,
    };
  } else if (state.mode === 'campaign' && nextMode === 'sandbox') {
    const level = getCurrentLevel();
    if (level) {
      state.save.code[level.id] = dom.rulesInput.value;
      persistCampaignSave();
    }
  }

  state.mode = nextMode;
  syncModeChrome();

  if (nextMode === 'campaign') {
    loadCampaignLevel(state.levelIdx, autoRun);
  } else {
    if (state.sandboxDraft) {
      dom.rulesInput.value = state.sandboxDraft.rules;
      dom.exprInput.value = state.sandboxDraft.expr;
      renderPresets();
      renderSamples();
      renderRulesEditor();
      if (autoRun && state.wasmStatus === 'ready') {
        runCompilation();
      } else {
        state.report = null;
        state.selection = null;
        renderAll();
      }
    } else {
      selectPreset(state.presetId, autoRun);
    }
  }
}

function loadCampaignLevel(idx, autoRun = true) {
  if (!CAMPAIGN_LEVELS.length) return;
  stopPlayback();

  // Persist current level code before switching if already in campaign
  if (state.mode === 'campaign' && dom.rulesInput.value && state.testResults.length > 0) {
    const prevLvl = getCurrentLevel();
    if (prevLvl && prevLvl.id !== CAMPAIGN_LEVELS[idx]?.id) {
      state.save.code[prevLvl.id] = dom.rulesInput.value;
    }
  }

  state.mode = 'campaign';
  state.levelIdx = Math.max(0, Math.min(CAMPAIGN_LEVELS.length - 1, idx));
  const level = getCurrentLevel();
  state.save.currentLevelId = level.id;
  persistCampaignSave();

  state.hintsRevealed = 0;
  state.testResults = [];
  state.activeTestIdx = 0;
  state.campaignRunSummary = null;
  state.report = null;
  state.selection = null;
  state.collapsedNodes.clear();

  syncModeChrome();

  const savedCode = state.save.code[level.id];
  dom.rulesInput.value = typeof savedCode === 'string' ? savedCode : level.starterRules;
  dom.rulesInput.scrollTop = 0;
  dom.rulesInput.scrollLeft = 0;

  if (autoRun && state.wasmStatus === 'ready') {
    runCampaignTests();
  } else {
    renderAll();
  }
}

function resetCurrentLevel() {
  const level = getCurrentLevel();
  if (!level) return;
  stopPlayback();
  delete state.save.code[level.id];
  persistCampaignSave();
  dom.rulesInput.value = level.starterRules;
  dom.rulesInput.scrollTop = 0;
  dom.rulesInput.scrollLeft = 0;
  if (state.wasmStatus === 'ready') {
    runCampaignTests();
  } else {
    renderAll();
  }
}

function applyLevelSolution() {
  const level = getCurrentLevel();
  if (!level) return;
  stopPlayback();
  dom.rulesInput.value = level.solutionRules;
  state.save.code[level.id] = level.solutionRules;
  persistCampaignSave();
  dom.rulesInput.scrollTop = 0;
  dom.rulesInput.scrollLeft = 0;
  if (state.wasmStatus === 'ready') {
    runCampaignTests();
  } else {
    renderAll();
  }
}

// ============================================================================
// Campaign UI Rendering (Subbar, Mission Card, Testcases, Level Drawer)
// ============================================================================

function renderCampaignNav() {
  const total = CAMPAIGN_LEVELS.length;
  const clearedCount = getClearedCount();

  dom.campaignProgressPill.textContent = `${clearedCount}/${total}`;
  dom.campaignProgressPill.classList.toggle('is-complete', total > 0 && clearedCount === total);

  dom.btnPrevLevel.disabled = state.levelIdx <= 0;
  dom.btnNextLevel.disabled = state.levelIdx >= total - 1;

  const parts = [];
  let prevChapter = null;

  CAMPAIGN_LEVELS.forEach((lvl, idx) => {
    if (prevChapter !== null && lvl.chapter !== prevChapter) {
      parts.push('<span class="lvl-ch-sep" aria-hidden="true"></span>');
    }
    prevChapter = lvl.chapter;

    const isActive = state.mode === 'campaign' && idx === state.levelIdx;
    const isCleared = Boolean(state.save.cleared[lvl.id]);
    const cls = ['lvl-pill'];
    if (isActive) cls.push('active');
    if (isCleared) cls.push('is-cleared');

    const tip = `${lvl.chapter} · L${lvl.id} ${lvl.title} (${lvl.en})${isCleared ? ' ✓ 已通关' : ''}`;
    const chkHtml = isCleared ? '<span class="lvl-chk" aria-hidden="true">✓</span>' : '';

    parts.push(
      `<button type="button" class="${cls.join(' ')}" data-level-idx="${idx}" role="tab" aria-selected="${isActive}" title="${escapeHtml(tip)}">` +
        `<span>L${lvl.id}</span>${chkHtml}` +
      `</button>`
    );
  });

  dom.levelStrip.innerHTML = parts.join('');
}

function renderMissionCard() {
  if (state.mode !== 'campaign') return;
  const level = getCurrentLevel();
  if (!level) return;

  const isCleared = Boolean(state.save.cleared[level.id]);
  const collapsed = Boolean(state.save.collapsedTutorial);

  dom.missionChapter.textContent = shortChapterTag(level.chapter);
  dom.missionChapter.title = level.chapter || '';
  dom.missionTitle.textContent = `L${level.id} · ${level.title}`;
  dom.missionTitle.title = `${level.chapter} · L${level.id} ${level.title} (${level.en || ''})`;
  dom.missionEn.textContent = level.en || '';

  dom.missionClearedBadge.hidden = !isCleared;
  dom.missionParPill.textContent = `目标 ≤${level.parRules} 规则`;
  dom.missionParPill.title = `参考目标：≤${level.parRules} 条规则，主用例 ≤${level.parSteps} 步`;

  dom.btnToggleTutorial.textContent = collapsed ? '展开教程 ▾' : '收起教程 ▴';
  dom.btnToggleTutorial.setAttribute('aria-expanded', String(!collapsed));
  dom.missionBody.hidden = collapsed;
  dom.missionFooter.hidden = collapsed;

  // ✨ 本关新语法 card
  const syn = level.syntax;
  if (syn) {
    dom.syntaxSpotlight.hidden = false;
    dom.syntaxSym.textContent = syn.sym || '';
    dom.syntaxTitle.textContent = syn.title || '';
    dom.syntaxDesc.innerHTML = formatInlineCode(syn.desc || '');
    dom.syntaxExIn.textContent = syn.exampleIn || '';
    dom.syntaxExOut.textContent = syn.exampleOut || '';
    if (syn.note) {
      dom.syntaxNote.hidden = false;
      dom.syntaxNote.innerHTML = `💡 ${formatInlineCode(syn.note)}`;
    } else {
      dom.syntaxNote.hidden = true;
      dom.syntaxNote.innerHTML = '';
    }
  } else {
    dom.syntaxSpotlight.hidden = true;
  }

  // Goal
  dom.missionGoal.innerHTML = formatInlineCode(level.goal || '');

  // Hints
  const hints = Array.isArray(level.hints) ? level.hints : [];
  const totalHints = hints.length;
  const revealed = Math.min(state.hintsRevealed, totalHints);
  dom.btnRevealHint.disabled = revealed >= totalHints;
  dom.btnRevealHint.textContent =
    revealed >= totalHints
      ? `💡 提示已全开 (${totalHints}/${totalHints})`
      : `💡 提示 (${revealed}/${totalHints})`;

  if (revealed > 0) {
    dom.hintList.hidden = false;
    dom.hintList.innerHTML = hints
      .slice(0, revealed)
      .map((h, i) => `<div class="hint-item"><strong>提示 ${i + 1}：</strong>${formatInlineCode(h)}</div>`)
      .join('');
  } else {
    dom.hintList.hidden = true;
    dom.hintList.innerHTML = '';
  }
}

function renderTestCasesBar() {
  if (state.mode !== 'campaign') return;
  const level = getCurrentLevel();
  if (!level) return;

  const tests = Array.isArray(level.tests) ? level.tests : [];
  const results = state.testResults;
  const summary = state.campaignRunSummary;

  // Summary badge
  dom.testsSummaryPill.classList.remove('is-all-pass', 'is-partial', 'is-fail');
  if (summary && summary.totalCount > 0) {
    dom.testsSummaryPill.textContent = `${summary.passCount}/${summary.totalCount} 通过`;
    if (summary.allPass) dom.testsSummaryPill.classList.add('is-all-pass');
    else if (summary.passCount > 0) dom.testsSummaryPill.classList.add('is-partial');
    else dom.testsSummaryPill.classList.add('is-fail');
  } else {
    dom.testsSummaryPill.textContent = `0/${tests.length}`;
  }

  // Testcase chips
  dom.testCaseStrip.innerHTML = tests
    .map((tc, idx) => {
      const entry = results[idx];
      const isActive = idx === state.activeTestIdx;
      const cls = ['tc-chip'];
      let mark = '○';
      let tipReason = '等待运行';

      if (entry) {
        if (entry.eval.pass) {
          cls.push('pass');
          mark = '✓';
        } else {
          cls.push('fail');
          mark = '✗';
        }
        tipReason = entry.eval.reason;
      }
      if (isActive) cls.push('active');

      const expLabel = tc.expectType ? `${tc.expectValue} : ${tc.expectType}` : tc.expectValue;
      const tip = `用例 #${idx + 1} · ${tc.label}\n表达式: ${tc.expr}\n期望: ${expLabel}\n状态: ${tipReason}`;

      return (
        `<button type="button" class="${cls.join(' ')}" data-tc-idx="${idx}" role="tab" aria-selected="${isActive}" title="${escapeHtml(tip)}">` +
          `<span class="tc-mark">${mark}</span>` +
          `<span>#${idx + 1} ${escapeHtml(tc.label || '测试')}</span>` +
        `</button>`
      );
    })
    .join('');

  // Active test expression pill
  const activeTc = tests[state.activeTestIdx] || tests[0];
  if (activeTc) {
    dom.activeTestExpr.hidden = false;
    dom.activeTestExpr.textContent = activeTc.expr;
    dom.activeTestExpr.title = `当前载入 AST 剧场的测试用例：${activeTc.expr}`;
  } else {
    dom.activeTestExpr.hidden = true;
  }

  // Victory banner vs failure/status detail row
  if (summary && summary.allPass) {
    dom.testDetailRow.hidden = true;
    dom.victoryBanner.hidden = false;

    dom.victoryText.textContent =
      `本关通过！全部 ${summary.passCount}/${summary.totalCount} 用例收敛 · 耗时 ${formatUs(summary.totalUs)}`;

    if (summary.ruleCount <= level.parRules) {
      dom.victoryParTag.hidden = false;
      dom.victoryParTag.textContent = `★ 精简达标 (${summary.ruleCount}≤${level.parRules} 规则)`;
    } else {
      dom.victoryParTag.hidden = false;
      dom.victoryParTag.textContent = `${summary.ruleCount} 规则 (目标 ≤${level.parRules})`;
    }

    const isLastLevel = state.levelIdx >= CAMPAIGN_LEVELS.length - 1;
    dom.btnVictoryNext.textContent = isLastLevel
      ? '🎓 恭喜毕业！去沙盒自由创造 →'
      : '下一关 →';
  } else {
    dom.victoryBanner.hidden = true;
    const activeEntry = results[state.activeTestIdx];
    if (activeEntry) {
      dom.testDetailRow.hidden = false;
      dom.testDetailRow.classList.toggle('is-fail', !activeEntry.eval.pass);
      dom.testDetailRow.classList.toggle('is-pass', activeEntry.eval.pass);
      dom.testDetailBadge.textContent = activeEntry.eval.pass
        ? `✓ 用例 #${state.activeTestIdx + 1} 通过`
        : `✗ 用例 #${state.activeTestIdx + 1} 未通过`;
      dom.testDetailReason.textContent = activeEntry.eval.reason;
      dom.testDetailReason.title = `${activeEntry.eval.reason} (${activeEntry.test.expr})`;
    } else {
      dom.testDetailRow.hidden = true;
    }
  }
}

function openLevelDrawer() {
  renderLevelDrawer();
  dom.levelDrawerBackdrop.hidden = false;
}

function closeLevelDrawer() {
  dom.levelDrawerBackdrop.hidden = true;
}

function renderLevelDrawer() {
  const total = CAMPAIGN_LEVELS.length;
  const clearedCount = getClearedCount();
  dom.drawerProgressPill.textContent = `已通关 ${clearedCount} / ${total}`;

  const chapters = new Map();
  CAMPAIGN_LEVELS.forEach((lvl, idx) => {
    const key = lvl.chapter || '关卡';
    if (!chapters.has(key)) chapters.set(key, []);
    chapters.get(key).push({ lvl, idx });
  });

  const blocks = [];
  for (const [chapterName, items] of chapters.entries()) {
    const chCleared = items.filter(({ lvl }) => Boolean(state.save.cleared[lvl.id])).length;
    const tiles = items
      .map(({ lvl, idx }) => {
        const rec = state.save.cleared[lvl.id];
        const isCurrent = state.mode === 'campaign' && idx === state.levelIdx;
        const cls = ['drawer-level-tile'];
        if (isCurrent) cls.push('is-current');
        if (rec) cls.push('is-cleared');

        const statusHtml = rec
          ? `<span class="dt-chk">✓ ${rec.bestRules}规则</span>`
          : '<span class="dt-todo">未通关</span>';

        return (
          `<button type="button" class="${cls.join(' ')}" data-drawer-level-idx="${idx}">` +
            `<div class="drawer-tile-top">` +
              `<span>L${String(lvl.id).padStart(2, '0')} · ${escapeHtml(lvl.en || '')}</span>` +
              statusHtml +
            `</div>` +
            `<strong>${escapeHtml(lvl.title)}</strong>` +
            `<div class="drawer-tile-syn" title="${escapeHtml(lvl.syntax?.sym || '')}">${escapeHtml(lvl.syntax?.sym || '')}</div>` +
            `<div class="drawer-tile-meta">目标 ≤${lvl.parRules} 规则 · ${(lvl.tests || []).length} 个用例</div>` +
          `</button>`
        );
      })
      .join('');

    blocks.push(
      `<div class="drawer-chapter-block">` +
        `<div class="drawer-chapter-heading">${escapeHtml(chapterName)}<span>${chCleared}/${items.length} 已通关</span></div>` +
        `<div class="drawer-level-grid">${tiles}</div>` +
      `</div>`
    );
  }

  dom.levelDrawerBody.innerHTML = blocks.join('');
}

// ============================================================================
// Rules Editor & Gutter Rendering
// ============================================================================

function getActiveRuleLine() {
  const step = getSelectedTraceEvent();
  return step && step.rule_line ? Number(step.rule_line) : null;
}

function getErrorLineMap() {
  const map = new Map();
  const errs = state.report?.errors || [];
  for (const e of errs) {
    if (e.line && e.line > 0 && (e.stage === 'rules' || e.stage === 'rewrite' || !e.stage)) {
      map.set(Number(e.line), e.message);
    }
  }
  return map;
}

function renderRulesEditor() {
  const code = dom.rulesInput.value;
  const lines = code.split('\n');
  const activeLine = getActiveRuleLine();
  const ruleHits = state.report?.rule_hits || {};
  const errLines = getErrorLineMap();

  if (state.mode === 'campaign') {
    const level = getCurrentLevel();
    dom.rulesFilename.textContent = formatLevelFilename(level);
    const ruleCount = countReduceRules(code);
    dom.ruleStatsPill.textContent = `${ruleCount} 规则 · ${lines.length} 行`;
  } else {
    const preset = getCurrentPreset();
    dom.rulesFilename.textContent = preset.filename;
    dom.ruleStatsPill.textContent = `${lines.length} 行`;
  }

  const gutterParts = [];
  const codeParts = [];

  for (let idx = 0; idx < lines.length; idx++) {
    const lineNum = idx + 1;
    const hits = Number(ruleHits[String(lineNum)] || 0);
    const isActive = activeLine === lineNum;
    const hasErr = errLines.has(lineNum);

    const gClasses = ['gutter-line'];
    if (hits > 0) gClasses.push('has-hits');
    if (isActive) gClasses.push('active-fire');
    if (hasErr) gClasses.push('has-error');

    const titleAttr = hasErr
      ? ` title="${escapeHtml(errLines.get(lineNum))}"`
      : hits > 0
        ? ` title="第 ${lineNum} 行规则命中 ${hits} 次，点击跳转到该规则触发步骤"`
        : '';

    const hitHtml = hits > 0 ? `<span class="hit-badge">×${hits}</span>` : '';
    gutterParts.push(
      `<div class="${gClasses.join(' ')}" data-line="${lineNum}"${titleAttr}><span class="g-num">${lineNum}</span>${hitHtml}</div>`
    );

    const hlClasses = ['hl-line'];
    if (isActive) hlClasses.push('active-fire');
    if (hasErr) hlClasses.push('has-error');

    codeParts.push(`<span class="${hlClasses.join(' ')}">${renderHighlightedLine(lines[idx])}</span>`);
  }

  dom.rulesGutter.innerHTML = gutterParts.join('');
  dom.rulesHighlight.innerHTML = codeParts.join('');
  syncEditorScroll();
}

function syncEditorScroll() {
  dom.rulesHighlight.scrollTop = dom.rulesInput.scrollTop;
  dom.rulesHighlight.scrollLeft = dom.rulesInput.scrollLeft;
  dom.rulesGutter.scrollTop = dom.rulesInput.scrollTop;
}

function scrollRulesToLine(lineNum) {
  if (!lineNum || lineNum < 1) return;
  const lh = 22;
  const targetY = (lineNum - 1) * lh;
  const viewH = dom.rulesInput.clientHeight;
  const currTop = dom.rulesInput.scrollTop;
  if (targetY < currTop + lh || targetY > currTop + viewH - lh * 2) {
    dom.rulesInput.scrollTop = Math.max(0, targetY - Math.floor(viewH * 0.35));
    syncEditorScroll();
  }
}

function syncActiveRuleLineScroll() {
  const line = getActiveRuleLine();
  if (line) scrollRulesToLine(line);
}

function renderDiagnostics() {
  const errors = state.report?.errors || [];
  if (!errors.length) {
    dom.diagBanner.hidden = true;
    dom.diagBanner.innerHTML = '';
    return;
  }

  dom.diagBanner.hidden = false;
  dom.diagBanner.innerHTML = errors
    .map((e) => {
      const stage = escapeHtml(e.stage || 'error');
      const loc = e.line ? `L${e.line}${e.col ? `:${e.col}` : ''}` : '';
      const lineAttr = e.line ? ` data-jump-line="${Number(e.line)}"` : '';
      return `<div class="diag-item"${lineAttr}>` +
        `<span class="diag-stage">${stage}</span>` +
        (loc ? `<span class="diag-loc">${escapeHtml(loc)}</span>` : '') +
        `<span>${escapeHtml(e.message || '未知编译错误')}</span>` +
      `</div>`;
    })
    .join('');
}

// ============================================================================
// Sandbox Presets & Samples
// ============================================================================

function getCurrentPreset() {
  return PRESETS.find((p) => p.id === state.presetId) || PRESETS[0];
}

function renderPresets() {
  dom.presetStrip.innerHTML = PRESETS.map((p) => {
    const active = p.id === state.presetId ? ' active' : '';
    const titleText = p.label.replace(/^\d+\s*/, '');
    return `<button type="button" class="preset-btn${active}" data-preset="${escapeHtml(p.id)}" role="tab" aria-selected="${p.id === state.presetId}" title="${escapeHtml(p.desc)}">` +
      `<span class="p-idx">${escapeHtml(p.index)}</span>` +
      `<span>${escapeHtml(titleText)}</span>` +
    `</button>`;
  }).join('');
}

function renderSamples() {
  if (state.mode !== 'sandbox') return;
  const preset = getCurrentPreset();
  const currExpr = dom.exprInput.value.trim();
  dom.rulesFilename.textContent = preset.filename;
  dom.presetDesc.textContent = preset.desc;

  dom.sampleChips.innerHTML = preset.samples
    .map((sample) => {
      const active = sample.trim() === currExpr ? ' active' : '';
      return `<button type="button" class="sample-chip${active}" data-sample="${escapeHtml(sample)}" title="${escapeHtml(sample)}">${escapeHtml(sample)}</button>`;
    })
    .join('');
}

function selectPreset(presetId, autoRun = true) {
  stopPlayback();
  const preset = PRESETS.find((p) => p.id === presetId) || PRESETS[0];
  state.presetId = preset.id;
  state.sandboxDraft = { rules: preset.rules, expr: preset.defaultExpr };
  dom.rulesInput.value = preset.rules;
  dom.exprInput.value = preset.defaultExpr;
  dom.rulesInput.scrollTop = 0;
  dom.rulesInput.scrollLeft = 0;
  renderPresets();
  renderSamples();
  renderRulesEditor();
  if (autoRun && state.wasmStatus === 'ready') {
    runCompilation();
  } else {
    state.report = null;
    state.selection = null;
    renderAll();
  }
}

// ============================================================================
// Pass Pipeline & IR VM Result Banner
// ============================================================================

function getSelectedTraceEvent() {
  if (!state.report || !Array.isArray(state.report.trace)) return null;
  if (state.selection?.kind === 'step') {
    return state.report.trace[state.selection.index] || null;
  }
  return null;
}

function getActivePassName() {
  if (!state.selection) return null;
  if (state.selection.kind === 'final') return '__vm__';
  if (state.selection.kind === 'step') {
    const ev = getSelectedTraceEvent();
    return ev ? ev.pass : null;
  }
  if (state.selection.kind === 'pass') {
    const p = state.report?.passes?.[state.selection.passIndex];
    return p ? p.name : null;
  }
  return null;
}

function renderPipelineAndVm() {
  const report = state.report;
  const activePass = getActivePassName();

  // Topbar meta stats
  if (report?.stats) {
    dom.metaSteps.innerHTML = `步骤 <strong>${report.stats.total_steps ?? 0}</strong>`;
    dom.metaNodes.innerHTML = `Arena <strong>${report.stats.arena_nodes ?? 0} 节点</strong>`;
    dom.metaTotalTime.innerHTML = `耗时 <strong>${formatUs(report.stats.total_us)}</strong>`;
  } else {
    dom.metaSteps.innerHTML = '步骤 <strong>—</strong>';
    dom.metaNodes.innerHTML = 'Arena <strong>—</strong>';
    dom.metaTotalTime.innerHTML = '耗时 <strong>—</strong>';
  }

  // Pass Pipeline Chips
  const passes =
    report && Array.isArray(report.passes) && report.passes.length > 0
      ? report.passes
      : [
          { name: 'syntax', steps: null, duration_us: null },
          { name: 'desugar', steps: null, duration_us: null },
          { name: 'lower', steps: null, duration_us: null },
        ];

  const chips = [];
  passes.forEach((p, idx) => {
    const cls = passClass(p.name);
    const isActive = activePass === p.name ? ' active' : '';
    const meta =
      p.steps !== null && p.steps !== undefined
        ? `${p.steps}步 · ${formatUs(p.duration_us)}`
        : '—';
    chips.push(
      `<button type="button" class="pipe-chip p-${cls}${isActive}" data-pass-idx="${idx}" data-pass-name="${escapeHtml(p.name)}" role="tab" aria-selected="${activePass === p.name}">` +
        `<span class="pipe-name">${escapeHtml(formatPassLabel(p.name))}</span>` +
        `<span class="pipe-meta">${escapeHtml(meta)}</span>` +
      `</button>`
    );
    chips.push('<span class="pipe-arrow" aria-hidden="true">→</span>');
  });

  const vmMeta = report?.stats ? formatUs(report.stats.vm_us) : '—';
  const vmActive = activePass === '__vm__' ? ' active' : '';
  chips.push(
    `<button type="button" class="pipe-chip p-vm${vmActive}" data-pass-vm="1" role="tab" aria-selected="${activePass === '__vm__'}">` +
      `<span class="pipe-name">IR VM</span>` +
      `<span class="pipe-meta">${escapeHtml(vmMeta)}</span>` +
    `</button>`
  );

  dom.pipelineStages.innerHTML = chips.join('');

  // IR VM Result Banner
  dom.vmResultBanner.classList.remove('is-idle', 'is-ok', 'is-err');
  if (!report) {
    dom.vmResultBanner.classList.add('is-idle');
    dom.vmStatusTag.textContent = state.wasmStatus === 'missing' ? '未构建' : '待运行';
    dom.vmValueText.textContent = '—';
    dom.vmTypeTag.hidden = true;
    return;
  }

  const ir = report.ir_result;
  if (ir && ir.ok) {
    dom.vmResultBanner.classList.add('is-ok');
    dom.vmStatusTag.textContent = report.status === 'converged' ? '已收敛' : (report.status || 'OK');
    dom.vmValueText.textContent = ir.value ?? '()';
    if (ir.type_tag) {
      dom.vmTypeTag.hidden = false;
      dom.vmTypeTag.className = `type-pill ${typeTagClass(ir.type_tag)}`;
      dom.vmTypeTag.textContent = `: ${ir.type_tag}`;
    } else {
      dom.vmTypeTag.hidden = true;
    }
  } else if (ir && !ir.ok) {
    dom.vmResultBanner.classList.add('is-err');
    dom.vmStatusTag.textContent = 'VM 错误';
    dom.vmValueText.textContent = ir.error || '求值失败';
    dom.vmTypeTag.hidden = true;
  } else if (!report.ok) {
    dom.vmResultBanner.classList.add('is-err');
    dom.vmStatusTag.textContent = '编译失败';
    dom.vmValueText.textContent = report.errors?.[0]?.message || '存在错误';
    dom.vmTypeTag.hidden = true;
  } else {
    dom.vmResultBanner.classList.add('is-idle');
    dom.vmStatusTag.textContent = report.status || '完成';
    dom.vmValueText.textContent = report.final_pretty || '—';
    dom.vmTypeTag.hidden = true;
  }
}

// ============================================================================
// Microscope Bar
// ============================================================================

function renderMicroscope() {
  const report = state.report;
  const sel = state.selection;

  if (!report || !sel) {
    dom.microscopeBar.innerHTML =
      '<div class="micro-empty">点击「运行测试 / 运行编译」或在时间轴中选中任意步骤，实时透视规则命中、where 守卫与绑定环境。</div>';
    return;
  }

  if (sel.kind === 'step') {
    const ev = report.trace?.[sel.index];
    if (!ev) return;

    const parts = [];
    // Rule name + line button
    parts.push(
      `<button type="button" class="micro-rule-chip" data-jump-line="${Number(ev.rule_line || 0)}" title="点击在左侧编辑器中定位到该规则行">` +
        `<span>RULE</span>` +
        `<span class="r-name">${escapeHtml(ev.rule_name || 'anonymous')}</span>` +
        (ev.rule_line ? `<span class="r-line">L${Number(ev.rule_line)}</span>` : '') +
      `</button>`
    );

    // Guard evaluation
    if (ev.guard_eval) {
      const isFalse = /=>\s*false\b/i.test(ev.guard_eval);
      parts.push(
        `<span class="micro-guard-chip${isFalse ? ' is-false' : ''}">` +
          `<span class="g-kw">where</span>` +
          `<span>${escapeHtml(ev.guard_eval)}</span>` +
        `</span>`
      );
    }

    // Bindings
    const bindings = Array.isArray(ev.bindings) ? ev.bindings : [];
    if (bindings.length > 0) {
      parts.push('<span class="micro-sep" aria-hidden="true"></span>');
      const chips = bindings.map((b) => {
        const cls = ['bind-chip'];
        let prefix = '';
        let tagHtml = '';
        const rawName = String(b.name || '');

        if (b.injected) {
          cls.push('is-injected');
          prefix = rawName.startsWith('$') ? '' : '$';
          tagHtml = '<em class="b-tag">INJECT</em>';
        } else if (b.lazy) {
          cls.push('is-lazy');
          prefix = rawName.startsWith("'") ? '' : "'";
          tagHtml = '<em class="b-tag">LAZY</em>';
        }

        return (
          `<span class="${cls.join(' ')}" title="${b.injected ? '后置上下文注入绑定' : b.lazy ? '惰性捕获未规约 AST 子树' : '常规模式绑定'}">` +
            tagHtml +
            `<span>${escapeHtml(prefix + rawName)}</span>` +
            `<span>=</span>` +
            `<strong>${escapeHtml(b.value ?? '')}</strong>` +
          `</span>`
        );
      });
      parts.push(`<div class="micro-bindings">${chips.join('')}</div>`);
    } else {
      parts.push('<span class="micro-empty">（无模式变量绑定）</span>');
    }

    dom.microscopeBar.innerHTML = parts.join('');
    return;
  }

  if (sel.kind === 'pass') {
    const p = report.passes?.[sel.passIndex];
    if (!p) return;
    dom.microscopeBar.innerHTML =
      `<span class="pass-badge pass-${passClass(p.name)}">${escapeHtml(formatPassLabel(p.name))} 快照</span>` +
      `<span class="micro-empty">本阶段执行 ${Number(p.steps || 0)} 步，耗时 ${formatUs(p.duration_us)} · 输出: <code>${escapeHtml(truncateText(p.output_pretty, 72))}</code></span>`;
    return;
  }

  if (sel.kind === 'final') {
    const ir = report.ir_result;
    const irDesc = ir?.ok
      ? `IR VM 求值结果 <strong>${escapeHtml(ir.value)}</strong>${ir.type_tag ? ` : ${escapeHtml(ir.type_tag)}` : ''}`
      : ir?.error
        ? `IR VM 错误: ${escapeHtml(ir.error)}`
        : '最终收敛 AST';
    dom.microscopeBar.innerHTML =
      `<span class="pass-badge pass-vm">Final Lowered IR</span>` +
      `<span class="micro-empty">${irDesc} · <code>${escapeHtml(truncateText(report.final_pretty, 72))}</code></span>`;
  }
}

// ============================================================================
// Interactive Visual AST Tree Renderer
// ============================================================================

function collectAncestorIds(node, targetId, trail = []) {
  if (!node || targetId === null || targetId === undefined) return null;
  if (node.id === targetId) return trail;
  const children = Array.isArray(node.children) ? node.children : [];
  for (const child of children) {
    const found = collectAncestorIds(child, targetId, [...trail, node.id]);
    if (found) return found;
  }
  return null;
}

function collectDeepNodeKeys(node, treeKey, depth, out) {
  if (!node) return;
  const children = Array.isArray(node.children) ? node.children : [];
  if (children.length > 0 && depth >= 2) {
    out.push(`${treeKey}:${node.id}`);
  }
  for (const child of children) {
    collectDeepNodeKeys(child, treeKey, depth + 1, out);
  }
}

function renderAstNodeHtml(node, opts) {
  if (!node) return '';
  const { treeKey, highlightId, highlightKind, forcedExpanded } = opts;
  const children = Array.isArray(node.children) ? node.children : [];
  const hasChildren = children.length > 0;
  const collapseKey = `${treeKey}:${node.id}`;
  const isCollapsed = hasChildren && state.collapsedNodes.has(collapseKey) && !forcedExpanded.has(node.id);

  const isHighlighted = highlightId !== null && highlightId !== undefined && node.id === highlightId;
  const rowClasses = ['ast-row'];
  if (isHighlighted && highlightKind === 'matched') rowClasses.push('is-matched');
  if (isHighlighted && highlightKind === 'spawned') rowClasses.push('is-spawned');

  const toggleHtml = hasChildren
    ? `<button type="button" class="ast-toggle" data-toggle-node="${escapeHtml(collapseKey)}" aria-expanded="${!isCollapsed}" title="${isCollapsed ? '展开子节点' : '折叠子节点'}">${isCollapsed ? '▸' : '▾'}</button>`
    : '<span class="ast-leaf-dot" aria-hidden="true">·</span>';

  const kindHtml = `<span class="node-kind ${nodeKindClass(node.kind)}">${escapeHtml(node.kind || 'Node')}</span>`;
  const labelHtml = `<span class="node-label">${escapeHtml(node.label ?? '')}</span>`;

  const externHtml = node.is_extern
    ? '<span class="extern-badge" title="外部目标 IR 原语算子">#extern</span>'
    : '';

  const binderHtml =
    node.binder_id !== null && node.binder_id !== undefined
      ? `<span class="binder-badge" title="卫生词法作用域绑定 ID">binder#${escapeHtml(node.binder_id)}</span>`
      : '';

  const showType = node.type_tag && (node.type_tag !== 'Unknown' || node.kind === 'Apply' || node.kind === 'Var' || node.kind === 'LetBind');
  const typeHtml = showType
    ? `<span class="type-pill ${typeTagClass(node.type_tag)}" title="Arena 静态缓存类型标签">${escapeHtml(node.type_tag)}</span>`
    : '';

  const stateTagHtml = isHighlighted
    ? highlightKind === 'matched'
      ? '<span class="node-state-tag st-match">MATCHED</span>'
      : '<span class="node-state-tag st-spawn">NEW</span>'
    : '';

  const collapsedHint = isCollapsed
    ? `<span class="node-collapsed-hint">(${children.length} 子节点已折叠)</span>`
    : '';

  const idHtml =
    node.id !== null && node.id !== undefined
      ? `<span class="node-id-tag">#${escapeHtml(node.id)}</span>`
      : '';

  let html = `<div class="ast-node">`;
  html += `<div class="${rowClasses.join(' ')}">${toggleHtml}${kindHtml}${labelHtml}${externHtml}${binderHtml}${typeHtml}${stateTagHtml}${collapsedHint}${idHtml}</div>`;

  if (hasChildren && !isCollapsed) {
    html += `<div class="ast-children">`;
    for (const child of children) {
      html += renderAstNodeHtml(child, opts);
    }
    html += `</div>`;
  }
  html += `</div>`;
  return html;
}

function renderAstPanel({ title, headClass, pretty, ast, treeKey, highlightId, highlightKind }) {
  const ancestors = collectAncestorIds(ast, highlightId) || [];
  const forcedExpanded = new Set(ancestors);
  const treeHtml = ast
    ? renderAstNodeHtml(ast, { treeKey, highlightId, highlightKind, forcedExpanded })
    : '<div class="micro-empty" style="padding:12px;">（无 AST 结构快照）</div>';

  return (
    `<div class="ast-panel">` +
      `<div class="ast-panel-head ${headClass}">` +
        `<span class="ap-title"><i class="ap-dot"></i>${escapeHtml(title)}</span>` +
        (pretty ? `<span class="ast-panel-pretty" title="${escapeHtml(pretty)}">${escapeHtml(pretty)}</span>` : '') +
      `</div>` +
      `<div class="ast-tree-scroll">${treeHtml}</div>` +
    `</div>`
  );
}

// ============================================================================
// Before -> After Pretty Diff Renderer (LCP/LCS Exact Span Highlighter)
// ============================================================================

function computeExactDiffHtml(beforeStr, afterStr, matchedSub, replacementSub) {
  const b = String(beforeStr ?? '');
  const a = String(afterStr ?? '');

  if (b === a) {
    return {
      beforeHtml: escapeHtml(b),
      afterHtml: escapeHtml(a),
    };
  }

  let prefix = 0;
  const minLen = Math.min(b.length, a.length);
  while (prefix < minLen && b[prefix] === a[prefix]) {
    prefix++;
  }

  let suffix = 0;
  while (
    suffix < b.length - prefix &&
    suffix < a.length - prefix &&
    b[b.length - 1 - suffix] === a[a.length - 1 - suffix]
  ) {
    suffix++;
  }

  let bMidStart = prefix;
  let bMidEnd = b.length - suffix;
  let aMidStart = prefix;
  let aMidEnd = a.length - suffix;

  if (matchedSub && bMidEnd - bMidStart < matchedSub.length) {
    const idx = b.indexOf(matchedSub, Math.max(0, bMidStart - matchedSub.length));
    if (idx !== -1 && idx <= bMidStart && idx + matchedSub.length >= bMidEnd) {
      bMidStart = idx;
      bMidEnd = idx + matchedSub.length;
    }
  }
  if (replacementSub && aMidEnd - aMidStart < replacementSub.length) {
    const idx = a.indexOf(replacementSub, Math.max(0, aMidStart - replacementSub.length));
    if (idx !== -1 && idx <= aMidStart && idx + replacementSub.length >= aMidEnd) {
      aMidStart = idx;
      aMidEnd = idx + replacementSub.length;
    }
  }

  const wrap = (str, start, end, cls) => {
    if (start >= end) return escapeHtml(str);
    return (
      escapeHtml(str.slice(0, start)) +
      `<mark class="${cls}">${escapeHtml(str.slice(start, end))}</mark>` +
      escapeHtml(str.slice(end))
    );
  };

  return {
    beforeHtml: wrap(b, bMidStart, bMidEnd, 'diff-mark-del'),
    afterHtml: wrap(a, aMidStart, aMidEnd, 'diff-mark-add'),
  };
}

// ============================================================================
// Stage Viewport Master Renderer
// ============================================================================

function renderStage() {
  const report = state.report;
  const sel = state.selection;

  const isAstView = state.viewMode === 'ast';
  const isStepMode = sel?.kind === 'step';
  dom.astLayoutSwitch.style.display = isAstView && isStepMode ? 'inline-flex' : 'none';
  dom.astFoldActions.style.display = isAstView && Boolean(report) ? 'inline-flex' : 'none';

  document.querySelectorAll('.view-btn').forEach((btn) => {
    const active = btn.dataset.view === state.viewMode;
    btn.classList.toggle('active', active);
    btn.setAttribute('aria-selected', String(active));
  });
  document.querySelectorAll('.mini-seg-btn').forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.astLayout === state.astLayout);
  });

  // 1. Unbuilt WASM graceful empty state
  if (state.wasmStatus === 'missing') {
    dom.stageFocusBadge.className = 'pass-badge pass-lower';
    dom.stageFocusBadge.textContent = 'WASM 未构建';
    dom.stageStepCaption.textContent = '请先构建 Rust/WASM 内核产物 ./pkg/reduce_wasm.js';
    dom.stageViewport.innerHTML =
      `<div class="stage-empty-card is-warn">` +
        `<div class="empty-title">⚙ Rust/WASM 内核尚未构建</div>` +
        `<div class="empty-desc">Playground 前端与闯关教程已完全就绪，但当前目录尚未检测到 <code>web/playground/pkg/reduce_wasm.js</code>。请在项目根目录执行以下一键脚本编译 WASM 内核，然后点击下方「重新检测 WASM」即可立即激活实时编译与 AST 演化剧场：</div>` +
        `<div class="cmd-box"><code>.\\scripts\\build-wasm.ps1</code><button type="button" class="tiny-btn" id="btnCopyBuildCmd">复制命令</button></div>` +
        (state.wasmError ? `<div class="empty-desc" style="font-family:var(--mono);font-size:11px;color:var(--text-faint);">详细诊断: ${escapeHtml(state.wasmError)}</div>` : '') +
        `<div class="empty-actions"><button type="button" class="btn btn-primary" id="btnStageRetryWasm">↻ 重新检测 WASM</button></div>` +
      `</div>`;
    return;
  }

  if (state.wasmStatus === 'loading') {
    dom.stageFocusBadge.className = 'pass-badge pass-desugar';
    dom.stageFocusBadge.textContent = '初始化中';
    dom.stageStepCaption.textContent = '正在加载 Rust/WASM 编译器模块…';
    dom.stageViewport.innerHTML =
      `<div class="stage-empty-card"><div class="empty-title">正在连接 Rust/WASM 编译内核…</div><div class="empty-desc">加载完成后将自动运行当前关卡测试并呈现完整 AST 演化轨迹。</div></div>`;
    return;
  }

  // 2. Empty or Compile error with no AST/Trace
  if (!report) {
    dom.stageFocusBadge.className = 'pass-badge pass-neutral';
    dom.stageFocusBadge.textContent = '就绪';
    dom.stageStepCaption.textContent = '按 Ctrl+Enter 运行编译';
    dom.stageViewport.innerHTML =
      `<div class="stage-empty-card"><div class="empty-title">等待运行 REDUCE 编译器</div><div class="empty-desc">编辑左侧规则后，点击右上角「${state.mode === 'campaign' ? '运行测试' : '运行编译'}」或按 <code>Ctrl+Enter</code>。</div></div>`;
    return;
  }

  if (!report.ok && !sel) {
    dom.stageFocusBadge.className = 'pass-badge pass-neutral';
    dom.stageFocusBadge.textContent = '编译诊断';
    dom.stageStepCaption.textContent = `发现 ${(report.errors || []).length} 处错误`;
    const errList = (report.errors || [])
      .map(
        (e) =>
          `<div class="diag-item" data-jump-line="${Number(e.line || 0)}">` +
            `<span class="diag-stage">${escapeHtml(e.stage || 'error')}</span>` +
            (e.line ? `<span class="diag-loc">L${e.line}${e.col ? `:${e.col}` : ''}</span>` : '') +
            `<span>${escapeHtml(e.message)}</span>` +
          `</div>`
      )
      .join('');
    dom.stageViewport.innerHTML =
      `<div class="stage-empty-card is-error">` +
        `<div class="empty-title">✕ 编译流程因错误中断</div>` +
        `<div class="empty-desc">请根据以下诊断信息修正左侧规则后重新运行：</div>` +
        `<div style="display:flex;flex-direction:column;gap:6px;font-family:var(--mono);font-size:12px;">${errList}</div>` +
      `</div>`;
    return;
  }

  // 3. Step selection
  if (sel?.kind === 'step') {
    const ev = report.trace?.[sel.index];
    if (!ev) return;
    const total = report.trace.length;
    const pCls = passClass(ev.pass);

    const activeTc =
      state.mode === 'campaign' ? state.testResults[state.activeTestIdx]?.test : null;
    const tcSuffix = activeTc ? ` · #${state.activeTestIdx + 1} ${activeTc.label}` : '';
    dom.stageFocusBadge.className = `pass-badge pass-${pCls}`;
    dom.stageFocusBadge.textContent = formatPassLabel(ev.pass);
    const caption = `Step ${ev.step ?? sel.index + 1}/${total} · ${ev.rule_name || 'rule'} (L${ev.rule_line || '?'})${tcSuffix}`;
    dom.stageStepCaption.textContent = caption;
    dom.stageStepCaption.title = caption;

    if (state.viewMode === 'ast') {
      const layout = state.astLayout;
      const single = layout !== 'dual';
      let panelsHtml = '';
      if (layout === 'dual' || layout === 'before') {
        panelsHtml += renderAstPanel({
          title: `规约前 AST · 匹配节点 #${ev.matched_node_id ?? '?'}`,
          headClass: 'is-before',
          pretty: ev.before_pretty,
          ast: ev.before_ast,
          treeKey: `before-${sel.index}`,
          highlightId: ev.matched_node_id,
          highlightKind: 'matched',
        });
      }
      if (layout === 'dual' || layout === 'after') {
        panelsHtml += renderAstPanel({
          title: `规约后 AST · 新生节点 #${ev.replacement_node_id ?? '?'}`,
          headClass: 'is-after',
          pretty: ev.after_pretty,
          ast: ev.after_ast,
          treeKey: `after-${sel.index}`,
          highlightId: ev.replacement_node_id,
          highlightKind: 'spawned',
        });
      }
      dom.stageViewport.innerHTML = `<div class="ast-grid${single ? ' single' : ''}">${panelsHtml}</div>`;
    } else {
      const { beforeHtml, afterHtml } = computeExactDiffHtml(
        ev.before_pretty,
        ev.after_pretty,
        ev.matched_pretty,
        ev.replacement_pretty
      );
      dom.stageViewport.innerHTML =
        `<div class="diff-stage">` +
          `<div class="diff-box is-before">` +
            `<div class="diff-box-head"><span>BEFORE · 规约前表达式</span><span>匹配节点 #${escapeHtml(ev.matched_node_id ?? '?')}</span></div>` +
            `<div class="diff-code">${beforeHtml}</div>` +
          `</div>` +
          `<div class="diff-bridge">` +
            `<span class="diff-mark-del">${escapeHtml(ev.matched_pretty || '—')}</span>` +
            `<span class="diff-bridge-arrow">━━ ${escapeHtml(ev.rule_name || 'reduce')} ━━▶</span>` +
            `<span class="diff-mark-add">${escapeHtml(ev.replacement_pretty || '—')}</span>` +
          `</div>` +
          `<div class="diff-box is-after">` +
            `<div class="diff-box-head"><span>AFTER · 规约后表达式</span><span>新生节点 #${escapeHtml(ev.replacement_node_id ?? '?')}</span></div>` +
            `<div class="diff-code">${afterHtml}</div>` +
          `</div>` +
        `</div>`;
    }
    return;
  }

  // 4. Pass Snapshot selection
  if (sel?.kind === 'pass') {
    const p = report.passes?.[sel.passIndex];
    if (!p) return;
    const pCls = passClass(p.name);
    dom.stageFocusBadge.className = `pass-badge pass-${pCls}`;
    dom.stageFocusBadge.textContent = `${formatPassLabel(p.name)} 阶段产物`;
    dom.stageStepCaption.textContent = `${p.steps ?? 0} 步 · 耗时 ${formatUs(p.duration_us)}`;

    if (state.viewMode === 'ast') {
      dom.stageViewport.innerHTML =
        `<div class="ast-grid single">` +
          renderAstPanel({
            title: `${formatPassLabel(p.name)} 输出 AST 快照`,
            headClass: 'is-snap',
            pretty: p.output_pretty,
            ast: p.ast,
            treeKey: `pass-${sel.passIndex}`,
            highlightId: null,
            highlightKind: null,
          }) +
        `</div>`;
    } else {
      dom.stageViewport.innerHTML =
        `<div class="diff-stage">` +
          `<div class="diff-box is-final">` +
            `<div class="diff-box-head"><span>${escapeHtml(formatPassLabel(p.name))} OUTPUT</span><span>${escapeHtml(formatUs(p.duration_us))}</span></div>` +
            `<div class="diff-code">${escapeHtml(p.output_pretty || '—')}</div>` +
          `</div>` +
        `</div>`;
    }
    return;
  }

  // 5. Final Lowered IR / VM selection
  if (sel?.kind === 'final') {
    const activeTc =
      state.mode === 'campaign' ? state.testResults[state.activeTestIdx]?.test : null;
    const tcSuffix = activeTc ? ` · #${state.activeTestIdx + 1} ${activeTc.label}` : '';
    dom.stageFocusBadge.className = 'pass-badge pass-vm';
    dom.stageFocusBadge.textContent = 'Final Lowered IR';
    const caption = `总步数 ${report.stats?.total_steps ?? 0} · Arena ${report.stats?.arena_nodes ?? 0} 节点${tcSuffix}`;
    dom.stageStepCaption.textContent = caption;
    dom.stageStepCaption.title = caption;

    if (state.viewMode === 'ast') {
      dom.stageViewport.innerHTML =
        `<div class="ast-grid single">` +
          renderAstPanel({
            title: '最终收敛目标 IR AST',
            headClass: 'is-after',
            pretty: report.final_pretty,
            ast: report.final_ast,
            treeKey: 'final',
            highlightId: null,
            highlightKind: null,
          }) +
        `</div>`;
    } else {
      const ir = report.ir_result;
      const vmValStr = ir?.ok
        ? `${ir.value}${ir.type_tag ? ` : ${ir.type_tag}` : ''}`
        : ir?.error || '未执行';
      dom.stageViewport.innerHTML =
        `<div class="diff-stage">` +
          `<div class="diff-box is-final">` +
            `<div class="diff-box-head"><span>FINAL TARGET IR</span><span>${escapeHtml(report.status || 'converged')}</span></div>` +
            `<div class="diff-code">${escapeHtml(report.final_pretty || '—')}</div>` +
          `</div>` +
          `<div class="diff-box is-after">` +
            `<div class="diff-box-head"><span>IR VM 求值输出</span><span>${escapeHtml(formatUs(report.stats?.vm_us))}</span></div>` +
            `<div class="diff-code">${escapeHtml(vmValStr)}</div>` +
          `</div>` +
        `</div>`;
    }
  }
}

// ============================================================================
// Step Timeline & Playback Controls
// ============================================================================

function renderTimeline() {
  const report = state.report;
  const trace = Array.isArray(report?.trace) ? report.trace : [];
  const total = trace.length;
  const sel = state.selection;

  const currentDisplay =
    sel?.kind === 'step'
      ? `${sel.index + 1} / ${total}`
      : sel?.kind === 'final'
        ? `终态 / ${total}`
        : `0 / ${total}`;
  dom.stepCounter.innerHTML = `步数 <strong>${escapeHtml(currentDisplay)}</strong>`;

  const hasSteps = total > 0;
  dom.btnFirst.disabled = !hasSteps;
  dom.btnPrev.disabled = !hasSteps || (sel?.kind === 'step' && sel.index === 0);
  dom.btnNext.disabled = !hasSteps || sel?.kind === 'final';
  dom.btnLast.disabled = !hasSteps && !report?.final_ast;
  dom.btnPlayBottom.disabled = !hasSteps;
  dom.btnPlayTop.disabled = !hasSteps;

  dom.btnPlayTop.classList.toggle('is-playing', state.playing);
  dom.labelPlayTop.textContent = state.playing ? '暂停演进' : '演进播放';
  dom.btnPlayBottom.classList.toggle('is-playing', state.playing);
  dom.btnPlayBottom.textContent = state.playing ? '⏸' : '▶';

  if (!report || (!hasSteps && !report.final_ast)) {
    dom.timelineTrack.innerHTML = '<div class="timeline-empty">尚无规约 Trace 记录</div>';
    return;
  }

  const parts = [];
  let lastPass = null;

  trace.forEach((ev, idx) => {
    const pName = ev.pass || 'rewrite';
    const pCls = passClass(pName);

    if (pName !== lastPass) {
      parts.push(
        `<span class="tl-pass-divider p-${pCls}">${escapeHtml(formatPassLabel(pName))}</span>`
      );
      lastPass = pName;
    }

    const isActive = sel?.kind === 'step' && sel.index === idx;
    const preview = `${truncateText(ev.matched_pretty, 14)} → ${truncateText(ev.replacement_pretty, 14)}`;
    const tooltip = `[${formatPassLabel(pName)}] #${ev.step ?? idx + 1} ${ev.rule_name || ''} (L${ev.rule_line || '?'})\n${ev.matched_pretty || ''}  ==>  ${ev.replacement_pretty || ''}`;

    parts.push(
      `<button type="button" class="step-chip p-${pCls}${isActive ? ' active' : ''}" data-step-idx="${idx}" role="option" aria-selected="${isActive}" title="${escapeHtml(tooltip)}">` +
        `<span class="sc-num">#${escapeHtml(ev.step ?? idx + 1)}</span>` +
        `<span class="sc-rule">${escapeHtml(ev.rule_name || 'step')}</span>` +
        `<span class="sc-preview">${escapeHtml(preview)}</span>` +
      `</button>`
    );
  });

  if (report.final_ast || report.final_pretty) {
    const isFinalActive = sel?.kind === 'final';
    parts.push(
      `<button type="button" class="step-chip p-final${isFinalActive ? ' active' : ''}" data-step-final="1" role="option" aria-selected="${isFinalActive}" title="查看最终收敛 IR 与 VM 结果">` +
        `<span class="sc-num">✓</span>` +
        `<span class="sc-rule">Final IR</span>` +
        `<span class="sc-preview">${escapeHtml(truncateText(report.final_pretty, 18))}</span>` +
      `</button>`
    );
  }

  dom.timelineTrack.innerHTML = parts.join('');

  const activeChip = dom.timelineTrack.querySelector('.step-chip.active');
  if (activeChip && typeof activeChip.scrollIntoView === 'function') {
    activeChip.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }
}

function selectStep(index) {
  const trace = state.report?.trace || [];
  if (!trace.length) return;
  const clamped = Math.max(0, Math.min(trace.length - 1, index));
  state.selection = { kind: 'step', index: clamped };
  renderAll();
  syncActiveRuleLineScroll();
}

function selectFinal() {
  if (!state.report) return;
  state.selection = { kind: 'final' };
  renderAll();
}

function stepForward() {
  const trace = state.report?.trace || [];
  if (!trace.length) return;
  if (!state.selection || state.selection.kind === 'pass') {
    selectStep(0);
    return;
  }
  if (state.selection.kind === 'step') {
    if (state.selection.index + 1 < trace.length) {
      selectStep(state.selection.index + 1);
    } else {
      selectFinal();
    }
  }
}

function stepBackward() {
  const trace = state.report?.trace || [];
  if (!trace.length) return;
  if (state.selection?.kind === 'final') {
    selectStep(trace.length - 1);
    return;
  }
  if (state.selection?.kind === 'step' && state.selection.index > 0) {
    selectStep(state.selection.index - 1);
  }
}

function stopPlayback() {
  if (state.playTimer !== null) {
    clearInterval(state.playTimer);
    state.playTimer = null;
  }
  if (state.playing) {
    state.playing = false;
    renderTimeline();
  }
}

function startPlayback() {
  const trace = state.report?.trace || [];
  if (!trace.length) return;

  if (
    !state.selection ||
    state.selection.kind !== 'step' ||
    state.selection.index >= trace.length - 1
  ) {
    state.selection = { kind: 'step', index: 0 };
    renderAll();
    syncActiveRuleLineScroll();
  }

  state.playing = true;
  renderTimeline();

  if (state.playTimer !== null) clearInterval(state.playTimer);
  state.playTimer = setInterval(() => {
    const t = state.report?.trace || [];
    if (!t.length) {
      stopPlayback();
      return;
    }
    if (state.selection?.kind === 'step' && state.selection.index + 1 < t.length) {
      selectStep(state.selection.index + 1);
    } else {
      selectFinal();
      stopPlayback();
    }
  }, state.playSpeedMs);
}

function togglePlayback() {
  if (state.playing) stopPlayback();
  else startPlayback();
}

// ============================================================================
// Master Render & Event Wiring
// ============================================================================

function renderAll() {
  syncModeChrome();
  renderCampaignNav();
  renderWasmStatus();
  renderMissionCard();
  renderRulesEditor();
  renderDiagnostics();
  renderSamples();
  renderPipelineAndVm();
  renderTestCasesBar();
  renderMicroscope();
  renderStage();
  renderTimeline();
}

function insertAtCursor(textarea, snippet) {
  const start = textarea.selectionStart ?? textarea.value.length;
  const end = textarea.selectionEnd ?? start;
  const val = textarea.value;
  textarea.value = val.slice(0, start) + snippet + val.slice(end);
  const nextPos = start + snippet.length;
  textarea.selectionStart = nextPos;
  textarea.selectionEnd = nextPos;
  textarea.focus();
  onRulesCodeEdited();
}

function onRulesCodeEdited() {
  if (state.mode === 'campaign') {
    const level = getCurrentLevel();
    if (level) {
      if (dom.rulesInput.value !== level.starterRules) {
        state.save.code[level.id] = dom.rulesInput.value;
      } else {
        delete state.save.code[level.id];
      }
      persistCampaignSave();
    }
  } else {
    state.sandboxDraft = {
      rules: dom.rulesInput.value,
      expr: dom.exprInput.value,
    };
  }
  renderRulesEditor();
}

function wireEvents() {
  // Mode tabs
  dom.tabCampaign.addEventListener('click', () => {
    if (state.mode !== 'campaign') setMode('campaign', true);
  });
  dom.tabSandbox.addEventListener('click', () => {
    if (state.mode !== 'sandbox') setMode('sandbox', true);
  });

  // Campaign navigation subbar
  dom.btnPrevLevel.addEventListener('click', () => {
    if (state.levelIdx > 0) loadCampaignLevel(state.levelIdx - 1, true);
  });
  dom.btnNextLevel.addEventListener('click', () => {
    if (state.levelIdx < CAMPAIGN_LEVELS.length - 1) loadCampaignLevel(state.levelIdx + 1, true);
  });
  dom.levelStrip.addEventListener('click', (e) => {
    const pill = e.target.closest('.lvl-pill[data-level-idx]');
    if (!pill) return;
    const idx = Number(pill.dataset.levelIdx);
    if (Number.isFinite(idx)) loadCampaignLevel(idx, true);
  });
  dom.btnOpenLevelDrawer.addEventListener('click', () => openLevelDrawer());

  // Level Directory Drawer modal
  dom.btnCloseLevelDrawer.addEventListener('click', () => closeLevelDrawer());
  dom.levelDrawerBackdrop.addEventListener('click', (e) => {
    if (e.target === dom.levelDrawerBackdrop) closeLevelDrawer();
  });
  dom.levelDrawerBody.addEventListener('click', (e) => {
    const tile = e.target.closest('[data-drawer-level-idx]');
    if (!tile) return;
    const idx = Number(tile.dataset.drawerLevelIdx);
    closeLevelDrawer();
    if (Number.isFinite(idx)) {
      if (state.mode !== 'campaign') {
        state.levelIdx = idx;
        setMode('campaign', true);
      } else {
        loadCampaignLevel(idx, true);
      }
    }
  });

  // Mission Card controls
  dom.btnToggleTutorial.addEventListener('click', () => {
    state.save.collapsedTutorial = !state.save.collapsedTutorial;
    persistCampaignSave();
    renderMissionCard();
  });
  dom.btnRevealHint.addEventListener('click', () => {
    const level = getCurrentLevel();
    const total = Array.isArray(level?.hints) ? level.hints.length : 0;
    if (state.hintsRevealed < total) {
      state.hintsRevealed++;
      renderMissionCard();
      dom.missionBody.scrollTop = dom.missionBody.scrollHeight;
    }
  });
  dom.btnResetLevel.addEventListener('click', () => resetCurrentLevel());
  dom.btnShowSolution.addEventListener('click', () => applyLevelSolution());

  // Campaign Testcase strip & Victory Next button
  dom.testCaseStrip.addEventListener('click', (e) => {
    const chip = e.target.closest('.tc-chip[data-tc-idx]');
    if (!chip) return;
    const idx = Number(chip.dataset.tcIdx);
    if (Number.isFinite(idx)) selectTestCase(idx);
  });
  dom.btnVictoryNext.addEventListener('click', () => {
    if (state.levelIdx < CAMPAIGN_LEVELS.length - 1) {
      loadCampaignLevel(state.levelIdx + 1, true);
    } else {
      setMode('sandbox', true);
    }
  });

  // Sandbox preset switching
  dom.presetStrip.addEventListener('click', (e) => {
    const btn = e.target.closest('.preset-btn');
    if (!btn) return;
    selectPreset(btn.dataset.preset, true);
  });

  // Top actions
  dom.btnRun.addEventListener('click', () => runCompilation());
  dom.btnPlayTop.addEventListener('click', () => togglePlayback());
  dom.btnReset.addEventListener('click', () => {
    if (state.mode === 'campaign') resetCurrentLevel();
    else selectPreset(state.presetId, true);
  });
  dom.btnRetryWasm.addEventListener('click', async () => {
    const ok = await loadWasmModule(true);
    if (ok) runCompilation();
    else renderAll();
  });

  // Rules editor input, scroll, Tab, Ctrl+Enter
  dom.rulesInput.addEventListener('input', () => onRulesCodeEdited());
  dom.rulesInput.addEventListener('scroll', () => syncEditorScroll());
  dom.rulesInput.addEventListener('keydown', (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
      e.preventDefault();
      runCompilation();
      return;
    }
    if (e.key === 'Tab') {
      e.preventDefault();
      insertAtCursor(dom.rulesInput, '  ');
    }
  });

  // Gutter click -> jump/cycle through trace steps fired on that line
  dom.rulesGutter.addEventListener('click', (e) => {
    const lineEl = e.target.closest('.gutter-line[data-line]');
    if (!lineEl || !state.report?.trace?.length) return;
    const lineNum = Number(lineEl.dataset.line);
    const matching = [];
    state.report.trace.forEach((ev, idx) => {
      if (Number(ev.rule_line) === lineNum) matching.push(idx);
    });
    if (!matching.length) return;
    stopPlayback();
    const currIdx = state.selection?.kind === 'step' ? state.selection.index : -1;
    const nextMatch = matching.find((idx) => idx > currIdx) ?? matching[0];
    selectStep(nextMatch);
  });

  // Quick snippet chips
  dom.snippetChips.addEventListener('click', (e) => {
    const btn = e.target.closest('.snip-btn');
    if (!btn) return;
    insertAtCursor(dom.rulesInput, btn.dataset.insert || '');
  });

  // Target expression input & sample chips (Sandbox)
  dom.exprInput.addEventListener('input', () => {
    state.sandboxDraft = {
      rules: dom.rulesInput.value,
      expr: dom.exprInput.value,
    };
    renderSamples();
  });
  dom.exprInput.addEventListener('keydown', (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
      e.preventDefault();
      runCompilation();
    }
  });
  dom.sampleChips.addEventListener('click', (e) => {
    const btn = e.target.closest('.sample-chip');
    if (!btn) return;
    dom.exprInput.value = btn.dataset.sample || '';
    state.sandboxDraft = {
      rules: dom.rulesInput.value,
      expr: dom.exprInput.value,
    };
    renderSamples();
    if (state.wasmStatus === 'ready') runCompilation();
  });

  // Diagnostics click -> jump to rule line
  dom.diagBanner.addEventListener('click', (e) => {
    const item = e.target.closest('[data-jump-line]');
    if (!item) return;
    const ln = Number(item.dataset.jumpLine);
    if (ln > 0) scrollRulesToLine(ln);
  });

  // Pass Pipeline clicks
  dom.pipelineStages.addEventListener('click', (e) => {
    const vmBtn = e.target.closest('[data-pass-vm]');
    if (vmBtn && state.report) {
      stopPlayback();
      selectFinal();
      return;
    }
    const passBtn = e.target.closest('[data-pass-idx]');
    if (!passBtn || !state.report) return;
    stopPlayback();
    const passIdx = Number(passBtn.dataset.passIdx);
    const passName = passBtn.dataset.passName;
    const trace = state.report.trace || [];
    const matchingSteps = [];
    trace.forEach((ev, idx) => {
      if (ev.pass === passName) matchingSteps.push(idx);
    });

    if (matchingSteps.length > 0) {
      const currIdx = state.selection?.kind === 'step' ? state.selection.index : -1;
      if (currIdx === matchingSteps[0] && state.report.passes?.[passIdx]) {
        state.selection = { kind: 'pass', passIndex: passIdx };
        renderAll();
      } else {
        selectStep(matchingSteps[0]);
      }
    } else if (state.report.passes?.[passIdx]) {
      state.selection = { kind: 'pass', passIndex: passIdx };
      renderAll();
    }
  });

  // View Mode Switch (AST Tree vs Pretty Diff)
  document.querySelectorAll('.view-btn').forEach((btn) => {
    btn.addEventListener('click', () => {
      state.viewMode = btn.dataset.view;
      renderStage();
    });
  });

  // AST Sub-layout Switch (dual / after / before)
  dom.astLayoutSwitch.addEventListener('click', (e) => {
    const btn = e.target.closest('.mini-seg-btn');
    if (!btn) return;
    state.astLayout = btn.dataset.astLayout;
    renderStage();
  });

  // Expand All / Collapse All
  dom.btnExpandAll.addEventListener('click', () => {
    state.collapsedNodes.clear();
    renderStage();
  });
  dom.btnCollapseAll.addEventListener('click', () => {
    const sel = state.selection;
    const report = state.report;
    if (!report || !sel) return;
    const keys = [];
    if (sel.kind === 'step') {
      const ev = report.trace?.[sel.index];
      if (ev?.before_ast) collectDeepNodeKeys(ev.before_ast, `before-${sel.index}`, 0, keys);
      if (ev?.after_ast) collectDeepNodeKeys(ev.after_ast, `after-${sel.index}`, 0, keys);
    } else if (sel.kind === 'pass') {
      const p = report.passes?.[sel.passIndex];
      if (p?.ast) collectDeepNodeKeys(p.ast, `pass-${sel.passIndex}`, 0, keys);
    } else if (sel.kind === 'final' && report.final_ast) {
      collectDeepNodeKeys(report.final_ast, 'final', 0, keys);
    }
    keys.forEach((k) => state.collapsedNodes.add(k));
    renderStage();
  });

  // Microscope click -> jump to fired rule line
  dom.microscopeBar.addEventListener('click', (e) => {
    const chip = e.target.closest('[data-jump-line]');
    if (!chip) return;
    const ln = Number(chip.dataset.jumpLine);
    if (ln > 0) scrollRulesToLine(ln);
  });

  // Stage Viewport delegated clicks
  dom.stageViewport.addEventListener('click', async (e) => {
    const toggleBtn = e.target.closest('[data-toggle-node]');
    if (toggleBtn) {
      const key = toggleBtn.dataset.toggleNode;
      if (state.collapsedNodes.has(key)) state.collapsedNodes.delete(key);
      else state.collapsedNodes.add(key);
      renderStage();
      return;
    }

    const retryBtn = e.target.closest('#btnStageRetryWasm');
    if (retryBtn) {
      const ok = await loadWasmModule(true);
      if (ok) runCompilation();
      else renderAll();
      return;
    }

    const copyBtn = e.target.closest('#btnCopyBuildCmd');
    if (copyBtn) {
      try {
        await navigator.clipboard.writeText('.\\scripts\\build-wasm.ps1');
        copyBtn.textContent = '已复制 ✓';
        setTimeout(() => {
          copyBtn.textContent = '复制命令';
        }, 1500);
      } catch {
        copyBtn.textContent = '请手动复制';
      }
      return;
    }

    const jumpItem = e.target.closest('[data-jump-line]');
    if (jumpItem) {
      const ln = Number(jumpItem.dataset.jumpLine);
      if (ln > 0) scrollRulesToLine(ln);
    }
  });

  // Timeline Scrubber & Step Clicks
  dom.btnFirst.addEventListener('click', () => {
    stopPlayback();
    selectStep(0);
  });
  dom.btnPrev.addEventListener('click', () => {
    stopPlayback();
    stepBackward();
  });
  dom.btnPlayBottom.addEventListener('click', () => togglePlayback());
  dom.btnNext.addEventListener('click', () => {
    stopPlayback();
    stepForward();
  });
  dom.btnLast.addEventListener('click', () => {
    stopPlayback();
    selectFinal();
  });

  document.querySelectorAll('.speed-btn').forEach((btn) => {
    btn.addEventListener('click', () => {
      state.playSpeedMs = Number(btn.dataset.speed) || 750;
      document.querySelectorAll('.speed-btn').forEach((b) => {
        b.classList.toggle('active', b === btn);
      });
      if (state.playing) {
        stopPlayback();
        startPlayback();
      }
    });
  });

  dom.timelineTrack.addEventListener('click', (e) => {
    const finalChip = e.target.closest('[data-step-final]');
    if (finalChip) {
      stopPlayback();
      selectFinal();
      return;
    }
    const stepChip = e.target.closest('[data-step-idx]');
    if (!stepChip) return;
    stopPlayback();
    selectStep(Number(stepChip.dataset.stepIdx));
  });

  // Global keyboard shortcuts (Escape, Ctrl+Enter, ArrowLeft/Right, Space)
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && !dom.levelDrawerBackdrop.hidden) {
      e.preventDefault();
      closeLevelDrawer();
      return;
    }
    if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
      e.preventDefault();
      runCompilation();
      return;
    }
    if (!dom.levelDrawerBackdrop.hidden) return;
    const tag = (e.target && e.target.tagName) || '';
    if (tag === 'TEXTAREA' || tag === 'INPUT') return;

    if (e.key === 'ArrowRight') {
      e.preventDefault();
      stopPlayback();
      stepForward();
    } else if (e.key === 'ArrowLeft') {
      e.preventDefault();
      stopPlayback();
      stepBackward();
    } else if (e.key === ' ') {
      e.preventDefault();
      togglePlayback();
    }
  });
}

// ============================================================================
// Bootstrap
// ============================================================================

async function bootstrap() {
  wireEvents();
  renderPresets();
  // Default mode on page load: Campaign Mode (🎯 闯关教程)
  loadCampaignLevel(state.levelIdx, false);

  const loaded = await loadWasmModule(false);
  if (loaded) {
    runCompilation();
  } else {
    renderAll();
  }
}

bootstrap();
