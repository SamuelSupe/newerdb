use std::{cmp::Ordering, collections::HashMap};

use chrono::Utc;
use newerdb_sql::{BinaryOperator, Expr, ExprKind, Literal, UnaryOperator};
use rust_decimal::Decimal;

use crate::{DataType, EngineError, EngineResult, Value, value::fit_decimal};

#[derive(Debug, Default, Clone)]
pub struct EvalContext<'a> {
    values: HashMap<String, Option<Value>>,
    computed: HashMap<String, Value>,
    parameters: &'a [Value],
}

impl<'a> EvalContext<'a> {
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_parameters(parameters: &'a [Value]) -> Self {
        Self {
            values: HashMap::new(),
            computed: HashMap::new(),
            parameters,
        }
    }

    pub fn bind_computed(&mut self, expression: &Expr, value: Value) {
        self.computed.insert(computed_key(expression), value);
    }

    pub fn bind(&mut self, name: impl Into<String>, value: &Value) {
        let name = name.into().to_uppercase();
        self.values
            .entry(name)
            .and_modify(|slot| *slot = None)
            .or_insert_with(|| Some(value.clone()));
    }

    pub fn bind_qualified(&mut self, qualifier: &str, name: &str, value: &Value) {
        self.bind(name, value);
        self.bind_qualified_only(qualifier, name, value);
    }

    pub fn bind_qualified_only(&mut self, qualifier: &str, name: &str, value: &Value) {
        self.values.insert(
            format!("{}.{}", qualifier.to_uppercase(), name.to_uppercase()),
            Some(value.clone()),
        );
    }

    pub fn inherit_bindings(&mut self, outer: &Self) {
        for (name, value) in &outer.values {
            self.values
                .entry(name.clone())
                .or_insert_with(|| value.clone());
        }
    }

    #[must_use]
    pub fn outer_scope(&self) -> Self {
        Self {
            values: self.values.clone(),
            computed: HashMap::new(),
            parameters: self.parameters,
        }
    }

