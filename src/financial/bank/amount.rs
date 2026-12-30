//! Exact sums of decimal amounts. Every operation that cannot be exact gives `None`.
use crate::financial::contract::Money;
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug)]
pub(in crate::financial) struct Exact {
    units: i128,
    scale: u32,
}

impl Exact {
    pub const ZERO: Self = Self { units: 0, scale: 0 };

    pub fn of(money: &Money) -> Option<Self> {
        if !money.is_valid() {
            return None;
        }
        let (whole, fraction) = money.amount.split_once('.').unwrap_or((&money.amount, ""));
        Some(Self {
            units: format!("{whole}{fraction}").parse().ok()?,
            scale: fraction.len() as u32,
        })
    }

    fn at(self, scale: u32) -> Option<i128> {
        self.units
            .checked_mul(10_i128.checked_pow(scale.checked_sub(self.scale)?)?)
    }

    pub fn plus(self, other: Self) -> Option<Self> {
        let scale = self.scale.max(other.scale);
        Some(Self {
            units: self.at(scale)?.checked_add(other.at(scale)?)?,
            scale,
        })
    }

    pub fn minus(self, other: Self) -> Option<Self> {
        self.plus(other.negated())
    }

    pub fn negated(self) -> Self {
        // `Money` has at most 38 digits, and checked sums stay above the lowest value.
        Self {
            units: self.units.saturating_neg(),
            scale: self.scale,
        }
    }

    pub fn abs(self) -> Self {
        if self.units < 0 {
            self.negated()
        } else {
            self
        }
    }

    /// Compares with zero.
    pub fn sign(self) -> Ordering {
        self.units.cmp(&0)
    }

    pub fn compare(self, other: Self) -> Option<Ordering> {
        Some(self.minus(other)?.sign())
    }

    /// The amount with at least `scale` decimal places.
    pub fn money(self, currency: &str, scale: u8) -> Option<Money> {
        let places = self.scale.max(u32::from(scale));
        let units = self.at(places)?;
        let width = places as usize + 1;
        let digits = format!("{:0width$}", units.unsigned_abs());
        let (whole, fraction) = digits.split_at(digits.len() - places as usize);
        let sign = if units < 0 { "-" } else { "" };
        let point = if fraction.is_empty() { "" } else { "." };
        Some(Money {
            amount: format!("{sign}{whole}{point}{fraction}"),
            currency: currency.to_owned(),
            scale: u8::try_from(places).ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exact(amount: &str) -> Exact {
        Exact::of(&Money {
            amount: amount.into(),
            currency: "EUR".into(),
            scale: 18,
        })
        .unwrap()
    }

    #[test]
    fn sums_are_exact_across_scales_and_refuse_to_overflow() {
        let sum = exact("0.1").plus(exact("0.20")).unwrap();
        assert_eq!(sum.compare(exact("0.3")), Some(Ordering::Equal));
        assert_eq!(sum.money("EUR", 2).unwrap().amount, "0.30");
        let large = exact("9007199254740993.13").minus(exact("0.01")).unwrap();
        assert_eq!(large.money("EUR", 2).unwrap().amount, "9007199254740993.12");
        assert_eq!(exact("-0.05").money("EUR", 2).unwrap().amount, "-0.05");
        assert_eq!(exact("7").money("JPY", 0).unwrap().amount, "7");
        let huge = exact("99999999999999999999999999999999999999");
        assert!(huge.plus(huge).is_none());
        assert!(huge.plus(exact("0.001")).is_none());
    }
}
