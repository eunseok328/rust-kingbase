use bigdecimal_04::BigDecimal;
use bytes::{Buf, BufMut, BytesMut};
use std::error::Error;

use crate::kingbase::{SqlServerMoney, accepts_sqlserver_money};
use crate::{FromSql, IsNull, ToSql, Type};

const SIGN_POS: u16 = 0x0000;
const SIGN_NEG: u16 = 0x4000;
const SIGN_NAN: u16 = 0xC000;
const SIGN_PINF: u16 = 0xD000;
const SIGN_NINF: u16 = 0xF000;
const MAX_DSCALE: i16 = 0x3FFF;

impl<'a> FromSql<'a> for BigDecimal {
    fn from_sql(ty: &Type, raw: &[u8]) -> Result<BigDecimal, Box<dyn Error + Sync + Send>> {
        if accepts_sqlserver_money(ty) {
            let scaled = SqlServerMoney::from_sql(ty, raw)?.scaled_value();
            return Ok(BigDecimal::new(scaled.into(), SqlServerMoney::SCALE_DIGITS));
        }
        let text = numeric_to_string(raw)?;
        BigDecimal::parse_bytes(text.as_bytes(), 10).ok_or_else(|| "invalid NUMERIC value".into())
    }

    accepts!(
        NUMERIC,
        SQLSERVER_SYS_NUMERIC,
        SQLSERVER_SYS_MONEY,
        SQLSERVER_SMALLMONEY
    );
}

impl ToSql for BigDecimal {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        if accepts_sqlserver_money(ty) {
            let (coefficient, scale) = self.as_bigint_and_exponent();
            return SqlServerMoney::from_decimal(&coefficient.to_string(), scale)?.to_sql(ty, w);
        }
        let numeric = Numeric::try_from(self)?;
        numeric.write(w)?;
        Ok(IsNull::No)
    }

    accepts!(
        NUMERIC,
        SQLSERVER_SYS_NUMERIC,
        SQLSERVER_SYS_MONEY,
        SQLSERVER_SMALLMONEY
    );

    to_sql_checked!();
}

struct Numeric {
    weight: i16,
    sign: u16,
    dscale: i16,
    digits: Vec<i16>,
}

impl Numeric {
    fn try_from(value: &BigDecimal) -> Result<Numeric, Box<dyn Error + Sync + Send>> {
        let (bigint, scale) = value.as_bigint_and_exponent();
        if scale > i64::from(MAX_DSCALE) {
            return Err("NUMERIC scale out of range".into());
        }
        let mut coefficient = bigint.to_string();
        let sign = if coefficient.starts_with('-') {
            coefficient.remove(0);
            SIGN_NEG
        } else {
            SIGN_POS
        };

        let dscale = scale.max(0) as i16;
        if coefficient == "0" {
            return Ok(Numeric {
                weight: 0,
                sign: SIGN_POS,
                dscale,
                digits: vec![],
            });
        }

        // A negative scale adds integer digits. Check their weight before
        // expanding the coefficient or allocating the digit groups.
        let trailing_zeros = usize::try_from(scale.min(0).unsigned_abs())
            .map_err(|_| "NUMERIC weight out of range")?;
        let scale = dscale as usize;
        let integer_len = coefficient
            .len()
            .checked_add(trailing_zeros)
            .ok_or("NUMERIC weight out of range")?
            .saturating_sub(scale);
        let integer_groups = integer_len.div_ceil(4);
        let mut weight = if integer_groups == 0 {
            -1
        } else {
            i16::try_from(integer_groups - 1).map_err(|_| "NUMERIC weight out of range")?
        };

        coefficient.extend(std::iter::repeat_n('0', trailing_zeros));
        let mut groups = vec![];

        if integer_len > 0 {
            let integer = &coefficient[..integer_len];
            let first_len = match integer.len() % 4 {
                0 => 4,
                len => len,
            };

            groups.push(parse_group(&integer[..first_len])?);
            for chunk in integer.as_bytes()[first_len..].chunks(4) {
                groups.push(parse_group(std::str::from_utf8(chunk)?)?);
            }
        }

        let mut fractional = String::new();
        if scale > coefficient.len() {
            fractional.extend(std::iter::repeat_n('0', scale - coefficient.len()));
            fractional.push_str(&coefficient);
        } else if scale > 0 {
            fractional.push_str(&coefficient[coefficient.len() - scale..]);
        }

        let fractional_len = fractional.len();
        if fractional_len > 0 {
            let padding = (4 - fractional_len % 4) % 4;
            fractional.extend(std::iter::repeat_n('0', padding));
            for chunk in fractional.as_bytes().chunks(4) {
                groups.push(parse_group(std::str::from_utf8(chunk)?)?);
            }
        }

        while groups.first() == Some(&0) {
            groups.remove(0);
            weight = weight.checked_sub(1).ok_or("NUMERIC weight out of range")?;
        }

        while groups.last() == Some(&0) {
            groups.pop();
        }

        if groups.is_empty() {
            weight = 0;
        }

        Ok(Numeric {
            weight,
            sign,
            dscale,
            digits: groups,
        })
    }