    #[allow(clippy::too_many_lines)]
    pub fn evaluate(&self, expression: &Expr) -> EngineResult<Value> {
        if let Some(value) = self.computed.get(&computed_key(expression)) {
            return Ok(value.clone());
        }
        match &expression.kind {
            ExprKind::Literal(literal) => literal_value(literal),
            ExprKind::Identifier(identifier) => self.lookup(&identifier.value),
            ExprKind::QualifiedName(name) => self.lookup(
                &name
                    .parts
                    .iter()
                    .map(|part| part.value.as_str())
                    .collect::<Vec<_>>()
                    .join("."),
            ),
            ExprKind::Parameter(parameter) => {
                let index = match parameter {
                    newerdb_sql::Parameter::Positional(index) => usize::try_from(*index)
                        .ok()
                        .and_then(|index| index.checked_sub(1)),
                    newerdb_sql::Parameter::Anonymous | newerdb_sql::Parameter::Named(_) => None,
                }
                .ok_or_else(|| {
                    EngineError::new("42P02", "parameter must have a positive positional index")
                })?;
                self.parameters
                    .get(index)
                    .cloned()
                    .ok_or_else(|| EngineError::new("42P02", "parameter value was not supplied"))
            }
            ExprKind::Unary { op, expression } => {
                let value = self.evaluate(expression)?;
                evaluate_unary(*op, value)
            }
            ExprKind::Binary { left, op, right } => {
                let left = self.evaluate(left)?;
                if *op == BinaryOperator::And && left.as_predicate()? == Some(false) {
                    return Ok(Value::Boolean(false));
                }
                if *op == BinaryOperator::Or && left.as_predicate()? == Some(true) {
                    return Ok(Value::Boolean(true));
                }
                let right = self.evaluate(right)?;
                evaluate_binary(left, *op, right)
            }
            ExprKind::IsNull {
                expression,
                negated,
            } => Ok(Value::Boolean(
                self.evaluate(expression)?.is_null() != *negated,
            )),
            ExprKind::IsTrue {
                expression,
                negated,
            } => {
                let is_true = self.evaluate(expression)?.as_predicate()? == Some(true);
                Ok(Value::Boolean(is_true != *negated))
            }
            ExprKind::Between {
                expression,
                negated,
                low,
                high,
            } => {
                let value = self.evaluate(expression)?;
                let low = self.evaluate(low)?;
                let high = self.evaluate(high)?;
                let result = match (value.partial_sql_cmp(&low)?, value.partial_sql_cmp(&high)?) {
                    (Some(low_cmp), Some(high_cmp)) => {
                        Some(low_cmp != Ordering::Less && high_cmp != Ordering::Greater)
                    }
                    _ => None,
                };
                predicate_value(result.map(|result| result != *negated))
            }
            ExprKind::InList {
                expression,
                negated,
                list,
            } => {
                let value = self.evaluate(expression)?;
                let mut saw_null = false;
                for candidate in list {
                    match value.sql_eq(&self.evaluate(candidate)?) {
                        Some(true) => return Ok(Value::Boolean(!*negated)),
                        Some(false) => {}
                        None => saw_null = true,
                    }
                }
                if saw_null {
                    Ok(Value::Null)
                } else {
                    Ok(Value::Boolean(*negated))
                }
            }
            ExprKind::Case {
                operand,
                arms,
                else_result,
            } => {
                let operand = operand
                    .as_ref()
                    .map(|operand| self.evaluate(operand))
                    .transpose()?;
                for arm in arms {
                    let matches = if let Some(operand) = &operand {
                        operand.sql_eq(&self.evaluate(&arm.when)?) == Some(true)
                    } else {
                        self.evaluate(&arm.when)?.as_predicate()? == Some(true)
                    };
                    if matches {
                        return self.evaluate(&arm.then);
                    }
                }
                else_result
                    .as_ref()
                    .map_or(Ok(Value::Null), |expression| self.evaluate(expression))
            }
            ExprKind::Cast {
                expression,
                data_type,
            } => cast_value(self.evaluate(expression)?, &data_type_from_sql(data_type)?),
            ExprKind::FunctionCall(function) if function.over.is_none() => {
                let name = function
                    .name
                    .last()
                    .map(|name| name.value.as_str())
                    .unwrap_or_default();
                let arguments = function
                    .args
                    .iter()
                    .map(|argument| self.evaluate(argument))
                    .collect::<EngineResult<Vec<_>>>()?;
                evaluate_function(name, &arguments)
            }
            ExprKind::CurrentDate => Ok(Value::Date(Utc::now().date_naive())),
            ExprKind::CurrentTime => Ok(Value::Time(Utc::now().time())),
            ExprKind::CurrentTimestamp => Ok(Value::Timestamp(Utc::now().naive_utc())),
            ExprKind::Default => Err(EngineError::new(
                "42601",
                "DEFAULT is only valid in a column assignment",
            )),
            ExprKind::FunctionCall(_) => Err(EngineError::feature_not_supported(
                "window and aggregate expressions require a query execution context",
            )),
            ExprKind::InSubquery { .. }
            | ExprKind::Exists(_)
            | ExprKind::Subquery(_)
            | ExprKind::Star => Err(EngineError::feature_not_supported(
                "expression requires a query execution context",
            )),
        }
    }

    fn lookup(&self, name: &str) -> EngineResult<Value> {
        match self.values.get(&name.to_uppercase()) {
            Some(Some(value)) => Ok(value.clone()),
            Some(None) => Err(EngineError::new(
                "42702",
                format!("column reference {name} is ambiguous"),
            )),
            None => Err(EngineError::new(
                "42703",
                format!("column {name} does not exist"),
            )),
        }
    }
}

