# Open Dynamic Syntax & Large-Scale Term Rewriting: Algorithmic Frontiers for REDUCE v0.2

> **给算法大师（6.2Astra）与 REDUCE v0.2 演进的硬核算法问题书**  
> *Formal Problem Brief: Separating what REDUCE v0.1 already solves in high performance from the four genuine algorithmic frontiers in adaptive open syntax, guard-disambiguated parsing, scannerless delimiters, and large-scale variadic rule indexing.*

---

## 0. 文档目的与阅读指南

REDUCE (`reduce-lang`) 是一门以**开放动态语法（Open Dynamic Mixfix Syntax）**与**分阶段编译期 AST 项重写（Staged AST Lowering）**为核心的语言。

在很多“可扩展语法语言”的设计讨论中，容易混淆两类问题：
- **已被成熟工程算法彻底驯服的伪难题**（如无硬编码词法扫描、用户自定义中缀/多段 Mixfix、左递归消除、常规多分支回溯、重复子树遍历）；
- **在放松静态文法/无歧义词法/小规模规则集假设后，真正撞上形式语言理论与数据结构下界的硬核难题**。

本文档严格划清这两条界线：
1. **§1 明确列出 REDUCE v0.1 已经以工业级复杂度解决的能力与四个隐含边界假设**；
2. **§2–§5 逐一打破这四个假设，将 REDUCE v0.2 面临的四大前沿算法挑战形式化**——每个前沿均给出**数学模型、朴素算法失效原因、具体对抗性输入（Adversarial Input）、候选理论路线、以及向 6.2Astra 抛出的精准开放问题**；
3. **§6 给出统一的复杂度对比矩阵与 v0.2 基准压测设计**。

---

## 1. 基线：REDUCE v0.1 已经高速解决的问题

在 **v0.1** 中，通过六级编译期与运行期数据结构协同，引擎已经彻底避开了朴素递归下降解析器与朴素 AST 遍历的指数/二次退化：

| 子系统 | v0.1 核心数据结构与算法 | 时间复杂度 | 空间复杂度 | 解决的工程痛点 |
| :--- | :--- | :--- | :--- | :--- |
| **L0 词法扫描** | **动态锚点 Byte-Trie**（紧凑数组转移表，Longest-Match） | 建表 $O(\sum \|a_i\|)$；扫描 $O(n)$ | $O(\sum \|a_i\| \cdot \|\Sigma_{\text{active}}\|)$ | 零硬编码运算符词法表，任意注册 `[+]`、`[->]`、`[<*>]`、`[split_head]` |
| **L0 括号索引** | **单遍配对跳表** `bracket_pair: Vec<u32>` | 预计算 $O(n)$；跨越任意平衡括号子树 $O(1)$ | $O(n)$ | 试探多段 Mixfix / 结构化模式时免重复扫描嵌套括号 |
| **L1 开放解析（快路径）** | **自动骨架分类（Nud / Led / Juxt）+ Pratt-Mixfix 优先级爬升** | 确定性路径严格 $O(n)$ | $O(d_{\text{depth}})$ | 天然消除左递归，支持任意用户中缀、前缀、后缀与多段 Mixfix（`if-then-else`、`?:`） |
| **L1 开放解析（重载回溯）** | **前缀共享规则决策树 + 紧凑 Packrat Memo Table** `(pos, group_id)` | 最坏 $O(n \cdot \|G\|)$ 多项式界 | $O(n \cdot \|G\|)$ | 同一锚点下多条 `sym +=` 重载或嵌套 `{($t0):($t1)}` 回溯绝不发生 $O(2^n)$ 指数爆炸 |
| **L2/L3 AST 重写** | **Arena AST (`NodeId(u32)` + `SymbolId(u32)`) + `(PassId, HeadSymbolId)` 分桶字节码 `Vec<MatchOp>`** | 单节点匹配 $O(\|B_h\| \cdot \|p\|)$，零堆分配 | 连续扁平 `Vec` | 一次解析后永不回退文本，4 字节整数头符号派发 |
| **L2/L3 范式加速** | **Normal-Form 时代戳缓存 `nf_epoch: Vec<u32>`** | 已收敛子树再次访问 $O(1)$ 直接跳过 | $O(\|V_{\text{arena}}\|)$ | 自底向上多步规约中消除大规模未变动子树的重复遍历 |

