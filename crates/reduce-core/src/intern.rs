//! String interning table for REDUCE symbols.
//!
//! All identifiers, anchors, pass names, and operator names are interned into
//! compact 4-byte [`SymbolId`] handles so AST matching and pass dispatch execute
//! on integer comparisons without heap allocations.

use std::collections::HashMap;
use std::fmt;

/// Compact 4-byte handle to an interned symbol string.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SymbolId(pub u32);

impl SymbolId {
    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0
    }

    #[inline]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

impl fmt::Display for SymbolId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sym#{}", self.0)
    }
}

/// Pre-interned well-known symbol IDs guaranteed to exist in every [`Interner::new`].
pub mod sym {
    use super::SymbolId;

    pub const TUPLE: SymbolId = SymbolId(0);
    pub const LIST: SymbolId = SymbolId(1);
    pub const LET: SymbolId = SymbolId(2);
    pub const LAMBDA_REDUCE: SymbolId = SymbolId(3);
    pub const EXTERN: SymbolId = SymbolId(4);

    // Passes
    pub const SYNTAX: SymbolId = SymbolId(5);
    pub const DESUGAR: SymbolId = SymbolId(6);
    pub const LOWER: SymbolId = SymbolId(7);

    // Syntax group
    pub const SYM: SymbolId = SymbolId(8);

    // Canonical example operators & IR ops
    pub const RADD: SymbolId = SymbolId(9);
    pub const ADD: SymbolId = SymbolId(10);
    pub const IADD: SymbolId = SymbolId(11);
    pub const ISUB: SymbolId = SymbolId(12);
    pub const IMUL: SymbolId = SymbolId(13);
    pub const IDIV: SymbolId = SymbolId(14);
    pub const IMOD: SymbolId = SymbolId(15);
    pub const UADD: SymbolId = SymbolId(16);
    pub const USUB: SymbolId = SymbolId(17);
    pub const UMUL: SymbolId = SymbolId(18);
    pub const UDIV: SymbolId = SymbolId(19);
    pub const DADD: SymbolId = SymbolId(20);
    pub const DSUB: SymbolId = SymbolId(21);
    pub const DMUL: SymbolId = SymbolId(22);
    pub const DDIV: SymbolId = SymbolId(23);

    // Comparisons & control flow
    pub const ILT: SymbolId = SymbolId(24);
    pub const IGT: SymbolId = SymbolId(25);
    pub const ILE: SymbolId = SymbolId(26);
    pub const IGE: SymbolId = SymbolId(27);
    pub const IEQ: SymbolId = SymbolId(28);
    pub const INE: SymbolId = SymbolId(29);
    pub const SELECT: SymbolId = SymbolId(30);
    pub const IF: SymbolId = SymbolId(31);

    // Collection & structural IR / meta functions
    pub const SPLIT_HEAD: SymbolId = SymbolId(32);
    pub const MAXINUM: SymbolId = SymbolId(33);
    pub const MAX: SymbolId = SymbolId(34);
    pub const MIN: SymbolId = SymbolId(35);
    pub const HEAD: SymbolId = SymbolId(36);
    pub const TAIL: SymbolId = SymbolId(37);
    pub const LEN: SymbolId = SymbolId(38);
    pub const LEN_LOWER: SymbolId = SymbolId(39);
    pub const LIST_LOWER: SymbolId = SymbolId(40);
    pub const TUPLE_LOWER: SymbolId = SymbolId(41);
    pub const CONCAT: SymbolId = SymbolId(42);
    pub const OTHERWISE: SymbolId = SymbolId(43);

    // Meta type predicates
    pub const IS_INT: SymbolId = SymbolId(44);
    pub const IS_UINT: SymbolId = SymbolId(45);
    pub const IS_DOUBLE: SymbolId = SymbolId(46);
    pub const IS_BOOL: SymbolId = SymbolId(47);
    pub const IS_STR: SymbolId = SymbolId(48);
    pub const IS_ITER: SymbolId = SymbolId(49);
    pub const IS_TUPLE: SymbolId = SymbolId(50);
    pub const IS_LIST: SymbolId = SymbolId(51);
    pub const IS_ATOM: SymbolId = SymbolId(52);
    pub const REDUCE: SymbolId = SymbolId(53);

    /// Pre-interned table in exact index order.
    pub(crate) const PREINTERNED: &[&str] = &[
        "Tuple",        // 0
        "List",         // 1
        "Let",          // 2
        "LambdaReduce", // 3
        "Extern",       // 4
        "syntax",       // 5
        "desugar",      // 6
        "lower",        // 7
        "sym",          // 8
        "radd",         // 9
        "add",          // 10
        "iadd",         // 11
        "isub",         // 12
        "imul",         // 13
        "idiv",         // 14
        "imod",         // 15
        "uadd",         // 16
        "usub",         // 17
        "umul",         // 18
        "udiv",         // 19
        "dadd",         // 20
        "dsub",         // 21
        "dmul",         // 22
        "ddiv",         // 23
        "ilt",          // 24
        "igt",          // 25
        "ile",          // 26
        "ige",          // 27
        "ieq",          // 28
        "ine",          // 29
        "select",       // 30
        "if",           // 31
        "split_head",   // 32
        "maxinum",      // 33
        "max",          // 34
        "min",          // 35
        "head",         // 36
        "tail",         // 37
        "Len",          // 38
        "len",          // 39
        "list",         // 40
        "tuple",        // 41
        "concat",       // 42
        "otherwise",    // 43
        "isInt",        // 44
        "isUint",       // 45
        "isDouble",     // 46
        "isBool",       // 47
        "isStr",        // 48
        "isIter",       // 49
        "isTuple",      // 50
        "isList",       // 51
        "isAtom",       // 52
        "reduce",       // 53
    ];
}

