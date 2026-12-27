//! Native binary PostgreSQL row decoder. Reads typed columns directly over the
//! wire without `to_jsonb`, `jsonb_build_object`, `jsonb_agg`, or SQL wrappers.
use super::{Error, Storage};
use bytes::BytesMut;
use serde_json::{Map, Number, Value};
use tokio_postgres::Row;
use tokio_postgres::types::{FromSql, IsNull, Kind, ToSql, Type, to_sql_checked};
use uuid::Uuid;

const PG_EPOCH_DATE: chrono::NaiveDate = match chrono::NaiveDate::from_ymd_opt(2000, 1, 1) {
    Some(d) => d,
    None => unreachable!(),
};

fn pg_epoch_utc() -> chrono::DateTime<chrono::Utc> {
    PG_EPOCH_DATE
        .and_hms_opt(0, 0, 0)
        .expect("2000-01-01T00:00:00Z")
        .and_utc()
}

impl Storage for crate::CivilDay {
    type Stored = Self;
    fn to_stored(&self) -> Result<Self, Error> {
        Ok(*self)
    }
}

impl ToSql for crate::CivilDay {
    fn to_sql(
        &self,
        _ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        let days = i32::try_from(
            self.as_naive()
                .signed_duration_since(PG_EPOCH_DATE)
                .num_days(),
        )
        .map_err(|_| "CivilDay out of PostgreSQL DATE range")?;
        out.extend_from_slice(&days.to_be_bytes());
        Ok(IsNull::No)
    }
    fn accepts(ty: &Type) -> bool {
        *ty == Type::DATE
    }
    to_sql_checked!();
}

impl<'a> FromSql<'a> for crate::CivilDay {
    fn from_sql(
        _ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        let bytes: [u8; 4] = raw
            .try_into()
            .map_err(|_| "invalid PostgreSQL DATE binary length")?;
        let days = i32::from_be_bytes(bytes);
        if days == i32::MIN || days == i32::MAX {
            return Err("PostgreSQL DATE infinity is unsupported".into());
        }
        let date = PG_EPOCH_DATE
            .checked_add_signed(chrono::TimeDelta::days(i64::from(days)))
            .ok_or("PostgreSQL DATE out of range")?;
        Self::from_naive(date).map_err(Into::into)
    }
    fn accepts(ty: &Type) -> bool {
        *ty == Type::DATE
    }
}

impl Storage for crate::Instant {
    type Stored = Self;
    fn to_stored(&self) -> Result<Self, Error> {
        Ok(*self)
    }
}

impl ToSql for crate::Instant {
    fn to_sql(
        &self,
        _ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        let micros = self
            .as_utc()
            .signed_duration_since(pg_epoch_utc())
            .num_microseconds()
            .ok_or("Instant out of PostgreSQL TIMESTAMPTZ range")?;
        out.extend_from_slice(&micros.to_be_bytes());
        Ok(IsNull::No)
    }
    fn accepts(ty: &Type) -> bool {
        *ty == Type::TIMESTAMPTZ
    }
    to_sql_checked!();
}

impl<'a> FromSql<'a> for crate::Instant {
    fn from_sql(
        _ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        let bytes: [u8; 8] = raw
            .try_into()
            .map_err(|_| "invalid PostgreSQL TIMESTAMPTZ binary length")?;
        let micros = i64::from_be_bytes(bytes);
        if micros == i64::MIN || micros == i64::MAX {
            return Err("PostgreSQL TIMESTAMPTZ infinity is unsupported".into());
        }
        let dt = pg_epoch_utc()
            .checked_add_signed(chrono::TimeDelta::microseconds(micros))
            .ok_or("PostgreSQL TIMESTAMPTZ out of range")?;
        Self::from_utc(dt).map_err(Into::into)
    }
    fn accepts(ty: &Type) -> bool {
        *ty == Type::TIMESTAMPTZ
    }
}

const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;

struct PgNumeric(Value);