fn computed_key(expression: &Expr) -> String {
    serde_json::to_string(expression).expect("SQL expressions are serializable")
}

fn literal_value(literal: &Literal) -> EngineResult<Value> {
    Ok(match literal {
        Literal::Null => Value::Null,
        Literal::Boolean(value) => Value::Boolean(*value),
        Literal::String(value) | Literal::BitString(value) => Value::String(value.clone()),
        Literal::Number(value) if value.contains(['.', 'e', 'E']) => Value::Decimal(
            value
                .parse::<Decimal>()
                .map_err(|_| EngineError::new("22P02", "invalid numeric literal"))?,
        ),
        Literal::Number(value) => Value::BigInt(
            value
                .parse::<i64>()
                .map_err(|_| EngineError::new("22003", "integer literal is out of range"))?,
        ),
    })
}

fn evaluate_unary(operator: UnaryOperator, value: Value) -> EngineResult<Value> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    match (operator, value) {
        (
            UnaryOperator::Plus,
            value @ (Value::SmallInt(_)
            | Value::Integer(_)
            | Value::BigInt(_)
            | Value::Decimal(_)
            | Value::Real(_)
            | Value::Double(_)),
        ) => Ok(value),
        (UnaryOperator::Minus, Value::SmallInt(value)) => value
            .checked_neg()
            .map(Value::SmallInt)
            .ok_or_else(|| EngineError::new("22003", "numeric value out of range")),
        (UnaryOperator::Minus, Value::Integer(value)) => value
            .checked_neg()
            .map(Value::Integer)
            .ok_or_else(|| EngineError::new("22003", "numeric value out of range")),
        (UnaryOperator::Minus, Value::BigInt(value)) => value
            .checked_neg()
            .map(Value::BigInt)
            .ok_or_else(|| EngineError::new("22003", "numeric value out of range")),
        (UnaryOperator::Minus, Value::Decimal(value)) => Ok(Value::Decimal(-value)),
        (UnaryOperator::Minus, Value::Real(value)) => Ok(Value::Real(-value)),
        (UnaryOperator::Minus, Value::Double(value)) => Ok(Value::Double(-value)),
        (UnaryOperator::Not, value) => predicate_value(value.as_predicate()?.map(|value| !value)),
        (UnaryOperator::BitNot, Value::BigInt(value)) => Ok(Value::BigInt(!value)),
        _ => Err(EngineError::new(
            "42883",
            "unary operator is not defined for this type",
        )),
    }
}

