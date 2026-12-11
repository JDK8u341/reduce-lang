// ============================================================================
// REDUCE · 归式 — 12-Level Progressive Compiler Campaign Curriculum
// Zero-cliff Chinese interactive tutorial verified against real Rust/WASM IR VM
// ============================================================================

export const CAMPAIGN_LEVELS = [
  // ==========================================================================
  // 第一章 · AST 降级入门
  // ==========================================================================
  {
    id: 1,
    chapter: '第一章 · AST 降级入门',
    title: '第一条降级规则',
    en: 'First Lowering',
    parRules: 1,
    parSteps: 1,
    syntax: {
      sym: '@lower  reduce f(x) ( to ... )',
      title: '把高层抽象语法节点“降级”为底层机器指令',
      desc: 'REDUCE 是一门纯编译期 AST 降级语言：左边写要匹配的节点形状，to 右边写替换后的目标 IR 指令，引擎会自底向上自动把整棵嵌套语法树全部降级！',
      exampleIn: 'inc(5)',
      exampleOut: 'iadd(5, 1)  ⇒  6 : Int',
      note: 'extern 声明了目标 IR 虚拟机认识的原生指令签名，每关都会为你预先写好。',
    },
    goal: '把所有 `inc(x)` 降级为整数加法指令 `iadd(x, 1)`，让底层 IR 虚拟机算出正确结果。',
    starterRules: `// 目标 IR 虚拟机已内置的整数加法指令（无需修改）
extern iadd(Int, Int) -> Int

// 🎯 第一关热身：先把下面的 0 改成 1，然后按 Ctrl+Enter 运行看看！
@lower
lower_inc = reduce inc(x) (
  to iadd(x, 0)
)
`,
    solutionRules: `extern iadd(Int, Int) -> Int

@lower
lower_inc = reduce inc(x) (
  to iadd(x, 1)
)
`,
    hints: [
      'inc(x) 的含义是把 x 加 1，而当前骨架里写的是 iadd(x, 0)，所以结果少了 1。',
      '观察规则体里的那一行：to iadd(x, 0)，只需要改动第二个参数。',
      '直接把规则体改成：to iadd(x, 1)，然后按 Ctrl+Enter 运行即可通关！',
    ],
    tests: [
      {
        label: '基础自增',
        expr: 'inc(5)',
        expectValue: '6',
        expectType: 'Int',
        expectIrContains: 'iadd(5, 1)',
        expectIrNotContains: 'inc',
        expectBindingKind: null,
        expectMinSteps: 1,
      },
      {
        label: '嵌套自底向上',
        expr: 'inc(inc(10))',
        expectValue: '12',
        expectType: 'Int',
        expectIrContains: 'iadd(iadd(10, 1), 1)',
        expectIrNotContains: 'inc',
        expectBindingKind: null,
        expectMinSteps: 2,
      },
      {
        label: '零值边界',
        expr: 'inc(0)',
        expectValue: '1',
        expectType: 'Int',
        expectIrContains: 'iadd(0, 1)',
        expectIrNotContains: 'inc',
        expectBindingKind: null,
        expectMinSteps: 1,
      },
    ],
  },

  {
    id: 2,
    chapter: '第一章 · AST 降级入门',
    title: '类型分派开关',
    en: 'Type-Directed Dispatch',
    parRules: 1,
    parSteps: 1,
    syntax: {
      sym: 'to ... where isInt(a) && isDouble(b)',
      title: '用编译期 where 守卫按静态类型分派指令',
      desc: '在分支后面加 where 守卫就能按节点静态类型做分派！因为 extern 标明了返回类型，内层刚生成的 iadd(2, 3) 会瞬间缓存 Int 标签，外层 O(1) 直接读取，无需反复遍历子树。',
      exampleIn: 'add(1.5, 2.5)',
      exampleOut: 'dadd(1.5, 2.5)  ⇒  4.0 : Double',
      note: 'isInt(x) 判定整数，isDouble(x) 判定浮点数，可用 && 组合多个条件。',
    },
    goal: '把 `add(a, b)` 按参数类型分别降级为 `iadd(a, b)`（整数）或 `dadd(a, b)`（浮点），并兼容多层嵌套调用。',
    starterRules: `extern iadd(Int, Int) -> Int
extern dadd(Double, Double) -> Double

@lower
lower_add = reduce add(a, b) (
  // 整数分支已示范：两个实参都是 Int 时降级为 iadd
  to iadd(a, b) where isInt(a) && isInt(b)
  // TODO: 照葫芦画瓢补上浮点分支（isDouble -> dadd）
)
`,
    solutionRules: `extern iadd(Int, Int) -> Int
extern dadd(Double, Double) -> Double

@lower
lower_add = reduce add(a, b) (
  to iadd(a, b) where isInt(a) && isInt(b)
  to dadd(a, b) where isDouble(a) && isDouble(b)
)
`,
    hints: [
      '同一条 reduce 规则的括号里可以写多行 to ... where ... 分支，分别处理不同类型。',
      '浮点数的类型谓词是 isDouble(a) 和 isDouble(b)，对应的目标 IR 指令是 dadd(a, b)。',
      '在整数分支下面加一行：to dadd(a, b) where isDouble(a) && isDouble(b)',
    ],
    tests: [
      {
        label: '整数加法',
        expr: 'add(2, 3)',
        expectValue: '5',
        expectType: 'Int',
        expectIrContains: 'iadd(2, 3)',
        expectIrNotContains: 'dadd',
        expectBindingKind: null,
        expectMinSteps: 1,
      },
      {
        label: '浮点加法',
        expr: 'add(1.5, 2.5)',
        expectValue: '4.0',
        expectType: 'Double',
        expectIrContains: 'dadd(1.5, 2.5)',
        expectIrNotContains: 'iadd',
        expectBindingKind: null,
        expectMinSteps: 1,
      },
      {
        label: '整数嵌套传播',
        expr: 'add(1, add(2, 3))',
        expectValue: '6',
        expectType: 'Int',
        expectIrContains: 'iadd(1, iadd(2, 3))',
        expectIrNotContains: 'dadd',
        expectBindingKind: null,
        expectMinSteps: 2,
      },
      {
        label: '浮点嵌套传播',
        expr: 'add(1.5, add(0.5, 2.0))',
        expectValue: '4.0',
        expectType: 'Double',
        expectIrContains: 'dadd(1.5, dadd(0.5, 2.0))',
        expectIrNotContains: 'iadd',
        expectBindingKind: null,
        expectMinSteps: 2,
      },
    ],
  },

  {
    id: 3,
    chapter: '第一章 · AST 降级入门',
    title: '兜底与代数化简',
    en: 'Fallback & Simplification',
    parRules: 1,
    parSteps: 1,
    syntax: {
      sym: 'where a == 0 || b == 0   /   where otherwise',
      title: '自上而下分支优先级 + otherwise 兜底守卫',
      desc: '规则内的分支严格从上往下尝试，命中第一条就立刻替换！把“乘 0 得 0、乘 1 保持原值”这类编译期优化写在前面，把常规降级放在最底下的 where otherwise，就能白嫖零开销代数化简！',
      exampleIn: 'mul(99, 0)',
      exampleOut: '0  ⇒  0 : Int（彻底消除 imul 指令！）',
      note: '编译期守卫支持 ==、!= 以及逻辑或 ||，可直接比对节点是否等于字面量 0 或 1。',
    },
    goal: '为 `mul(a, b)` 编写带代数化简的降级规则：乘以 `0` 直接化简为 `0`，乘以 `1` 返回另一项，其余情况用 `where otherwise` 降级为 `imul(a, b)`。',
    starterRules: `extern imul(Int, Int) -> Int

@lower
lower_mul = reduce mul(a, b) (
  // 示范：右边是 0 时直接化简为常量 0（省掉一次乘法！）
  to 0 where b == 0
  // TODO 1: 左边是 0 时也化简为 0（也可以和上面合并成 a == 0 || b == 0）
  // TODO 2: 右边是 1 时直接返回 a；左边是 1 时直接返回 b
  // TODO 3: 用 where otherwise 兜底降级为 imul(a, b)
)
`,
    solutionRules: `extern imul(Int, Int) -> Int

@lower
lower_mul = reduce mul(a, b) (
  to 0 where a == 0 || b == 0
  to a where b == 1
  to b where a == 1
  to imul(a, b) where otherwise
)
`,
    hints: [
      '分支顺序非常关键！必须把乘 0、乘 1 的特殊化简写在最前面，where otherwise 兜底必须放在最后一行。',
      '骨架结构：a == 0 || b == 0 -> 0；b == 1 -> a；a == 1 -> b；otherwise -> imul(a, b)。',
      '四行分支合起来就是：\n  to 0 where a == 0 || b == 0\n  to a where b == 1\n  to b where a == 1\n  to imul(a, b) where otherwise',
    ],
    tests: [
      {
        label: '右乘零消除',
        expr: 'mul(99, 0)',
        expectValue: '0',
        expectType: 'Int',
        expectIrContains: '0',
        expectIrNotContains: 'imul',
        expectBindingKind: null,
        expectMinSteps: 1,
      },
      {
        label: '左乘零嵌套消除',
        expr: 'mul(0, mul(6, 7))',
        expectValue: '0',
        expectType: 'Int',
        expectIrContains: '0',
        expectIrNotContains: 'imul',
        expectBindingKind: null,
        expectMinSteps: 2,
      },
      {
        label: '左右乘一化简',
        expr: 'mul(1, mul(7, 1))',
        expectValue: '7',
        expectType: 'Int',
        expectIrContains: '7',
        expectIrNotContains: 'imul',
        expectBindingKind: null,
        expectMinSteps: 2,
      },
      {
        label: '常规乘法兜底',
        expr: 'mul(6, 7)',
        expectValue: '42',
        expectType: 'Int',
        expectIrContains: 'imul(6, 7)',
        expectIrNotContains: null,
        expectBindingKind: null,
        expectMinSteps: 1,
      },
    ],
  },

  // ==========================================================================
  // 第二章 · 开放动态语法
  // ==========================================================================
  {
    id: 4,
    chapter: '第二章 · 开放动态语法',
    title: '发明中缀运算符',
    en: 'Open Infix Syntax',
    parRules: 1,
    parSteps: 1,
    syntax: {
      sym: '@syntax  sym += add_sym = reduce a [+] b ( to ... )',
      title: '用方括号锚点 [+] 凭空发明新运算符',
      desc: 'REDUCE 的词法器里没有任何硬编码运算符——连 + 号都不认识！用 @syntax 和 sym += 注册字面锚点 [+]，就能在编译期动态教会解析器看懂 10 + 20 这种中缀表达式。',
      exampleIn: '10 + 20',
      exampleOut: 'iadd(10, 20)  ⇒  30 : Int',
      note: '方括号 [+] 是源码里的字面符号，外面的 a、b 会自动匹配左右两边的子表达式。',
    },
    goal: '使用 `@syntax` 向 `sym` 注册中缀运算符 `[+]`，将 `a [+] b` 规约为 `iadd(a, b)`，让 `10 + 20` 与连加 `1 + 2 + 3` 顺利编译求值。',
    starterRules: `extern iadd(Int, Int) -> Int

// 先试着直接点运行：你会发现引擎根本不认识 "+"！
// TODO: 用 @syntax 和 sym += 注册中缀运算符 [+]，把 a [+] b 规约为 iadd(a, b)
`,
    solutionRules: `extern iadd(Int, Int) -> Int

@syntax
sym += add_sym = reduce a [+] b (
  to iadd(a, b)
)
`,
    hints: [
      '语法规则必须标记 @syntax，并通过 sym += 规则名 = reduce 模式 ( to 结果 ) 挂入主表达式语法组。',
      '左侧模式写成 a [+] b，其中方括号 [+] 会把 + 注册进动态 Byte-Trie 词法扫描器。',
      '完整规则：\n@syntax\nsym += add_sym = reduce a [+] b (\n  to iadd(a, b)\n)',
    ],
    tests: [
      {
        label: '二元中缀加法',
        expr: '10 + 20',
        expectValue: '30',
        expectType: 'Int',
        expectIrContains: 'iadd(10, 20)',
        expectIrNotContains: '+',
        expectBindingKind: null,
        expectMinSteps: 1,
      },
      {
        label: '连续中缀相加',
        expr: '1 + 2 + 3',
        expectValue: '6',
        expectType: 'Int',
        expectIrContains: 'iadd',
        expectIrNotContains: '+',
        expectBindingKind: null,
        expectMinSteps: 2,
      },
      {
        label: '括号分组嵌套',
        expr: '(4 + 5) + 6',
        expectValue: '15',
        expectType: 'Int',
        expectIrContains: 'iadd',
        expectIrNotContains: '+',
        expectBindingKind: null,
        expectMinSteps: 2,
      },
    ],
  },

  {
    id: 5,
    chapter: '第二章 · 开放动态语法',
    title: '优先级与结合性',
    en: 'Precedence & Associativity',
    parRules: 2,
    parSteps: 2,
    syntax: {
      sym: '@syntax(prec=20, assoc=left)',
      title: '用 prec 掌控“先乘除、后加减”',
      desc: '同时定义多个中缀运算符时，prec 数值越大绑定越紧！给 [*] 设更高的 prec（如 20），Pratt 优先级引擎就会自动把 2 + 3 * 4 解析成 iadd(2, imul(3, 4))，天然消除左递归！',
      exampleIn: '2 + 3 * 4',
      exampleOut: 'iadd(2, imul(3, 4))  ⇒  14 : Int',
      note: 'assoc 支持 left（左结合）、right（右结合）与 nonassoc；圆括号 (...) 默认优先级最高。',
    },
    goal: '保留 `[+]`（`prec=10`）的同时注册 `[*]`（`prec=20, assoc=left`）降级为 `imul(a, b)`，确保先算乘法再算加法，且括号可覆盖优先级。',
    starterRules: `extern iadd(Int, Int) -> Int
extern imul(Int, Int) -> Int

// 加法已注册在优先级 10
@syntax(prec=10, assoc=left)
sym += add_sym = reduce a [+] b (
  to iadd(a, b)
)

// TODO: 注册乘法 [*]，设置更高的优先级（prec=20, assoc=left）并规约为 imul(a, b)
`,
    solutionRules: `extern iadd(Int, Int) -> Int
extern imul(Int, Int) -> Int

@syntax(prec=10, assoc=left)
sym += add_sym = reduce a [+] b (
  to iadd(a, b)
)

@syntax(prec=20, assoc=left)
sym += mul_sym = reduce a [*] b (
  to imul(a, b)
)
`,
    hints: [
      '仿照上面的 add_sym 再写一条 @syntax 规则，但把 prec 调到比 10 更大的值（比如 20）。',
      '乘法的字面锚点写成 [*]，右侧降级目标是 imul(a, b)。',
      '完整补充：\n@syntax(prec=20, assoc=left)\nsym += mul_sym = reduce a [*] b (\n  to imul(a, b)\n)',
    ],
    tests: [
      {
        label: '先乘后加',
        expr: '2 + 3 * 4',
        expectValue: '14',
        expectType: 'Int',
        expectIrContains: 'iadd(2, imul(3, 4))',
        expectIrNotContains: '*',
        expectBindingKind: null,
        expectMinSteps: 2,
      },
      {
        label: '乘在前加在后',
        expr: '2 * 3 + 4',
        expectValue: '10',
        expectType: 'Int',
        expectIrContains: 'iadd(imul(2, 3), 4)',
        expectIrNotContains: '*',
        expectBindingKind: null,
        expectMinSteps: 2,
      },
      {
        label: '括号覆盖优先级',
        expr: '(2 + 3) * 4',
        expectValue: '20',
        expectType: 'Int',
        expectIrContains: 'imul(iadd(2, 3), 4)',
        expectIrNotContains: '*',
        expectBindingKind: null,
        expectMinSteps: 2,
      },
      {
        label: '多段混合运算',
        expr: '1 + 2 * 3 + 4 * 5',
        expectValue: '27',
        expectType: 'Int',
        expectIrContains: 'imul(4, 5)',
        expectIrNotContains: '*',
        expectBindingKind: null,
        expectMinSteps: 4,
      },
    ],
  },

  {
    id: 6,
    chapter: '第二章 · 开放动态语法',
    title: '多段关键词 Mixfix',
    en: 'Multi-Part Keyword Mixfix',
    parRules: 2,
    parSteps: 2,
    syntax: {
      sym: 'reduce [if] c [then] t [else] f',
      title: '把多个关键词锚点自由拼成一整条控制语句',
      desc: '锚点既可以是符号 [<]，也可以是关键词 [if]、[then]、[else]！只要让 if 的 prec（如 3）低于比较符 [<]（如 6），引擎就能一口气把 if 1 < 2 then 42 else 0 编织成目标 IR 的惰性 select 指令！',
      exampleIn: 'if 1 < 2 then 42 else 0',
      exampleOut: 'select(ilt(1, 2), 42, 0)  ⇒  42 : Int',
      note: '目标 IR 的 select(c, t, f) 是惰性分支：条件为真时绝不求值 else 分支（哪怕里面有 idiv(1, 0)！）。',
    },
    goal: '注册比较符 `[<]`（`prec=6`，降级为 `ilt`）与条件语法 `[if] c [then] t [else] f`（`prec=3, assoc=right`，降级为惰性 `select`），通过短路防除零与嵌套测试！',
    starterRules: `extern ilt(Int, Int) -> Bool
extern idiv(Int, Int) -> Int
extern select(Bool, Int, Int) -> Int

// TODO 1: 注册比较符 [<]（prec=6, assoc=nonassoc），将 a [<] b 规约为 ilt(a, b)

// TODO 2: 注册多段关键词语法 [if] c [then] t [else] f（prec=3, assoc=right）
//         将其规约为目标 IR 惰性分支 select(c, t, f)
`,
    solutionRules: `extern ilt(Int, Int) -> Bool
extern idiv(Int, Int) -> Int
extern select(Bool, Int, Int) -> Int

@syntax(prec=6, assoc=nonassoc)
sym += lt_sym = reduce a [<] b (
  to ilt(a, b)
)

@syntax(prec=3, assoc=right)
sym += if_expr = reduce [if] c [then] t [else] f (
  to select(c, t, f)
)
`,
    hints: [
      '需要两条 @syntax 规则：比较符 [<] 优先级高一些（prec=6），条件语句 [if]...[then]...[else]... 优先级更低（prec=3, assoc=right）。',
      '前缀关键词规则的模式开头就是锚点：reduce [if] c [then] t [else] f ( to select(c, t, f) )。',
      '完整写法：\n@syntax(prec=6, assoc=nonassoc)\nsym += lt_sym = reduce a [<] b ( to ilt(a, b) )\n@syntax(prec=3, assoc=right)\nsym += if_expr = reduce [if] c [then] t [else] f ( to select(c, t, f) )',
    ],
    tests: [
      {
        label: '真分支命中',
        expr: 'if 1 < 2 then 42 else 0',
        expectValue: '42',
        expectType: 'Int',
        expectIrContains: 'select(ilt(1, 2), 42, 0)',
        expectIrNotContains: 'then',
        expectBindingKind: null,
        expectMinSteps: 2,
      },
      {
        label: '假分支命中',
        expr: 'if 5 < 3 then 10 else 20',
        expectValue: '20',
        expectType: 'Int',
        expectIrContains: 'select(ilt(5, 3), 10, 20)',
        expectIrNotContains: 'then',
        expectBindingKind: null,
        expectMinSteps: 2,
      },
      {
        label: '惰性短路防除零',
        expr: 'if 1 < 2 then 99 else idiv(1, 0)',
        expectValue: '99',
        expectType: 'Int',
        expectIrContains: 'select(ilt(1, 2), 99, idiv(1, 0))',
        expectIrNotContains: 'then',
        expectBindingKind: null,
        expectMinSteps: 2,
      },
      {
        label: '右结合嵌套条件',
        expr: 'if 5 < 3 then 1 else if 1 < 2 then 77 else 0',
        expectValue: '77',
        expectType: 'Int',
        expectIrContains: 'select(ilt(5, 3), 1, select(ilt(1, 2), 77, 0))',
        expectIrNotContains: 'then',
        expectBindingKind: null,
        expectMinSteps: 4,
      },
    ],
  },

  // ==========================================================================
  // 第三章 · 变参折叠与分阶段 Pass
  // ==========================================================================
  {
    id: 7,
    chapter: '第三章 · 变参折叠与分阶段 Pass',
    title: '变参吸星大法',
    en: 'Variadic Fold & @desugar',
    parRules: 3,
    parSteps: 7,
    syntax: {
      sym: 'a [+] *1(rest)   +   @desugar  head / tail / Len',
      title: '用 *1 扁平吞下 N 个操作数，再在 @desugar 阶段折叠',
      desc: '*1(rest) 会把连写中缀 1 + 2 + 3 + 4 一口气收集成扁平元组 radd(1, (2, 3, 4))！随后 @desugar 阶段接手，用 Len(b)、head(b)、tail(b) 递归右折叠成二元 add，再交给 @lower 降级。',
      exampleIn: '1 + 2 + 3 + 4',
      exampleOut: 'radd(1,(2,3,4)) → add(...) → iadd(1, iadd(2, iadd(3, 4)))',
      note: '流水线严格按 @syntax → @desugar → @lower 顺序跑完不动点再交棒，阶段清爽解耦！',
    },
    goal: '补全 `@desugar` 阶段的 `add_rev` 右折叠规则，把 `radd(a, b)` 递归展开为右结合的二元 `add`，使 `1 + 2 + 3 + 4` 精确降级为 `iadd(1, iadd(2, iadd(3, 4)))`。',
    starterRules: `extern iadd(Int, Int) -> Int

// Layer 1 (@syntax) 已写好：把 1 + 2 + 3 + 4 收集成 radd(1, (2, 3, 4))
@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(rest) (
  to radd(a, rest)
)

// TODO: Layer 2 (@desugar) 补全 add_rev，把 radd(a, b) 右折叠成二元 add：
//   - 当 Len(b) > 1 时：拆成 add(a, radd(head(b), tail(b)))
//   - 当 Len(b) == 1 时：收尾成 add(a, head(b))

// Layer 3 (@lower) 已写好：把二元 add 降级为底层指令 iadd
@lower
lower_add = reduce add(a, b) (
  to iadd(a, b)
)
`,
    solutionRules: `extern iadd(Int, Int) -> Int

@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(rest) (
  to radd(a, rest)
)

@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

@lower
lower_add = reduce add(a, b) (
  to iadd(a, b)
)
`,
    hints: [
      '先运行一次观察第一步 AST：1 + 2 + 3 + 4 已被 @syntax 变成了 radd(1, (2, 3, 4))，其中 b 是一个元组！',
      'head(b) 取出元组第一项，tail(b) 取出剩余元组，Len(b) 获取元组元素个数。',
      '在 @desugar 下写入：\n@desugar\nadd_rev = reduce radd(a, b) (\n  to add(a, radd(head(b), tail(b))) where Len(b) > 1\n  to add(a, head(b)) where Len(b) == 1\n)',
    ],
    tests: [
      {
        label: '四项右结合折叠',
        expr: '1 + 2 + 3 + 4',
        expectValue: '10',
        expectType: 'Int',
        expectIrContains: 'iadd(1, iadd(2, iadd(3, 4)))',
        expectIrNotContains: 'radd',
        expectBindingKind: null,
        expectMinSteps: 7,
      },
      {
        label: '两项基础折叠',
        expr: '10 + 20',
        expectValue: '30',
        expectType: 'Int',
        expectIrContains: 'iadd(10, 20)',
        expectIrNotContains: 'radd',
        expectBindingKind: null,
        expectMinSteps: 3,
      },
      {
        label: '三项连加折叠',
        expr: '5 + 6 + 7',
        expectValue: '18',
        expectType: 'Int',
        expectIrContains: 'iadd(5, iadd(6, 7))',
        expectIrNotContains: 'radd',
        expectBindingKind: null,
        expectMinSteps: 5,
      },
    ],
  },

  {
    id: 8,
    chapter: '第三章 · 变参折叠与分阶段 Pass',
    title: '元变量与拼接',
    en: 'Meta-Let & Sequence Concat',
    parRules: 1,
    parSteps: 4,
    syntax: {
      sym: 'reduce sum(x, *0(xs)) ( let all = x ++ xs ... )',
      title: '用 *0 零或多变参 + let 与 ++ 统一序列形态',
      desc: '*0(xs) 能匹配 0 个或多个后续参数（空时为 ()）；在分支前用 let all = x ++ xs 可把“多参数 1 ++ (2,3)”和“列表 [10,20,30] ++ ()”全部统一成可迭代容器，再用 isIter(all) 一次折叠完！',
      exampleIn: 'sum(1, 2, 3, 4)  /  sum([10, 20, 30])',
      exampleOut: 'iadd(1, iadd(2, iadd(3, 4))) ⇒ 10  /  60 : Int',
      note: 'let 绑定只在编译期模式匹配阶段求值，不会产生任何运行期变量。',
    },
    goal: '编写一条 `@desugar` 规则 `sum`，使其同时接受多参数 `sum(1, 2, 3, 4)`、列表 `sum([10, 20, 30])` 以及单元素 `sum(42)`，统一折叠为 `iadd` 树。',
    starterRules: `extern iadd(Int, Int) -> Int

// *0(xs) 同时接住 1 个参数（xs = ()）和多个参数（xs = (2, 3, 4)）
// let all = x ++ xs 会把两种形态统一为可迭代序列 all！
@desugar
sum_all = reduce sum(x, *0(xs)) (
  let all = x ++ xs
  // TODO: 补上递归折叠分支（当 isIter(all) && Len(all) > 1 时拆成 iadd(head(all), sum(tail(all)))）
  to head(all) where isIter(all) && Len(all) == 1
)
`,
    solutionRules: `extern iadd(Int, Int) -> Int

@desugar
sum_all = reduce sum(x, *0(xs)) (
  let all = x ++ xs
  to iadd(head(all), sum(tail(all))) where isIter(all) && Len(all) > 1
  to head(all) where isIter(all) && Len(all) == 1
)
`,
    hints: [
      '当输入 sum([10, 20, 30]) 时 all 是列表 [10, 20, 30]；输入 sum(1, 2, 3, 4) 时 all 是元组 (1, 2, 3, 4)。',
      '当 Len(all) > 1 时，把首元素 head(all) 和剩余部分的递归调用 sum(tail(all)) 用 iadd 拼起来！',
      '在 let all = x ++ xs 下面加上这一行即可：\n  to iadd(head(all), sum(tail(all))) where isIter(all) && Len(all) > 1',
    ],
    tests: [
      {
        label: '多参数变参求和',
        expr: 'sum(1, 2, 3, 4)',
        expectValue: '10',
        expectType: 'Int',
        expectIrContains: 'iadd(1, iadd(2, iadd(3, 4)))',
        expectIrNotContains: 'sum',
        expectBindingKind: null,
        expectMinSteps: 4,
      },
      {
        label: '列表参数求和',
        expr: 'sum([10, 20, 30])',
        expectValue: '60',
        expectType: 'Int',
        expectIrContains: 'iadd(10, iadd(20, 30))',
        expectIrNotContains: 'sum',
        expectBindingKind: null,
        expectMinSteps: 3,
      },
      {
        label: '单值标量兼容',
        expr: 'sum(42)',
        expectValue: '42',
        expectType: 'Int',
        expectIrContains: '42',
        expectIrNotContains: 'sum',
        expectBindingKind: null,
        expectMinSteps: 1,
      },
      {
        label: '单元素列表兼容',
        expr: 'sum([7])',
        expectValue: '7',
        expectType: 'Int',
        expectIrContains: '7',
        expectIrNotContains: 'sum',
        expectBindingKind: null,
        expectMinSteps: 1,
      },
    ],
  },

  {
    id: 9,
    chapter: '第三章 · 变参折叠与分阶段 Pass',
    title: '全类型重载加法器',
    en: 'Overloaded N-ary Adder',
    parRules: 3,
    parSteps: 5,
    syntax: {
      sym: 'isInt / isUint / isDouble  →  iadd / uadd / dadd',
      title: '阶段综合考：三层流水线复刻 REDUCE 经典范例 01',
      desc: '把前三章的绝活全部串起来！用 @syntax 扁平收集 [+]、@desugar 右折叠、@lower 按三种静态类型分派（新增带 u 后缀的无符号整数 1u，用 isUint 判定 → uadd）。',
      exampleIn: '1u + 2u + 3u',
      exampleOut: 'uadd(1u, uadd(2u, 3u))  ⇒  6u : Uint',
      note: '这正是 REDUCE 设计蓝图中的第一号经典范例 01_overloaded_add.rd！',
    },
    goal: '完整组装 `@syntax`、`@desugar`、`@lower` 三条规则，让 `Int`（`1 + 2 + 3`）、`Uint`（`1u + 2u + 3u`）、`Double`（`1.5 + 2.5 + 3.0`）全部右结合折叠并降级为对应机器指令。',
    starterRules: `extern iadd(Int, Int) -> Int
extern uadd(Uint, Uint) -> Uint
extern dadd(Double, Double) -> Double

// 阶段综合考：请亲手串起完整的三层编译流水线！
// [1] @syntax(prec=10, assoc=right): 注册 a [+] *1(add_syms) -> radd(a, add_syms)
// [2] @desugar: 把 radd(a, b) 右折叠成二元 add
// [3] @lower: 按 isInt / isUint / isDouble 分别降级为 iadd / uadd / dadd
`,
    solutionRules: `extern iadd(Int, Int) -> Int
extern uadd(Uint, Uint) -> Uint
extern dadd(Double, Double) -> Double

@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

@lower
lower_add = reduce add(a, b) (
  to iadd(a, b) where isInt(a) && isInt(b)
  to uadd(a, b) where isUint(a) && isUint(b)
  to dadd(a, b) where isDouble(a) && isDouble(b)
)
`,
    hints: [
      '前两层和第 7 关完全一致：@syntax 捕获 radd(a, add_syms)，@desugar 用 Len(b) > 1 与 Len(b) == 1 右折叠成二元 add。',
      '第三层 @lower 对 add(a, b) 写三个类型分支：isInt -> iadd，isUint -> uadd，isDouble -> dadd。',
      '第三层核心写法：\n@lower\nlower_add = reduce add(a, b) (\n  to iadd(a, b) where isInt(a) && isInt(b)\n  to uadd(a, b) where isUint(a) && isUint(b)\n  to dadd(a, b) where isDouble(a) && isDouble(b)\n)',
    ],
    tests: [
      {
        label: '有符号整数 Int',
        expr: '1 + 2 + 3',
        expectValue: '6',
        expectType: 'Int',
        expectIrContains: 'iadd(1, iadd(2, 3))',
        expectIrNotContains: 'radd',
        expectBindingKind: null,
        expectMinSteps: 5,
      },
      {
        label: '无符号整数 Uint',
        expr: '1u + 2u + 3u',
        expectValue: '6u',
        expectType: 'Uint',
        expectIrContains: 'uadd(1u, uadd(2u, 3u))',
        expectIrNotContains: 'radd',
        expectBindingKind: null,
        expectMinSteps: 5,
      },
      {
        label: '双精度浮点 Double',
        expr: '1.5 + 2.5 + 3.0',
        expectValue: '7.0',
        expectType: 'Double',
        expectIrContains: 'dadd(1.5, dadd(2.5, 3.0))',
        expectIrNotContains: 'radd',
        expectBindingKind: null,
        expectMinSteps: 5,
      },
    ],
  },

  // ==========================================================================
  // 第四章 · 元编程与编译器毕业考
  // ==========================================================================
  {
    id: 10,
    chapter: '第四章 · 元编程与编译器毕业考',
    title: '后置上下文注入',
    en: 'Hygienic Context Injection',
    parRules: 5,
    parSteps: 5,
    syntax: {
      sym: '{($t0):($t1)}  →  #split_head(src) as t let ($t0 = t[0], $t1 = t[1]) in body',
      title: '捕获源码变量名，卫生注入到后续词法作用域',
      desc: '{($t0):($t1)} 会从源码 a:b 里捕获两个绑定名；右侧 as t let (...) in body 只求值一次 #split_head(src)，再把 t[0]、t[1] 带着唯一 binder#id 注入到 body，彻底杜绝同名嵌套污染！',
      exampleIn: 'split_head [10, 20, 30] -> a:b (a + Len(b))',
      exampleOut: '#split_head(...) as t let (a=t[0], b=t[1]) in iadd(a, #len(b)) ⇒ 12',
      note: '+ 与 Len 的规则已为你预置好，本关只需专心写出 split_head_sym！',
    },
    goal: '编写 `@syntax` 规则 `split_head_sym`，支持 `split_head src -> a:b ( body )` 语法的后置词法绑定注入，通过基础劈分与嵌套同名遮蔽测试。',
    starterRules: `extern #split_head(List) -> Tuple
extern #len(List) -> Int
extern iadd(Int, Int) -> Int

// TODO: 在这里编写 @syntax(prec=5, assoc=right) 规则 split_head_sym
// 匹配：[split_head] src [->] {($t0):($t1)} body
// 规约：#split_head(src) as t let ($t0 = t[0], $t1 = t[1]) in body


// 以下 + 与 Len 降级规则已预置好（无需修改）
@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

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
    solutionRules: `extern #split_head(List) -> Tuple
extern #len(List) -> Int
extern iadd(Int, Int) -> Int

@syntax(prec=5, assoc=right)
sym += split_head_sym = reduce [split_head] src [->] {($t0):($t1)} body (
  to #split_head(src) as t let ($t0 = t[0], $t1 = t[1]) in body
)

@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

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
    hints: [
      'split_head 的语法结构由两个关键词/符号锚点 [split_head]、[->] 与结构化绑定组 {($t0):($t1)} 组成。',
      '右侧使用后置绑定注入语法：to #split_head(src) as t let ($t0 = t[0], $t1 = t[1]) in body',
      '完整规则：\n@syntax(prec=5, assoc=right)\nsym += split_head_sym = reduce [split_head] src [->] {($t0):($t1)} body (\n  to #split_head(src) as t let ($t0 = t[0], $t1 = t[1]) in body\n)',
    ],
    tests: [
      {
        label: '基础劈分注入',
        expr: 'split_head [10, 20, 30] -> a:b (a + Len(b))',
        expectValue: '12',
        expectType: 'Int',
        expectIrContains: '#split_head([10, 20, 30])',
        expectIrNotContains: 'Len(',
        expectBindingKind: 'injected',
        expectMinSteps: 5,
      },
      {
        label: '嵌套同名卫生遮蔽',
        expr: 'split_head [10, 20, 30] -> a:b (a + (split_head b -> a:rest (a + Len(rest))))',
        expectValue: '31',
        expectType: 'Int',
        expectIrContains: '#split_head(b)',
        expectIrNotContains: 'Len(',
        expectBindingKind: 'injected',
        expectMinSteps: 9,
      },
      {
        label: '单元素列表劈分',
        expr: 'split_head [99] -> h:rest (h + Len(rest))',
        expectValue: '99',
        expectType: 'Int',
        expectIrContains: '#split_head([99])',
        expectIrNotContains: 'Len(',
        expectBindingKind: 'injected',
        expectMinSteps: 5,
      },
    ],
  },

  {
    id: 11,
    chapter: '第四章 · 元编程与编译器毕业考',
    title: '惰性捕获与显式规约',
    en: 'Lazy AST Capture & reduce!',
    parRules: 5,
    parSteps: 8,
    syntax: {
      sym: "reduce maxinum('x) ( to #max(reduce!(head(x)), ...) )",
      title: "单引号 'x 冻结子树 + reduce! 按需唤醒规约",
      desc: "默认自底向上规约会先展开子节点；在模式参数前加单引号 'x 就能抢先拦截未规约的原始 AST！随后只在需要的地方调用 reduce!(...)，把子表达式按需唤醒规约。",
      exampleIn: 'maxinum([3, 1 + 8, 2, 7])',
      exampleOut: '#max(3, #max(iadd(1, 8), #max(2, 7)))  ⇒  9 : Int',
      note: "通关后点开右侧「绑定显微镜」，就能亲眼看到带 LAZY 徽章的 'x 惰性捕获记录！",
    },
    goal: "用惰性捕获 `'x` 与显式规约 `reduce!(...)` 补全 `maxinum_iter`，让 `maxinum` 支持列表、含子表达式列表、标量回退与多参数调用。",
    starterRules: `extern #max(Int, Int) -> Int
extern #max(Uint, Uint) -> Uint
extern #max(Double, Double) -> Double
extern iadd(Int, Int) -> Int
extern dadd(Double, Double) -> Double

// + 运算符与多参数打包规则已预置好（无需修改）
@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

@desugar
maxinum_variadic = reduce maxinum('x, *1(xs)) (
  let all = x ++ xs
  to maxinum(all) where otherwise
)

// TODO: 补全 @desugar 规则 maxinum_iter = reduce maxinum('x) (...)
//   1. isIter(x) && Len(x) > 1  -> #max(reduce!(head(x)), maxinum(tail(x)))
//   2. isIter(x) && Len(x) == 1 -> reduce!(head(x))
//   3. otherwise                -> reduce!(x)

@lower
lower_add = reduce add(a, b) (
  to iadd(a, b) where isInt(a) && isInt(b)
  to dadd(a, b) where isDouble(a) && isDouble(b)
)
`,
    solutionRules: `extern #max(Int, Int) -> Int
extern #max(Uint, Uint) -> Uint
extern #max(Double, Double) -> Double
extern iadd(Int, Int) -> Int
extern dadd(Double, Double) -> Double

@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

@desugar
maxinum_variadic = reduce maxinum('x, *1(xs)) (
  let all = x ++ xs
  to maxinum(all) where otherwise
)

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
    hints: [
      "别忘了在左侧参数写上单引号 'x（reduce maxinum('x)），否则不会触发先序惰性拦截！",
      '三个分支分别处理“长度 > 1 的序列”、“长度 == 1 的序列”和“普通标量 otherwise”，取出的元素都要套一层 reduce!(...)。',
      "完整规则：\n@desugar\nmaxinum_iter = reduce maxinum('x) (\n  to #max(reduce!(head(x)), maxinum(tail(x))) where isIter(x) && Len(x) > 1\n  to reduce!(head(x)) where isIter(x) && Len(x) == 1\n  to reduce!(x) where otherwise\n)",
    ],
    tests: [
      {
        label: '列表最大值',
        expr: 'maxinum([3, 9, 2, 7])',
        expectValue: '9',
        expectType: 'Int',
        expectIrContains: '#max(3, #max(9, #max(2, 7)))',
        expectIrNotContains: 'maxinum',
        expectBindingKind: 'lazy',
        expectMinSteps: 4,
      },
      {
        label: '延迟子表达式规约',
        expr: 'maxinum([3, 1 + 8, 2, 7])',
        expectValue: '9',
        expectType: 'Int',
        expectIrContains: 'iadd(1, 8)',
        expectIrNotContains: 'maxinum',
        expectBindingKind: 'lazy',
        expectMinSteps: 5,
      },
      {
        label: '标量兜底回退',
        expr: 'maxinum(42)',
        expectValue: '42',
        expectType: 'Int',
        expectIrContains: '42',
        expectIrNotContains: 'maxinum',
        expectBindingKind: 'lazy',
        expectMinSteps: 1,
      },
      {
        label: '多参数变参兼容',
        expr: 'maxinum(3, 9, 2, 7)',
        expectValue: '9',
        expectType: 'Int',
        expectIrContains: '#max(3, #max(9, #max(2, 7)))',
        expectIrNotContains: 'maxinum',
        expectBindingKind: 'lazy',
        expectMinSteps: 5,
      },
    ],
  },

  {
    id: 12,
    chapter: '第四章 · 元编程与编译器毕业考',
    title: '终极毕业考：迷你脚本编译器',
    en: 'Final Boss: Mini Compiler',
    parRules: 10,
    parSteps: 7,
    syntax: {
      sym: '@syntax + @desugar + @lower  ⇒  Full Mini Compiler',
      title: '终极综合：亲手组装一门类型化脚本语言的编译器前端',
      desc: '把整套课程学到的动态锚点、优先级阶梯、变参折叠、类型分派与卫生词法注入融会贯通！打造支持 if/then/else、<、==、重载 + 与 <*> 以及 split_head 的完整迷你语言！',
      exampleIn: 'split_head [2, 3, 4] -> h:rest (if h < 5 then h <*> Len(rest) + 10 else 0)',
      exampleOut: 'let (h=t[0], rest=t[1]) in select(ilt(h,5), iadd(imul(h,#len(rest)),10), 0) ⇒ 14',
      note: '优先级阶梯：if(3) < split_head(5) < 比较(6) < +(10) < <*>(15)；注入变量编译期类型为 Unknown，记得给 lower_add / lower_mul 留 otherwise 兜底！',
    },
    goal: '补全迷你脚本语言编译器的全部规则，支持条件 `if/then/else`、比较 `<`/`==`、Int/Double 重载 `+` 与高优先级 `<*>`，以及 `split_head ... -> a:b (...)` 解构注入！',
    starterRules: `// 目标 IR 虚拟机完整指令集签名（已全部声明）
extern iadd(Int, Int) -> Int
extern imul(Int, Int) -> Int
extern dadd(Double, Double) -> Double
extern dmul(Double, Double) -> Double
extern ilt(Int, Int) -> Bool
extern ieq(Int, Int) -> Bool
extern select(Bool, Int, Int) -> Int
extern select(Bool, Double, Double) -> Double
extern #split_head(List) -> Tuple
extern #len(List) -> Int

// ============================================================================
// 🎓 毕业考任务清单（已预置 + 折叠与 Len 降级，请补齐其余语法与类型降级）：
//   [ ] @syntax(prec=3, assoc=right)     [if] c [then] t [else] f -> select(c, t, f)
//   [ ] @syntax(prec=5, assoc=right)     [split_head] src [->] {($t0):($t1)} body
//   [ ] @syntax(prec=6, assoc=nonassoc)  a [<] b -> ilt(a, b)   与   a [==] b -> ieq(a, b)
//   [ ] @syntax(prec=15, assoc=left)     a [<*>] b -> mul(a, b)
//   [ ] @lower  lower_add: Double -> dadd，otherwise -> iadd
//   [ ] @lower  lower_mul: Double -> dmul，otherwise -> imul
// ============================================================================

@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

@lower
lower_len = reduce Len(xs) (
  to #len(xs)
)

// 请在下方补全剩余的 @syntax 与 @lower 规则：
`,
    solutionRules: `extern iadd(Int, Int) -> Int
extern imul(Int, Int) -> Int
extern dadd(Double, Double) -> Double
extern dmul(Double, Double) -> Double
extern ilt(Int, Int) -> Bool
extern ieq(Int, Int) -> Bool
extern select(Bool, Int, Int) -> Int
extern select(Bool, Double, Double) -> Double
extern #split_head(List) -> Tuple
extern #len(List) -> Int

@syntax(prec=3, assoc=right)
sym += if_expr = reduce [if] c [then] t [else] f (
  to select(c, t, f)
)

@syntax(prec=5, assoc=right)
sym += split_head_sym = reduce [split_head] src [->] {($t0):($t1)} body (
  to #split_head(src) as t let ($t0 = t[0], $t1 = t[1]) in body
)

@syntax(prec=6, assoc=nonassoc)
sym += lt_sym = reduce a [<] b (
  to ilt(a, b)
)

@syntax(prec=6, assoc=nonassoc)
sym += eq_sym = reduce a [==] b (
  to ieq(a, b)
)

@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

@syntax(prec=15, assoc=left)
sym += star_sym = reduce a [<*>] b (
  to mul(a, b)
)

@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

@lower
lower_len = reduce Len(xs) (
  to #len(xs)
)

@lower
lower_add = reduce add(a, b) (
  to dadd(a, b) where isDouble(a) && isDouble(b)
  to iadd(a, b) where otherwise
)

@lower
lower_mul = reduce mul(a, b) (
  to dmul(a, b) where isDouble(a) && isDouble(b)
  to imul(a, b) where otherwise
)
`,
    hints: [
      '严格按优先级阶梯注册 @syntax：if(3) < split_head(5) < [<]/[==](6) < [+](10) < [<*>](15)，这样 2 <*> 3 + 4 会先算乘法再算加法！',
      '为什么 lower_add / lower_mul 要先判断 isDouble 再用 otherwise 兜底？因为 split_head 注入的局部变量 h 编译期类型是 Unknown，otherwise 兜底为整数指令正好让 h <*> Len(rest) 顺利降级！',
      '关键的 @lower 降级写法：\n@lower\nlower_add = reduce add(a, b) (\n  to dadd(a, b) where isDouble(a) && isDouble(b)\n  to iadd(a, b) where otherwise\n)\n@lower\nlower_mul = reduce mul(a, b) (\n  to dmul(a, b) where isDouble(a) && isDouble(b)\n  to imul(a, b) where otherwise\n)',
    ],
    tests: [
      {
        label: '条件与混合优先级',
        expr: 'if 5 == 5 then 2 <*> 3 + 4 else 0',
        expectValue: '10',
        expectType: 'Int',
        expectIrContains: 'select(ieq(5, 5), iadd(imul(2, 3), 4), 0)',
        expectIrNotContains: '<*>',
        expectBindingKind: null,
        expectMinSteps: 5,
      },
      {
        label: '浮点重载运算',
        expr: '1.5 + 2.0 <*> 3.5',
        expectValue: '8.5',
        expectType: 'Double',
        expectIrContains: 'dadd(1.5, dmul(2.0, 3.5))',
        expectIrNotContains: 'imul',
        expectBindingKind: null,
        expectMinSteps: 4,
      },
      {
        label: '比较分支与高优乘法',
        expr: 'if 1 < 2 then 10 <*> 3 else 99',
        expectValue: '30',
        expectType: 'Int',
        expectIrContains: 'select(ilt(1, 2), imul(10, 3), 99)',
        expectIrNotContains: 'then',
        expectBindingKind: null,
        expectMinSteps: 4,
      },
      {
        label: '词法注入综合脚本',
        expr: 'split_head [2, 3, 4] -> h:rest (if h < 5 then h <*> Len(rest) + 10 else 0)',
        expectValue: '14',
        expectType: 'Int',
        expectIrContains: '#split_head([2, 3, 4])',
        expectIrNotContains: 'Len(',
        expectBindingKind: 'injected',
        expectMinSteps: 8,
      },
    ],
  },
];
