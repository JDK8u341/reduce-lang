# REDUCE v0.1 Language Specification

> **归式（REDUCE）v0.1 正式语言规格书**  
> Scope: Compile-time AST lowering, open dynamic mixfix syntax, staged term rewriting, lazy AST capture, compile-time guards, and hygienic post-injection lexical bindings.

---

## 目录 / Table of Contents

1. [设计哲学与编译流水线](#1-设计哲学与编译流水线)
2. [词法结构与动态锚点](#2-词法结构与动态锚点)
3. [外部目标 IR 算子签名 (`extern`) 与静态类型标签](#3-外部目标-ir-算子签名-extern-与静态类型标签)
4. [分阶段 Pass 系统 (`@syntax` / `@desugar` / `@lower` / 自定义 Pass)](#4-分阶段-pass-系统-syntax--desugar--lower--自定义-pass)
5. [开放动态语法重载 (`@syntax`)](#5-开放动态语法重载-syntax)
6. [AST 项重写规则与调度策略 (`@desugar` / `@lower`)](#6-ast-项重写规则与调度策略-desugar--lower)
7. [惰性 AST 捕获 (`'x`)、冻结 (`quote`) 与显式触发 (`reduce!`)](#7-惰性-ast-捕获-x冻结-quote-与显式触发-reduce)
8. [编译期 `where` 守卫与 `let` 元求值](#8-编译期-where-守卫与-let-元求值)
9. [后置词法上下文绑定注入 (`as t let (...) in body`)](#9-后置词法上下文绑定注入-as-t-let--in-body)
10. [目标 IR 与内置验证虚拟机 (Tiny IR VM)](#10-目标-ir-与内置验证虚拟机-tiny-ir-vm)
11. [四大经典范例与逐步规约 Trace](#11-四大经典范例与逐步规约-trace)
12. [附录：REDUCE v0.1 元规则 EBNF 文法](#12-附录reduce-v01-元规则-ebnf-文法)

---

## 1. 设计哲学与编译流水线

REDUCE 是一门**纯编译期 AST 降级语言（Compile-Time AST Lowering Language）**。它遵循两条核心原则：

1. **一次源码解析，全程树上直查**：文本只在编译前端经由 Layer 0（动态锚点扫描器）与 Layer 1（`@syntax` 开放 Mixfix 引擎）转化为紧凑的 Arena AST；之后的 `@desugar`、`@lower` 及所有自定义 Pass 均在内存中的 `Arena` 上以整数句柄（`NodeId(u32)`、`SymbolId(u32)`、`TypeTag`）直接执行模式匹配与节点重建，不再触碰源文本。
2. **分阶段可控规约**：语法构建、宏/语法糖展开、类型驱动 IR 降级被显式隔离在不同 Pass 中，配合惰性捕获 `'x` 与 `reduce!(...)` 显式规约，杜绝传统无阶段文本替换的优先级污染与意外无限展开。

### 1.1 编译四层流水线

| 层级 | 阶段名称 | 输入 | 输出 | 核心数据结构与算法 |
| :--- | :--- | :--- | :--- | :--- |
| **Layer 0** | 动态词法扫描 | 目标源码字符串 `&str` | `Vec<RawToken>` + `bracket_pair: Vec<u32>` | 动态锚点最长匹配 Byte-Trie + 单遍 $O(n)$ 括号配对跳表 |
| **Layer 1** | `@syntax` 开放解析 | Token 流 + 语法规则表 | 初始 `Arena` AST (`NodeId`) | Nud / Led / Juxt 自动分类 Pratt-Mixfix + Packrat Memoization |
| **Layer 2** | `@desugar` 脱糖重写 | `Arena` AST | 脱糖后 `Arena` AST | `(PassId, HeadSymbolId)` 分桶字节码 + `nf_epoch` 范式跳过 |
| **Layer 3** | `@lower` 目标降级 | 脱糖后 `Arena` AST | Target IR 树 + `LetBind` 作用域 | `TypeTag` 缓存 + `where` 编译期谓词 + 卫生 `BinderId` 注入 |
| **Verify** | Tiny IR VM | Target IR 树 | `IrValue` 或带 `Span` 诊断错误 | 词法环境栈求值器 |

### 1.2 Arena AST 数据模型

所有节点存储于连续扁平数组 `Arena { nodes: Vec<Node>, spans: Vec<Span>, types: Vec<TypeTag> }`：

- `NodeId(u32)`：节点在 `Arena` 中的紧凑索引，结构共享，零 GC。
- `SymbolId(u32)`：经 `Interner` 驻留的符号 ID，所有头符号/变量名比对均为 4 字节整数比较。
- `Span { start, end, line, col }`：保留源位置信息，用于诊断错误与 Playground 高亮。
- `TypeTag`：静态类型标签，节点分配时以 `O(1)` 自动推导并缓存。

`NodeKind` 覆盖以下 14 种节点变体：

| `NodeKind` 变体 | 语义 | 默认 `TypeTag` |
| :--- | :--- | :--- |
| `Int(i64)` | 64 位有符号整数字面量（如 `42`, `-7`） | `TypeTag::Int` |
| `Uint(u64)` | 64 位无符号整数字面量（如 `42u`） | `TypeTag::Uint` |
| `Double(f64)` | 64 位浮点字面量（如 `3.14`） | `TypeTag::Double` |
| `Bool(bool)` | 布尔字面量（`true` / `false`） | `TypeTag::Bool` |
| `Str(SymbolId)` | 字符串字面量（`"hello"`） | `TypeTag::Str` |
| `Var { name, binder }` | 变量引用；若由 `LetBind` 绑定则携带唯一 `binder: Option<u32>` | `Unknown`（或由绑定推导） |
| `Tuple(Vec<NodeId>)` | 不可变定长元组（如 `(2, 3)`、单元素 `(2,)`、空元组 `()`） | `TypeTag::Tuple` |
| `List(Vec<NodeId>)` | 可迭代列表（如 `[10, 20, 30]`） | `TypeTag::List` |
| `Apply { head, is_extern, args }` | 通用调用节点（如 `add(1, 2)`、`iadd(1, 2)`、`#split_head(src)`） | 若在 `ExternTable` 中注册则为 `ret_type`，否则 `Unknown` |
| `LetBind { init, result_var, injections, body }` | 后置词法上下文注入节点 | 继承 `body` 的 `TypeTag` |
| `Index { target, index }` | 静态下标投影（如 `t[0]`、`t[1]`） | `Unknown`（元组已知元素时可细化） |
| `Quote(NodeId)` | 显式冻结子树，阻止自动规约 | `Unknown` |
| `ForceReduce { target_pass, expr }` | 显式触发 `reduce!(...)` / `reduce!(@pass, ...)` | 规约后目标节点类型 |
| `RuleValue(u32)` | 动态生成的一等规则闭包值（仅显式调用生效） | `TypeTag::RuleClosure` |

---

## 2. 词法结构与动态锚点

REDUCE 区分**元规则文件（`.rd`）**与**目标源码表达式**两种词法上下文。

### 2.1 基础词法记号

- **注释**：行注释 `// ...` 至行尾；块注释 `/* ... */`。
- **字面量**：
  - `Int`：十进制整数，如 `0`、`42`、`-12`（前缀 `-` 紧贴数字或在原子位置解析为负整数，二元减号由 `@syntax` 锚点 `[-]` 处理）。
  - `Uint`：带 `u` 后缀的无符号整数，如 `0u`、`1u`、`42u`。
  - `Double`：含小数点的浮点数，如 `1.5`、`3.0`、`0.25`。
  - `Bool`：`true`、`false`。
  - `Str`：双引号字符串，支持 `\"`、`\\`、`\n`、`\t` 转义。
- **标识符与前缀记号**：
  - 普通标识符：`[A-Za-z_][A-Za-z0-9_]*`
  - 外部内置前缀：`#ident`（如 `#split_head`、`#max`、`#len`），用于标识底层 IR 内建算子，避免与用户符号冲突。
  - 注入上下文变量：`$ident`（如 `$t0`、`$t1`），仅用于在语法模式中捕获待注入的绑定名，并在右侧 `let (...) in body` 中完成词法绑定。
  - 惰性捕获前缀：`'ident`（如 `'x`、`'body`），仅用于模式位置，表示冻结未规约 AST 子树。
  - Pass 注解前缀：`@ident`（如 `@syntax`、`@desugar`、`@lower`、`@custom_pass`）。

### 2.2 动态锚点 Byte-Trie（无硬编码运算符表）

Layer 0 扫描器**不内置固定的运算符词法表**。在编译规则文件时，引擎收集所有 `@syntax` 规则中用 `[...]` 声明的字面锚点（例如 `[+]`、`[->]`、`[?]`、`[:]`、`[<*>]`、`[split_head]`、`[if]`、`[then]`、`[else]`），即时构建紧凑数组式 **Longest-Match Byte-Trie**：

- **符号型锚点**（如 `+`、`<=`、`<*>`、`->`）：在扫描目标源码时按字节级**最长前缀匹配（Maximal Munch）**切分。例如同时注册 `[<]`、`[<=]`、`[<*>]` 时，输入 `<*>` 会被唯一切分为单个 `Anchor("<*>")` 而非 `<` + `*` + `>`。
- **关键词型锚点**（由字母/下划线组成，如 `split_head`、`if`、`then`、`else`）：要求满足**标识符边界**（前后不与 `[A-Za-z0-9_]` 黏连），避免将 `if_ready` 误切为 `if` + `_ready`。
- **配对界符跳表**：扫描器在单遍 $O(n)$ 词法分析期间维护括号栈，为所有 `(` `)`、`[` `]`、`{` `}` 预计算配对下标表 `bracket_pair: Vec<u32>`。后续解析器试探锚点、探测定界模式或跳过嵌套分组时均可在 $O(1)$ 内跨越整段括号子树。

---

## 3. 外部目标 IR 算子签名 (`extern`) 与静态类型标签

REDUCE 不要求在高层源码中到处手写类型标注；相反，目标后端的原生 IR 算子通过 `extern` 声明其输入与返回类型签名，从而为整个编译期提供精确的静态类型基座。

### 3.1 声明语法

```reduce
extern iadd(Int, Int) -> Int
extern isub(Int, Int) -> Int
extern imul(Int, Int) -> Int
extern idiv(Int, Int) -> Int
extern uadd(Uint, Uint) -> Uint
extern dadd(Double, Double) -> Double
extern ilt(Int, Int) -> Bool
extern igt(Int, Int) -> Bool
extern ieq(Int, Int) -> Bool
extern select(Bool, Any, Any) -> Any
extern #split_head(Iter) -> Tuple
extern #max(Int, Int) -> Int
extern #min(Int, Int) -> Int
extern #len(Iter) -> Int
```

- 算子名可为普通标识符（`iadd`）或 `#` 前缀内建符（`#split_head`），支持按参数类型重载（如 `#max(Int, Int) -> Int` 与 `#max(Double, Double) -> Double`）。
- 内置类型名及等价别名：`Int`（`i64`）、`Uint`（`u64`）、`Double`（`Float` / `f64`）、`Bool`（`bool`）、`Str`（`String`）、`Tuple`、`List`、`RuleClosure`（`Rule`）、`Unknown`（`Any` / `_`，多态通配），以及任意自定义标识符（如 `Iter`、`Expr`）构成 `TypeTag::Custom(SymbolId)`。

### 3.2 `O(1)` 静态类型缓存与传播

每当 `Arena::alloc_inferred` 创建新节点时，引擎立即计算并缓存该节点的 `TypeTag`：

1. 字面量节点直接获得对应 `TypeTag`（`1` → `Int`，`2u` → `Uint`，`3.0` → `Double`，`[1, 2]` → `List`，`(2, 3)` → `Tuple`）。
2. `Apply { head, is_extern, args }` 查询 `ExternTable`：
   - 第一轮优先匹配参数类型完全一致的重载签名（`Unknown`/`Any` 参数作通配符）；
   - 第二轮允许部分实参为 `Unknown` 时兼容匹配：仅当所有兼容重载具有**相同返回类型**时采用该返回类型，若重载返回类型冲突则保守返回 `TypeTag::Unknown`；
   - 未注册的中间符号（如 `radd`、`add`、`maxinum`）标记为 `TypeTag::Unknown`。
3. `LetBind { ..., body }` 继承 `body` 的 `TypeTag`。

**关键收益**：在 `add(1, add(2, 3))` 的自底向上 `@lower` 过程中：
- 内层 `add(2, 3)` 先被规约为 `iadd(2, 3)`；
- 由于 `extern iadd(Int, Int) -> Int`，新建的 `iadd(2, 3)` 节点在分配瞬间即携带缓存标签 `TypeTag::Int`；
- 随后外层 `add(1, iadd(2, 3))` 检查 `where isInt(a) && isInt(b)` 时，直接 `O(1)` 读取两个子节点的缓存 `TypeTag`，无需二次遍历整棵子树！

---

## 4. 分阶段 Pass 系统 (`@syntax` / `@desugar` / `@lower` / 自定义 Pass)

### 4.1 默认流水线顺序

REDUCE v0.1 预置三个标准 Pass，按固定阶段顺序依次执行：

```text
@syntax  ──►  @desugar  ──►  @lower
```

每个 Pass 独立迭代至**不动点（Fixed Point / Normal Form）**后再将整棵 `Arena` AST 移交下一 Pass，并在 `RunReport.passes` 中记录该阶段的快照、步数与微秒耗时。

### 4.2 Pass 注解与自定义 Pass

- 每条规则通过 `@<pass_name>` 声明所属 Pass：
  ```reduce
  @syntax(prec=10, assoc=right)
  sym += add_sym = reduce ...

  @desugar
  add_rev = reduce ...

  @lower
  lower_add = reduce ...
  ```
- **自定义 Pass**：用户可直接声明任意新的 Pass 名称（如 `@const_fold`、`@inline`、`@optimize`）。自定义 Pass 按其在规则文件中**首次出现的顺序**插入默认流水线：
  - 若出现在 `@desugar` 之后、`@lower` 之前，则在 `@desugar` 与 `@lower` 之间执行；
  - 若出现在 `@lower` 之后，则在 `@lower` 之后执行（适合目标 IR 级常量折叠与窥孔优化）；
  - 亦可在文件顶部通过 `passes [@syntax, @desugar, @const_fold, @lower, @peephole]` 显式指定全局 Pass 顺序。
- **阶段局部性**：上一 Pass 结束后，下一 Pass 不会再触发已完成的旧 Pass 规则，除非右侧模板显式调用 `reduce!(@target_pass, expr)`。

### 4.3 `@syntax` 优先级与结合性属性

`@syntax` 支持可选参数列表：

```reduce
@syntax(prec=20, assoc=left)
@syntax(prec=10, assoc=right)
@syntax(prec=5, assoc=nonassoc)
```

| 参数 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `prec` | `u16` (`0..=65535`) | `10` | 绑定优先级（Binding Power），数值越大绑定越紧。例如 `*` (`prec=20`) 紧于 `+` (`prec=10`)，比较 `<` (`prec=5`) 松于 `+`，三元 `?:` (`prec=3`) 更松 |
| `assoc` | `left` \| `right` \| `nonassoc` | `left` | 结合性：`left` 左结合，`right` 右结合（如 `?:` 或幂 `**`），`nonassoc` 禁止同级连写 |

---

## 5. 开放动态语法重载 (`@syntax`)

### 5.1 语法组扩展 (`sym += ...`)

REDUCE 允许用户向公共表达式语法组 `sym`（或自定义非终结符组）开放式追加新语法规则：

```reduce
@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)
```

- `sym += <rule_name> = reduce <SyntaxPattern> ( <Branches> )` 表示将 `<rule_name>` 注册到语法组 `sym` 中。
- 省略 `sym +=` 时，顶层 `@syntax` 规则默认归入主表达式组 `sym`。
- 当同一锚点在 `sym` 中存在多条重载规则时，引擎按规则声明顺序尝试（借助前缀共享决策树与 Packrat 记忆化避免重复解析）。

### 5.2 语法模式元素 (`SyntaxElem`)

| 语法写法 | IR 变体 | 含义 |
| :--- | :--- | :--- |
| `[tok]` | `Anchor(SymbolId)` | 字面锚点（自动注册进 Layer 0 Byte-Trie），如 `[+]`、`[->]`、`[if]`、`[split_head]` |
| `x` | `Hole { name, lazy: false }` | 表达式孔位：按当前优先级上下文递归解析一个子表达式 |
| `'x` | `Hole { name, lazy: true }` | 惰性孔位：解析为 AST 后在右侧构建时标记为惰性/冻结子树 |
| `*1(xs)` | `Variadic { name, min_count: 1, sep_anchor }` | **至少 1 项**的变参重复收集（详见 §5.4） |
| `*0(xs)` | `Variadic { name, min_count: 0, sep_anchor }` | **0 项或多项**的变参重复收集（详见 §5.4） |
| `{ ... }` / `( ... )` / `[ ... ]` | `Group { open, close, elems }` | 结构化界符子模式（详见 §5.5） |
| `$t0` | `InjectVar(SymbolId)` | 捕获源码中的标识符作为待注入的词法绑定名（详见 §5.5 与 §9） |

### 5.3 自动骨架分类（Nud / Led / Juxt）

编译 `@syntax` 规则时，引擎根据 `<SyntaxPattern>` 的前导元素自动将其分类至三张 `O(1)` 派发表：

1. **Nud（Null Denotation，前缀 / 关键词主导）**：模式首元素为 `Anchor` 或定界 `Group`。
   - 例：`[split_head] src [->] {($t0):($t1)} body`
   - 例：`[if] cond [then] t [else] f`
   - 例：`[-] x`（前缀取负）
   - 解析器遇到对应 `AnchorId` 时以数组下标 `O(1)` 派发。
2. **Led（Left Denotation，中缀 / 后缀 / 多段 Mixfix）**：模式首元素为表达式孔位 `Hole`，第二元素为 `Anchor`。
   - 例：`a [+] *1(add_syms)`（同级连写中缀）
   - 例：`c [?] t [:] e`（三元条件 Mixfix）
   - 例：`a [<*>] b`（二元自定义运算符）
   - 例：`x [!]`（后缀运算符）
   - 通过 **Pratt 优先级爬升（Top-Down Operator Precedence）** 解析：**天然消除左递归**，无需文法改写即可在 $O(n)$ 时间完成解析。
3. **Juxt（Juxtaposition，无锚点并列）**：模式以两个连续孔位开头（如 `f x`）。作为最低优先级隐式 Led 规则触发，仅在当前位置不存在更高优先级显式 Led 锚点时生效。

### 5.4 扁平 N 元变参：`*1(...)` vs `*0(...)`

在 REDUCE v0.1 中，中缀模式里的变参收集采用**扁平 N 元元组语义（Flat N-ary Capture）**：

```reduce
@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)
```

当规则形如 `a [sep] *1(xs)` 且优先级为 `prec` 时，解析器在匹配完首个 `a` 与首个 `[sep]` 后，循环贪婪消费后续以同一 `[sep]` 分隔、且每个操作数以 `min_prec = prec + 1`（高于本级）解析的项，将其全部收集为一个**扁平 `Tuple`**：

| 输入源码 | `a` 绑定值 | `add_syms` 绑定值 | `Len(add_syms)` | 产出 AST |
| :--- | :--- | :--- | :--- | :--- |
| `1 + 2` | `1` | `(2,)`（单元素元组） | `1` | `radd(1, (2,))` |
| `1 + 2 + 3` | `1` | `(2, 3)`（二元元组） | `2` | `radd(1, (2, 3))` |
| `1 + 2 + 3 + 4` | `1` | `(2, 3, 4)`（三元元组） | `3` | `radd(1, (2, 3, 4))` |
| `1 + 2 * 3 + 4`（`*` 优先级更高） | `1` | `(mul(2, 3), 4)` | `2` | `radd(1, (mul(2, 3), 4))` |

- **`*1(xs)` 与 `*0(xs)` 的区别**：
  - `*1(xs)` 要求至少捕获 1 个元素；若匹配不到任何元素则该分支失败。
  - `*0(xs)` 允许捕获 0 个元素；当 0 个元素匹配时，绑定为空元组 `()`，`Len(xs) == 0`。
- **为何不自动把单元素元组 `(2,)` 隐式拆箱为标量 `2`？**  
  避免二义性（无法区分“包含 1 个元组的 1-元组 `((2, 3),)`”与“本身就是 2-元组 `(2, 3)`”）。在下游规则中，使用 `head(b)` 在 `where Len(b) == 1` 分支下显式取出单元素，语义 100% 清晰无歧义。

### 5.5 结构化界符模式：`{($t0):($t1)}`

`@syntax` 支持使用 `{...}` 作为结构化子模式容器，用于在源码中精确匹配自定义语法分隔符与绑定标识符。以 `split_head` 为例：

```reduce
@syntax(prec=5, assoc=right)
sym += split_head_sym = reduce [split_head] src [->] {($t0):($t1)} body (
    to #split_head(src) as t let ($t0 = t[0], $t1 = t[1]) in body
)
```

在 `{($t0):($t1)}` 中：
- 外层 `{ ... }` 在元规则中界定一个**复合结构模式片段**（源码中无需真的写出花括号，除非显式写成 `[{]` / `[}]` 锚点）。
- `($t0)` 与 `($t1)` 中的 `$t0` / `$t1` 匹配源码中的**绑定标识符**（如 `a`、`b`），并将其作为 `SymbolId` 捕获。
- 中间的 `:` 匹配字面分隔符锚点 `[:]`。
- 因此源码 `split_head [10, 20, 30] -> a:b (a + Len(b))` 会精确捕获：
  - `src` = `[10, 20, 30]`
  - `$t0` = 标识符 `a`
  - `$t1` = 标识符 `b`
  - `body` = `radd(Var(a), (Len(Var(b)),))`（经由 `+` 与函数调用规则解析得到，再由后续 Pass 折叠并降级为 `iadd(a#1, #len(b#2))`）

---

## 6. AST 项重写规则与调度策略 (`@desugar` / `@lower`)

Layer 2 (`@desugar`) 与 Layer 3 (`@lower`) 及自定义 Pass 均在 Arena AST 上执行纯树项重写。

### 6.1 规则语法

```reduce
@desugar
add_rev = reduce radd(a, b) (
    to add(a, radd(head(b), tail(b))) where Len(b) > 1
    to add(a, head(b))                where Len(b) == 1
)
```

一条规则包含：
- **Pass 注解**：`@desugar`、`@lower` 或自定义 `@pass`；
- **规则名**：`add_rev`（用于 Trace 追踪、诊断与热力计数）；
- **左侧树模式（`TreePat`）**：根节点通常为 `Apply { head, args }`（规则按 `(PassId, HeadSymbolId)` 建桶以实现 `O(1)` 派发）；
- **分支列表（`RuleBranch`）**：由上至下依次求值，支持可选 `let` 局部元绑定与 `where` 守卫，**命中首个守卫为真的分支即执行替换**。

- 分支书写支持两种等价风格：单括号多行块 `( to ... \n to ... )` 或逐分支括起 `(to ... where ...) (to ... where ...)`。

### 6.2 树模式（`TreePat`）种类

| 写法 | 含义 |
| :--- | :--- |
| `x` | 匹配任意单个 AST 节点并绑定到 `x`；若 `x` 在同一模式中重复出现（如 `sub(x, x)`），则要求两处子树满足结构等价 `nodes_equal`（非线性模式） |
| `'x` | 惰性捕获：在子节点规约前拦截并冻结原 AST 子树（见 §7） |
| `*0(xs)` / `*1(xs)` | 匹配参数列表、元组或列表中的 0+ / 1+ 个连续子节点，绑定为 `Tuple` |
| `42` / `1u` / `3.14` / `true` / `"s"` | 精确匹配对应类型与值的字面量节点 |
| `(p1, p2)` / `[p1, p2]` | 匹配定长或带变参的 `Tuple` / `List` 节点 |
| `head(p1, ...)` / `#head(p1, ...)` | 匹配具有指定头符号（及 `is_extern` 标记）的 `Apply` 节点 |

### 6.3 规约顺序与 `nf_epoch` 范式缓存

REDUCE 默认采用**自底向上（Bottom-Up / Innermost-First，“越底越优先”）**策略，并在遇到含惰性参数规则的节点时结合**按需先序拦截**：

1. **范式检查（`O(1)`）**：若节点 `id` 的 `nf_epoch[id] == current_pass_epoch`，说明该节点及其所有子树在当前 Pass 均不可再规约，直接返回。
2. **惰性规则先序拦截**：查询当前节点头符号 `head` 在当前 Pass 的规则桶。若桶中存在 `has_lazy_param == true` 的规则，先按声明顺序尝试匹配这些惰性规则；一旦命中即替换并对新生成的节点继续规约。
3. **子节点递归规约**：按从左到右顺序递归规约所有子节点；若任意子节点发生变化，以新子节点分配替换后的父节点（并自动重算 `TypeTag`）。
4. **当前节点桶匹配**：对子节点均已达范式的当前节点，依次执行桶内已编译的 `MatchOp` 字节码指令；命中则构造右侧模板并继续循环规约新节点。
5. **标记范式**：若所有子节点与当前节点均未命中任何规则，将 `nf_epoch[id] = current_pass_epoch`，此后整个 Pass 中再次访问该共享子树将直接以 `O(1)` 跳过。
6. **安全护栏**：每轮运行均受 `max_steps`（防无限递归）与 `max_nodes`（防指数增殖）保护；超限时清晰返回 `status = "timeout"` 或 `status = "overflow"` 及当前完整 Trace。

---

## 7. 惰性 AST 捕获 (`'x`)、冻结 (`quote`) 与显式触发 (`reduce!`)

在编译期 AST 变换中，默认自底向上规约非常高效，但有时父规则需要**先看到子表达式的原始结构**（例如实现短路条件 `if`、迭代宏 `maxinum`、或者动态检查未经展开的符号形态）。

### 7.1 惰性捕获 `'x`

在模式参数前添加单引号 `'`（如 `reduce maxinum('x)` 或 `reduce if_expr(cond, 'then_branch, 'else_branch)`）：

- 规则编译时会自动标记 `has_lazy_param = true`；
- 重写器到达 `maxinum(...)` 节点时，**不会**先规约其参数 `x`，而是将原始 AST 节点直接绑定到变量 `x`；
- 绑定视图（`BindingView`）中会标注 `lazy: true`，便于在 Playground 显微镜中区分惰性捕获。

### 7.2 显式冻结 `quote(expr)` 与显式触发 `reduce!(...)`

- **`quote(expr)`**：将右侧生成的某棵子树显式包裹为 `NodeKind::Quote(inner)`，使后续规则不再自动下钻进入 `inner` 内部。
- **`reduce!(expr)`**：生成 `NodeKind::ForceReduce { target_pass: None, expr }`。重写器遇到它时，先拆包 `Quote`（若有），再在**当前 Pass** 下主动将 `expr` 规约至不动点并返回结果节点。
- **`reduce!(@pass, expr)`**：生成 `NodeKind::ForceReduce { target_pass: Some(@pass), expr }`，将 `expr` 显式送入指定 Pass（如 `@desugar` 或 `@lower`）规约至不动点。
- **动态规则闭包（`RuleValue`）**：若规则右侧生成了一个一等匿名规则值（`RuleValue(u32)`），它**不会**污染全局规则表或自动生效，必须显式调用 `reduce!(rule_val, target)` 才会作用于 `target` 子树。

### 7.3 典型示例：`maxinum` 惰性递归规约

```reduce
extern #max(Int, Int) -> Int
extern #max(Uint, Uint) -> Uint
extern #max(Double, Double) -> Double

// 多参数变参形式：先通过编译期 `let all = x ++ xs` 打包为元组，再交由单参惰性规则展开
@desugar
maxinum_variadic = reduce maxinum('x, *1(xs)) (
  let all = x ++ xs
  to maxinum(all) where otherwise
)

// 单参数惰性捕获 `'x`：拦截子树提前规约，仅在真正取出元素时用 `reduce!(...)` 按需触发
@desugar
maxinum_iter = reduce maxinum('x) (
  to #max(reduce!(head(x)), maxinum(tail(x))) where isIter(x) && Len(x) > 1
  to reduce!(head(x)) where isIter(x) && Len(x) == 1
  to reduce!(x) where otherwise
)
```

- 当输入为 `maxinum([3, 9, 2, 7])` 时，`'x` 直接捕获未规约列表 `[3, 9, 2, 7]`，`isIter(x) && Len(x) > 1` 成立，递归展开为 `#max(3, #max(9, #max(2, 7)))`；
- 当输入为 `maxinum([3, 1 + 8, 2, 7])` 时，惰性捕获保留内部的 `radd(1, (8,))` 直到被 `reduce!(head(x))` 显式驱动规约为 `add(1, 8)`，最终在 `@lower` 降级为 `#max(3, #max(iadd(1, 8), #max(2, 7)))`；
- 当输入为多参数 `maxinum(3, 9, 2, 7)` 时，先由 `maxinum_variadic` 经 `let all = x ++ xs` 打包为 `maxinum((3, 9, 2, 7))`，再复用同一套 `maxinum_iter` 规则；
- 当输入为标量 `maxinum(42)` 时，命中 `where otherwise` 经 `reduce!(42)` 标量回退为 `42`。

---

## 8. 编译期 `where` 守卫与 `let` 元求值

`where` 守卫与 `let` 元绑定均在**编译期（模式匹配期间）**由 `meta_eval` 直接针对 Arena AST 节点求值，**不会**生成任何运行期代码。

### 8.1 `let` 编译期元绑定

允许在规则分支前通过 `let` 预先计算复用元表达式：

```reduce
@desugar
pack_rule = reduce pack(x, *1(xs)) (
    let xsd = x ++ xs
    to packed(xsd) where Len(xsd) > 2
    to small(xsd)  where otherwise
)
```

- `let` 绑定仅在当前分支的 `where` 守卫与右侧 `to` 模板的元求值位置可见；
- 在右侧模板中，若需要直接嵌入 `meta_eval` 计算出的 AST 节点（如 `head(b)`、`tail(b)`、`x ++ xs`、`Len(b)`），引擎自动识别内置元函数调用并在构造期求值替换。

### 8.2 内置编译期元函数与谓词表

| 类别 | 函数 / 运算符 | 签名与语义 |
| :--- | :--- | :--- |
| **类型谓词** | `isInt(e)` | 当 `type_of(e) == TypeTag::Int` 时返回 `true`（兼容整数字面量与 `extern ... -> Int` 节点） |
| | `isUint(e)` | 当 `type_of(e) == TypeTag::Uint` 时返回 `true` |
| | `isDouble(e)` | 当 `type_of(e) == TypeTag::Double` 时返回 `true` |
| | `isBool(e)` | 当 `type_of(e) == TypeTag::Bool` 时返回 `true` |
| | `isStr(e)` | 当 `type_of(e) == TypeTag::Str` 时返回 `true` |
| | `isTuple(e)` | 当节点为 `NodeKind::Tuple` 时返回 `true` |
| | `isList(e)` | 当节点为 `NodeKind::List` 时返回 `true` |
| | `isIter(e)` | 当节点为 `Tuple` 或 `List`（或 `TypeTag::Custom("Iter")`）时返回 `true` |
| | `isAtom(e)` | 当节点为标量字面量（`Int`/`Uint`/`Double`/`Bool`/`Str`）或 `Var` 时返回 `true` |
| **序列元函数** | `Len(e)` | 返回 `Tuple` 或 `List` 的元素个数（`Int`） |
| | `head(e)` | 返回非空 `Tuple` 或 `List` 的首元素节点；空序列时守卫失败/报错 |
| | `tail(e)` | 返回非空 `Tuple` 或 `List` 去掉首元素后的剩余同容器节点（`Tuple` 仍返回 `Tuple`，`List` 仍返回 `List`） |
| | `a ++ b` | 序列拼接：若任一侧为单元素则自动提升为单元素序列并与另一侧拼接（保持容器类型，默认 `Tuple` / 若含 `List` 则为 `List`） |
| | `t[i]` | 静态下标投影：在 `meta_eval` 中直接取出 `Tuple`/`List` 的第 `i` 项；在 `as t let (...)` 运行期模板中生成 `NodeKind::Index { target: t, index: i }` |
| **算术与比较** | `+`, `-`, `*`, `/`, `%` | 编译期整数/浮点运算与取模（编译期除零/溢出将产生精准诊断错误） |
| | `>`, `<`, `>=`, `<=` | 数值比较，返回 `Bool` |
| | `==`, `!=` | 数值比较或任意两棵 AST 子树的结构等价比较（`nodes_equal`） |
| **逻辑与兜底** | `&&`, `\|\|`, `!` | 短路逻辑与、或、非 |
| | `otherwise` | 恒为 `true` 的兜底守卫，语义上仅当前序分支全部未命中时触发 |

---

## 9. 后置词法上下文绑定注入 (`as t let (...) in body`)

许多高层语法糖（如模式解构、列表劈分 `split_head`、局部 `let` 声明）需要把一个底层 IR 算子的返回值拆解为若干局部变量，并**注入到后续 `body` 子树的词法作用域中**。

### 9.1 规范语法与解构糖

REDUCE v0.1 定义了一等后置上下文绑定注入语法：

```reduce
// 完整显式形式
to #split_head(src) as t let ($t0 = t[0], $t1 = t[1]) in body

// 等价解构语法糖（编译后完全等同于上方形式）
to ($t0, $t1) = #split_head(src) in body
```

其中：
- `init` = `#split_head(src)`：求值一次，结果绑定到匿名/具名临时句柄 `t`（避免重复求值 `src`）；
- `injections` = `[($t0, t[0]), ($t1, t[1])]`：`$t0` 与 `$t1` 是在左侧语法模式 `{($t0):($t1)}` 中捕获的源码标识符（例如 `a` 与 `b`）；
- `body`：在扩展后的词法作用域下求值的主体 AST。

### 9.2 卫生作用域与唯一 `BinderId(u32)`

为彻底杜绝宏展开中经典的**意外变量捕获（Variable Capture）**与**嵌套遮蔽污染**，REDUCE 在构造 `NodeKind::LetBind` 时执行静态 Alpha-绑定解析：

1. 为每个注入变量分配全局单调递增的唯一整数 ID：`BinderId(u32)`（例如外层 `a` 获得 `binder#1`，`b` 获得 `binder#2`）；
2. 遍历 `body` 子树，将所有自由出现的 `Var { name: a, binder: None }` 改写为 `Var { name: a, binder: Some(1) }`，同时跳过已被内层 `LetBind` 同名遮蔽的 `Var`（内层 `a` 拥有自己的 `binder#3`，绝不干扰外层 `binder#1`）；
3. 即使在后续 `@desugar` / `@lower` 过程中 `body` 被进一步重写或移动，节点上携带的 `binder: Some(id)` 始终精确指向其诞生时的词法绑定点。

---

## 10. 目标 IR 与内置验证虚拟机 (Tiny IR VM)

为了形成“规则编写 → AST 降级 → 实际求值验证”的完整闭环，REDUCE 内置微型目标 IR 虚拟机（`ir_vm.rs`）。

### 10.1 内置目标 IR 原语

| 原语 | 语义 | 错误处理 |
| :--- | :--- | :--- |
| `iadd`, `isub`, `imul`, `idiv` | `Int` 二元四则运算 | `idiv(x, 0)` 返回带 `Span` 的除零错误 `division by zero` |
| `uadd` | `Uint` 无符号加法 | 溢出检查 / 类型不匹配报错 |
| `dadd` | `Double` 浮点加法 | 类型不匹配报错 |
| `ilt`, `igt`, `ieq` | `Int` 比较，返回 `Bool` | 类型不匹配报错 |
| `select(cond, t, e)` / `if(cond, t, e)` | 惰性分支求值：仅求值被选中的 `t` 或 `e` | `cond` 非 `Bool` 报错 |
| `#split_head(iter)` | 将非空 `List`/`Tuple` 拆分为二元元组 `(head, tail)` | 空序列报错 `cannot split_head of empty sequence` |
| `#max(a, b)` / `#min(a, b)` | 比较返回较大 / 较小数值 | 类型不匹配报错 |
| `#len(iter)` / `#head(iter)` / `#tail(iter)` | 运行期序列长度、首元素与尾序列 | 空序列报错 |
| `#list(...)` / `#tuple(...)` | 构造运行期列表 / 元组 | — |
| `LetBind` & `Index` | 先求值 `init` 存入 `result_var`，再将每个 `(name, binder_id, rhs)` 压入词法环境栈并求值 `body` | 越界下标报错 |

---

## 11. 四大经典范例与逐步规约 Trace

以下四大范例与仓库 `examples/01..04.rd` 保持逐字一致。

### 范例 1：开放中缀 `+` 重载与多类型 IR 降级 (`examples/01_overloaded_add.rd`)

**规则集**：
```reduce
extern iadd(Int, Int) -> Int
extern uadd(Uint, Uint) -> Uint
extern dadd(Double, Double) -> Double

// Layer 1 (@syntax): Open infix `+` collecting flat N-ary tail `*1(add_syms)`.
// For `1 + 2 + 3`, `a = 1` and `add_syms = (2, 3)`.
@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

// Layer 2 (@desugar): Right-recursive fold from flat tuple to binary `add`.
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
```

**Trace A：`1 + 2 + 3`**

| 步骤 | Pass | 命中规则 | 匹配片段 | 替换结果 | 守卫 / 关键状态 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| 1 | `@syntax` | `add_sym` | `1 + 2 + 3` | `radd(1, (2, 3))` | 扁平 N 元捕获 `a=1, add_syms=(2, 3)` |
| 2 | `@desugar` | `add_rev` | `radd(1, (2, 3))` | `add(1, radd(2, (3,)))` | `Len((2, 3)) > 1 => true` |
| 3 | `@desugar` | `add_rev` | `radd(2, (3,))` | `add(2, 3)` | `Len((3,)) == 1 => true`；整树为 `add(1, add(2, 3))` |
| 4 | `@lower` | `lower_add` | `add(2, 3)` | `iadd(2, 3)` | 自底向上先命中内层；`isInt(2) && isInt(3) => true`；新节点缓存 `TypeTag::Int` |
| 5 | `@lower` | `lower_add` | `add(1, iadd(2, 3))` | `iadd(1, iadd(2, 3))` | `isInt(1) && isInt(iadd(2, 3)) => true`（`O(1)` 读缓存） |
| — | `IR VM` | — | `iadd(1, iadd(2, 3))` | **`6 : Int`** | 收敛求值验证通过 |

**多类型重载验证**：
- `1u + 2u + 3u` → `uadd(1u, uadd(2u, 3u))` → **`6u : Uint`**
- `1.5 + 2.5 + 3.0` → `dadd(1.5, dadd(2.5, 3.0))` → **`7.0 : Double`**

---

### 范例 2：`split_head` 后置词法上下文注入 (`examples/02_split_head_inject.rd`)

**规则集**：
```reduce
extern #split_head(List) -> Tuple
extern #len(List) -> Int
extern iadd(Int, Int) -> Int

// Layer 1 (@syntax): Open mixfix `split_head src -> a:b body` with structured binder group `{($t0):($t1)}`.
@syntax(prec=5, assoc=right)
sym += split_head_sym = reduce [split_head] src [->] {($t0):($t1)} body (
  to #split_head(src) as t let ($t0 = t[0], $t1 = t[1]) in body
)

@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

// Layer 2 (@desugar): Fold variadic `radd` to binary `add`.
@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

// Layer 3 (@lower): Lower `Len` and `add` to Target IR primitives.
@lower
lower_len = reduce Len(xs) (
  to #len(xs)
)

@lower
lower_add = reduce add(a, b) (
  to iadd(a, b) where isInt(a) && isInt(b)
  to iadd(a, b) where otherwise
)
```

**Trace：`split_head [10, 20, 30] -> a:b (a + Len(b))`**

| 步骤 | Pass | 命中规则 | 变化详情 | 词法与作用域说明 |
| :--- | :--- | :--- | :--- | :--- |
| 1 | `@syntax` | `add_sym` | `a + Len(b)` → `radd(a, (Len(b),))` | 先解析 `body` 内部表达式 |
| 2 | `@syntax` | `split_head_sym` | `split_head [10, 20, 30] -> a:b ...` → `let t = #split_head([10, 20, 30]) in (a#1 = t[0], b#2 = t[1]) => radd(a#1, (Len(b#2),))` | `$t0="a"` 分配 `binder#1`，`$t1="b"` 分配 `binder#2`，`body` 中自由变量完成卫生绑定 |
| 3 | `@desugar` | `add_rev` | `radd(a#1, (Len(b#2),))` → `add(a#1, Len(b#2))` | `Len((Len(b#2),)) == 1 => true` |
| 4 | `@lower` | `lower_len` | `Len(b#2)` → `#len(b#2)` | 自底向上先命中内层 `Len`，`#len` 缓存 `TypeTag::Int` |
| 5 | `@lower` | `lower_add` | `add(a#1, #len(b#2))` → `iadd(a#1, #len(b#2))` | 命中 `otherwise`（因绑定变量 `a#1` 编译期为 `Unknown`）降级为 `iadd` |
| — | `IR VM` | — | `#split_head([10, 20, 30])` → `(10, [20, 30])`；`a#1=10`, `b#2=[20, 30]`；`iadd(10, #len([20, 30]))` | **`12 : Int`** |

**嵌套遮蔽卫生验证**：
- `split_head [10, 20, 30] -> a:b (a + (split_head b -> a:rest (a + Len(rest))))`  
  外层 `a` 持有 `binder#1`（值 `10`），内层 `a` 持有全新 `binder#3`（值 `20`），`rest` 持有 `binder#4`（值 `[30]`），两者完全隔离互不捕获，VM 求值为 `10 + (20 + 1)` = **`31 : Int`**。

---

### 范例 3：`maxinum` 惰性捕获与递归展开 (`examples/03_maxinum_lazy.rd`)

**规则集**：
```reduce
extern #max(Int, Int) -> Int
extern #max(Uint, Uint) -> Uint
extern #max(Double, Double) -> Double
extern iadd(Int, Int) -> Int
extern dadd(Double, Double) -> Double

// Optional `+` syntax so expressions inside lazy `maxinum([3, 1 + 8, 2, 7])` demonstrate deferred reduction.
@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

// Multi-argument `maxinum('x, *1(xs))` uses compile-time `let all = x ++ xs` to pack into a Tuple.
@desugar
maxinum_variadic = reduce maxinum('x, *1(xs)) (
  let all = x ++ xs
  to maxinum(all) where otherwise
)

// Lazy capture `'x` intercepts before bottom-up child reduction; `reduce!(...)` triggers reduction on demand.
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
```

**Trace A：`maxinum([3, 9, 2, 7])`**

| 步骤 | Pass | 命中规则 | 匹配片段 | 替换结果 | 绑定与守卫 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| 1 | `@desugar` | `maxinum_iter` | `maxinum([3, 9, 2, 7])` | `#max(3, maxinum([9, 2, 7]))` | `'x = [3, 9, 2, 7]` (`lazy=true`), `isIter(x) && Len(x) > 1 => true`；`reduce!(3)` 为 `3` |
| 2 | `@desugar` | `maxinum_iter` | `maxinum([9, 2, 7])` | `#max(9, maxinum([2, 7]))` | `'x = [9, 2, 7]` (`lazy=true`), `Len(x) == 3 > 1` |
| 3 | `@desugar` | `maxinum_iter` | `maxinum([2, 7])` | `#max(2, maxinum([7]))` | `'x = [2, 7]` (`lazy=true`), `Len(x) == 2 > 1` |
| 4 | `@desugar` | `maxinum_iter` | `maxinum([7])` | `7` | `'x = [7]` (`lazy=true`), `isIter(x) && Len(x) == 1 => true` |
| — | `IR VM` | — | `#max(3, #max(9, #max(2, 7)))` | **`9 : Int`** | 收敛求值验证通过 |

**其余典型表达式验证**：
- `maxinum(3, 9, 2, 7)` → 先由 `maxinum_variadic` 打包为 `maxinum((3, 9, 2, 7))`，再展开为 `#max(3, #max(9, #max(2, 7)))` → **`9 : Int`**
- `maxinum([3, 1 + 8, 2, 7])` → `'x` 延迟 `1 + 8` 直到 `reduce!(head(x))` 展开为 `add(1, 8)`，最终 `@lower` 降级为 `#max(3, #max(iadd(1, 8), #max(2, 7)))` → **`9 : Int`**
- `maxinum(42)` → 命中 `otherwise` 走 `reduce!(42)` → **`42 : Int`**

---

### 范例 4：自定义多段 Mixfix 与运算符 (`examples/04_custom_mixfix.rd`)

**规则集**：
```reduce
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

// Layer 1 (@syntax): Layered precedences for prefix mixfix, ternary mixfix, comparisons, `+`, and `<*>`.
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

// Layer 2 (@desugar): Right-associative fold for `+`.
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
```

**Trace：`1 < 2 ? 10 + 20 : 99`**

| 步骤 | Pass | 命中规则 | 产出 AST | 优先级与守卫说明 |
| :--- | :--- | :--- | :--- | :--- |
| 1 | `@syntax` | `lt_sym` | `lt(1, 2)` | `prec=6` 紧于 `?:` (`prec=4`) |
| 2 | `@syntax` | `add_sym` | `radd(10, (20,))` | `prec=10` 紧于 `?:` (`prec=4`) |
| 3 | `@syntax` | `ternary_expr` | `cond_if(lt(1, 2), radd(10, (20,)), 99)` | 多段 Led Mixfix 一次性闭合 |
| 4 | `@desugar` | `add_rev` | `cond_if(lt(1, 2), add(10, 20), 99)` | `Len((20,)) == 1 => true` |
| 5 | `@lower` | `lower_lt` | `cond_if(ilt(1, 2), add(10, 20), 99)` | `isInt(1) && isInt(2) => true`；`ilt` 缓存 `TypeTag::Bool` |
| 6 | `@lower` | `lower_add` | `cond_if(ilt(1, 2), iadd(10, 20), 99)` | `isInt(10) && isInt(20) => true`；`iadd` 缓存 `TypeTag::Int` |
| 7 | `@lower` | `lower_cond` | `select(ilt(1, 2), iadd(10, 20), 99)` | `isBool(ilt(1, 2)) => true`（`O(1)` 读缓存） |
| — | `IR VM` | — | `select(true, 30, 99)` → **`30 : Int`** | 同样支持：`if 1 < 2 then 10 <*> 3 else 99` → `select(ilt(1, 2), imul(10, 3), 99)` → **`30 : Int`**；`if 5 == 5 then 2 <*> 3 + 4 else 0` → `select(ieq(5, 5), iadd(imul(2, 3), 4), 0)` → **`10 : Int`** |

---

## 12. 附录：REDUCE v0.1 元规则 EBNF 文法

```ebnf
Program      ::= { TopDecl } ;
TopDecl      ::= ExternDecl | PassesDecl | RuleDecl ;

ExternDecl   ::= "extern" [ "#" ] Ident "(" [ TypeList ] ")" "->" TypeName ;
TypeList     ::= TypeName { "," TypeName } ;
TypeName     ::= Ident ;

PassesDecl   ::= "passes" "[" PassRef { "," PassRef } "]" ;
PassRef      ::= "@" Ident ;

RuleDecl     ::= PassAttr [ Ident "+=" ] Ident "=" "reduce" Pattern ( "(" { Branch }+ ")" | { "(" Branch ")" }+ ) ;
PassAttr     ::= "@" Ident [ "(" AttrArg { "," AttrArg } ")" ] ;
AttrArg      ::= Ident "=" ( IntLit | Ident ) ;

(* 当 Pass 为 @syntax 时 Pattern 按 SyntaxPat 解析；否则按 TreePat 解析 *)
Pattern      ::= SyntaxPat | TreePat ;

SyntaxPat    ::= { SyntaxElem }+ ;
SyntaxElem   ::= "[" AnchorChars "]"
               | ( "*0" | "*1" ) "(" [ "'" ] Ident ")"
               | "{" SyntaxPat "}"
               | "(" SyntaxPat ")"
               | "$" Ident
               | "'" Ident
               | Ident ;

TreePat      ::= Literal
               | "'" Ident
               | ( "*0" | "*1" ) "(" Ident ")"
               | "(" [ TreePatList ] ")"
               | "[" [ TreePatList ] "]"
               | [ "#" ] Ident [ "(" [ TreePatList ] ")" ] ;
TreePatList  ::= TreePat { "," TreePat } [ "," ] ;

Branch       ::= { LetMeta } "to" Template [ "where" GuardExpr ] ;
LetMeta      ::= "let" Ident "=" MetaExpr ;

Template     ::= TemplateAtom [ "as" Ident "let" "(" InjectList ")" "in" Template ]
               | "(" InjectTuple ")" "=" TemplateAtom "in" Template ;
InjectList   ::= InjectItem { "," InjectItem } ;
InjectItem   ::= "$" Ident "=" MetaExpr ;
InjectTuple  ::= "$" Ident { "," "$" Ident } ;

TemplateAtom ::= Literal
               | "$" Ident
               | "quote" "(" Template ")"
               | "reduce!" "(" [ PassRef "," ] Template ")"
               | "(" [ TemplateList ] ")"
               | "[" [ TemplateList ] "]"
               | [ "#" ] Ident [ "(" [ TemplateList ] ")" ]
               | TemplateAtom "[" IntLit "]" ;
TemplateList ::= Template { "," Template } [ "," ] ;

GuardExpr    ::= "otherwise" | MetaExpr ;
MetaExpr     ::= LogicOr ;
LogicOr      ::= LogicAnd { "||" LogicAnd } ;
LogicAnd     ::= Equality { "&&" Equality } ;
Equality     ::= Rel { ( "==" | "!=" ) Rel } ;
Rel          ::= Concat { ( "<" | "<=" | ">" | ">=" ) Concat } ;
Concat       ::= Add { "++" Add } ;
Add          ::= Mul { ( "+" | "-" ) Mul } ;
Mul          ::= Unary { ( "*" | "/" | "%" ) Unary } ;
Unary        ::= ( "!" | "-" ) Unary | Postfix ;
Postfix      ::= Primary { "[" IntLit "]" } ;
Primary      ::= Literal
               | Ident [ "(" [ MetaExpr { "," MetaExpr } ] ")" ]
               | "(" MetaExpr ")"
               | "[" [ MetaExpr { "," MetaExpr } ] "]" ;
```
