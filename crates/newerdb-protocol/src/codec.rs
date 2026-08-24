use std::io;

use bytes::{Buf, BufMut, BytesMut};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

use crate::message::{
    Column, DataType, ErrorResponse, Frame, Message, PROTOCOL_VERSION, TransactionState, Value,
};

pub const MAX_FRAME_SIZE: usize = 16 * 1024 * 1024;
const FRAME_HEADER_SIZE: usize = 12;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("protocol I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("frame length {0} is invalid")]
    InvalidLength(usize),
    #[error("unsupported protocol version {0}")]
    UnsupportedVersion(u8),
    #[error("unknown message type {0}")]
    UnknownMessage(u8),
    #[error("invalid protocol payload: {0}")]
    InvalidPayload(&'static str),
    #[error("invalid UTF-8 in protocol payload")]
    InvalidUtf8,
}

pub async fn read_frame<R>(reader: &mut R) -> Result<Frame, ProtocolError>
where
    R: AsyncRead + Unpin,
{
    let length = reader.read_u32().await? as usize;
    if !(FRAME_HEADER_SIZE..=MAX_FRAME_SIZE).contains(&length) {
        return Err(ProtocolError::InvalidLength(length));
    }

    let mut bytes = BytesMut::zeroed(length);
    reader.read_exact(&mut bytes).await?;
    let version = take_u8(&mut bytes)?;
    if version != PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion(version));
    }
    let message_type = take_u8(&mut bytes)?;
    let flags = take_u16(&mut bytes)?;
    let request_id = take_u64(&mut bytes)?;
    let message = decode_message(message_type, &mut bytes)?;
    if !bytes.is_empty() {
        return Err(ProtocolError::InvalidPayload("trailing bytes"));
    }
    Ok(Frame {
        flags,
        request_id,
        message,
    })
}

