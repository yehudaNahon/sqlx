//! Conversions of two's complement little-endian integers of up to 512 bits.

use std::cmp;

use num_bigint::{BigInt, BigUint, Sign};

/// Write an integer with a width of `width` bytes. Returns `None` if the value is out of range.
pub(crate) fn write_le(
    out: &mut Vec<u8>,
    value: &[u8],
    is_negative: bool,
    signed: bool,
    width: usize,
) -> Option<()> {
    let fill = if is_negative { 0xff } else { 0 };
    let (kept, dropped) = value.split_at(cmp::min(value.len(), width));
    out.extend_from_slice(kept);
    out.resize(out.len() + width - kept.len(), fill);

    let has_sign_bit = out.last().is_some_and(|byte| byte & 0x80 != 0);
    let has_valid_sign = if signed {
        has_sign_bit == is_negative
    } else {
        !is_negative
    };
    (has_valid_sign && dropped.iter().all(|byte| *byte == fill)).then_some(())
}

/// The same as [`write_le()`], but for the decimal digits of an integer.
pub(crate) fn write_digits(
    out: &mut Vec<u8>,
    digits: &str,
    signed: bool,
    width: usize,
) -> Option<()> {
    let value: BigInt = digits.parse().ok()?;
    let is_negative = value.sign() == Sign::Minus;
    write_le(out, &value.to_signed_bytes_le(), is_negative, signed, width)
}

/// Format an integer as decimal digits.
pub(crate) fn format_le(bytes: &[u8], signed: bool) -> String {
    if signed {
        BigInt::from_signed_bytes_le(bytes).to_string()
    } else {
        BigUint::from_bytes_le(bytes).to_string()
    }
}

/// Insert a decimal point so that `scale` digits follow it.
pub(crate) fn insert_point(digits: &str, scale: u32) -> String {
    let scale = scale as usize;
    if scale == 0 {
        return digits.to_owned();
    }
    let (sign, digits) = match digits.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", digits),
    };
    let padded = format!("{digits:0>width$}", width = scale + 1);
    let (whole, fraction) = padded.split_at(padded.len() - scale);
    format!("{sign}{whole}.{fraction}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_wide_integers() {
        let i256_min =
            "-57896044618658097711785492504343953926634992332820282019728792003956564819968";
        let u512_max = "13407807929942597099574024998205846127479365820592393377723561443721764030073546976801874298166903427690031858186486050853753882811946569946433649006084095";
        for (text, signed, width) in [
            ("0", true, 1),
            ("-128", true, 1),
            ("127", true, 1),
            ("255", false, 1),
            ("-1", true, 32),
            (i256_min, true, 32),
            (u512_max, false, 64),
        ] {
            let mut bytes = Vec::new();
            write_digits(&mut bytes, text, signed, width).unwrap();
            assert_eq!(bytes.len(), width);
            assert_eq!(format_le(&bytes, signed), text);
        }
    }

    #[test]
    fn rejects_values_out_of_range() {
        for (text, signed, width) in [
            ("128", true, 1),
            ("-129", true, 1),
            ("256", false, 1),
            ("-1", false, 8),
            ("", true, 8),
            ("1x", true, 8),
            (&"9".repeat(200), true, 64),
        ] {
            assert_eq!(
                write_digits(&mut Vec::new(), text, signed, width),
                None,
                "{text}"
            );
        }
    }

    #[test]
    fn inserts_decimal_points() {
        assert_eq!(insert_point("12345", 2), "123.45");
        assert_eq!(insert_point("-5", 3), "-0.005");
        assert_eq!(insert_point("7", 0), "7");
    }
}
