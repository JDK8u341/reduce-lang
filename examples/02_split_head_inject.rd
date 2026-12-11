// REDUCE Example 02: Hygienic Post-Injection Lexical Binding (`split_head`)
// Try expressions:
//   split_head [10, 20, 30] -> a:b (a + Len(b))                                      => 12 : Int
//   split_head [10, 20, 30] -> a:b (a + (split_head b -> a:rest (a + Len(rest))))    => 31 : Int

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