### v0.1 的四条隐含边界假设（v0.2 突破口）

v0.1 的 $O(n)$ / 低次多项式性能建立在以下四条清晰的静态假设之上：

1. **静态编译单元文法**：所有 `@syntax` 规则在解析目标源码前集中编译完毕，解析字节流中途不修改锚点 Trie 与文法表；
2. **语法-语义单向解耦**：`@syntax` 阶段的语法歧义仅由 `(prec, assoc)` 与声明序决定，不依赖下游 `@lower` 阶段的 `TypeTag` 或 `where` 类型谓词反向消歧；
3. **贪婪最长匹配词法无歧义**：用户注册的 `[anchor]` 集合在贪婪最长匹配（Maximal Munch）下与合法源码不产生词法级切分冲突；
4. **中等规模单头规则桶**：单个 `(PassId, HeadSymbolId)` 桶内的规则数 $|B_h|$ 较小（$\lesssim 10^2$），线性扫描桶内字节码的常数足够低。

**当这四条假设被逐一打破时，就产生了下面四个真正的硬核算法前沿。**

---

## 2. 前沿一：解析期动态语法注入与增量重分词（Mid-Parse Adaptive Grammars & Incremental Re-lexing）

### 2.1 问题形式化定义

设源字节流为 $S[0..n)$，初始文法为 $G_0 = (A_0, R_0)$，其中 $A_0 \subset \Sigma^+$ 为已注册动态锚点集合，$R_0$ 为 `@syntax` 规则集。

在解析推进至字节位置 $p \in (0, n)$ 时，一条刚刚解析完成的顶层声明或局部宏块（例如 `with_syntax ... in ...` 或由 `reduce` 动态产出的新语法规则）向当前作用域注入了新规则 $r_{\text{new}}$，其中包含新锚点 $\alpha_{\text{new}} \notin A_t$（且可能包含新的自定义配对界符 $(\alpha_{\text{open}}, \alpha_{\text{close}})$），使得剩余后缀 $S[p..n)$ 必须在更新后的文法 $G_{t+1} = (A_t \cup \{\alpha_{\text{new}}\}, R_t \cup \{r_{\text{new}}\})$ 下立刻生效。离开词法块时还可能触发**作用域回滚** $G_{t+1} \to G_t$。

**核心目标**：在经历 $k$ 次在线规则注入与回滚的单个文件（长度 $n$）中，维护正确的词法流、括号配对跳表与 Packrat 缓存，避免 $O(k \cdot n) = \Theta(n^2)$ 退化。

### 2.2 为何朴素方案会失效

1. **全量重分词退化**：v0.1 在 Layer 0 将整个 $S[0..n)$ 一次性扫描为 `Vec<RawToken>` 与 `bracket_pair`。一旦在 $p$ 处注入新锚点 $\alpha_{\text{new}}$，如果重建 Trie 并重扫 $S[p..n)$，当一个大文件包含 $k = \Theta(n)$ 个局部语法定义块（如领域 DSL 模板或定理证明脚本）时，总时间直接退化为 $\Theta(n^2)$。
2. **括号跳表全局连锁失效**：如果新注入的锚点吞并了原本被视作独立界符的字符（例如注入 `[<|]` 或 `[{(]` 吃掉了原本的 `{`），整棵后缀的 `bracket_pair` 栈配对关系可能产生非局部级联偏移。
3. **Packrat Memo 跨边界污染**：若解析器在位置 $q < p$ 的某条试探分支中，通过 Lookahead 窥探到了 $\ge p$ 的 Token 并写入 Memo 表，则在 $G_t \to G_{t+1}$ 后，凡 `max_read_pos >= p` 的记忆化条目全部失效，直接清空全表又会导致 $O(k \cdot n \cdot |G|)$ 退化。

### 2.3 对抗性输入示例

```reduce
// 第 1..k 层嵌套局部语法块，每层向剩余字节流注入更长且前缀重叠的锚点：
syntax_block [>]   := gt_op   in
syntax_block [>>]  := shr_op  in
syntax_block [>>=] := bind_op in
...
// 同时把原有字符重组合为自定义配对界符：
syntax_block [{|] .. [|}] := record_lit in
    {| a >>= b >> c > d |}   // 在不同作用域深度下，同一后缀的切分与括号匹配完全不同
```

