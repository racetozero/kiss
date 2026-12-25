//! Numbers and values as JSON Schema compares them: by value and without rounding.
//!
//! `1` and `1.0` are the same number, and `0.3` is a multiple of `0.1`.

use serde_json::{Number, Value};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Every whole number up to here has a float of its own.
const SAFE_INTEGER: u64 = 1 << 53;
const TWO_63: f64 = 9_223_372_036_854_775_808.0;
const TWO_64: f64 = 18_446_744_073_709_551_616.0;

/// The value of a number that is written as an integer.
fn as_whole(number: &Number) -> Option<i128> {
    number
        .as_i64()
        .map(i128::from)
        .or_else(|| number.as_u64().map(i128::from))
}

fn as_float(number: &Number) -> f64 {
    number.as_f64().unwrap_or_default()
}

/// Whether `number` has the type `integer`. Draft 4 wants it written as one, so `1.0` is not an
/// integer there. A float past 64 bits is taken as one, because its text is lost.
pub(crate) fn is_integer(number: &Number, is_draft4: bool) -> bool {
    as_whole(number).is_some() || {
        let value = as_float(number);
        if is_draft4 {
            value.abs() >= TWO_63
        } else {
            value.fract() == 0.0
        }
    }
}

pub(crate) fn compare(a: &Number, b: &Number) -> Ordering {
    match (as_whole(a), as_whole(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(x), None) => compare_with_float(x, as_float(b)),
        (None, Some(y)) => compare_with_float(y, as_float(a)).reverse(),
        (None, None) => compare_floats(as_float(a), as_float(b)),
    }
}

/// JSON has no NaN, so two floats always compare.
fn compare_floats(a: f64, b: f64) -> Ordering {
    a.partial_cmp(&b).unwrap_or(Ordering::Equal)
}

fn compare_with_float(whole: i128, float: f64) -> Ordering {
    // The cast stops at the ends of `i128`, which no whole number of JSON reaches.
    whole
        .cmp(&(float.trunc() as i128))
        .then_with(|| compare_floats(0.0, float.fract()))
}

/// Equality with numbers by value, in depth, and objects without their order.
pub(crate) fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => compare(x, y) == Ordering::Equal,
        (Value::Array(xs), Value::Array(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| equal(x, y))
        }
        (Value::Object(xs), Value::Object(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .all(|(key, x)| ys.get(key).is_some_and(|y| equal(x, y)))
        }
        _ => a == b,
    }
}

/// A value under [`equal`], for a hash set.
struct ByValue<'a>(&'a Value);

impl PartialEq for ByValue<'_> {
    fn eq(&self, other: &Self) -> bool {
        equal(self.0, other.0)
    }
}

impl Eq for ByValue<'_> {}

impl Hash for ByValue<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self.0 {
            // Equal numbers round to the same float, and `0.0` stands for `-0.0` too.
            Value::Number(number) => (as_float(number) + 0.0).to_bits().hash(state),
            Value::Array(items) => items.iter().for_each(|item| ByValue(item).hash(state)),
            // The sum does not depend on the order of the members.
            Value::Object(members) => members
                .iter()
                .fold(0_u64, |sum, (key, value)| {
                    let mut member = DefaultHasher::new();
                    key.hash(&mut member);
                    ByValue(value).hash(&mut member);
                    sum.wrapping_add(member.finish())
                })
                .hash(state),
            plain => plain.hash(state),
        }
    }
}

pub(crate) fn is_unique(items: &[Value]) -> bool {
    if items.len() <= 15 {
        return items
            .iter()
            .enumerate()
            .all(|(index, item)| !items[..index].iter().any(|earlier| equal(earlier, item)));
    }
    let mut seen = HashSet::with_capacity(items.len());
    items.iter().all(|item| seen.insert(ByValue(item)))
}

/// `size * base^times % modulus`.
fn scaled_remainder(size: u64, base: u64, mut times: u64, modulus: u64) -> u64 {
    let modulus = u128::from(modulus);
    let mut rest = u128::from(size) % modulus;
    let mut step = u128::from(base) % modulus;
    while times > 0 && rest != 0 {
        if times & 1 == 1 {
            rest = rest * step % modulus;
        }
        step = step * step % modulus;
        times >>= 1;
    }
    // Smaller than the modulus, so it fits.
    rest as u64
}

/// The odd part of a whole float from 2^53 on, and how often two divides it.
fn binary_parts(value: f64) -> (u64, u64) {
    let bits = value.to_bits();
    let size = (bits & ((1 << 52) - 1)) | (1 << 52);
    let zeros = u64::from(size.trailing_zeros());
    (size >> zeros, ((bits >> 52) & 0x7FF) + zeros - 1075)
}

/// The shortest decimal digits of `value` and the power of ten that scales them.
fn decimal_parts(value: f64) -> (u64, i64) {
    let text = format!("{:e}", value.abs());
    let (digits, power) = text.split_once('e').unwrap_or((&text, "0"));
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    // A float has 17 digits and an exponent of three at most.
    let size = format!("{whole}{fraction}").parse().unwrap_or_default();
    let power: i64 = power.parse().unwrap_or_default();
    (size, power - fraction.len() as i64)
}