impl<'a> FromSql<'a> for PgNumeric {
    fn from_sql(
        _ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        if raw.len() < 8 {
            return Err("truncated numeric".into());
        }
        let ndigits = u16::from_be_bytes([raw[0], raw[1]]) as usize;
        let weight = i16::from_be_bytes([raw[2], raw[3]]) as i32;
        let sign = u16::from_be_bytes([raw[4], raw[5]]);
        if raw.len() != 8 + ndigits * 2 {
            return Err("invalid numeric length".into());
        }
        let negative = match sign {
            0x0000 => false,
            0x4000 => true,
            _ => return Err(format!("unsupported numeric sign {sign:#x}").into()),
        };
        if ndigits == 0 {
            return Ok(Self(Value::Number(0.into())));
        }
        let mut digits = Vec::with_capacity(ndigits);
        for i in 0..ndigits {
            let d = u16::from_be_bytes([raw[8 + i * 2], raw[9 + i * 2]]);
            if d >= 10_000 {
                return Err(format!("invalid numeric base-10000 digit {d}").into());
            }
            digits.push(d);
        }
        Ok(Self(numeric_to_json(negative, weight, &digits)))
    }
    fn accepts(ty: &Type) -> bool {
        *ty == Type::NUMERIC
    }
}

fn numeric_to_json(negative: bool, weight: i32, digits: &[u16]) -> Value {
    let mut int_part = String::new();
    let frac_start = if weight < 0 {
        0
    } else {
        let groups = (weight + 1) as usize;
        for g in 0..groups {
            let d = digits.get(g).copied().unwrap_or(0);
            if int_part.is_empty() {
                if d != 0 {
                    int_part.push_str(&d.to_string());
                }
            } else {
                use std::fmt::Write;
                let _ = write!(int_part, "{d:04}");
            }
        }
        groups
    };
    if int_part.is_empty() {
        int_part.push('0');
    }

    let mut frac_part = String::new();
    if frac_start < digits.len() {
        if weight < -1 {
            for _ in 0..(-weight - 1) {
                frac_part.push_str("0000");
            }
        }
        for &d in &digits[frac_start..] {
            use std::fmt::Write;
            let _ = write!(frac_part, "{d:04}");
        }
        while frac_part.ends_with('0') {
            frac_part.pop();
        }
    }

    if int_part == "0" && frac_part.is_empty() {
        return Value::Number(0.into());
    }
    if frac_part.is_empty() {
        let signed = if negative {
            format!("-{int_part}")
        } else {
            int_part
        };
        if let Ok(n) = signed.parse::<i64>()
            && n.unsigned_abs() <= MAX_SAFE_INT
        {
            return Value::Number(n.into());
        }
        return Value::String(signed);
    }
    let formatted = if negative {
        format!("-{int_part}.{frac_part}")
    } else {
        format!("{int_part}.{frac_part}")
    };
    Value::String(formatted)
}

struct PgEnumText(String);

impl<'a> FromSql<'a> for PgEnumText {
    fn from_sql(
        _ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(std::str::from_utf8(raw)?.to_owned()))
    }
    fn accepts(ty: &Type) -> bool {
        matches!(ty.kind(), Kind::Enum(_))
    }
}

struct PgEnumArray(Vec<Option<String>>);

impl<'a> FromSql<'a> for PgEnumArray {
    fn from_sql(
        _ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        if raw.len() < 12 {
            return Err("truncated enum array".into());
        }
        let ndim = i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
        if ndim == 0 {
            return Ok(Self(Vec::new()));
        }
        if ndim != 1 || raw.len() < 20 {
            return Err(format!("unsupported enum array dimensions {ndim}").into());
        }
        let len = i32::from_be_bytes([raw[12], raw[13], raw[14], raw[15]]);
        if len < 0 {
            return Err("negative enum array length".into());
        }
        let mut out = Vec::with_capacity(len as usize);
        let mut pos = 20;
        for _ in 0..len {
            if pos + 4 > raw.len() {
                return Err("truncated enum array element header".into());
            }
            let elen = i32::from_be_bytes([raw[pos], raw[pos + 1], raw[pos + 2], raw[pos + 3]]);
            pos += 4;
            if elen < 0 {
                out.push(None);
            } else {
                let elen = elen as usize;
                if pos + elen > raw.len() {
                    return Err("truncated enum array element".into());
                }
                let s = std::str::from_utf8(&raw[pos..pos + elen])?.to_owned();
                pos += elen;
                out.push(Some(s));
            }
        }
        if pos != raw.len() {
            return Err("trailing bytes in enum array".into());
        }
        Ok(Self(out))
    }
    fn accepts(ty: &Type) -> bool {
        matches!(ty.kind(), Kind::Array(elem) if matches!(elem.kind(), Kind::Enum(_)))
    }
}