更极端的对抗构造：一个 $n = 10^5$ 字节的文件中，前部交错放置 $k = 5{,}000$ 条极短的 `syntax_def` 声明，每次新增一个与后缀高频字符（如 `<`、`>`、`-`）共享前缀的新锚点，迫使朴素实现执行 $5{,}000 \times 10^5 = 5 \times 10^8$ 字节重复扫描。

### 2.4 候选算法路线

1. **按需前沿惰性分词（Frontier-Driven Lazy Lexing）**：放弃全缓冲一次性预分词，改用单调前进的字节游标 `lex_frontier` 仅在解析器真正请求下一个 Token 时通过**持久化 / 可回滚 Byte-Trie（Persistent / Undo-Log Trie）**按需切分；仅在回溯跨过已缓存窗口时复用环形 Token 缓冲。
2. **Wagner–Graham 增量重分词边界收敛**：参考增量编译器（Tim Wagner / Tree-sitter）理论，当锚点集在 $p$ 变化时，若维护分块 Token 序列（Rope / B-Tree），重分词只需持续到新切分边界与旧 Token 边界重新同步且状态机无跨界 lookahead 依赖即可停止（Lookback/Lookahead 收敛定理）。
3. **分块平衡括号索引（Dynamic Balanced Parentheses / Chunked Fenwick Tree）**：在动态词法流上放弃静态平铺 `bracket_pair: Vec<u32>`，改用支持 $O(\log n)$ 区间最小前缀和查询（Range Min-Excess）的线段树/B-Tree 维护每类括号的净平衡度 `(min_excess, total_delta)`，从而在局部 Token 替换后以 $O(\log n)$ 恢复任意位置到配对闭括号的跳转。
4. **基于 `(grammar_epoch, max_read_byte)` 的精确 Packrat 失效**：给每个 Memo 条目记录 `read_end` 与 `grammar_epoch`，局部语法作用域变更只使 `read_end > p` 或处于新 epoch 内的键失效，避免整表清空。

### 2.5 给 6.2Astra 的开放问题

> **Q1.1**：在允许任意多字符锚点插入与词法作用域回滚（栈式 `push_syntax` / `pop_syntax`）的前提下，是否存在一种数据结构使 $k$ 次语法注入 + 全文件解析（含 $O(\log n)$ 括号跳转）的均摊总复杂度严格保持在 $O((n + k) \log n)$？  
> **Q1.2**：为了保证括号平衡索引的局部修复不超过 $O(\log n)$，应对用户可动态注入的自定义配对界符施加哪条**最弱充分限制**（例如禁止跨块改变未闭合外层界符的词法切分）？

---

## 3. 前沿二：类型守卫驱动的 SPPF 森林裁剪（Guard-Disambiguated SPPF / GLR-Earley Forest Pruning）

### 3.1 问题形式化定义

考虑 `@syntax` 规则集 $R_{\text{syn}}$ 与下游 `@desugar` / `@lower` 规则集 $R_{\text{rew}}$（含 `extern` 静态类型签名与 `where` 守卫）。

当两棵互异的语法解析树 $T_1 \neq T_2$ 都能覆盖同一输入片段 $S[i..j)$ 时，若仅凭纯语法信息无法判定哪棵合法，而合法性取决于下游 `where` 守卫（例如“子树 $a$ 经 `@desugar` 后在 `@lower` 处满足 `isInt(a)`”，或“`f` 在符号表中是类型构造器而非普通函数”），则称该歧义为**类型守卫依赖型语法歧义（Guard-Dependent Ambiguity）**。

**核心目标**：在存在多个串联或嵌套的守卫依赖型歧义点时，**不显式枚举指数级解析树**，而是在压缩共享结构（SPPF: Shared Packed Parse Forest）上完成类型传播与守卫裁剪，将所有不满足 `where` 谓词的伪分支尽早剪除，最终输出唯一合法 AST 或精确报告真歧义诊断。

### 3.2 为何朴素方案会失效

