// REDUCE Example 01: Open Infix `+` Overloading & Right-Associative Variadic Fold
// Try expressions:
//   1 + 2 + 3          -> iadd(1, iadd(2, 3))          => 6 : Int
//   1u + 2u + 3u       -> uadd(1u, uadd(2u, 3u))       => 6u : Uint
//   1.5 + 2.5 + 3.0    -> dadd(1.5, dadd(2.5, 3.0))    => 7.0 : Double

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
