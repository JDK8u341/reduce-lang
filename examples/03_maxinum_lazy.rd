// REDUCE Example 03: Lazy AST Capture (`'x`), Variadic Meta-Concat (`++`), and Explicit `reduce!`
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