    fn write(&self, out: &mut BytesMut) -> Result<(), Box<dyn Error + Sync + Send>> {
        out.put_i16(i16::try_from(self.digits.len()).map_err(|_| "too many NUMERIC digits")?);
        out.put_i16(self.weight);
        out.put_u16(self.sign);
        out.put_i16(self.dscale);
        for digit in &self.digits {
            out.put_i16(*digit);
        }
        Ok(())
    }
}

fn numeric_to_string(mut raw: &[u8]) -> Result<String, Box<dyn Error + Sync + Send>> {
    if raw.len() < 8 {
        return Err("invalid NUMERIC value".into());
    }

    let ndigits = raw.get_i16();
    let weight = raw.get_i16();
    let sign = raw.get_u16();
    let dscale = raw.get_i16();

    if ndigits < 0 || raw.len() != ndigits as usize * 2 {
        return Err("invalid NUMERIC value".into());
    }
    if !(0..=MAX_DSCALE).contains(&dscale) {
        return Err("NUMERIC scale out of range".into());
    }
    if sign == SIGN_NAN {
        return Err("NaN NUMERIC values are not supported for BigDecimal".into());
    }
    if matches!(sign, SIGN_PINF | SIGN_NINF) {
        return Err("Infinity NUMERIC values are not supported for BigDecimal".into());
    }
    if sign != SIGN_POS && sign != SIGN_NEG {
        return Err("invalid NUMERIC sign".into());
    }

    let mut digits = Vec::with_capacity(ndigits as usize);
    for _ in 0..ndigits {
        let digit = raw.get_i16();
        if !(0..10000).contains(&digit) {
            return Err("invalid NUMERIC digit".into());
        }
        digits.push(digit);
    }

    let dscale = dscale as usize;
    if digits.is_empty() {
        let mut text = String::from("0");
        append_fractional_scale(&mut text, dscale);
        return Ok(text);
    }

    let decimal_groups = i32::from(weight) + 1;
    let mut text = String::new();
    if sign == SIGN_NEG {
        text.push('-');
    }

    if decimal_groups <= 0 {
        text.push('0');
    } else {
        let groups = usize::try_from(decimal_groups).map_err(|_| "invalid NUMERIC weight")?;
        for i in 0..groups {
            match digits.get(i) {
                Some(digit) if i == 0 => text.push_str(&digit.to_string()),
                Some(digit) => text.push_str(&format!("{digit:04}")),
                None => text.push_str("0000"),
            }
        }
    }

    let mut fractional = String::new();
    if decimal_groups < 0 {
        for _ in 0..-decimal_groups {
            fractional.push_str("0000");
        }
    }

    let start = decimal_groups.max(0) as usize;
    for digit in digits.iter().skip(start) {
        fractional.push_str(&format!("{digit:04}"));
    }

    if fractional.len() > dscale && fractional.as_bytes()[dscale..].iter().any(|&b| b != b'0') {
        return Err("NUMERIC fractional digits exceed declared scale".into());
    }
    fractional.truncate(dscale);
    while fractional.len() < dscale {
        fractional.push('0');
    }

    if dscale > 0 {
        text.push('.');
        text.push_str(&fractional);
    }

    Ok(text)
}

fn append_fractional_scale(text: &mut String, scale: usize) {
    if scale > 0 {
        text.push('.');
        text.extend(std::iter::repeat_n('0', scale));
    }
}