fn evaluate_binary(left: Value, operator: BinaryOperator, right: Value) -> EngineResult<Value> {
    match operator {
        BinaryOperator::And => {
            return predicate_value(sql_and(left.as_predicate()?, right.as_predicate()?));
        }
        BinaryOperator::Or => {
            return predicate_value(sql_or(left.as_predicate()?, right.as_predicate()?));
        }
        BinaryOperator::IsDistinctFrom | BinaryOperator::IsNotDistinctFrom => {
            let distinct = match (&left, &right) {
                (Value::Null, Value::Null) => false,
                (Value::Null, _) | (_, Value::Null) => true,
                _ => left != right,
            };
            return Ok(Value::Boolean(
                if operator == BinaryOperator::IsDistinctFrom {
                    distinct
                } else {
                    !distinct
                },
            ));
        }
        _ if left.is_null() || right.is_null() => return Ok(Value::Null),
        _ => {}
    }

    match operator {
        BinaryOperator::Equal => predicate_value(left.sql_eq(&right)),
        BinaryOperator::NotEqual => predicate_value(left.sql_eq(&right).map(|value| !value)),
        BinaryOperator::Less => comparison(&left, &right, |order| order == Ordering::Less),
        BinaryOperator::LessEqual => comparison(&left, &right, |order| order != Ordering::Greater),
        BinaryOperator::Greater => comparison(&left, &right, |order| order == Ordering::Greater),
        BinaryOperator::GreaterEqual => comparison(&left, &right, |order| order != Ordering::Less),
        BinaryOperator::Add
        | BinaryOperator::Subtract
        | BinaryOperator::Multiply
        | BinaryOperator::Divide
        | BinaryOperator::Modulo => arithmetic(left, operator, right),
        BinaryOperator::Concat => match (left, right) {
            (Value::String(left), Value::String(right)) => {
                Ok(Value::String(format!("{left}{right}")))
            }
            _ => Err(EngineError::new("42883", "concatenation requires strings")),
        },
        BinaryOperator::Like | BinaryOperator::NotLike => match (left, right) {
            (Value::String(value), Value::String(pattern)) => {
                let result = like(&value, &pattern);
                Ok(Value::Boolean(if operator == BinaryOperator::Like {
                    result
                } else {
                    !result
                }))
            }
            _ => Err(EngineError::new("42883", "LIKE requires strings")),
        },
        BinaryOperator::BitAnd | BinaryOperator::BitOr | BinaryOperator::BitXor => {
            match (left, right) {
                (Value::BigInt(left), Value::BigInt(right)) => Ok(Value::BigInt(match operator {
                    BinaryOperator::BitAnd => left & right,
                    BinaryOperator::BitOr => left | right,
                    BinaryOperator::BitXor => left ^ right,
                    _ => unreachable!(),
                })),
                _ => Err(EngineError::new(
                    "42883",
                    "bitwise operators require BIGINT",
                )),
            }
        }
        BinaryOperator::And
        | BinaryOperator::Or
        | BinaryOperator::IsDistinctFrom
        | BinaryOperator::IsNotDistinctFrom => unreachable!(),
    }
}

fn arithmetic(left: Value, operator: BinaryOperator, right: Value) -> EngineResult<Value> {
    match (left, right) {
        (Value::BigInt(left), Value::BigInt(right)) => {
            let value = match operator {
                BinaryOperator::Add => left.checked_add(right),
                BinaryOperator::Subtract => left.checked_sub(right),
                BinaryOperator::Multiply => left.checked_mul(right),
                BinaryOperator::Divide => left.checked_div(right),
                BinaryOperator::Modulo => left.checked_rem(right),
                _ => unreachable!(),
            };
            value
                .map(Value::BigInt)
                .ok_or_else(|| EngineError::new("22012", "division by zero or numeric overflow"))
        }
        (Value::Decimal(left), Value::Decimal(right)) => {
            let value = match operator {
                BinaryOperator::Add => left.checked_add(right),
                BinaryOperator::Subtract => left.checked_sub(right),
                BinaryOperator::Multiply => left.checked_mul(right),
                BinaryOperator::Divide => left.checked_div(right),
                BinaryOperator::Modulo => left.checked_rem(right),
                _ => unreachable!(),
            };
            value
                .map(Value::Decimal)
                .ok_or_else(|| EngineError::new("22012", "division by zero or numeric overflow"))
        }
        (Value::Double(left), Value::Double(right)) => Ok(Value::Double(match operator {
            BinaryOperator::Add => left + right,
            BinaryOperator::Subtract => left - right,
            BinaryOperator::Multiply => left * right,
            BinaryOperator::Divide => left / right,
            BinaryOperator::Modulo => left % right,
            _ => unreachable!(),
        })),
        _ => Err(EngineError::new(
            "42883",
            "arithmetic operands must have the same numeric type",
        )),
    }
}

fn comparison(
    left: &Value,
    right: &Value,
    predicate: impl FnOnce(Ordering) -> bool,
) -> EngineResult<Value> {
    predicate_value(left.partial_sql_cmp(right)?.map(predicate))
}

#[allow(clippy::unnecessary_wraps)]
fn predicate_value(value: Option<bool>) -> EngineResult<Value> {
    Ok(value.map_or(Value::Null, Value::Boolean))
}

