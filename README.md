# REDUCE (`reduce-lang`) · 归式

> **面向编译期 AST 降级与开放动态语法的高性能项重写语言与引擎**  
> *A high-performance compile-time AST term-rewriting language & open dynamic syntax engine in Rust + WebAssembly.*

[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-2024_Edition-orange.svg)](Cargo.toml)
[![WASM](https://img.shields.io/badge/Target-wasm32--unknown--unknown-654FF0.svg)](crates/reduce-wasm)

---

## 核心理念 / Philosophy

**REDUCE 不是运行期字符串替换脚本，而是一门专为“编译期 AST 降级（Compile-Time AST Lowering）”设计的项重写语言。**

它的第一设计原则只有一句话：

> **只在第一次扫描时面向源码，之后全程在 Arena AST 树上做 `O(1)` 直查规约。**  
> *Parse source text once into a typed Arena AST; perform every subsequent desugaring and lowering step purely on compact tree nodes.*

与传统宏系统或朴素文本重写不同，REDUCE 把编译前端拆分为清晰、可编程的**多阶段流水线（Staged Passes）**：

1. **`@syntax`（开放动态语法）**：无需修改编译器源码，用户可通过 `sym += ... = reduce a [+] *1(add_syms) (...)` 动态注册中缀、前缀、多段 Mixfix（如 `if ... then ... else ...`、`a ? b : c`）及结构化界符模式（如 `split_head src -> a:b body`），直接将源码文本一步规约为紧凑 Arena AST。
2. **`@desugar`（语法脱糖与惰性展开）**：在树上按“**越底越优先（Bottom-Up Eager）**”规约，同时提供 `'x` **惰性捕获（Lazy AST Capture）** 与 `reduce!(...)` 显式规约触发，兼顾递归宏展开与可控求值时机。
3. **`@lower`（类型守卫降级与词法注入）**：结合 `extern` 目标 IR 算子的静态类型签名，每个 Arena AST 节点在构造时以 `O(1)` 缓存 `TypeTag`；通过 `where isInt(a) && isInt(b)` 等编译期谓词将高级语义精准降级为目标 IR（如 `iadd` / `uadd` / `dadd`），并支持卫生词法上下文注入（`as t let ($t0 = t[0], $t1 = t[1]) in body`）。
4. **Target IR VM（闭环求值验证）**：内置微型目标 IR 执行器，直接对规约收敛后的 IR 树求值并校验结果与源位置诊断（如除零检查）。

---

## 与《织式 · WEAVE》的关系 / Relationship to WEAVE

| 维度 | 《织式 · WEAVE》（青春版 / 启蒙篇） | REDUCE · 归式（正统编译器工业版） |
| :--- | :--- | :--- |
| **定位** | 单文件 HTML 交互式符号重写解谜游戏，零门槛建立“局部重写即计算”直觉 | Rust + WASM 编译期 AST 降级语言与工业级引擎 |
| **数据结构** | 嵌套括号列表（纯 JS S-Expression 序列） | 零 GC 紧凑 `Arena` AST + 驻留 `SymbolId(u32)` + 静态 `TypeTag` |
| **语法能力** | 固定括号词法与 `$x` / `..xs` 序列通配 | 开放动态锚点 Byte-Trie + Pratt/Mixfix + Packrat + 结构化界符模式 |
| **重写调度** | 单阶段自顶向下线性扫描 | 多阶段 Pass（`@syntax` → `@desugar` → `@lower`）+ 分桶字节码 + `nf_epoch` 范式缓存 |
| **协同演进** | Phase 1 启蒙关卡（纯 JS `WeaveEngine`） | 独立 CLI & 浏览器 AST 演化剧场，并经 [`bridge-spec.md`](web/playground/bridge-spec.md) 接入 WEAVE Phase 2「编译器篇」 |

---

## 系统架构 / Architecture

```mermaid
flowchart LR
    Src["REDUCE 源码文本"] --> P0["Layer 0: 动态锚点 Byte-Trie 扫描器 + O(n) 括号跳表"]
    P0 --> P1["Layer 1: @syntax 动态 Mixfix 引擎 (Pratt + Packrat)"]
    P1 --> Arena["Arena AST (NodeId + Interned SymbolId + TypeTag)"]
    Arena --> P2["Layer 2: @desugar 分桶字节码重写器 + nf_epoch 范式缓存"]
    P2 --> P3["Layer 3: @lower 类型守卫降级 + 卫生词法绑定注入"]
    P3 --> Trace["结构共享 RewriteTrace 演化序列"]
    P3 --> IR["Target IR 节点树"]
    IR --> VM["Tiny Target IR VM 求值验证"]
    Trace --> CLI["reduce-cli (原生终端 / Trace / Bench)"]
    Trace --> WASM["reduce-wasm (wasm32-unknown-unknown)"]
    WASM --> Web["浏览器 AST 演化剧场 / WEAVE 编译器篇"]
```

### 核心高性能引擎特性 / Engine Highlights

- **零硬编码词法扫描器**：从所有 `@syntax` 规则的 `[anchor]` 字面量自动构建最长匹配 **Byte-Trie**，单遍 $O(n)$ 同步建立 `()` / `[]` / `{}` **括号配对跳表**，跳过整棵括号子树仅需 $O(1)$。
- **自动骨架分类 Pratt-Mixfix 引擎**：将开放语法规则自动归类为 **Nud**（前缀/关键词）、**Led**（中缀/后缀/多段 Mixfix）与 **Juxt**（并列应用）；确定性路径严格 $O(n)$ 且天然消除左递归，重载回溯分支由紧凑 **Packrat Memo Table** 保护在多项式界内。
- **Arena + 编译式匹配字节码 + `nf_epoch` 范式缓存**：所有节点驻留在连续 `Vec<Node>` 中，标识符为 4 字节 `SymbolId(u32)`；规则按 `(PassId, HeadSymbolId)` 分桶并编译为扁平指令流；已达范式的子树在当前 Pass 中以 `O(1)` 时代戳跳过，消除重复遍历。
- **同源 Rust/WASM 核心**：`crates/reduce-core` 无重型依赖，原生编译与 `wasm32-unknown-unknown` 100% 共享同一套解析、重写、类型推导与 IR 求值代码。

---

## 一眼看懂 REDUCE / A Taste of REDUCE

下面几条规则即可从零定义开放中缀 `+` 运算符，将 `1 + 2 + 3` 编译期自动降级为目标 IR `iadd(1, iadd(2, 3))`（同样自动支持 `1u + 2u` → `uadd`、`1.5 + 2.5` → `dadd`）：

```reduce
extern iadd(Int, Int) -> Int
extern uadd(Uint, Uint) -> Uint
extern dadd(Double, Double) -> Double

// Layer 1 (@syntax): 动态注册中缀 `+`，扁平 N 元变参捕获 *1(add_syms)
@syntax(prec=10, assoc=right)
sym += add_sym = reduce a [+] *1(add_syms) (
  to radd(a, add_syms)
)

// Layer 2 (@desugar): 将 N 元 radd 右结合折叠为二元 add
@desugar
add_rev = reduce radd(a, b) (
  to add(a, radd(head(b), tail(b))) where Len(b) > 1
  to add(a, head(b)) where Len(b) == 1
)

// Layer 3 (@lower): 基于 O(1) 缓存的静态 TypeTag 精准降级到目标 IR
@lower
lower_add = reduce add(a, b) (
  to iadd(a, b) where isInt(a) && isInt(b)
  to uadd(a, b) where isUint(a) && isUint(b)
  to dadd(a, b) where isDouble(a) && isDouble(b)
)
```

输入 `1 + 2 + 3` 的编译期规约路径：

```text
[@syntax]  1 + 2 + 3                ──► radd(1, (2, 3))
[@desugar] radd(1, (2, 3))          ──► add(1, radd(2, (3,)))
[@desugar] radd(2, (3,))            ──► add(2, 3)
[@lower]   add(2, 3)                ──► iadd(2, 3)              [TypeTag: Int]
[@lower]   add(1, iadd(2, 3))       ──► iadd(1, iadd(2, 3))     [TypeTag: Int]
[IR VM]    iadd(1, iadd(2, 3))      ══► 6 : Int
```

---

## 快速开始 / Quickstart

### 环境要求 / Prerequisites

- **Rust 工具链**（支持 Rust 2024 Edition，如 `rustc >= 1.85` / nightly）
- **WASM 构建**（可选，用于浏览器 Playground）：仅需 `rustup target add wasm32-unknown-unknown`（**无需安装 `wasm-pack` 或 `wasm-bindgen-cli`**，`scripts/build-wasm.ps1` 直接以零依赖原生 `extern "C"` ABI 编译出约 **370.7 KB** 的 `web/playground/pkg/reduce_wasm.wasm` 与标准 ESM 封装 `reduce_wasm.js` / `reduce_wasm.d.ts`）

### 1. 运行全量测试 / Run Test Suite

```powershell
cargo test --workspace
```

### 2. 使用原生 CLI (`reduce`) 运行范例、检查规则与压测 / CLI Subcommands

`crates/reduce-cli` 提供四个子命令：**`run`**、**`trace`**、**`check`**、**`bench`**：

```powershell
# run：运行四大经典范例（支持 --max-steps N / --no-vm / --json）
cargo run -p reduce-cli -- run examples/01_overloaded_add.rd --expr "1 + 2 + 3"
cargo run -p reduce-cli -- run examples/01_overloaded_add.rd --expr "1.5 + 2.5 + 3.0"
cargo run -p reduce-cli -- run examples/02_split_head_inject.rd --expr "split_head [10, 20, 30] -> a:b (a + Len(b))"
cargo run -p reduce-cli -- run examples/03_maxinum_lazy.rd --expr "maxinum([3, 9, 2, 7])"
cargo run -p reduce-cli -- run examples/04_custom_mixfix.rd --expr "1 < 2 ? 10 + 20 : 99"

# trace：输出逐步规约时间轴、'lazy / $injected 绑定与 where 守卫求值详情
cargo run -p reduce-cli -- trace examples/01_overloaded_add.rd --expr "1 + 2 + 3"

# check：静态校验 .rd 规则文件并打印规则索引与注册锚点表
cargo run -p reduce-cli -- check examples/04_custom_mixfix.rd

# bench：运行 Release 高吞吐量基准压测（可调 --terms / --iters）
cargo run --release -p reduce-cli -- bench --terms 1000 --iters 20
```

### 3. 实测性能基准 / Verified Release Benchmarks

实测环境：`cargo run --release -p reduce-cli -- bench --terms 1000 --iters 20`（Windows x64 MSVC，`wasm-release` 启用 LTO + `opt-level = "z"` + `strip`）：

| 基准项目 | 规则集与规模 | 实测吞吐量 / 延迟 |
| :--- | :--- | :--- |
| **开放动态语法解析器 (`@syntax`)** | `01_overloaded_add`（1,000 项） | **313.6 µs** 中位延迟（**17.91 MB/s**，**3.19M terms/s**） |
| **多段 Mixfix 解析器 (`@syntax`)** | `04_custom_mixfix`（1,000 项） | **583.0 µs** 中位延迟（**9.48 MB/s**，**1.72M terms/s**） |
| **字节码 AST 重写器（快速路径）** | `04_custom_mixfix`（998 步，`record_trace=false`） | **1.45 ms**（**686,264 rewrites/s**） |
| **字节码 AST 重写器（快速路径）** | `01_overloaded_add`（1,998 步，`record_trace=false`） | **10.09 ms**（**198,030 rewrites/s**） |
| **端到端全流水线（Parse + Rewrite + IR VM）** | `04_custom_mixfix`（1,000 项，3,593 节点） | **2.21 ms** 中位 / **2.39 ms** 均值（VM 仅 **56 µs**） |
| **端到端全流水线（Parse + Rewrite + IR VM）** | `01_overloaded_add`（1,000 项，6,992 节点） | **10.97 ms** 中位 / **11.08 ms** 均值（VM 仅 **75 µs**） |
| **浏览器 WASM 产物体积 (`wasm-release`)** | `web/playground/pkg/reduce_wasm.wasm` | **370.73 KB**（379,625 字节，零 `wasm-bindgen` 外部依赖） |

### 4. 构建 WASM 并启动浏览器 AST 演化剧场 / Build WASM & Web Playground

```powershell
# 1. 一键编译 crates/reduce-wasm -> web/playground/pkg/{reduce_wasm.wasm,reduce_wasm.js,reduce_wasm.d.ts}
#    （仅需 wasm32-unknown-unknown target，无需 wasm-pack / wasm-bindgen-cli）
.\scripts\build-wasm.ps1

# 2. 启动任意静态 HTTP 服务托管 web/playground/
python -m http.server 8080 --directory web/playground
# 或使用 Node: npx serve web/playground
```

随后在浏览器打开 `http://localhost:8080`，即可交互式编辑 REDUCE 规则、查看每阶段微秒耗时、逐帧回放 AST 演化树、检查 `where` 守卫与 `'lazy` / `$t0` 绑定显微镜。

---

## 仓库结构 / Repository Layout

```text
reduce-lang/
├── Cargo.toml                        # Cargo Workspace 根配置 (Apache-2.0)
├── LICENSE                           # Apache License 2.0
├── README.md                         # 项目总览（本文件）
├── crates/
│   ├── reduce-core/                  # 零重型依赖核心引擎 (Interner/Arena/Syntax/Rewriter/MetaEval/IR VM)
│   ├── reduce-cli/                   # 原生命令行工具 (run / trace / check / bench)
│   └── reduce-wasm/                  # wasm32-unknown-unknown 零 wasm-bindgen 浏览器桥接层 (~370.7 KB)
├── examples/
│   ├── 01_overloaded_add.rd          # 开放中缀 `+` 与 iadd/uadd/dadd 降级
│   ├── 02_split_head_inject.rd       # split_head 后置上下文绑定注入
│   ├── 03_maxinum_lazy.rd            # 惰性捕获 `'x` 与递归 maxinum
│   └── 04_custom_mixfix.rd           # 自定义多段 Mixfix 与运算符
├── scripts/
│   └── build-wasm.ps1                # 一键构建 WASM 产物至 web/playground/pkg/
├── web/
│   └── playground/                   # 浏览器 REDUCE AST 演化剧场 (HTML/CSS/JS)
│       └── bridge-spec.md            # WEAVE Phase 2 编译器篇 EngineAdapter 桥接契约
└── docs/
    ├── LANGUAGE_SPEC.md              # REDUCE v0.1 正式语言规格书
    └── OPEN_SYNTAX_CHALLENGES.md     # 开放动态语法四大前沿算法难题书 (v0.2 演进方向)
```

---

## 深入文档 / Documentation

- **[REDUCE v0.1 语言规格书 (`docs/LANGUAGE_SPEC.md`)](docs/LANGUAGE_SPEC.md)**  
  完整涵盖 `extern` 类型签名、分阶段 Pass、`sym +=` 开放语法重载、扁平 N 元 `*1(...)`/`*0(...)`、结构化界符 `{($t0):($t1)}`、惰性捕获 `'x` 与 `reduce!(...)`、`where` 编译期守卫、后置上下文注入 `as t let (...) in body`，以及四大经典范例的逐步规约 Trace。
- **[开放动态语法前沿算法难题书 (`docs/OPEN_SYNTAX_CHALLENGES.md`)](docs/OPEN_SYNTAX_CHALLENGES.md)**  
  明确界定 REDUCE v0.1 已经高速解决的工程边界，并形式化剖析面向 v0.2 的四大真·硬核算法前沿（解析期自适应文法与增量重分词、类型守卫驱动的 SPPF 森林裁剪、无分词器重叠多字符界符线性化、超大规模变参非线性规则判别自动机与 E-Graph 等价饱和），含对抗性反例、复杂度分析与开放问题。
- **[WEAVE Phase 2 桥接契约 (`web/playground/bridge-spec.md`)](web/playground/bridge-spec.md)**  
  定义将 `reduce-wasm` 的 `RunReport` 无缝适配至 `weave.html` `WeaveEngine.runProgram` 契约的 `EngineAdapter` 规范，支撑 WEAVE 第二期「编译器篇」关卡。

---

## 开源协议 / License

本项目采用 **[Apache License 2.0](LICENSE)** 开源协议。  
Copyright © 2026 [JDK8u341](https://github.com/JDK8u341/reduce-lang).