1. **Catalan 指数爆炸**：若输入中出现 $m$ 个连续或嵌套的二义性结构，合法语法树数量可达 $C_m = \frac{1}{m+1}\binom{2m}{m} = \Theta(4^m / m^{3/2})$。对每棵候选树独立运行 `@desugar` + `@lower` 检查 `where` 守卫将直接指数爆炸。
2. **上下文/惰性耦合破坏纯局部裁剪**：REDUCE 的 `where` 守卫不仅依赖自底向上的 `TypeTag`，还可能依赖外层 `split_head ... as t let ($t0 = ...)` 注入的词法绑定类型，或经过 `'x` 惰性捕获后才展开的结构，导致简单的纯自底向上语义动作无法覆盖全部场景。

### 3.3 对抗性输入示例

1. **经典泛型尖括号 vs 比较运算符 + 逗号元组**：
   ```reduce
   // 当 f 是函数、a/b/c 是 Int 时，这是二元元组 (ilt(x, a), igt(b, d))；
   // 当 x 是泛型构造器、a/b 是类型参数时，这是泛型调用 x<a, b>(d)。
   x < a, b > (y < c, d > (z < e, f > (0)))
   ```
   仅串联 15 层即可产生 $2^{15} = 32{,}768$ 种语法切分，而在 REDUCE 中只有下游 `@lower` 的 `where isInt(...)` vs `where isType(...)` 守卫知道哪一条合法。
2. **结构化界符 `{($t0):($t1)}` vs 类型标注 `a : Int`**：
   当同时注册中缀类型标注 `x [:] T` 与头尾绑定 `{($t0):($t1)}` 或三元 `c [?] a [:] b` 时，输入 `cond ? split_head xs -> h:t (h : Int) : 0` 在没有括号时会在 `:` 处产生多义归属。

### 3.4 候选算法路线

1. **Fork-on-Ambiguity 混合 Pratt + Binarized SPPF**：
   - 保持 99% 无歧义片段走 v0.1 的零分配 $O(n)$ Pratt 快路径；
   - 仅当某个 `(pos, prec)` 处存在两条以上同等优先级的合法 `@syntax` 归约时，局部“分叉”构造 **Binarized SPPF**（借鉴 Tomita GLR / Scott–Johnstone GLL / Leo-Earley，最坏空间 $O(n^3)$，对几乎确定性文法保持 $O(n)$）。
2. **SPPF 上的单调格抽象类型传播（Lattice TypeTag Propagation over Packed Nodes）**：
   - 将单节点的 `TypeTag` 推广为幂集/格值 $\tau(u) \subseteq \mathcal{T}$：对于 SPPF 的 OR 打包节点 $u = p_1 \lor p_2$，其可能类型集合为 $\tau(u) = \tau(p_1) \cup \tau(p_2)$；
   - 在提取具体树之前，直接在 SPPF DAG 上运行**抽象版 `@lower` 守卫检查**：若某打包分支 $p_i$ 要求 `where isInt(a)` 而 $\text{Int} \notin \tau(a)$，立即将 $p_i$ 剪枝！若剪枝后全图仅剩单路径，即在多项式时间内完成消歧。
3. **带需求驱动记忆化的森林重写（Forest-Aware Partial Desugaring）**：
   - 对于必须先经 `@desugar` 才能暴露 `TypeTag` 的分支，将 `@desugar` 提升为在 SPPF 共享子图上执行的规则重写（类似 E-Graph 的共享等价节点），避免在相同子树上重复脱糖。

### 3.5 给 6.2Astra 的开放问题

> **Q2.1**：能否设计一个 **“零税率分叉（Zero-Tax Forking）”的 Pratt-to-SPPF 混合算法**——即在无歧义源码上与纯 Pratt 性能完全一致（无 SPPF 节点分配），仅在真正触发同级歧义的最小子跨度 $[i, j)$ 上构造局域 SPPF 并在父级合并回普通 Arena AST？  
> **Q2.2**：当 `where` 守卫同时包含**自底向上 `TypeTag`** 与**自顶向下注入绑定环境 $\Gamma$（来自 `as t let ($t0 = ...)`）**时，SPPF 剪枝是否仍是多项式时间？若存在双向依赖，何时退化为 NP-Complete（类比多态类型消歧），如何界定一个**可判定的多项式可解片段（Tractable Fragment）**？

---

## 4. 前沿三：无分词器重叠多字符界符与无空格歧义（Scannerless Overlapping Multi-Char Delimiters）