const fn sql_and(left: Option<bool>, right: Option<bool>) -> Option<bool> {
    match (left, right) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

const fn sql_or(left: Option<bool>, right: Option<bool>) -> Option<bool> {
    match (left, right) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

fn evaluate_function(name: &str, arguments: &[Value]) -> EngineResult<Value> {
    match name.to_uppercase().as_str() {
        "COALESCE" => Ok(arguments
            .iter()
            .find(|value| !value.is_null())
            .cloned()
            .unwrap_or(Value::Null)),
        "NULLIF" if arguments.len() == 2 => {
            Ok(if arguments[0].sql_eq(&arguments[1]) == Some(true) {
                Value::Null
            } else {
                arguments[0].clone()
            })
        }
        "LOWER" | "UPPER" if arguments.len() == 1 => match &arguments[0] {
            Value::Null => Ok(Value::Null),
            Value::String(value) if name.eq_ignore_ascii_case("LOWER") => {
                Ok(Value::String(value.to_lowercase()))
            }
            Value::String(value) => Ok(Value::String(value.to_uppercase())),
            _ => Err(EngineError::new("42883", "text function requires TEXT")),
        },
        "CHAR_LENGTH" | "LENGTH" if arguments.len() == 1 => match &arguments[0] {
            Value::Null => Ok(Value::Null),
            Value::String(value) => i64::try_from(value.chars().count())
                .map(Value::BigInt)
                .map_err(|_| EngineError::new("22003", "text length is out of range")),
            Value::Binary(value) => i64::try_from(value.len())
                .map(Value::BigInt)
                .map_err(|_| EngineError::new("22003", "binary length is out of range")),
            _ => Err(EngineError::new("42883", "LENGTH requires text or binary")),
        },
        "JSON_EXISTS" if arguments.len() == 2 => json_exists(arguments),
        "JSON_VALUE" if arguments.len() == 2 => json_value(arguments),
        "JSON_QUERY" if arguments.len() == 2 => json_query(arguments),
        _ => Err(EngineError::new(
            "42883",
            format!("function {name} does not exist for the supplied arguments"),
        )),
    }
}

fn json_exists(arguments: &[Value]) -> EngineResult<Value> {
    let Some((document, path)) = json_arguments(arguments, "JSON_EXISTS")? else {
        return Ok(Value::Null);
    };
    Ok(Value::Boolean(json_path_value(document, path)?.is_some()))
}

fn json_value(arguments: &[Value]) -> EngineResult<Value> {
    let Some((document, path)) = json_arguments(arguments, "JSON_VALUE")? else {
        return Ok(Value::Null);
    };
    let Some(value) = json_path_value(document, path)? else {
        return Ok(Value::Null);
    };
    match value {
        serde_json::Value::Null => Ok(Value::Null),
        serde_json::Value::Bool(value) => Ok(Value::Boolean(*value)),
        serde_json::Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                Ok(Value::BigInt(value))
            } else if let Ok(value) = value.to_string().parse::<Decimal>() {
                Ok(Value::Decimal(value))
            } else if let Some(value) = value.as_f64() {
                Ok(Value::Double(value))
            } else {
                Err(EngineError::new("22003", "JSON number is out of range"))
            }
        }
        serde_json::Value::String(value) => Ok(Value::String(value.clone())),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => Ok(Value::Null),
    }
}

fn json_query(arguments: &[Value]) -> EngineResult<Value> {
    let Some((document, path)) = json_arguments(arguments, "JSON_QUERY")? else {
        return Ok(Value::Null);
    };
    match json_path_value(document, path)? {
        Some(value @ (serde_json::Value::Array(_) | serde_json::Value::Object(_))) => {
            Ok(Value::Json(value.clone()))
        }
        _ => Ok(Value::Null),
    }
}