fn cell_to_json(row: &Row, idx: usize, ty: &Type, name: &str) -> Result<Value, Error> {
    let val = match *ty {
        Type::BOOL => row
            .try_get::<_, Option<bool>>(idx)?
            .map_or(Value::Null, Value::Bool),
        Type::INT2 => row
            .try_get::<_, Option<i16>>(idx)?
            .map_or(Value::Null, |v| Value::Number(v.into())),
        Type::INT4 => row
            .try_get::<_, Option<i32>>(idx)?
            .map_or(Value::Null, |v| Value::Number(v.into())),
        Type::INT8 => row
            .try_get::<_, Option<i64>>(idx)?
            .map_or(Value::Null, |v| Value::Number(v.into())),
        Type::FLOAT4 => row
            .try_get::<_, Option<f32>>(idx)?
            .and_then(|v| Number::from_f64(v as f64))
            .map_or(Value::Null, Value::Number),
        Type::FLOAT8 => row
            .try_get::<_, Option<f64>>(idx)?
            .and_then(Number::from_f64)
            .map_or(Value::Null, Value::Number),
        Type::UUID => row
            .try_get::<_, Option<Uuid>>(idx)?
            .map_or(Value::Null, |v| Value::String(v.to_string())),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => row
            .try_get::<_, Option<String>>(idx)?
            .map_or(Value::Null, Value::String),
        Type::NUMERIC => row
            .try_get::<_, Option<PgNumeric>>(idx)?
            .map_or(Value::Null, |n| n.0),
        Type::TEXT_ARRAY | Type::VARCHAR_ARRAY => row
            .try_get::<_, Option<Vec<Option<String>>>>(idx)?
            .map_or(Value::Null, |v| {
                Value::Array(
                    v.into_iter()
                        .map(|s| s.map_or(Value::Null, Value::String))
                        .collect(),
                )
            }),
        Type::UUID_ARRAY => {
            row.try_get::<_, Option<Vec<Option<Uuid>>>>(idx)?
                .map_or(Value::Null, |v| {
                    Value::Array(
                        v.into_iter()
                            .map(|u| u.map_or(Value::Null, |id| Value::String(id.to_string())))
                            .collect(),
                    )
                })
        }
        Type::INT4_ARRAY => {
            row.try_get::<_, Option<Vec<Option<i32>>>>(idx)?
                .map_or(Value::Null, |v| {
                    Value::Array(
                        v.into_iter()
                            .map(|n| n.map_or(Value::Null, |i| Value::Number(i.into())))
                            .collect(),
                    )
                })
        }
        Type::INT8_ARRAY => {
            row.try_get::<_, Option<Vec<Option<i64>>>>(idx)?
                .map_or(Value::Null, |v| {
                    Value::Array(
                        v.into_iter()
                            .map(|n| n.map_or(Value::Null, |i| Value::Number(i.into())))
                            .collect(),
                    )
                })
        }
        Type::DATE => serde_json::to_value(row.try_get::<_, Option<crate::CivilDay>>(idx)?)?,
        Type::TIMESTAMPTZ => serde_json::to_value(row.try_get::<_, Option<crate::Instant>>(idx)?)?,
        Type::JSON | Type::JSONB => row.try_get::<_, Option<Value>>(idx)?.unwrap_or(Value::Null),
        _ => match ty.kind() {
            Kind::Enum(_) => row
                .try_get::<_, Option<PgEnumText>>(idx)?
                .map_or(Value::Null, |e| Value::String(e.0)),
            Kind::Array(elem) if matches!(elem.kind(), Kind::Enum(_)) => row
                .try_get::<_, Option<PgEnumArray>>(idx)?
                .map_or(Value::Null, |a| {
                    Value::Array(
                        a.0.into_iter()
                            .map(|s| s.map_or(Value::Null, Value::String))
                            .collect(),
                    )
                }),
            _ => {
                return Err(format!(
                    "unsupported Postgres column type `{}` for column `{name}`",
                    ty.name()
                )
                .into());
            }
        },
    };
    Ok(val)
}

