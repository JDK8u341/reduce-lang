// REDUCE Example 04: User-Defined Open Mixfix Syntax (`if ... then ... else`, `? :`, `<*>`)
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