fn json_arguments<'a>(
    arguments: &'a [Value],
    function: &str,
) -> EngineResult<Option<(&'a serde_json::Value, &'a str)>> {
    if arguments.iter().any(Value::is_null) {
        return Ok(None);
    }
    let (Value::Json(document), Value::String(path)) = (&arguments[0], &arguments[1]) else {
        return Err(EngineError::new(
            "42883",
            format!("{function} requires JSON and TEXT"),
        ));
    };
    Ok(Some((document, path)))
}

fn json_path_value<'a>(
    document: &'a serde_json::Value,
    path: &str,
) -> EngineResult<Option<&'a serde_json::Value>> {
    let Some(mut remainder) = path.strip_prefix('$') else {
        return Err(invalid_json_path(path));
    };
    let mut current = document;
    while !remainder.is_empty() {
        if let Some(after_dot) = remainder.strip_prefix('.') {
            let end = after_dot.find(['.', '[']).unwrap_or(after_dot.len());
            if end == 0 {
                return Err(invalid_json_path(path));
            }
            let key = &after_dot[..end];
            let Some(next) = current.get(key) else {
                return Ok(None);
            };
            current = next;
            remainder = &after_dot[end..];
            continue;
        }
        let Some(after_bracket) = remainder.strip_prefix('[') else {
            return Err(invalid_json_path(path));
        };
        let Some(end) = after_bracket.find(']') else {
            return Err(invalid_json_path(path));
        };
        let selector = &after_bracket[..end];
        if selector.starts_with('"') {
            let key: String =
                serde_json::from_str(selector).map_err(|_| invalid_json_path(path))?;
            let Some(next) = current.get(&key) else {
                return Ok(None);
            };
            current = next;
        } else {
            let index = selector
                .parse::<usize>()
                .map_err(|_| invalid_json_path(path))?;
            let Some(next) = current.get(index) else {
                return Ok(None);
            };
            current = next;
        }
        remainder = &after_bracket[end + 1..];
    }
    Ok(Some(current))
}

fn invalid_json_path(path: &str) -> EngineError {
    EngineError::new("22032", format!("invalid SQL/JSON path: {path}"))
}

fn cast_value(value: Value, target: &DataType) -> EngineResult<Value> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    match (value, target) {
        (value @ Value::Boolean(_), DataType::Boolean)
        | (value @ Value::SmallInt(_), DataType::SmallInt)
        | (value @ Value::Integer(_), DataType::Integer)
        | (value @ Value::BigInt(_), DataType::BigInt)
        | (value @ Value::Real(_), DataType::Real)
        | (value @ Value::Double(_), DataType::Double)
        | (value @ Value::String(_), DataType::Text)
        | (value @ Value::Binary(_), DataType::Binary { .. })
        | (value @ Value::Date(_), DataType::Date)
        | (value @ Value::Time(_), DataType::Time)
        | (value @ Value::Timestamp(_), DataType::Timestamp)
        | (value @ Value::IntervalMicros(_), DataType::Interval)
        | (value @ Value::Uuid(_), DataType::Uuid)
        | (value @ Value::Json(_), DataType::Json) => Ok(value),
        (Value::Decimal(value), DataType::Decimal { precision, scale }) => {
            fit_decimal(value, *precision, *scale).map(Value::Decimal)
        }
        (Value::BigInt(value), DataType::Decimal { precision, scale }) => {
            fit_decimal(Decimal::from(value), *precision, *scale).map(Value::Decimal)
        }
        (Value::Integer(value), DataType::Decimal { precision, scale }) => {
            fit_decimal(Decimal::from(value), *precision, *scale).map(Value::Decimal)
        }
        (Value::SmallInt(value), DataType::Decimal { precision, scale }) => {
            fit_decimal(Decimal::from(value), *precision, *scale).map(Value::Decimal)
        }
        (Value::String(value), target) => cast_string(value, target),
        (value, DataType::Text) => Ok(Value::String(format_scalar(&value)?)),
        (value, DataType::Char { length }) => {
            fit_character(format_scalar(&value)?, *length, true).map(Value::String)
        }
        (value, DataType::Varchar { length }) => {
            fit_character(format_scalar(&value)?, *length, false).map(Value::String)
        }
        _ => Err(EngineError::new(
            "42846",
            "cannot cast value to target type",
        )),
    }
}

