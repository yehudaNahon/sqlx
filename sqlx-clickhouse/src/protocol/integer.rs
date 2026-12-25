//! Conversions between decimal text and little-endian integers of up to 512 bits.

const LIMBS: usize = 16;

/// Parse decimal digits into a two's complement little-endian integer of `width` bytes.
///
/// Returns `None` if the value is out of range.
pub(crate) fn parse_le(digits: &str, signed: bool, width: usize) -> Option<Vec<u8>> {
    let (negative, digits) = match digits.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, digits),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let mut limbs = [0u32; LIMBS];
    for digit in digits.bytes() {
        let mut carry = u64::from(digit - b'0');
        for limb in &mut limbs {
            let value = u64::from(*limb) * 10 + carry;
            *limb = low_u32(value);
            carry = value >> 32;
        }
        if carry != 0 {
            return None;
        }
    }

    let mut bytes: Vec<u8> = limbs.iter().flat_map(|limb| limb.to_le_bytes()).collect();
    if bytes[width..].iter().any(|b| *b != 0) {
        return None;
    }
    bytes.truncate(width);

    if negative {
        negate(&mut bytes);
    }
    let is_zero = bytes.iter().all(|b| *b == 0);
    let sign_bit = bytes[width - 1] & 0x80 != 0;
    let in_range = is_zero
        || if signed {
            sign_bit == negative
        } else {
            !negative
        };
    in_range.then_some(bytes)
}

/// Format a two's complement little-endian integer as decimal digits.
pub(crate) fn format_le(bytes: &[u8], signed: bool) -> String {
    let mut bytes = bytes.to_vec();
    let negative = signed && bytes.last().is_some_and(|b| b & 0x80 != 0);
    if negative {
        negate(&mut bytes);
    }

    let mut digits = Vec::new();
    while bytes.iter().any(|b| *b != 0) {
        let mut remainder = 0u16;
        for byte in bytes.iter_mut().rev() {
            let value = (remainder << 8) | u16::from(*byte);
            *byte = (value / 10).to_le_bytes()[0];
            remainder = value % 10;
        }
        digits.push(char::from(b'0' + remainder.to_le_bytes()[0]));
    }
    if digits.is_empty() {
        digits.push('0');
    }
    if negative {
        digits.push('-');
    }
    digits.iter().rev().collect()
}

/// Insert a decimal point so that `scale` digits follow it.
pub(crate) fn insert_point(digits: &str, scale: u32) -> String {
    let scale = usize::try_from(scale).unwrap_or(usize::MAX);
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

fn negate(bytes: &mut [u8]) {
    let mut carry = true;
    for byte in bytes {
        let (value, overflow) = (!*byte).overflowing_add(u8::from(carry));
        *byte = value;
        carry = overflow;
    }
}

fn low_u32(value: u64) -> u32 {
    let [a, b, c, d, ..] = value.to_le_bytes();
    u32::from_le_bytes([a, b, c, d])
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
            let bytes = parse_le(text, signed, width).unwrap();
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
            assert_eq!(parse_le(text, signed, width), None, "{text}");
        }
    }

    #[test]
    fn inserts_decimal_points() {
        assert_eq!(insert_point("12345", 2), "123.45");
        assert_eq!(insert_point("-5", 3), "-0.005");
        assert_eq!(insert_point("7", 0), "7");
    }
}