### 4.1 问题形式化定义

设用户通过 `@syntax` 自由注册了一组字面锚点 $A \subset \Sigma^+$，其中包含大量**前缀重叠、后缀重叠、子串嵌套**的多字符符号，且输入源码允许无空格黏连（例如 C++/Rust 风格的 `Vec<List<Int>>`、Haskell 风格的自定义运算符、`{|a:b|}` 自定义记录括号）。

记最长锚点长度为 $L_{\max} = \max_{\alpha \in A} |\alpha|$。

v0.1 的 Layer 0 使用 **贪婪最长匹配 Byte-Trie（Maximal Munch）**，其时间严格为 $O(n)$，但它**不是完备的（Incomplete）**：存在合法程序，其唯一正确解析要求把某段连续字符切分为**非最长**的锚点序列。

**核心目标**：在避免全字符级 Scannerless GLR（SGLR，常数与内存开销过高）的前提下，给出既能处理重叠多字符界符（尤其是嵌套闭括号 `>>`、`>>>`、`||}` 等）、又能保持近线性时间复杂度的词法-语法协同方案，并给出编译期静态可检测的无歧义充分条件。

### 4.2 为何朴素方案会失效

1. **纯贪婪最长匹配误杀合法输入**：当同时注册 `[<]`、`[>]`、`[>>]`、`[>>>]` 时，输入 `Vec<List<Int>>` 末尾的 `>>` 被 Byte-Trie 贪婪吞成单个 `Anchor(">>")`（右移运算符），导致内层与外层 `<` 全部找不到闭合 `>` 而语法报错。
2. **朴素词法回溯指数爆炸**：如果允许扫描器在所有可能前缀处自由回溯（如把 `>>>` 试探切分为 `>>>`、`>>`+`>`、`>`+`>>`、`>`+`>`+`>`），对长度为 $m$ 的连续符号串，切分方式满足广义 Fibonacci 递推 $F(m) = \Theta(\phi^m)$，迅速陷入 $O(2^n)$ 退化。
3. **无边界自定义多字符括号的配对歧义**：当用户同时注册 `[{]`、`[}]`、`[|]`、`[{|]`、`[|}]` 时，`{|{a|b}|}` 中的 `|}` 可能是内层位或 `|` 接 `}`，也可能是外层 `{|` 的闭合符 `|}`。

### 4.3 对抗性输入示例

| 编号 | 已注册重叠锚点集合 $A$ | 对抗性无空格输入 | 冲突本质 |
| :--- | :--- | :--- | :--- |
| **C1** | `[<]`, `[>]`, `[>>]`, `[>>>]` | `F<G<H<Int>>>` vs `a >>> 2` | 闭括号堆叠与多字符移位符冲突 |
| **C2** | `[{]`, `[}]`, `[|]`, `[{|]`, `[|}]`, `[:]` | `{|{a:b|c}|}` | 内层中缀 `\|` 与外层闭界符 `\|}` 边界黏连 |
| **C3** | `[-]`, `[--]`, `[---]` | `a---b` vs `a----b` | 前缀一元负号与后缀/中缀多字符减号的切分二义 |
| **C4** | `[+]`, `[++]`, `[<]`, `[<=]`, `[<=>]`, `[->]` | `a<=>b->c++d` vs `a<-b` | 局部最长匹配吃掉后续规则必需的前缀字符 |

### 4.4 候选算法路线

1. **局部 Token-Lattice DAG + 括号栈上下文劈分（Context-Sensitive Token Splitting）**：
   - 对非黏连常规字符仍输出单链 Token；仅在多锚点重叠的连续符号簇（长度 $m$）上，由 Byte-Trie 配合 **Aho–Corasick 失配边**生成紧凑 **Token DAG**（边数严格受限于 $O(n \cdot L_{\max})$，而非 $O(2^n)$ 路径）；
   - Pratt/Mixfix 解析器在当前状态掌握**活跃预期闭锚点集合** `ExpectedClose`（例如当前正处于 `< ... >` 内部，栈顶期待 `>`）；遇到 `Anchor(">>")` 时，仅当其前缀命中 `ExpectedClose` 时执行 $O(1)$ **按需词法劈分（Schrödinger Split）**，将其拆为 `>` + 剩余 `>` 而不回溯整个流。
