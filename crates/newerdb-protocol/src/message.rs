use uuid::Uuid;

pub const PROTOCOL_VERSION: u8 = 1;

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub flags: u16,
    pub request_id: u64,
    pub message: Message,
}

impl Frame {
    #[must_use]
    pub const fn new(request_id: u64, message: Message) -> Self {
        Self {
            flags: 0,
            request_id,
            message,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    ClientHello {
        client_name: String,
        database: String,
        username: String,
        capabilities: u64,
    },
    ServerHello {
        session_id: u64,
        cancel_token: [u8; 16],
        authentication_required: bool,
    },
    Authenticate {
        password: String,
    },
    AuthenticationOk,
    Query {
        sql: String,
    },
    Prepare {
        name: String,
        sql: String,
    },
    Execute {
        name: String,
        parameters: Vec<Value>,
    },
    CloseStatement {
        name: String,
    },
    Cancel {
        session_id: u64,
        cancel_token: [u8; 16],
    },
    Ping,
    Pong,
    Ready {
        transaction_state: TransactionState,
    },
    RowDescription {
        columns: Vec<Column>,
    },
    DataBatch {
        rows: Vec<Vec<Value>>,
    },
    CommandComplete {
        tag: String,
        affected_rows: u64,
    },
    Error(ErrorResponse),
    Notice {
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TransactionState {
    Idle = 0,
    InTransaction = 1,
    Failed = 2,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub data_type: DataType,
    pub nullable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DataType {
    Boolean = 1,
    SmallInt = 2,
    Integer = 3,
    BigInt = 4,
    Decimal = 5,
    Real = 6,
    Double = 7,
    Text = 8,
    Binary = 9,
    Date = 10,
    Time = 11,
    Timestamp = 12,
    Interval = 13,
    Uuid = 14,
    Json = 15,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Boolean(bool),
    SmallInt(i16),
    Integer(i32),
    BigInt(i64),
    Decimal(String),
    Real(f32),
    Double(f64),
    Text(String),
    Binary(Vec<u8>),
    Date(String),
    Time(String),
    Timestamp(String),
    Interval(String),
    Uuid(Uuid),
    Json(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorResponse {
    pub sqlstate: String,
    pub severity: String,
    pub message: String,
    pub position: Option<u32>,
    pub retryable: bool,
}

impl ErrorResponse {
    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            sqlstate: "XX000".to_owned(),
            severity: "ERROR".to_owned(),
            message: message.into(),
            position: None,
            retryable: false,
        }
    }
}
