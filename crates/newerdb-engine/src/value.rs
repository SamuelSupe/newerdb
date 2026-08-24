use std::cmp::Ordering;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{EngineError, EngineResult};

pub type Row = Vec<Value>;

pub(crate) fn fit_decimal(value: Decimal, precision: u8, scale: u8) -> EngineResult<Decimal> {
    if precision == 0 || precision > 28 || scale > precision {
        return Err(EngineError::new(
            "22023",
            "DECIMAL requires 1..=28 precision and scale <= precision",
        ));
    }
    let rounded = value.round_dp(u32::from(scale));
    let integer = rounded.abs().trunc().to_string();
    let integer_digits = integer.trim_start_matches('0').len();
    if integer_digits > usize::from(precision - scale) {
        return Err(EngineError::new(
            "22003",
            format!("DECIMAL({precision},{scale}) value out of range"),
        ));
    }
    Ok(rounded)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DataType {
    Boolean,
    SmallInt,
    Integer,
    BigInt,
    Decimal { precision: u8, scale: u8 },
    Real,
    Double,
    Char { length: u32 },
    Varchar { length: u32 },
    Text,
    Binary { length: Option<u32> },
    Date,
    Time,
    Timestamp,
    Interval,
    Uuid,
    Json,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Null,
    Boolean(bool),
    SmallInt(i16),
    Integer(i32),
    BigInt(i64),
    Decimal(Decimal),
    Real(f32),
    Double(f64),
    String(String),
    Binary(Vec<u8>),
    Date(NaiveDate),
    Time(NaiveTime),
    Timestamp(NaiveDateTime),
    IntervalMicros(i64),
    Uuid(Uuid),
    Json(serde_json::Value),
}

impl Value {
    #[must_use]
    pub const fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn as_predicate(&self) -> EngineResult<Option<bool>> {
        match self {
            Self::Null => Ok(None),
            Self::Boolean(value) => Ok(Some(*value)),
            _ => Err(EngineError::new(
                "42804",
                "predicate expression must evaluate to BOOLEAN",
            )),
        }
    }

    #[must_use]
    pub fn sql_eq(&self, other: &Self) -> Option<bool> {
        if self.is_null() || other.is_null() {
            return None;
        }
        Some(self == other)
    }

    pub fn partial_sql_cmp(&self, other: &Self) -> EngineResult<Option<Ordering>> {
        if self.is_null() || other.is_null() {
            return Ok(None);
        }
        let ordering = match (self, other) {
            (Self::SmallInt(left), Self::SmallInt(right)) => left.cmp(right),
            (Self::Integer(left), Self::Integer(right)) => left.cmp(right),
            (Self::BigInt(left), Self::BigInt(right)) => left.cmp(right),
            (Self::Decimal(left), Self::Decimal(right)) => left.cmp(right),
            (Self::Real(left), Self::Real(right)) => left
                .partial_cmp(right)
                .ok_or_else(|| EngineError::new("22003", "NaN is not orderable"))?,
            (Self::Double(left), Self::Double(right)) => left
                .partial_cmp(right)
                .ok_or_else(|| EngineError::new("22003", "NaN is not orderable"))?,
            (Self::String(left), Self::String(right)) => left.cmp(right),
            (Self::Binary(left), Self::Binary(right)) => left.cmp(right),
            (Self::Date(left), Self::Date(right)) => left.cmp(right),
            (Self::Time(left), Self::Time(right)) => left.cmp(right),
            (Self::Timestamp(left), Self::Timestamp(right)) => left.cmp(right),
            (Self::IntervalMicros(left), Self::IntervalMicros(right)) => left.cmp(right),
            (Self::Uuid(left), Self::Uuid(right)) => left.cmp(right),
            _ => {
                return Err(EngineError::new("42804", "values have incompatible types"));
            }
        };
        Ok(Some(ordering))
    }
}