2. **编译期重叠冲突静态诊断（Static Unambiguity Checker）**：
   - 在 `compile_rules` 阶段对锚点集 $A$ 运行改进版 **Sardinas–Patterson 唯一可译性 / 重叠前缀-后缀交集检测**（复杂度 $O(|A|^2 \cdot L_{\max})$）；
   - 将锚点划分为“严格安全集（无跨角色重叠）”与“受控劈分集（如配对闭界符可被上下文劈分）”，对真正不可线性消歧的危险组合（如 `a---b` 同时注册后缀 `--` 与前缀 `-` 且同级无空格）在规则编译期直接发出精准冲突警告。

### 4.5 给 6.2Astra 的开放问题

> **Q3.1**：对于开放注册的锚点集合 $A$ 与配对界符集合 $D \subseteq A \times A$，能否刻画一条**可在 $O((\sum |\alpha|)^2)$ 时间内静态判定的充要（或强充分）条件**，保证“Byte-Trie + 活跃括号栈按需劈分 + 局域 Token DAG”对任意合法输入都在严格 $O(n \cdot L_{\max})$ 时间内完备解析？  
> **Q3.2**：在无空格黏连的符号簇（如 `a<=>-b` 或 `{|x|}`）中，上下文反馈集合 `FOLLOW(state)` 最小需要传递多少比特信息给扫描器，才能兼顾 **Packrat 记忆化键的紧凑性**（不因把整条解析栈编码进 Memo Key 而破坏 $O(n)$ 空间界）？

---

## 5. 前沿四：超大规模变参/非线性规则的联合索引与等价饱和（Large-Scale Multi-Pass Rule Indexing & E-Graphs）

### 5.1 问题形式化定义

当 REDUCE 从教学/原型规模（$R \approx 10\text{--}50$ 条规则）扩展到完整工业编译器前端（$R \ge 1{,}000\text{--}10{,}000$ 条规则，覆盖语言标准库宏、多目标后端指令选择、代数化简、类型特化）时，单个多态头符号（如 `add`、`apply`、`Tuple`、`List`、`eval`、`match`）对应的规则桶规模 $|B_h|$ 会急剧膨胀到数百甚至上千条。

同时，REDUCE 的规则同时具备四项令传统模式匹配编译棘手的特性：
1. **变参切片**：模式中允许 `*0(xs)` / `*1(xs)` 匹配任意连续子序列；
2. **非线性约束（Non-Linear Patterns）**：同一变量多次出现（如 `sub(x, x) -> 0`、`pair(x, *0(mid), x)`），需要运行期子树结构等价检查 `nodes_equal`；
3. **带序语义与 `where` 守卫**：规则与分支具有严格的先匹配优先顺序（First-Match Priority）及 `otherwise` 兜底，且守卫中混合了 `O(1)` 静态 `TypeTag` 谓词（`isInt`）与一般编译期元计算（`Len(b) > 1`）；
4. **惰性捕获 `'x` 与卫生绑定 `LetBind`**：决定规则触发时机（先序 vs 后序）且涉及带绑定作用域（Binders）的 AST。

**核心目标**：在 $R \ge 1{,}000$ 条重叠规则、AST 规模 $|V| \ge 10^5$ 节点时，将单次节点派发复杂度从 $O(|B_h|)$ 降至近 $O(d_{\text{pat}})$（与规则总数几乎无关），并探索如何安全引入 **E-Graph（等价饱和）** 解决优化 Pass 中的阶段顺序难题（Phase-Ordering Problem）。

### 5.2 为何朴素方案会失效

1. **逐条字节码线性扫描退化**：v0.1 的 `(PassId, HeadSymbolId)` 分桶在 $|B_h| = 500$ 时，每次访问该头符号的节点（即使最终完全不匹配）都要遍历全部 500 条字节码程序，复杂度退化为 $O(|V| \cdot |B_h|)$。
2. **经典 Maranget 决策树遭遇变参组合爆炸**：Luc Maranget 的 ML 模式匹配决策树假设构造器是固定元数、线性且无变参的。面对多条在同一层包含 `*0(pre), k_i, *0(post)` 的重叠变参规则，强行静态展开位置索引矩阵会产生指数级冗余状态节点。
3. **纯 E-Graph 与 REDUCE 确定性语义冲突**：`egg` 等传统 E-Graph 引擎擅长无序、合流（Confluent）的纯代数等价重写，但直接套用到 REDUCE 会遭遇三重不兼容：
   - **顺序/兜底语义**：`where otherwise` 依赖前序分支均**失败**的否定条件，E-Graph 并行同时应用所有规则会破坏 `otherwise`；
   - **惰性捕获 `'x`**：在 E-Graph 中所有等价类同时展开，无法表达“冻结原未规约子树仅按需触发 `reduce!(x)`”；
   - **卫生绑定 `LetBind`**：传统 E-Graph 处理 Alpha 等价与变量捕获代价高昂（容易在替换中产生 Capture 污染）。

