//! Stack-allocated, fixed-capacity UTF-8 string buffer for `no_std` formatting.

use core::cmp::Ordering;
use core::fmt;
use core::hash::{Hash, Hasher};
use core::ops::Deref;

/// Stack-allocated UTF-8 string with compile-time capacity `N` bytes.
///
/// Guarantees that the active prefix `..len` is always valid UTF-8 without heap
/// allocation or `unsafe` code.
#[derive(Clone)]
pub struct FixedStr<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> FixedStr<N> {
    /// Creates an empty fixed-capacity string.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    /// Creates a `FixedStr` from a string slice if it fits within `N` bytes.
    ///
    /// # Errors
    ///
    /// Returns [`fmt::Error`] if `s.len() > N`.
    pub fn try_from_str(s: &str) -> Result<Self, fmt::Error> {
        let mut out = Self::new();
        out.push_str(s)?;
        Ok(out)
    }

    /// Returns the stored contents as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len])
            .expect("FixedStr invariant guarantees valid UTF-8")
    }

    /// Returns the byte length of the stored string.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if the string contains zero bytes.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the maximum capacity in bytes.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        N
    }

    /// Clears the string, resetting its length to zero.
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Appends `s` to the buffer.
    ///
    /// # Errors
    ///
    /// Returns [`fmt::Error`] if the remaining capacity is insufficient, leaving
    /// the buffer unchanged.
    pub fn push_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let new_len = self.len.checked_add(bytes.len()).ok_or(fmt::Error)?;
        if new_len > N {
            return Err(fmt::Error);
        }
        self.buf[self.len..new_len].copy_from_slice(bytes);
        self.len = new_len;
        Ok(())
    }
}

impl<const N: usize> Default for FixedStr<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Deref for FixedStr<N> {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl<const N: usize> AsRef<str> for FixedStr<N> {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl<const N: usize> fmt::Display for FixedStr<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl<const N: usize> fmt::Debug for FixedStr<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl<const N: usize> fmt::Write for FixedStr<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.push_str(s)
    }
}

impl<const N: usize> PartialEq for FixedStr<N> {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl<const N: usize> Eq for FixedStr<N> {}

impl<const N: usize> PartialEq<str> for FixedStr<N> {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl<const N: usize> PartialEq<&str> for FixedStr<N> {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl<const N: usize> PartialOrd for FixedStr<N> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<const N: usize> Ord for FixedStr<N> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl<const N: usize> Hash for FixedStr<N> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

#[cfg(test)]
mod tests {
    use core::fmt::Write as _;
    use std::collections::hash_map::DefaultHasher;

    use super::*;

    fn hash_of<T: Hash>(value: &T) -> u64 {
        let mut hasher = DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn empty_exact_fit_and_capacity() {
        let s: FixedStr<8> = FixedStr::default();
        assert!(s.is_empty());
        assert_eq!(s.len(), 0);
        assert_eq!(s.capacity(), 8);
        assert_eq!(s.as_str(), "");

        let exact = FixedStr::<5>::try_from_str("12:45").unwrap();
        assert!(!exact.is_empty());
        assert_eq!(exact.len(), 5);
        assert_eq!(exact.capacity(), 5);
        assert_eq!(exact.as_str(), "12:45");
    }

    #[test]
    fn overflow_returns_error_and_leaves_buffer_unchanged() {
        let mut s = FixedStr::<6>::new();
        s.push_str("abc").unwrap();
        assert_eq!(s.as_str(), "abc");
        assert_eq!(s.len(), 3);

        // 3 + 4 = 7 > 6 -> error, buffer untouched
        assert!(s.push_str("defg").is_err());
        assert_eq!(s.as_str(), "abc");
        assert_eq!(s.len(), 3);

        // Exact remaining 3 bytes still fit
        s.push_str("def").unwrap();
        assert_eq!(s.as_str(), "abcdef");
        assert_eq!(s.len(), 6);

        // try_from_str overflow
        assert!(FixedStr::<4>::try_from_str("12345").is_err());
    }

    #[test]
    fn multibyte_utf8_degree_symbol_and_clear() {
        // "23.5°C" is 4 + 2 + 1 = 7 UTF-8 bytes
        assert_eq!("23.5°C".len(), 7);
        let mut exact = FixedStr::<7>::try_from_str("23.5°C").unwrap();
        assert_eq!(exact.as_str(), "23.5°C");
        assert_eq!(exact.len(), 7);

        // 6 bytes is 1 byte too small for "23.5°C"
        assert!(FixedStr::<6>::try_from_str("23.5°C").is_err());

        exact.clear();
        assert!(exact.is_empty());
        assert_eq!(exact.len(), 0);
        assert_eq!(exact.as_str(), "");

        write!(exact, "--°C").unwrap();
        assert_eq!(exact.as_str(), "--°C");
    }

    #[test]
    fn fmt_write_display_debug_ord_hash_deref_as_ref() {
        let mut a = FixedStr::<16>::new();
        write!(a, "{:.1}°C", -25.5).unwrap();
        assert_eq!(a.as_str(), "-25.5°C");

        // Overflow via fmt::Write fails without corrupting UTF-8
        let mut tiny = FixedStr::<4>::new();
        assert!(write!(tiny, "12345").is_err());
        assert_eq!(tiny.as_str(), "");

        // Display & Debug
        assert_eq!(format!("{a}"), "-25.5°C");
        assert_eq!(format!("{a:?}"), "\"-25.5°C\"");

        // Deref<Target = str> & AsRef<str>
        let deref_str: &str = &a;
        assert_eq!(deref_str, "-25.5°C");
        assert_eq!(a.as_ref(), "-25.5°C");

        // PartialEq (FixedStr, str, &str), Ord, PartialOrd, Hash
        let b = a.clone();
        let c = FixedStr::<16>::try_from_str("23.5°C").unwrap();
        assert_eq!(a, b);
        assert_eq!(a, *"-25.5°C");
        assert_eq!(a, "-25.5°C");
        assert_ne!(a, c);
        assert!(a < c);
        assert_eq!(a.partial_cmp(&c), Some(Ordering::Less));
        assert_eq!(hash_of(&a), hash_of(&b));
        assert_eq!(hash_of(&a), hash_of(&"-25.5°C"));
    }
}
