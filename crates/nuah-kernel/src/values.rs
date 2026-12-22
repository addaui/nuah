// SPDX-License-Identifier: Apache-2.0
//! The exact values that travel as text ([`crate::schema`]), as types a Rust plugin can hold.

use serde::{de::Error as _, Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

macro_rules! as_text {
    ($(#[$doc:meta])* $name:ident($inner:ty), $format:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $name(pub $inner);
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let text = String::deserialize(d)?;
                let known = serde_json::json!({"type": "string", "format": $format});
                crate::schema::validate(&known, &text.as_str().into()).map_err(|e| D::Error::custom(e.message))?;
                Self::read(text).ok_or_else(|| D::Error::custom(concat!("not a ", $format)))
            }
        }
    };
}

as_text!(Int64(i64), "int64");
as_text!(Uint64(u64), "uint64");
as_text!(
    /// An exact decimal in its one text form. Nuah carries it and compares it; adding is the plugin's work, with a library of its choice.
    Decimal(String),
    "decimal"
);
as_text!(Bytes(Vec<u8>), "bytes");

impl Int64 {
    fn read(s: String) -> Option<Self> {
        s.parse().ok().map(Int64)
    }
}
impl Uint64 {
    fn read(s: String) -> Option<Self> {
        s.parse().ok().map(Uint64)
    }
}
impl Decimal {
    fn read(s: String) -> Option<Self> {
        Some(Decimal(s))
    }
}
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
impl Bytes {
    fn read(s: String) -> Option<Self> {
        let mut out = Vec::with_capacity(s.len() / 4 * 3);
        let (mut bits, mut held) = (0u32, 0);
        for b in s.trim_end_matches('=').bytes() {
            bits = bits << 6 | ALPHABET.iter().position(|a| *a == b)? as u32;
            held += 6;
            if held >= 8 {
                held -= 8;
                out.push((bits >> held) as u8);
                bits &= (1 << held) - 1;
            }
        }
        Some(Bytes(out))
    }
}

impl fmt::Display for Int64 {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl fmt::Display for Uint64 {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for part in self.0.chunks(3) {
            let n = (0..3).fold(0u32, |n, i| n << 8 | *part.get(i).unwrap_or(&0) as u32);
            for i in 0..4 {
                let c = if i > part.len() {
                    b'='
                } else {
                    ALPHABET[(n >> (18 - 6 * i) & 63) as usize]
                };
                write!(f, "{}", c as char)?;
            }
        }
        Ok(())
    }
}

/// For a field that may be left out or be null: `None` when it is not there, `Some(None)` when it is null.
pub fn given<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json, to_value};

    #[test]
    fn exact_values_keep_every_digit_and_every_byte() {
        for n in [i64::MIN, -1, 0, i64::MAX] {
            assert_eq!(
                from_value::<Int64>(to_value(Int64(n)).unwrap()).unwrap().0,
                n
            );
        }
        assert_eq!(
            to_value(Uint64(u64::MAX)).unwrap(),
            json!("18446744073709551615")
        );
        for len in 0..9u8 {
            let b = Bytes(
                (0..len)
                    .map(|i| i.wrapping_mul(91).wrapping_sub(3))
                    .collect(),
            );
            assert_eq!(from_value::<Bytes>(to_value(&b).unwrap()).unwrap(), b);
        }
        assert_eq!(
            to_value(Bytes(b"any carnal pleas".to_vec())).unwrap(),
            json!("YW55IGNhcm5hbCBwbGVhcw==")
        );
        assert!(
            from_value::<Int64>(json!("07")).is_err() && from_value::<Int64>(json!(7)).is_err()
        );
        assert!(from_value::<Decimal>(json!("1.50")).is_err());
    }
}
