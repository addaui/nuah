// SPDX-License-Identifier: Apache-2.0
//! Exact numbers: a whole number of up to 38 digits and how many of them stand behind the point. A result that does not fit is refused;
//! nothing is ever rounded unless the rule says how.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Debug, Clone, Copy)]
pub struct Num {
    n: i128,
    places: u32,
}
/// More places than this are not kept.
const PLACES: u32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rounding {
    /// To the nearest; from the middle to the even neighbour.
    HalfEven,
    /// To the nearest; from the middle away from zero.
    HalfUp,
    /// Cut off.
    TowardZero,
}

impl Num {
    pub fn whole(n: i128) -> Num {
        Num { n, places: 0 }
    }
    pub fn read(s: &str) -> Option<Num> {
        let (head, tail) = s.split_once('.').unwrap_or((s, ""));
        let places = u32::try_from(tail.len()).ok().filter(|p| *p <= PLACES)?;
        let digits = head.strip_prefix('-').unwrap_or(head);
        if digits.is_empty()
            || !digits
                .bytes()
                .chain(tail.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let n = format!("{head}{tail}").parse().ok()?;
        Some(Num { n, places }.trimmed())
    }
    fn trimmed(mut self) -> Num {
        while self.places > 0 && self.n % 10 == 0 {
            self.n /= 10;
            self.places -= 1;
        }
        self
    }
    fn at(self, places: u32) -> Option<i128> {
        self.n
            .checked_mul(10i128.checked_pow(places.checked_sub(self.places)?)?)
    }
    pub fn as_whole(self) -> Option<i128> {
        let t = self.trimmed();
        (t.places == 0).then_some(t.n)
    }
    pub fn add(self, o: Num) -> Option<Num> {
        let p = self.places.max(o.places);
        Some(
            Num {
                n: self.at(p)?.checked_add(o.at(p)?)?,
                places: p,
            }
            .trimmed(),
        )
    }
    pub fn neg(self) -> Option<Num> {
        Some(Num {
            n: self.n.checked_neg()?,
            places: self.places,
        })
    }
    pub fn mul(self, o: Num) -> Option<Num> {
        let r = Num {
            n: self.n.checked_mul(o.n)?,
            places: self.places + o.places,
        }
        .trimmed();
        (r.places <= PLACES).then_some(r)
    }
    /// `None` when it does not fit; dividing by zero is asked about first.
    pub fn div(self, by: Num, digits: u32, how: Rounding) -> Option<Num> {
        // self/by = (a / 10^p) / (b / 10^q); worked out as whole numbers with `digits` places
        let up = digits + by.places;
        let (mut top, mut bottom) = (self.n, by.n);
        match up.checked_sub(self.places) {
            Some(more) => top = top.checked_mul(10i128.checked_pow(more)?)?,
            None => bottom = bottom.checked_mul(10i128.checked_pow(self.places - up)?)?,
        }
        Some(
            Num {
                n: quotient(top, bottom, how)?,
                places: digits,
            }
            .trimmed(),
        )
    }
    pub fn round(self, digits: u32, how: Rounding) -> Option<Num> {
        if self.places <= digits {
            return Some(self);
        }
        let cut = 10i128.checked_pow(self.places - digits)?;
        Some(
            Num {
                n: quotient(self.n, cut, how)?,
                places: digits,
            }
            .trimmed(),
        )
    }
    /// Exactly between two numbers.
    pub fn between(self, o: Num) -> Option<Num> {
        self.add(o)?.mul(Num { n: 5, places: 1 })
    }
}

fn quotient(top: i128, bottom: i128, how: Rounding) -> Option<i128> {
    let q = top.checked_div(bottom)?;
    let rest = top.checked_rem(bottom)?.unsigned_abs();
    if rest == 0 || how == Rounding::TowardZero {
        return Some(q);
    }
    let away = if (top < 0) == (bottom < 0) { 1 } else { -1 };
    let up = match rest.cmp(&(bottom.unsigned_abs() - rest)) {
        Ordering::Less => false,
        Ordering::Greater => true,
        Ordering::Equal => how == Rounding::HalfUp || q % 2 != 0,
    };
    q.checked_add(if up { away } else { 0 })
}

impl Ord for Num {
    fn cmp(&self, o: &Num) -> Ordering {
        let p = self.places.max(o.places);
        match (self.at(p), o.at(p)) {
            (Some(a), Some(b)) => a.cmp(&b),
            // one of them is too large to be written with the other's places, so their size decides
            (None, _) if self.places < o.places => self.n.cmp(&0).then(Ordering::Greater),
            _ => 0.cmp(&o.n).then(Ordering::Less),
        }
    }
}
impl PartialOrd for Num {
    fn partial_cmp(&self, o: &Num) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl PartialEq for Num {
    fn eq(&self, o: &Num) -> bool {
        self.cmp(o).is_eq()
    }
}
impl Eq for Num {}
impl std::fmt::Display for Num {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let t = self.trimmed();
        let digits = format!("{:0>w$}", t.n.unsigned_abs(), w = t.places as usize + 1);
        let (head, tail) = digits.split_at(digits.len() - t.places as usize);
        let sign = if t.n < 0 { "-" } else { "" };
        match tail {
            "" => write!(f, "{sign}{head}"),
            _ => write!(f, "{sign}{head}.{tail}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Rounding::*;
    fn n(s: &str) -> Num {
        Num::read(s).unwrap()
    }
    #[test]
    fn sums_and_products_are_exact() {
        assert_eq!(n("0.1").add(n("0.2")).unwrap().to_string(), "0.3");
        assert_eq!(n("-1.25").mul(n("0.4")).unwrap().to_string(), "-0.5");
        assert_eq!(n("1.10").to_string(), "1.1");
        assert_eq!(n("-0.05").to_string(), "-0.05");
        let max = n("170141183460469231731687303715884105727");
        assert!(max.add(Num::whole(1)).is_none() && max.mul(n("10")).is_none());
        assert!(
            Num::read("1e5").is_none() && Num::read("").is_none() && Num::read("--1").is_none()
        );
    }
    #[test]
    fn rounding_does_what_it_is_called() {
        for (v, even, up, cut) in [
            ("2.5", "2", "3", "2"),
            ("3.5", "4", "4", "3"),
            ("-2.5", "-2", "-3", "-2"),
            ("2.51", "3", "3", "2"),
            ("-0.4", "0", "0", "0"),
        ] {
            for (how, want) in [(HalfEven, even), (HalfUp, up), (TowardZero, cut)] {
                assert_eq!(n(v).round(0, how).unwrap().to_string(), want, "{v} {how:?}");
            }
        }
        assert_eq!(
            n("1").div(n("3"), 4, HalfEven).unwrap().to_string(),
            "0.3333"
        );
        assert_eq!(
            n("-2").div(n("3"), 2, HalfEven).unwrap().to_string(),
            "-0.67"
        );
        assert_eq!(
            n("0.001").div(n("0.4"), 0, HalfUp).unwrap().to_string(),
            "0"
        );
        assert_eq!(
            n("1.5").div(n("0.05"), 0, HalfUp).unwrap().to_string(),
            "30"
        );
    }
    #[test]
    fn order_holds_where_places_do_not_fit_together() {
        let (big, small) = (
            n("99999999999999999999999999999999999999"),
            n("0.000000000000000000001"),
        );
        assert!(big > small && small < big && n("-99999999999999999999999999999999999999") < small);
        assert!(n("1.0") == n("1") && n("0.9") < n("1"));
        assert_eq!(n("1").between(n("2")).unwrap().to_string(), "1.5");
    }
}