fn parse_group(group: &str) -> Result<i16, Box<dyn Error + Sync + Send>> {
    group
        .parse::<i16>()
        .map_err(|_| "invalid NUMERIC digit".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn numeric(weight: i16, sign: u16, scale: i16, digits: &[i16]) -> BytesMut {
        let mut out = BytesMut::new();
        out.put_i16(digits.len() as i16);
        out.put_i16(weight);
        out.put_u16(sign);
        out.put_i16(scale);
        for digit in digits {
            out.put_i16(*digit);
        }
        out
    }

    fn decimal(value: &str) -> BigDecimal {
        BigDecimal::from_str(value).unwrap()
    }

    fn encode(value: &str) -> Vec<u8> {
        let mut out = BytesMut::new();
        decimal(value).to_sql(&Type::NUMERIC, &mut out).unwrap();
        out.to_vec()
    }

    #[test]
    fn accepts_numeric_types() {
        assert!(<BigDecimal as ToSql>::accepts(&Type::NUMERIC));
        assert!(<BigDecimal as FromSql<'_>>::accepts(&Type::NUMERIC));
    }

    #[test]
    fn encodes_known_values() {
        assert_eq!(
            encode("12345.6789"),
            [
                0, 3, // ndigits
                0, 1, // weight
                0, 0, // sign
                0, 4, // dscale
                0, 1, 9, 41, 26, 133, // 1, 2345, 6789
            ]
        );
        assert_eq!(
            encode("-0.0012"),
            [
                0, 1, // ndigits
                255, 255, // weight = -1
                64, 0, // sign
                0, 4, // dscale
                0, 12, // digit
            ]
        );
        assert_eq!(encode("0.00"), [0, 0, 0, 0, 0, 0, 0, 2]);
    }

    #[test]
    fn decodes_known_values() {
        assert_eq!(
            BigDecimal::from_sql(
                &Type::NUMERIC,
                &[0, 3, 0, 1, 0, 0, 0, 4, 0, 1, 9, 41, 26, 133]
            )
            .unwrap()
            .to_string(),
            "12345.6789"
        );
        assert_eq!(
            BigDecimal::from_sql(&Type::NUMERIC, &[0, 1, 255, 255, 64, 0, 0, 4, 0, 12])
                .unwrap()
                .to_string(),
            "-0.0012"
        );
    }

    #[test]
    fn round_trips_basic_values() {
        for value in [
            "0",
            "0.00",
            "1",
            "-1",
            "12345.6789",
            "-12345.6789",
            "0.00000123",
            "-0.0012",
            "100000000000000000000.0000000001",
        ] {
            let value = decimal(value);
            let mut out = BytesMut::new();
            value.to_sql(&Type::NUMERIC, &mut out).unwrap();
            let decoded = BigDecimal::from_sql(&Type::NUMERIC, &out).unwrap();
            assert_eq!(decoded, value);
        }
    }

    #[test]
    fn nan_is_not_supported() {
        let err = BigDecimal::from_sql(&Type::NUMERIC, &[0, 0, 0, 0, 192, 0, 0, 0]).unwrap_err();
        assert!(err.to_string().contains("NaN"));
    }

    #[test]
    fn rejects_nonzero_fractional_digits_beyond_scale() {
        for raw in [
            numeric(-1, SIGN_POS, 2, &[1234]),
            numeric(-1, SIGN_NEG, 4, &[1234, 1]),
        ] {
            let error = BigDecimal::from_sql(&Type::NUMERIC, &raw).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("fractional digits exceed declared scale")
            );
        }
    }

    #[test]
    fn accepts_fractional_group_padding() {
        let raw = numeric(-1, SIGN_POS, 2, &[1200]);
        let value = BigDecimal::from_sql(&Type::NUMERIC, &raw).unwrap();
        assert_eq!(value.to_string(), "0.12");
    }

    #[test]
    fn validates_numeric_scale_boundary_on_decode() {
        let raw = numeric(-4096, SIGN_POS, 16_383, &[10]);
        let value = BigDecimal::from_sql(&Type::NUMERIC, &raw).unwrap();
        assert_eq!(value.as_bigint_and_exponent(), (1.into(), 16_383));

        let raw = numeric(0, SIGN_POS, 16_384, &[]);
        let error = BigDecimal::from_sql(&Type::NUMERIC, &raw).unwrap_err();
        assert!(error.to_string().contains("scale out of range"));
    }

    #[test]
    fn validates_numeric_scale_boundary_on_encode() {
        let mut out = BytesMut::new();
        BigDecimal::new(1.into(), 16_383)
            .to_sql(&Type::NUMERIC, &mut out)
            .unwrap();
        assert_eq!(out, numeric(-4096, SIGN_POS, 16_383, &[10]));

        out.clear();
        let error = BigDecimal::new(1.into(), 16_384)
            .to_sql(&Type::NUMERIC, &mut out)
            .err()
            .expect("an out-of-range scale must be rejected");
        assert!(error.to_string().contains("scale out of range"));
        assert!(out.is_empty());
    }

    #[test]
    fn checks_numeric_weight_before_expanding_negative_scale() {
        for ty in [Type::NUMERIC, Type::SQLSERVER_SYS_NUMERIC] {
            let mut out = BytesMut::new();
            BigDecimal::new(1.into(), -131_071)
                .to_sql_checked(&ty, &mut out)
                .unwrap();
            assert_eq!(out, numeric(i16::MAX, SIGN_POS, 0, &[1000]));

            out.clear();
            let error = BigDecimal::new(1.into(), -131_072)
                .to_sql_checked(&ty, &mut out)
                .err()
                .expect("a weight above i16::MAX must be rejected");
            assert_eq!(error.to_string(), "NUMERIC weight out of range");
            assert!(out.is_empty());

            BigDecimal::new(0.into(), i64::MIN)
                .to_sql_checked(&ty, &mut out)
                .unwrap();
            assert_eq!(out, numeric(0, SIGN_POS, 0, &[]));
        }
    }

    #[test]
    fn rejects_numeric_infinities() {
        for sign in [0xD000, 0xF000] {
            let raw = numeric(0, sign, 0, &[]);
            let error = BigDecimal::from_sql(&Type::NUMERIC, &raw).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("Infinity NUMERIC values are not supported")
            );
        }
    }
}
