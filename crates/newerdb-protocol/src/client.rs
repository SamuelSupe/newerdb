use tokio::io::{AsyncRead, AsyncWrite};

use crate::{Frame, Message, ProtocolError, read_frame, write_frame};

pub struct ClientConnection<S> {
    stream: S,
    next_request_id: u64,
    session_id: Option<u64>,
    cancel_token: Option<[u8; 16]>,
}

impl<S> ClientConnection<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    pub const fn new(stream: S) -> Self {
        Self {
            stream,
            next_request_id: 1,
            session_id: None,
            cancel_token: None,
        }
    }

    pub async fn handshake(
        &mut self,
        client_name: impl Into<String>,
        database: impl Into<String>,
        username: impl Into<String>,
        password: Option<&str>,
    ) -> Result<(), ProtocolError> {
        let request_id = self.allocate_request_id();
        write_frame(
            &mut self.stream,
            &Frame::new(
                request_id,
                Message::ClientHello {
                    client_name: client_name.into(),
                    database: database.into(),
                    username: username.into(),
                    capabilities: 0,
                },
            ),
        )
        .await?;

        let hello = read_frame(&mut self.stream).await?;
        if hello.request_id != request_id {
            return Err(ProtocolError::InvalidPayload("mismatched request id"));
        }
        let Message::ServerHello {
            session_id,
            cancel_token,
            authentication_required,
        } = hello.message
        else {
            return Err(ProtocolError::InvalidPayload("expected server hello"));
        };
        self.session_id = Some(session_id);
        self.cancel_token = Some(cancel_token);
        if authentication_required {
            let password = password.ok_or(ProtocolError::InvalidPayload("password required"))?;
            write_frame(
                &mut self.stream,
                &Frame::new(
                    request_id,
                    Message::Authenticate {
                        password: password.to_owned(),
                    },
                ),
            )
            .await?;
            let response = read_frame(&mut self.stream).await?;
            if response.request_id != request_id
                || !matches!(response.message, Message::AuthenticationOk)
            {
                return Err(ProtocolError::InvalidPayload("authentication rejected"));
            }
        }

        let ready = read_frame(&mut self.stream).await?;
        if ready.request_id != request_id || !matches!(ready.message, Message::Ready { .. }) {
            return Err(ProtocolError::InvalidPayload("expected ready"));
        }
        Ok(())
    }

    pub async fn query(&mut self, sql: impl Into<String>) -> Result<Vec<Message>, ProtocolError> {
        let request_id = self.allocate_request_id();
        write_frame(
            &mut self.stream,
            &Frame::new(request_id, Message::Query { sql: sql.into() }),
        )
        .await?;
        self.collect_until_ready(request_id).await
    }

    pub async fn ping(&mut self) -> Result<(), ProtocolError> {
        let request_id = self.allocate_request_id();
        write_frame(&mut self.stream, &Frame::new(request_id, Message::Ping)).await?;
        let response = read_frame(&mut self.stream).await?;
        if response.request_id != request_id || !matches!(response.message, Message::Pong) {
            return Err(ProtocolError::InvalidPayload("expected pong"));
        }
        Ok(())
    }

    pub fn into_inner(self) -> S {
        self.stream
    }

    #[must_use]
    pub fn cancellation_key(&self) -> Option<(u64, [u8; 16])> {
        Some((self.session_id?, self.cancel_token?))
    }

    async fn collect_until_ready(
        &mut self,
        request_id: u64,
    ) -> Result<Vec<Message>, ProtocolError> {
        let mut messages = Vec::new();
        loop {
            let frame = read_frame(&mut self.stream).await?;
            if frame.request_id != request_id {
                return Err(ProtocolError::InvalidPayload("mismatched request id"));
            }
            let ready = matches!(frame.message, Message::Ready { .. });
            messages.push(frame.message);
            if ready {
                return Ok(messages);
            }
        }
    }

    fn allocate_request_id(&mut self) -> u64 {
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        request_id
    }
}
