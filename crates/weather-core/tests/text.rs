use core::cmp::Ordering;
use core::hash::{Hash, Hasher};
use weather_core::text::*;

use core::fmt::Write as _;
use std::collections::hash_map::DefaultHasher;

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