pub async fn write_frame<W>(writer: &mut W, frame: &Frame) -> Result<(), ProtocolError>
where
    W: AsyncWrite + Unpin,
{
    let mut payload = BytesMut::new();
    let message_type = encode_message(&frame.message, &mut payload)?;
    let length = FRAME_HEADER_SIZE
        .checked_add(payload.len())
        .ok_or(ProtocolError::InvalidLength(usize::MAX))?;
    if length > MAX_FRAME_SIZE {
        return Err(ProtocolError::InvalidLength(length));
    }

    writer
        .write_u32(u32::try_from(length).map_err(|_| ProtocolError::InvalidLength(length))?)
        .await?;
    writer.write_u8(PROTOCOL_VERSION).await?;
    writer.write_u8(message_type).await?;
    writer.write_u16(frame.flags).await?;
    writer.write_u64(frame.request_id).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn encode_message(message: &Message, out: &mut BytesMut) -> Result<u8, ProtocolError> {
    let kind = match message {
        Message::ClientHello {
            client_name,
            database,
            username,
            capabilities,
        } => {
            put_string(out, client_name)?;
            put_string(out, database)?;
            put_string(out, username)?;
            out.put_u64(*capabilities);
            1
        }
        Message::ServerHello {
            session_id,
            cancel_token,
            authentication_required,
        } => {
            out.put_u64(*session_id);
            out.extend_from_slice(cancel_token);
            out.put_u8(u8::from(*authentication_required));
            2
        }
        Message::Authenticate { password } => {
            put_string(out, password)?;
            3
        }
        Message::AuthenticationOk => 4,
        Message::Query { sql } => {
            put_string(out, sql)?;
            5
        }
        Message::Prepare { name, sql } => {
            put_string(out, name)?;
            put_string(out, sql)?;
            6
        }
        Message::Execute { name, parameters } => {
            put_string(out, name)?;
            put_len(out, parameters.len())?;
            for value in parameters {
                put_value(out, value)?;
            }
            7
        }
        Message::CloseStatement { name } => {
            put_string(out, name)?;
            8
        }
        Message::Cancel {
            session_id,
            cancel_token,
        } => {
            out.put_u64(*session_id);
            out.extend_from_slice(cancel_token);
            9
        }
        Message::Ping => 10,
        Message::Pong => 11,
        Message::Ready { transaction_state } => {
            out.put_u8(*transaction_state as u8);
            12
        }
        Message::RowDescription { columns } => {
            put_len(out, columns.len())?;
            for column in columns {
                put_string(out, &column.name)?;
                out.put_u8(column.data_type as u8);
                out.put_u8(u8::from(column.nullable));
            }
            13
        }
        Message::DataBatch { rows } => {
            put_len(out, rows.len())?;
            for row in rows {
                put_len(out, row.len())?;
                for value in row {
                    put_value(out, value)?;
                }
            }
            14
        }
        Message::CommandComplete { tag, affected_rows } => {
            put_string(out, tag)?;
            out.put_u64(*affected_rows);
            15
        }
        Message::Error(error) => {
            put_string(out, &error.sqlstate)?;
            put_string(out, &error.severity)?;
            put_string(out, &error.message)?;
            match error.position {
                Some(position) => {
                    out.put_u8(1);
                    out.put_u32(position);
                }
                None => out.put_u8(0),
            }
            out.put_u8(u8::from(error.retryable));
            16
        }
        Message::Notice { message } => {
            put_string(out, message)?;
            17
        }
    };
    Ok(kind)
}

fn decode_message(kind: u8, input: &mut BytesMut) -> Result<Message, ProtocolError> {
    Ok(match kind {
        1 => Message::ClientHello {
            client_name: take_string(input)?,
            database: take_string(input)?,
            username: take_string(input)?,
            capabilities: take_u64(input)?,
        },
        2 => Message::ServerHello {
            session_id: take_u64(input)?,
            cancel_token: take_array(input)?,
            authentication_required: take_bool(input)?,
        },
        3 => Message::Authenticate {
            password: take_string(input)?,
        },
        4 => Message::AuthenticationOk,
        5 => Message::Query {
            sql: take_string(input)?,
        },
        6 => Message::Prepare {
            name: take_string(input)?,
            sql: take_string(input)?,
        },
        7 => {
            let name = take_string(input)?;
            let count = take_len(input)?;
            let mut parameters = Vec::with_capacity(count);
            for _ in 0..count {
                parameters.push(take_value(input)?);
            }
            Message::Execute { name, parameters }
        }
        8 => Message::CloseStatement {
            name: take_string(input)?,
        },
        9 => Message::Cancel {
            session_id: take_u64(input)?,
            cancel_token: take_array(input)?,
        },
        10 => Message::Ping,
        11 => Message::Pong,
        12 => Message::Ready {
            transaction_state: match take_u8(input)? {
                0 => TransactionState::Idle,
                1 => TransactionState::InTransaction,
                2 => TransactionState::Failed,
                _ => return Err(ProtocolError::InvalidPayload("transaction state")),
            },
        },
        13 => {
            let count = take_len(input)?;
            let mut columns = Vec::with_capacity(count);
            for _ in 0..count {
                columns.push(Column {
                    name: take_string(input)?,
                    data_type: take_data_type(input)?,
                    nullable: take_bool(input)?,
                });
            }
            Message::RowDescription { columns }
        }
        14 => {
            let row_count = take_len(input)?;
            let mut rows = Vec::with_capacity(row_count);
            for _ in 0..row_count {
                let value_count = take_len(input)?;
                let mut row = Vec::with_capacity(value_count);
                for _ in 0..value_count {
                    row.push(take_value(input)?);
                }
                rows.push(row);
            }
            Message::DataBatch { rows }
        }
        15 => Message::CommandComplete {
            tag: take_string(input)?,
            affected_rows: take_u64(input)?,
        },
        16 => {
            let sqlstate = take_string(input)?;
            if sqlstate.len() != 5 {
                return Err(ProtocolError::InvalidPayload("SQLSTATE length"));
            }
            Message::Error(ErrorResponse {
                sqlstate,
                severity: take_string(input)?,
                message: take_string(input)?,
                position: if take_bool(input)? {
                    Some(take_u32(input)?)
                } else {
                    None
                },
                retryable: take_bool(input)?,
            })
        }
        17 => Message::Notice {
            message: take_string(input)?,
        },
        other => return Err(ProtocolError::UnknownMessage(other)),
    })
}

fn put_value(out: &mut BytesMut, value: &Value) -> Result<(), ProtocolError> {
    match value {
        Value::Null => out.put_u8(0),
        Value::Boolean(value) => {
            out.put_u8(DataType::Boolean as u8);
            out.put_u8(u8::from(*value));
        }
        Value::SmallInt(value) => {
            out.put_u8(DataType::SmallInt as u8);
            out.put_i16(*value);
        }
        Value::Integer(value) => {
            out.put_u8(DataType::Integer as u8);
            out.put_i32(*value);
        }
        Value::BigInt(value) => {
            out.put_u8(DataType::BigInt as u8);
            out.put_i64(*value);
        }
        Value::Decimal(value) => put_tagged_string(out, DataType::Decimal, value)?,
        Value::Real(value) => {
            out.put_u8(DataType::Real as u8);
            out.put_u32(value.to_bits());
        }
        Value::Double(value) => {
            out.put_u8(DataType::Double as u8);
            out.put_u64(value.to_bits());
        }
        Value::Text(value) => put_tagged_string(out, DataType::Text, value)?,
        Value::Binary(value) => {
            out.put_u8(DataType::Binary as u8);
            put_bytes(out, value)?;
        }
        Value::Date(value) => put_tagged_string(out, DataType::Date, value)?,
        Value::Time(value) => put_tagged_string(out, DataType::Time, value)?,
        Value::Timestamp(value) => put_tagged_string(out, DataType::Timestamp, value)?,
        Value::Interval(value) => put_tagged_string(out, DataType::Interval, value)?,
        Value::Uuid(value) => {
            out.put_u8(DataType::Uuid as u8);
            out.extend_from_slice(value.as_bytes());
        }
        Value::Json(value) => put_tagged_string(out, DataType::Json, value)?,
    }
    Ok(())
}

fn take_value(input: &mut BytesMut) -> Result<Value, ProtocolError> {
    let tag = take_u8(input)?;
    if tag == 0 {
        return Ok(Value::Null);
    }
    Ok(match data_type_from_tag(tag)? {
        DataType::Boolean => Value::Boolean(take_bool(input)?),
        DataType::SmallInt => Value::SmallInt(take_i16(input)?),
        DataType::Integer => Value::Integer(take_i32(input)?),
        DataType::BigInt => Value::BigInt(take_i64(input)?),
        DataType::Decimal => Value::Decimal(take_string(input)?),
        DataType::Real => Value::Real(f32::from_bits(take_u32(input)?)),
        DataType::Double => Value::Double(f64::from_bits(take_u64(input)?)),
        DataType::Text => Value::Text(take_string(input)?),
        DataType::Binary => Value::Binary(take_bytes(input)?),
        DataType::Date => Value::Date(take_string(input)?),
        DataType::Time => Value::Time(take_string(input)?),
        DataType::Timestamp => Value::Timestamp(take_string(input)?),
        DataType::Interval => Value::Interval(take_string(input)?),
        DataType::Uuid => Value::Uuid(Uuid::from_bytes(take_array(input)?)),
        DataType::Json => Value::Json(take_string(input)?),
    })
}

fn put_tagged_string(
    out: &mut BytesMut,
    data_type: DataType,
    value: &str,
) -> Result<(), ProtocolError> {
    out.put_u8(data_type as u8);
    put_string(out, value)
}

fn put_string(out: &mut BytesMut, value: &str) -> Result<(), ProtocolError> {
    put_bytes(out, value.as_bytes())
}

fn put_bytes(out: &mut BytesMut, value: &[u8]) -> Result<(), ProtocolError> {
    put_len(out, value.len())?;
    out.extend_from_slice(value);
    Ok(())
}

fn put_len(out: &mut BytesMut, length: usize) -> Result<(), ProtocolError> {
    let length = u32::try_from(length).map_err(|_| ProtocolError::InvalidLength(length))?;
    out.put_u32(length);
    Ok(())
}

fn take_data_type(input: &mut BytesMut) -> Result<DataType, ProtocolError> {
    data_type_from_tag(take_u8(input)?)
}

fn data_type_from_tag(tag: u8) -> Result<DataType, ProtocolError> {
    Ok(match tag {
        1 => DataType::Boolean,
        2 => DataType::SmallInt,
        3 => DataType::Integer,
        4 => DataType::BigInt,
        5 => DataType::Decimal,
        6 => DataType::Real,
        7 => DataType::Double,
        8 => DataType::Text,
        9 => DataType::Binary,
        10 => DataType::Date,
        11 => DataType::Time,
        12 => DataType::Timestamp,
        13 => DataType::Interval,
        14 => DataType::Uuid,
        15 => DataType::Json,
        _ => return Err(ProtocolError::InvalidPayload("value type")),
    })
}

fn take_string(input: &mut BytesMut) -> Result<String, ProtocolError> {
    String::from_utf8(take_bytes(input)?).map_err(|_| ProtocolError::InvalidUtf8)
}

fn take_bytes(input: &mut BytesMut) -> Result<Vec<u8>, ProtocolError> {
    let length = take_len(input)?;
    ensure(input, length)?;
    Ok(input.split_to(length).to_vec())
}

fn take_len(input: &mut BytesMut) -> Result<usize, ProtocolError> {
    Ok(take_u32(input)? as usize)
}

fn take_bool(input: &mut BytesMut) -> Result<bool, ProtocolError> {
    match take_u8(input)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(ProtocolError::InvalidPayload("boolean")),
    }
}