### 5.3 对抗性输入示例

```reduce
// 1,000 条共享同一头符号 `op` 或 `Tuple` 的重叠规则：
@lower
r_001 = reduce op(*0(pre), x, *1(mid), x, *0(post)) (
    to fast_path_1(pre, x, mid, post) where isInt(x) && Len(mid) == 2
)
...
r_500 = reduce op(a, b, *0(rest)) (
    to fallback_500(a, b, rest) where isDouble(a) && isDouble(b)
)
...
r_999 = reduce op(*1(all)) (
    to generic_op(all) where otherwise
)
```
再配合一棵深度 50、共 $50{,}000$ 个 `op(...)` 节点的嵌套 AST：朴素桶遍历需执行 $5 \times 10^7$ 次规则试探，其中 99% 都在重复检查同一批前缀位置与 `TypeTag`。

### 5.4 候选算法路线

1. **分层判别自动机（Layered Discrimination Automaton with TypeTag-First Indexing）**：
   - **第一层（固定骨架 + TypeTag 联合 Maranget DAG）**：把 REDUCE 节点的 `TypeTag`（4 bit 枚举）与 `NodeKind` / `HeadSymbolId` / `ArityRange(min, max)` 一并作为一等判别特征，在编译规则集时合并公共前/后缀测试与 `isInt`/`isUint`/`isDouble` 守卫（Guard Lifting），生成紧凑无重复的 DAG 决策自动机（借鉴 Maranget + Gräf / Nedjah 项索引自动机）。
   - **第二层（变参子序列过滤器）**：对含 `*0`/`*1` 的规则子集，将子序列中的固定锚点特征（构造器头、字面量、`TypeTag`）抽取为 **多模式子序列 NFA / Aho–Corasick / 位并行 Bitset 过滤器**，一次线性扫描子节点数组即可筛掉 95%+ 不可能命中的变参规则，仅对极小候选集运行非线性 `nodes_equal` 与通用 `where` 求值。
2. **结构哈希 Consing（Hash-Consing）加速非线性检查与 `nf_epoch`**：
   - 对 Arena 节点引入可选 Hash-Consing（结构唯一化 ID），使非线性模式 `sub(x, x)` 的 `nodes_equal(a, b)` 从 $O(|T|)$ 降至严格 $O(1)$ 整数比较 `a == b`，并天然跨子树共享 `nf_epoch` 范式结果。
3. **混合架构：确定性降级 Pass + 可选 `@egraph` / `@saturate` 局部优化 Pass**：
   - 保留 `@syntax` → `@desugar` → `@lower` 的确定性顺序语义（100% 兼容 `'x` 惰性捕获、`otherwise` 与 `LetBind` 卫生注入）；
   - 在 `@lower` 之后引入显式声明的 **`@saturate` 纯合流优化阶段**，采用前沿的 **Slotted E-Graphs**（原生支持一等 Binder / Alpha 等价的槽位 E-Graph），专门处理无副作用的目标 IR 代数化简、CSE 与代价模型驱动的最优指令抽取（Extraction）。

### 5.5 给 6.2Astra 的开放问题