fn cast_string(value: String, target: &DataType) -> EngineResult<Value> {
    match target {
        DataType::Text => Ok(Value::String(value)),
        DataType::Char { length } => fit_character(value, *length, true).map(Value::String),
        DataType::Varchar { length } => fit_character(value, *length, false).map(Value::String),
        DataType::BigInt => value
            .parse()
            .map(Value::BigInt)
            .map_err(|_| EngineError::new("22P02", "invalid BIGINT")),
        DataType::SmallInt => value
            .parse()
            .map(Value::SmallInt)
            .map_err(|_| EngineError::new("22P02", "invalid SMALLINT")),
        DataType::Integer => value
            .parse()
            .map(Value::Integer)
            .map_err(|_| EngineError::new("22P02", "invalid INTEGER")),
        DataType::Real => value
            .parse()
            .map(Value::Real)
            .map_err(|_| EngineError::new("22P02", "invalid REAL")),
        DataType::Double => value
            .parse()
            .map(Value::Double)
            .map_err(|_| EngineError::new("22P02", "invalid DOUBLE")),
        DataType::Boolean => value
            .parse()
            .map(Value::Boolean)
            .map_err(|_| EngineError::new("22P02", "invalid BOOLEAN")),
        DataType::Decimal { precision, scale } => {
            let value = value
                .parse()
                .map_err(|_| EngineError::new("22P02", "invalid DECIMAL"))?;
            fit_decimal(value, *precision, *scale).map(Value::Decimal)
        }
        DataType::Uuid => value
            .parse()
            .map(Value::Uuid)
            .map_err(|_| EngineError::new("22P02", "invalid UUID")),
        DataType::Date => value
            .parse()
            .map(Value::Date)
            .map_err(|_| EngineError::new("22007", "invalid DATE")),
        DataType::Time => value
            .parse()
            .map(Value::Time)
            .map_err(|_| EngineError::new("22007", "invalid TIME")),
        DataType::Timestamp => value
            .parse()
            .map(Value::Timestamp)
            .map_err(|_| EngineError::new("22007", "invalid TIMESTAMP")),
        DataType::Interval => value
            .parse()
            .map(Value::IntervalMicros)
            .map_err(|_| EngineError::new("22015", "invalid INTERVAL microseconds")),
        DataType::Binary { length } => {
            let value = value.into_bytes();
            if length
                .is_some_and(|length| value.len() > usize::try_from(length).unwrap_or(usize::MAX))
            {
                return Err(EngineError::new("22001", "binary value is too long"));
            }
            Ok(Value::Binary(value))
        }
        DataType::Json => serde_json::from_str(&value)
            .map(Value::Json)
            .map_err(|_| EngineError::new("22P02", "invalid JSON")),
    }
}

pub(crate) fn fit_character(mut value: String, length: u32, fixed: bool) -> EngineResult<String> {
    let width = u32::try_from(value.chars().count())
        .map_err(|_| EngineError::new("22001", "character value is too long"))?;
    if width > length {
        return Err(EngineError::new("22001", "character value is too long"));
    }
    if fixed {
        value.extend(std::iter::repeat_n(
            ' ',
            usize::try_from(length - width).unwrap_or(0),
        ));
    }
    Ok(value)
}