fn take_array<const N: usize>(input: &mut BytesMut) -> Result<[u8; N], ProtocolError> {
    ensure(input, N)?;
    let mut value = [0_u8; N];
    input.copy_to_slice(&mut value);
    Ok(value)
}

fn take_u8(input: &mut BytesMut) -> Result<u8, ProtocolError> {
    ensure(input, 1)?;
    Ok(input.get_u8())
}

fn take_u16(input: &mut BytesMut) -> Result<u16, ProtocolError> {
    ensure(input, 2)?;
    Ok(input.get_u16())
}

fn take_i16(input: &mut BytesMut) -> Result<i16, ProtocolError> {
    ensure(input, 2)?;
    Ok(input.get_i16())
}

fn take_u32(input: &mut BytesMut) -> Result<u32, ProtocolError> {
    ensure(input, 4)?;
    Ok(input.get_u32())
}

fn take_i32(input: &mut BytesMut) -> Result<i32, ProtocolError> {
    ensure(input, 4)?;
    Ok(input.get_i32())
}

fn take_u64(input: &mut BytesMut) -> Result<u64, ProtocolError> {
    ensure(input, 8)?;
    Ok(input.get_u64())
}

fn take_i64(input: &mut BytesMut) -> Result<i64, ProtocolError> {
    ensure(input, 8)?;
    Ok(input.get_i64())
}

fn ensure(input: &BytesMut, needed: usize) -> Result<(), ProtocolError> {
    if input.len() < needed {
        return Err(ProtocolError::InvalidPayload("truncated payload"));
    }
    Ok(())
}