> **Q4.1**：对于同时包含 **固定位置构造器、`TypeTag` 谓词提升、`*0`/`*1` 变参切片、非线性相等约束、以及严格 First-Match 优先级（含 `otherwise`）** 的规则集合，如何设计一个编译期规则索引自动机，使得在**避免决策树指数膨胀（DAG 状态数受控）**的同时，单次节点匹配的期望检查次数接近 $O(\log |B_h| + \text{arity})$？  
> **Q4.2**：在引入 **Hash-Consing + 分层判别自动机** 后，如果允许某条规则通过 `reduce!(@custom_pass, x)` 跨 Pass 回跳或在运行期激活一等 `RuleValue`，`nf_epoch` 范式缓存应如何升级为**按规则版本/Pass 位掩码（Bitmask Epoch）索引**，既保证零误跳又避免全表清零？  
> **Q4.3**：在 REDUCE 的 `LetBind` 卫生绑定与 `@saturate` 阶段结合时，**Slotted E-Graphs** 相比传统 De Bruijn 索引 E-Graph，在编译期微秒级预算（WASM 浏览器端 < 5ms）下的工程权衡点在哪里？

---

## 6. 统一对比矩阵与 v0.2 演进路线图

### 6.1 四大前沿总览矩阵

| 前沿维度 | 打破的 v0.1 假设 | v0.1 现状与复杂度 | 朴素升级陷阱 | v0.2 目标核心算法 | 目标复杂度 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **F1 自适应文法与增量重分词** | 编译单元文法静态不变 | 一次性 Byte-Trie 扫描 $O(n)$ + 静态括号跳表 $O(n)$ | 每次注入重扫后缀 $\Theta(k \cdot n)$ + Packrat 全清 | 持久化 Byte-Trie + 惰性前沿/Wagner-Graham 增量重分词 + $O(\log n)$ 括号平衡树 | $O((n + k) \log n)$ |
| **F2 守卫驱动 SPPF 剪枝** | 语法消歧不依赖下游 `TypeTag` / `where` | Pratt 确定性快路径 $O(n)$ + Packrat $O(n \cdot \|G\|)$ | 枚举候选语法树 Catalan 爆炸 $\Theta(4^m / m^{3/2})$ | Zero-Tax Fork-on-Ambiguity Pratt + Binarized SPPF + 格类型传播早剪枝 | 无歧义 $O(n)$；局部歧义 $O(n + \sum s_i^3)$ |
| **F3 重叠多字符界符线性化** | 贪婪最长匹配词法完备无冲突 | Maximal-Munch Byte-Trie $O(n)$（无法处理 `>>` 闭括号冲突） | 自由词法回溯 $O(2^n)$ 或全字符 SGLR 高常数 | 编译期 Sardinas-Patterson 静态检测 + 括号栈按需劈分 + 局域 Token DAG | $O(n \cdot L_{\max})$ |
| **F4 超大规模规则联合索引** | 单头规则桶规模较小（$\|B_h\| \lesssim 10^2$） | `(PassId, Head)` 分桶顺序字节码 $O(\|V\| \cdot \|B_h\|)$ | 变参决策树指数膨胀 / 纯 E-Graph 破坏 `'x` 与 `otherwise` | TypeTag-First Maranget DAG + 变参 Bitset 过滤 + Hash-Consing + 可选 Slotted `@saturate` | 派发近 $O(\text{arity} + \log \|B_h\|)$；非线性比较 $O(1)$ |

### 6.2 推荐的 v0.2 基准压测套件（纳入 `reduce bench`）

在动手实现上述任何 v0.2 算法前，建议先在 `reduce-cli bench` 中固化以下 4 组量化压测基准，用实测微秒数与内存峰值验证每一次理论改进：

1. `bench_adaptive_1k`：$n = 10^5$ 字节文件，穿插 $k = 1{,}000$ 次局部重叠锚点注入与作用域回滚；
2. `bench_sppf_guard_16`：16 层串联类型守卫依赖型歧义表达式（$2^{16}$ 棵理论候选树），目标解析+剪枝耗时 $< 2\text{ ms}$；
3. `bench_overlap_delim_10k`：深度 200 的嵌套尖括号与自定义多字符界符混合无空格流（`F<G<...>>` + `{|...|}`）；
4. `bench_rules_1k_variadic`：1,000 条同头重叠变参+非线性+`TypeTag` 守卫规则作用在 $20{,}000$ 节点 AST 上，目标重写吞吐量 $> 2 \times 10^5\text{ steps/s}$。

---

> *欢迎带着反例、反驳或更锋利的构造直接切磋——任何能把上述四个边界之一压到更紧复杂度与更低常数的方案，都将直接进入 REDUCE v0.2 的 Rust 核心实现。*