/// Decode columns `start..` of a PostgreSQL row directly into a JSON object.
pub(super) fn row_to_json(row: &Row, start: usize) -> Result<Value, Error> {
    row_to_json_skip(row, start, &[])
}

/// Decode columns `start..` of a PostgreSQL row into a JSON object, skipping any
/// named internal columns (e.g. `target_id`, `owner_id`, `sort_key`).
pub(super) fn row_to_json_skip(row: &Row, start: usize, skip: &[&str]) -> Result<Value, Error> {
    let cols = row.columns();
    let mut map = Map::with_capacity(cols.len().saturating_sub(start));
    for (idx, col) in cols.iter().enumerate().skip(start) {
        let name = col.name();
        if skip.contains(&name) {
            continue;
        }
        map.insert(name.to_owned(), cell_to_json(row, idx, col.type_(), name)?);
    }
    Ok(Value::Object(map))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn encode_numeric(weight: i16, sign: u16, dscale: u16, digits: &[u16]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(8 + digits.len() * 2);
        buf.extend_from_slice(&(digits.len() as u16).to_be_bytes());
        buf.extend_from_slice(&weight.to_be_bytes());
        buf.extend_from_slice(&sign.to_be_bytes());
        buf.extend_from_slice(&dscale.to_be_bytes());
        for &d in digits {
            buf.extend_from_slice(&d.to_be_bytes());
        }
        buf
    }

    #[test]
    fn decodes_pg_numeric_wire_format_without_floats() {
        let decode = |w, s, ds, digits: &[u16]| {
            let raw = encode_numeric(w, s, ds, digits);
            PgNumeric::from_sql(&Type::NUMERIC, &raw).unwrap().0
        };
        assert_eq!(decode(0, 0x0000, 0, &[]), json!(0));
        assert_eq!(decode(0, 0x4000, 2, &[]), json!(0));
        assert_eq!(decode(0, 0x0000, 0, &[5]), json!(5));
        assert_eq!(decode(0, 0x0000, 2, &[5, 0]), json!(5));
        assert_eq!(decode(0, 0x4000, 0, &[5]), json!(-5));
        assert_eq!(decode(1, 0x0000, 0, &[1]), json!(10000));
        assert_eq!(decode(1, 0x0000, 0, &[1, 5]), json!(10005));
        assert_eq!(decode(0, 0x0000, 1, &[1, 3000]), json!("1.3"));
        assert_eq!(decode(-1, 0x0000, 1, &[5000]), json!("0.5"));
        assert_eq!(decode(-2, 0x0000, 6, &[100]), json!("0.000001"));
        assert_eq!(decode(-2, 0x4000, 6, &[100]), json!("-0.000001"));
        assert_eq!(decode(1, 0x0000, 4, &[1, 2345, 6700]), json!("12345.67"));
        assert_eq!(
            decode(3, 0x0000, 0, &[9007, 1992, 5474, 991]),
            json!(9007199254740991_i64)
        );
        assert_eq!(
            decode(3, 0x4000, 0, &[9007, 1992, 5474, 991]),
            json!(-9007199254740991_i64)
        );
        assert_eq!(
            decode(3, 0x0000, 0, &[9007, 1992, 5474, 992]),
            json!("9007199254740992")
        );
        assert_eq!(
            decode(3, 0x4000, 0, &[9007, 1992, 5474, 992]),
            json!("-9007199254740992")
        );
    }

    #[test]
    fn decodes_pg_enum_array_wire_format() {
        // Empty array (ndim = 0)
        let mut empty = Vec::new();
        empty.extend_from_slice(&0_i32.to_be_bytes());
        empty.extend_from_slice(&0_i32.to_be_bytes());
        empty.extend_from_slice(&12345_u32.to_be_bytes());
        assert_eq!(
            PgEnumArray::from_sql(&Type::TEXT_ARRAY, &empty).unwrap().0,
            vec![]
        );

        // Non-empty array ["herbicide", "seed"]
        let mut raw = Vec::new();
        raw.extend_from_slice(&1_i32.to_be_bytes()); // ndim
        raw.extend_from_slice(&0_i32.to_be_bytes()); // has_null
        raw.extend_from_slice(&12345_u32.to_be_bytes()); // elem_oid
        raw.extend_from_slice(&2_i32.to_be_bytes()); // dim_len
        raw.extend_from_slice(&1_i32.to_be_bytes()); // lbound
        for item in ["herbicide", "seed"] {
            raw.extend_from_slice(&(item.len() as i32).to_be_bytes());
            raw.extend_from_slice(item.as_bytes());
        }
        assert_eq!(
            PgEnumArray::from_sql(&Type::TEXT_ARRAY, &raw).unwrap().0,
            vec![Some("herbicide".to_owned()), Some("seed".to_owned())]
        );
    }

    #[test]
    fn civil_day_and_instant_pg_binary_wire_codec_is_strict() {
        // CivilDay accepts ONLY DATE
        assert!(<crate::CivilDay as ToSql>::accepts(&Type::DATE));
        assert!(<crate::CivilDay as FromSql>::accepts(&Type::DATE));
        assert!(!<crate::CivilDay as ToSql>::accepts(&Type::TEXT));
        assert!(!<crate::CivilDay as ToSql>::accepts(&Type::TIMESTAMPTZ));
        assert!(!<crate::CivilDay as FromSql>::accepts(&Type::TIMESTAMP));

        // Instant accepts ONLY TIMESTAMPTZ (rejects TIMESTAMP without tz and DATE)
        assert!(<crate::Instant as ToSql>::accepts(&Type::TIMESTAMPTZ));
        assert!(<crate::Instant as FromSql>::accepts(&Type::TIMESTAMPTZ));
        assert!(!<crate::Instant as ToSql>::accepts(&Type::TIMESTAMP));
        assert!(!<crate::Instant as FromSql>::accepts(&Type::TIMESTAMP));
        assert!(!<crate::Instant as ToSql>::accepts(&Type::DATE));

        // Round trip pre-1970, pre-2000, leap day, and post-2000 dates
        for iso in [
            "0001-01-01",
            "1969-12-31",
            "2000-01-01",
            "2024-02-29",
            "9999-12-31",
        ] {
            let day: crate::CivilDay = iso.parse().unwrap();
            let mut buf = BytesMut::new();
            day.to_sql_checked(&Type::DATE, &mut buf).unwrap();
            let decoded = crate::CivilDay::from_sql(&Type::DATE, &buf).unwrap();
            assert_eq!(decoded, day);
        }
        // Reject PostgreSQL DATE +/-infinity and year <= 0 / > 9999
        for raw_days in [i32::MIN, i32::MAX, -730_485, 2_921_940] {
            let raw = raw_days.to_be_bytes();
            assert!(
                crate::CivilDay::from_sql(&Type::DATE, &raw).is_err(),
                "should reject out-of-range PG date {raw_days}"
            );
        }

        // Round trip negative epoch (pre-1970) and microsecond instants
        for iso in [
            "1969-12-31T23:59:59.500000Z",
            "2000-01-01T00:00:00.000000Z",
            "2026-01-15T05:59:59.999999Z",
            "2026-07-15T05:00:00.000001Z",
        ] {
            let inst: crate::Instant = iso.parse().unwrap();
            let mut buf = BytesMut::new();
            inst.to_sql_checked(&Type::TIMESTAMPTZ, &mut buf).unwrap();
            let decoded = crate::Instant::from_sql(&Type::TIMESTAMPTZ, &buf).unwrap();
            assert_eq!(decoded, inst);
        }
        // Reject PostgreSQL TIMESTAMPTZ +/-infinity
        for raw_us in [i64::MIN, i64::MAX] {
            let raw = raw_us.to_be_bytes();
            assert!(crate::Instant::from_sql(&Type::TIMESTAMPTZ, &raw).is_err());
        }
    }
}