/// Bidirectional string interner backing all symbol handles in REDUCE.
#[derive(Clone, Debug)]
pub struct Interner {
    strings: Vec<String>,
    map: HashMap<String, SymbolId>,
}

impl Interner {
    /// Creates a new interner pre-populated with all well-known symbols in [`sym`].
    pub fn new() -> Self {
        let cap = sym::PREINTERNED.len() + 64;
        let mut interner = Self {
            strings: Vec::with_capacity(cap),
            map: HashMap::with_capacity(cap),
        };
        for &name in sym::PREINTERNED {
            interner.intern(name);
        }
        interner
    }

    /// Interns `s`, returning its existing [`SymbolId`] if already present or
    /// allocating a new one.
    pub fn intern(&mut self, s: &str) -> SymbolId {
        if let Some(&id) = self.map.get(s) {
            return id;
        }
        let id = SymbolId(self.strings.len() as u32);
        let owned = s.to_owned();
        self.strings.push(owned.clone());
        self.map.insert(owned, id);
        id
    }

    /// Looks up `s` without mutating the interner.
    #[inline]
    pub fn lookup(&self, s: &str) -> Option<SymbolId> {
        self.map.get(s).copied()
    }

    /// Resolves a [`SymbolId`] back to its string slice.
    ///
    /// # Panics
    /// Panics if `id` did not originate from this interner.
    #[inline]
    pub fn resolve(&self, id: SymbolId) -> &str {
        &self.strings[id.as_usize()]
    }

    /// Safe resolution returning `None` if `id` is out of bounds.
    #[inline]
    pub fn try_resolve(&self, id: SymbolId) -> Option<&str> {
        self.strings.get(id.as_usize()).map(String::as_str)
    }

    /// Total number of interned symbols.
    #[inline]
    pub fn len(&self) -> usize {
        self.strings.len()
    }

    /// Returns `true` if no symbols are interned.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }
}

impl Default for Interner {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preinterned_symbols_match_constants() {
        let mut interner = Interner::new();
        assert_eq!(interner.resolve(sym::TUPLE), "Tuple");
        assert_eq!(interner.resolve(sym::LIST), "List");
        assert_eq!(interner.resolve(sym::LET), "Let");
        assert_eq!(interner.resolve(sym::SYNTAX), "syntax");
        assert_eq!(interner.resolve(sym::DESUGAR), "desugar");
        assert_eq!(interner.resolve(sym::LOWER), "lower");
        assert_eq!(interner.resolve(sym::RADD), "radd");
        assert_eq!(interner.resolve(sym::ADD), "add");
        assert_eq!(interner.resolve(sym::IADD), "iadd");
        assert_eq!(interner.resolve(sym::UADD), "uadd");
        assert_eq!(interner.resolve(sym::DADD), "dadd");
        assert_eq!(interner.resolve(sym::SPLIT_HEAD), "split_head");
        assert_eq!(interner.resolve(sym::MAXINUM), "maxinum");
        assert_eq!(interner.resolve(sym::MAX), "max");
        assert_eq!(interner.resolve(sym::MIN), "min");
        assert_eq!(interner.resolve(sym::HEAD), "head");
        assert_eq!(interner.resolve(sym::TAIL), "tail");
        assert_eq!(interner.resolve(sym::LEN), "Len");
        assert_eq!(interner.resolve(sym::OTHERWISE), "otherwise");
        assert_eq!(interner.resolve(sym::REDUCE), "reduce");

        // Re-interning well-known strings returns the exact same constant ID.
        assert_eq!(interner.intern("radd"), sym::RADD);
        assert_eq!(interner.intern("split_head"), sym::SPLIT_HEAD);
        assert_eq!(interner.intern("syntax"), sym::SYNTAX);
        assert_eq!(interner.intern("desugar"), sym::DESUGAR);
        assert_eq!(interner.intern("lower"), sym::LOWER);
        assert_eq!(interner.len(), sym::PREINTERNED.len());
    }

    #[test]
    fn intern_and_lookup_custom_symbols() {
        let mut interner = Interner::new();
        assert_eq!(interner.lookup("<*>"), None);

        let a = interner.intern("<*>");
        let b = interner.intern("my_custom_op");
        let a2 = interner.intern("<*>");

        assert_eq!(a, a2);
        assert_ne!(a, b);
        assert_eq!(interner.lookup("<*>"), Some(a));
        assert_eq!(interner.resolve(a), "<*>");
        assert_eq!(interner.resolve(b), "my_custom_op");
        assert_eq!(interner.try_resolve(SymbolId(99999)), None);
    }
}
