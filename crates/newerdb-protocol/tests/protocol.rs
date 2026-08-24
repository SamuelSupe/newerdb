use std::io::ErrorKind;

use newerdb_protocol::{
    ClientConnection, Column, DataType, ErrorResponse, Frame, MAX_FRAME_SIZE, Message,
    PROTOCOL_VERSION, ProtocolError, TransactionState, Value, read_frame, write_frame,
};
use tokio::io::{AsyncWriteExt, duplex};
use tokio::time::{Duration, timeout};
use uuid::Uuid;

async fn round_trip(frame: Frame) -> Frame {
    let (mut writer, mut reader) = duplex(64 * 1024);
    write_frame(&mut writer, &frame)
        .await
        .expect("writing a valid frame should succeed");
    read_frame(&mut reader)
        .await
        .expect("reading a valid frame should succeed")
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn every_message_and_value_family_round_trips_over_duplex() {
    let values = vec![
        Value::Null,
        Value::Boolean(true),
        Value::SmallInt(-12),
        Value::Integer(-34_567),
        Value::BigInt(-8_765_432_101),
        Value::Decimal("12345.6789".to_owned()),
        Value::Real(12.5),
        Value::Double(-98_765.25),
        Value::Text("多语言 text".to_owned()),
        Value::Binary(vec![0, 1, 2, 255]),
        Value::Date("2026-08-23".to_owned()),
        Value::Time("12:34:56.789".to_owned()),
        Value::Timestamp("2026-08-23T12:34:56.789Z".to_owned()),
        Value::Interval("3 days 4 seconds".to_owned()),
        Value::Uuid(Uuid::from_u128(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff)),
        Value::Json(r#"{"ok":true,"items":[1,null]}"#.to_owned()),
    ];

    let columns = vec![
        Column {
            name: "is_active".to_owned(),
            data_type: DataType::Boolean,
            nullable: false,
        },
        Column {
            name: "small_value".to_owned(),
            data_type: DataType::SmallInt,
            nullable: true,
        },
        Column {
            name: "integer_value".to_owned(),
            data_type: DataType::Integer,
            nullable: false,
        },
        Column {
            name: "big_value".to_owned(),
            data_type: DataType::BigInt,
            nullable: true,
        },
        Column {
            name: "decimal_value".to_owned(),
            data_type: DataType::Decimal,
            nullable: false,
        },
        Column {
            name: "real_value".to_owned(),
            data_type: DataType::Real,
            nullable: true,
        },
        Column {
            name: "double_value".to_owned(),
            data_type: DataType::Double,
            nullable: false,
        },
        Column {
            name: "text_value".to_owned(),
            data_type: DataType::Text,
            nullable: true,
        },
        Column {
            name: "binary_value".to_owned(),
            data_type: DataType::Binary,
            nullable: false,
        },
        Column {
            name: "date_value".to_owned(),
            data_type: DataType::Date,
            nullable: true,
        },
        Column {
            name: "time_value".to_owned(),
            data_type: DataType::Time,
            nullable: false,
        },
        Column {
            name: "timestamp_value".to_owned(),
            data_type: DataType::Timestamp,
            nullable: true,
        },
        Column {
            name: "interval_value".to_owned(),
            data_type: DataType::Interval,
            nullable: false,
        },
        Column {
            name: "uuid_value".to_owned(),
            data_type: DataType::Uuid,
            nullable: true,
        },
        Column {
            name: "json_value".to_owned(),
            data_type: DataType::Json,
            nullable: false,
        },
    ];

    let frames = vec![
        Frame {
            flags: 0x1234,
            request_id: 10,
            message: Message::ClientHello {
                client_name: "newerdb-test".to_owned(),
                database: "analytics".to_owned(),
                username: "alice".to_owned(),
                capabilities: 0x0102_0304_0506_0708,
            },
        },
        Frame::new(
            11,
            Message::ServerHello {
                session_id: 99,
                cancel_token: [0xAB; 16],
                authentication_required: true,
            },
        ),
        Frame::new(
            12,
            Message::Authenticate {
                password: "secret".to_owned(),
            },
        ),
        Frame::new(13, Message::AuthenticationOk),
        Frame::new(
            14,
            Message::Query {
                sql: "select * from events".to_owned(),
            },
        ),
        Frame::new(
            15,
            Message::Prepare {
                name: "event_by_id".to_owned(),
                sql: "select * from events where id = $1".to_owned(),
            },
        ),
        Frame::new(
            16,
            Message::Execute {
                name: "event_by_id".to_owned(),
                parameters: values.clone(),
            },
        ),
        Frame::new(
            17,
            Message::CloseStatement {
                name: "event_by_id".to_owned(),
            },
        ),
        Frame::new(
            18,
            Message::Cancel {
                session_id: 99,
                cancel_token: [0xCD; 16],
            },
        ),
        Frame::new(19, Message::Ping),
        Frame::new(20, Message::Pong),
        Frame::new(
            21,
            Message::Ready {
                transaction_state: TransactionState::Failed,
            },
        ),
        Frame::new(
            22,
            Message::RowDescription {
                columns: columns.clone(),
            },
        ),
        Frame::new(
            23,
            Message::DataBatch {
                rows: vec![
                    values.clone(),
                    Vec::new(),
                    vec![Value::Text("last".to_owned())],
                ],
            },
        ),
        Frame::new(
            24,
            Message::CommandComplete {
                tag: "SELECT 3".to_owned(),
                affected_rows: 3,
            },
        ),
        Frame::new(
            25,
            Message::Error(ErrorResponse {
                sqlstate: "23505".to_owned(),
                severity: "ERROR".to_owned(),
                message: "duplicate key".to_owned(),
                position: Some(17),
                retryable: true,
            }),
        ),
        Frame::new(
            26,
            Message::Notice {
                message: "using the fallback index".to_owned(),
            },
        ),
    ];

    for expected in frames {
        assert_eq!(round_trip(expected.clone()).await, expected);
    }
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn client_flow_handles_authenticated_handshake_streamed_batches_and_ping() {
    let (client_stream, mut server_stream) = duplex(64 * 1024);
    let server = tokio::spawn(async move {
        let hello = read_frame(&mut server_stream).await.unwrap();
        assert!(matches!(
            hello.message,
            Message::ClientHello {
                client_name,
                database,
                username,
                capabilities: 0,
            } if client_name == "integration-test"
                && database == "analytics"
                && username == "alice"
        ));
        assert_eq!(hello.request_id, 1);

        write_frame(
            &mut server_stream,
            &Frame::new(
                hello.request_id,
                Message::ServerHello {
                    session_id: 7,
                    cancel_token: [0x11; 16],
                    authentication_required: true,
                },
            ),
        )
        .await
        .unwrap();

        let authenticate = read_frame(&mut server_stream).await.unwrap();
        assert_eq!(authenticate.request_id, hello.request_id);
        assert_eq!(
            authenticate.message,
            Message::Authenticate {
                password: "correct horse".to_owned(),
            }
        );
        write_frame(
            &mut server_stream,
            &Frame::new(hello.request_id, Message::AuthenticationOk),
        )
        .await
        .unwrap();
        write_frame(
            &mut server_stream,
            &Frame::new(
                hello.request_id,
                Message::Ready {
                    transaction_state: TransactionState::Idle,
                },
            ),
        )
        .await
        .unwrap();

        let query = read_frame(&mut server_stream).await.unwrap();
        assert_eq!(query.request_id, 2);
        assert_eq!(
            query.message,
            Message::Query {
                sql: "select id, body from events".to_owned(),
            }
        );

        let responses = [
            Message::RowDescription {
                columns: vec![
                    Column {
                        name: "id".to_owned(),
                        data_type: DataType::BigInt,
                        nullable: false,
                    },
                    Column {
                        name: "body".to_owned(),
                        data_type: DataType::Text,
                        nullable: true,
                    },
                ],
            },
            Message::DataBatch {
                rows: vec![vec![Value::BigInt(1), Value::Text("first".to_owned())]],
            },
            Message::DataBatch {
                rows: vec![vec![Value::BigInt(2), Value::Text("second".to_owned())]],
            },
            Message::CommandComplete {
                tag: "SELECT 2".to_owned(),
                affected_rows: 2,
            },
            Message::Ready {
                transaction_state: TransactionState::Idle,
            },
        ];
        for response in responses {
            write_frame(&mut server_stream, &Frame::new(query.request_id, response))
                .await
                .unwrap();
        }

        let ping = read_frame(&mut server_stream).await.unwrap();
        assert_eq!(ping.request_id, 3);
        assert_eq!(ping.message, Message::Ping);
        write_frame(
            &mut server_stream,
            &Frame::new(ping.request_id, Message::Pong),
        )
        .await
        .unwrap();
    });

    let flow = async {
        let mut client = ClientConnection::new(client_stream);
        client
            .handshake(
                "integration-test",
                "analytics",
                "alice",
                Some("correct horse"),
            )
            .await
            .unwrap();
        assert_eq!(client.cancellation_key(), Some((7, [0x11; 16])));

        let messages = client.query("select id, body from events").await.unwrap();
        assert_eq!(messages.len(), 5);
        assert!(matches!(
            &messages[0],
            Message::RowDescription { columns }
                if columns.len() == 2
                    && columns[0].data_type == DataType::BigInt
                    && columns[1].nullable
        ));
        assert_eq!(
            messages[1],
            Message::DataBatch {
                rows: vec![vec![Value::BigInt(1), Value::Text("first".to_owned())]],
            }
        );
        assert_eq!(
            messages[2],
            Message::DataBatch {
                rows: vec![vec![Value::BigInt(2), Value::Text("second".to_owned())]],
            }
        );
        assert!(matches!(
            &messages[3],
            Message::CommandComplete {
                affected_rows: 2,
                tag,
            } if tag == "SELECT 2"
        ));
        assert!(matches!(
            &messages[4],
            Message::Ready {
                transaction_state: TransactionState::Idle
            }
        ));

        client.ping().await.unwrap();
        server.await.expect("server flow should complete");
    };
    timeout(Duration::from_secs(2), flow)
        .await
        .expect("client/server protocol flow timed out");
}

#[tokio::test]
async fn handshake_rejects_mismatched_server_hello_request_id() {
    let (client_stream, mut server_stream) = duplex(8 * 1024);
    let server = tokio::spawn(async move {
        let hello = read_frame(&mut server_stream).await.unwrap();
        assert_eq!(hello.request_id, 1);

        write_frame(
            &mut server_stream,
            &Frame::new(
                hello.request_id + 1,
                Message::ServerHello {
                    session_id: 9,
                    cancel_token: [0x22; 16],
                    authentication_required: false,
                },
            ),
        )
        .await
        .unwrap();
        write_frame(
            &mut server_stream,
            &Frame::new(
                hello.request_id,
                Message::Ready {
                    transaction_state: TransactionState::Idle,
                },
            ),
        )
        .await
        .unwrap();
    });

    let mut client = ClientConnection::new(client_stream);
    let result = timeout(
        Duration::from_secs(2),
        client.handshake("integration-test", "analytics", "alice", None),
    )
    .await
    .expect("handshake should not hang");
    assert!(matches!(result, Err(ProtocolError::InvalidPayload(_))));
    server.await.expect("server flow should complete");
}

#[tokio::test]
async fn malformed_and_truncated_frames_are_rejected() {
    let error = decode_wire(&[0, 0, 0]).await.unwrap_err();
    assert!(matches!(
        error,
        ProtocolError::Io(error) if error.kind() == ErrorKind::UnexpectedEof
    ));

    let error = decode_wire(&raw_frame(5, &[])).await.unwrap_err();
    assert!(matches!(error, ProtocolError::InvalidPayload(_)));

    let mut truncated_payload = raw_frame(5, &[]);
    let declared_length = 13_u32.to_be_bytes();
    truncated_payload[0..4].copy_from_slice(&declared_length);
    let error = decode_wire(&truncated_payload).await.unwrap_err();
    assert!(matches!(
        error,
        ProtocolError::Io(error) if error.kind() == ErrorKind::UnexpectedEof
    ));

    let mut trailing = Vec::new();
    put_wire_bytes(&mut trailing, b"select 1");
    trailing.push(0xEE);
    let error = decode_wire(&raw_frame(5, &trailing)).await.unwrap_err();
    assert!(matches!(error, ProtocolError::InvalidPayload(_)));
}

#[tokio::test]
async fn oversized_and_invalid_wire_fields_are_rejected() {
    let oversized_length = u32::try_from(MAX_FRAME_SIZE)
        .expect("the protocol max frame size should fit in a u32")
        .checked_add(1)
        .expect("the oversized test length should fit in a u32");
    let oversized = oversized_length.to_be_bytes();
    let error = decode_wire(&oversized).await.unwrap_err();
    assert!(matches!(
        error,
        ProtocolError::InvalidLength(length) if length == MAX_FRAME_SIZE + 1
    ));

    let error = decode_wire(&raw_frame_with_version(2, 10, &[]))
        .await
        .unwrap_err();
    assert!(matches!(error, ProtocolError::UnsupportedVersion(2)));

    let error = decode_wire(&raw_frame(0xFF, &[])).await.unwrap_err();
    assert!(matches!(error, ProtocolError::UnknownMessage(0xFF)));

    let mut server_hello = Vec::new();
    server_hello.extend_from_slice(&7_u64.to_be_bytes());
    server_hello.extend_from_slice(&[0xAB; 16]);
    server_hello.push(2);
    let error = decode_wire(&raw_frame(2, &server_hello)).await.unwrap_err();
    assert!(matches!(error, ProtocolError::InvalidPayload(_)));

    let mut execute = Vec::new();
    put_wire_bytes(&mut execute, b"statement");
    execute.extend_from_slice(&1_u32.to_be_bytes());
    execute.push(0xFF);
    let error = decode_wire(&raw_frame(7, &execute)).await.unwrap_err();
    assert!(matches!(error, ProtocolError::InvalidPayload(_)));

    let mut error_payload = Vec::new();
    put_wire_bytes(&mut error_payload, b"1234");
    put_wire_bytes(&mut error_payload, b"ERROR");
    put_wire_bytes(&mut error_payload, b"invalid state");
    error_payload.push(0);
    error_payload.push(0);
    let error = decode_wire(&raw_frame(16, &error_payload))
        .await
        .unwrap_err();
    assert!(matches!(error, ProtocolError::InvalidPayload(_)));
}

#[tokio::test]
async fn deterministic_frame_fuzz_corpus_never_panics_and_classifies_bounds() {
    let mut corpus = vec![vec![], vec![0], vec![0, 0, 0], vec![0; 11]];
    let mut rng = CorpusRng::new(0x5EED_CAFE_D15C_A11E);

    for case in 0..128_u32 {
        let body_length = usize::from(rng.next_u16() % 512);
        let mut payload = vec![0_u8; body_length];
        for byte in &mut payload {
            *byte = rng.next_u8();
        }
        let version = if case % 7 == 0 { 2 } else { PROTOCOL_VERSION };
        let message_type = match case % 5 {
            0 => 0,
            1 => 10,
            2 => 16,
            3 => 0xFF,
            _ => rng.next_u8(),
        };
        corpus.push(raw_frame_with_fields(
            version,
            message_type,
            rng.next_u16(),
            &payload,
        ));
    }

    let max_length = u32::try_from(MAX_FRAME_SIZE).expect("maximum frame size fits in u32");
    corpus.push(max_length.saturating_add(1).to_be_bytes().to_vec());
    corpus.push(u32::MAX.to_be_bytes().to_vec());
    corpus.push(raw_declared_frame(max_length, PROTOCOL_VERSION, 10, 0, &[]));
    corpus.push(raw_frame_with_fields(PROTOCOL_VERSION, 10, u16::MAX, &[]));

    for (index, bytes) in corpus.into_iter().enumerate() {
        let handle = tokio::spawn(async move { decode_wire(&bytes).await });
        let joined = timeout(Duration::from_millis(500), handle)
            .await
            .unwrap_or_else(|_| panic!("frame corpus case {index} timed out"))
            .unwrap_or_else(|error| panic!("frame corpus case {index} panicked: {error}"));
        match joined {
            Ok(frame) => {
                assert!(
                    frame.request_id == 42,
                    "a decoded fuzz frame must preserve the fixed request id"
                );
            }
            Err(error) => assert_reasonable_wire_error(error),
        }
    }
}

fn assert_reasonable_wire_error(error: ProtocolError) {
    match error {
        ProtocolError::InvalidLength(length) => {
            assert!(
                !(12..=MAX_FRAME_SIZE).contains(&length),
                "valid frame lengths must not be classified as InvalidLength"
            );
        }
        ProtocolError::UnsupportedVersion(version) => {
            assert_ne!(version, PROTOCOL_VERSION);
        }
        ProtocolError::UnknownMessage(message_type) => {
            assert!(
                message_type == 0 || message_type > 16,
                "known message types must not be classified as unknown"
            );
        }
        ProtocolError::Io(error) => {
            assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
        }
        ProtocolError::InvalidPayload(_) | ProtocolError::InvalidUtf8 => {}
    }
}

async fn decode_wire(bytes: &[u8]) -> Result<Frame, ProtocolError> {
    let (mut writer, mut reader) = duplex(bytes.len().max(64));
    writer
        .write_all(bytes)
        .await
        .expect("test wire bytes should fit in the duplex stream");
    drop(writer);
    read_frame(&mut reader).await
}

fn raw_frame(message_type: u8, payload: &[u8]) -> Vec<u8> {
    raw_frame_with_version(PROTOCOL_VERSION, message_type, payload)
}

fn raw_frame_with_version(version: u8, message_type: u8, payload: &[u8]) -> Vec<u8> {
    raw_frame_with_fields(version, message_type, 0, payload)
}

fn raw_frame_with_fields(version: u8, message_type: u8, flags: u16, payload: &[u8]) -> Vec<u8> {
    let length = 12 + payload.len();
    raw_declared_frame(
        u32::try_from(length).expect("test frame length should fit in a u32"),
        version,
        message_type,
        flags,
        payload,
    )
}

fn raw_declared_frame(
    declared_length: u32,
    version: u8,
    message_type: u8,
    flags: u16,
    payload: &[u8],
) -> Vec<u8> {
    let mut frame = Vec::with_capacity(16 + payload.len());
    frame.extend_from_slice(&declared_length.to_be_bytes());
    frame.push(version);
    frame.push(message_type);
    frame.extend_from_slice(&flags.to_be_bytes());
    frame.extend_from_slice(&42_u64.to_be_bytes());
    frame.extend_from_slice(payload);
    frame
}

#[derive(Clone, Copy)]
struct CorpusRng(u64);

impl CorpusRng {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn next_u16(&mut self) -> u16 {
        u16::try_from(self.next_u64() & u64::from(u16::MAX)).expect("masked value fits in u16")
    }

    fn next_u8(&mut self) -> u8 {
        u8::try_from(self.next_u64() & u64::from(u8::MAX)).expect("masked value fits in u8")
    }
}

fn put_wire_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    let length = u32::try_from(bytes.len()).expect("test payload length should fit in a u32");
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(bytes);
}