fn format_scalar(value: &Value) -> EngineResult<String> {
    Ok(match value {
        Value::Boolean(value) => value.to_string(),
        Value::SmallInt(value) => value.to_string(),
        Value::Integer(value) => value.to_string(),
        Value::BigInt(value) => value.to_string(),
        Value::Decimal(value) => value.to_string(),
        Value::Real(value) => value.to_string(),
        Value::Double(value) => value.to_string(),
        Value::String(value) => value.clone(),
        Value::Date(value) => value.to_string(),
        Value::Time(value) => value.to_string(),
        Value::Timestamp(value) => value.to_string(),
        Value::IntervalMicros(value) => value.to_string(),
        Value::Uuid(value) => value.to_string(),
        Value::Json(value) => value.to_string(),
        Value::Null | Value::Binary(_) => {
            return Err(EngineError::new(
                "42846",
                "value has no text representation",
            ));
        }
    })
}

pub(crate) fn data_type_from_sql(data_type: &newerdb_sql::DataType) -> EngineResult<DataType> {
    Ok(match data_type {
        newerdb_sql::DataType::Boolean => DataType::Boolean,
        newerdb_sql::DataType::SmallInt => DataType::SmallInt,
        newerdb_sql::DataType::Integer => DataType::Integer,
        newerdb_sql::DataType::BigInt => DataType::BigInt,
        newerdb_sql::DataType::Decimal { precision, scale } => {
            let precision = u8::try_from(precision.unwrap_or(28))
                .map_err(|_| EngineError::new("22023", "DECIMAL precision exceeds 28"))?;
            let scale = u8::try_from(scale.unwrap_or(0))
                .map_err(|_| EngineError::new("22023", "DECIMAL scale exceeds precision"))?;
            fit_decimal(Decimal::ZERO, precision, scale)?;
            DataType::Decimal { precision, scale }
        }
        newerdb_sql::DataType::Real => DataType::Real,
        newerdb_sql::DataType::Double | newerdb_sql::DataType::Float { .. } => DataType::Double,
        newerdb_sql::DataType::Char { length } => DataType::Char {
            length: positive_length(length.unwrap_or(1), "CHAR")?,
        },
        newerdb_sql::DataType::Varchar { length } => DataType::Varchar {
            length: positive_length(length.unwrap_or(u32::MAX), "VARCHAR")?,
        },
        newerdb_sql::DataType::Text => DataType::Text,
        newerdb_sql::DataType::Binary { length } | newerdb_sql::DataType::Varbinary { length } => {
            DataType::Binary {
                length: length
                    .map(|length| positive_length(length, "BINARY"))
                    .transpose()?,
            }
        }
        newerdb_sql::DataType::Date => DataType::Date,
        newerdb_sql::DataType::Time { .. } => DataType::Time,
        newerdb_sql::DataType::Timestamp { .. } => DataType::Timestamp,
        newerdb_sql::DataType::Interval => DataType::Interval,
        newerdb_sql::DataType::Uuid => DataType::Uuid,
        newerdb_sql::DataType::Json => DataType::Json,
    })
}

fn positive_length(length: u32, name: &str) -> EngineResult<u32> {
    if length == 0 {
        return Err(EngineError::new(
            "22023",
            format!("{name} length must be positive"),
        ));
    }
    Ok(length)
}

fn like(value: &str, pattern: &str) -> bool {
    let value: Vec<char> = value.chars().collect();
    let pattern: Vec<char> = pattern.chars().collect();
    let mut table = vec![vec![false; pattern.len() + 1]; value.len() + 1];
    table[0][0] = true;
    for index in 1..=pattern.len() {
        if pattern[index - 1] == '%' {
            table[0][index] = table[0][index - 1];
        }
    }
    for value_index in 1..=value.len() {
        for pattern_index in 1..=pattern.len() {
            table[value_index][pattern_index] = match pattern[pattern_index - 1] {
                '%' => {
                    table[value_index][pattern_index - 1] || table[value_index - 1][pattern_index]
                }
                '_' => table[value_index - 1][pattern_index - 1],
                expected => {
                    expected == value[value_index - 1] && table[value_index - 1][pattern_index - 1]
                }
            };
        }
    }
    table[value.len()][pattern.len()]
}