/// `size` without its last decimal zeros, and how many there were.
fn without_zeros(mut size: u64) -> (u64, i64) {
    let mut zeros = 0;
    while size > 0 && size.is_multiple_of(10) {
        size /= 10;
        zeros += 1;
    }
    (size, zeros)
}

pub(crate) fn is_multiple(number: &Number, of: &Number) -> bool {
    let (value, limit) = (as_float(number).abs(), as_float(of));
    let whole = as_whole(number).map(|whole| whole.unsigned_abs() as u64);
    let divisor = match of.as_u64() {
        Some(divisor) if divisor > SAFE_INTEGER => divisor,
        _ if limit.fract() == 0.0 && limit > 0.0 && limit <= SAFE_INTEGER as f64 => limit as u64,
        _ => 0,
    };
    if let Some(whole) = whole
        && divisor > 0
    {
        return whole.is_multiple_of(divisor);
    }
    if value == 0.0 || limit == 0.0 {
        return value == 0.0;
    }
    if limit.fract() == 0.0 && value.fract() != 0.0 {
        return false;
    }
    if divisor > 0 {
        if value < SAFE_INTEGER as f64 {
            return (value as u64).is_multiple_of(divisor);
        }
        let (odd, twos) = binary_parts(value);
        return scaled_remainder(odd, 2, twos, divisor) == 0;
    }
    if limit.fract() == 0.0 {
        // A divisor past 2^53 that is written as a float, so only its binary parts are exact.
        let (odd, twos) = binary_parts(limit);
        if let Some(whole) = whole {
            return u64::from(whole.trailing_zeros()) >= twos && whole.is_multiple_of(odd);
        }
        if value < limit {
            return false;
        }
        let (value_odd, value_twos) = binary_parts(value);
        return value_twos >= twos && value_odd.is_multiple_of(odd);
    }
    if value < limit {
        return false;
    }
    let (digits, power) = whole.map_or_else(|| decimal_parts(value), without_zeros);
    let (limit_digits, limit_power) = decimal_parts(limit);
    u64::try_from(power - limit_power)
        .is_ok_and(|times| scaled_remainder(digits, 10, times, limit_digits) == 0)
}

/// The value of a size keyword such as `maxLength`, or `None` when it is not a size.
pub(crate) fn size_limit(value: &Value, is_draft4: bool) -> Option<u64> {
    let number = value.as_number()?;
    number.as_u64().or_else(|| {
        let float = as_float(number);
        // The cast stops at the end of `u64`.
        (float >= TWO_64 || !is_draft4 && float >= 0.0 && float.fract() == 0.0)
            .then_some(float as u64)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn number(value: Value) -> Number {
        value.as_number().unwrap().clone()
    }

    #[test]
    fn numbers_compare_by_value() {
        for (a, b, order) in [
            (json!(1), json!(1.0), Ordering::Equal),
            (json!(-1), json!(-1.5), Ordering::Greater),
            (json!(0.0), json!(-0.0), Ordering::Equal),
            (
                json!(9_007_199_254_740_993_u64),
                json!(9_007_199_254_740_992.0),
                Ordering::Greater,
            ),
            (json!(u64::MAX), json!(TWO_64), Ordering::Less),
            (json!(-1), json!(u64::MAX), Ordering::Less),
        ] {
            assert_eq!(compare(&number(a.clone()), &number(b.clone())), order);
            assert_eq!(compare(&number(b), &number(a)), order.reverse());
        }
        assert!(equal(
            &json!([1, {"a": 2, "b": 0.0}]),
            &json!([1.0, {"b": 0, "a": 2.0}])
        ));
        assert!(!equal(&json!(true), &json!(1)));
    }

    #[test]
    fn many_items_are_compared_like_few() {
        let distinct: Vec<Value> = (0..40).map(|i| json!([i, {"k": -i}])).collect();
        assert!(is_unique(&distinct));
        for repeated in [json!([7.0, {"k": -7}]), json!([0, {"k": -0.0}])] {
            let mut items = distinct.clone();
            items.push(repeated.clone());
            assert!(!is_unique(&items), "{repeated}");
            assert!(!is_unique(&items[items.len() - 41..]), "{repeated}");
        }
        assert!(!is_unique(&[
            json!({"a": 1, "b": 2}),
            json!({"b": 2, "a": 1.0})
        ]));
    }

    #[test]
    fn multiples_are_found_without_rounding() {
        for (value, of, expected) in [
            (json!(0.3), json!(0.1), true),
            (json!(1.1), json!(0.01), true),
            (json!(0.35), json!(0.1), false),
            (json!(7), json!(3.5), true),
            (json!(1e300), json!(2), true),
            (json!(4.5), json!(2), false),
            (json!(0), json!(3), true),
            (json!(1e300), json!(1e300), true),
            (json!(-9), json!(3), true),
        ] {
            assert_eq!(
                is_multiple(&number(value.clone()), &number(of.clone())),
                expected,
                "{value} of {of}"
            );
        }
    }
}
