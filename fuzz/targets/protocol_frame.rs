#![no_main]

use std::io;
use std::pin::Pin;
use std::sync::OnceLock;
use std::task::{Context, Poll};

use libfuzzer_sys::fuzz_target;
use newerdb_protocol::{read_frame, MAX_FRAME_SIZE};
use tokio::io::{AsyncRead, ReadBuf};
use tokio::runtime::Runtime;

const MAX_FUZZ_FRAME: usize = 64 * 1024;

struct FuzzReader {
    input: Vec<u8>,
    offset: usize,
}

impl FuzzReader {
    fn new(input: Vec<u8>) -> Self {
        Self { input, offset: 0 }
    }
}

impl AsyncRead for FuzzReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let remaining = self.input.len().saturating_sub(self.offset);
        let amount = remaining.min(buffer.remaining());
        if amount > 0 {
            let start = self.offset;
            let end = start + amount;
            buffer.put_slice(&self.input[start..end]);
            self.offset = end;
        }
        Poll::Ready(Ok(()))
    }
}

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| Runtime::new().expect("the fuzz runtime must be available"))
}

fuzz_target!(|data: &[u8]| {
    // The first four bytes are the wire length.  Exercise both early length
    // rejection paths and bounded/truncated frames without allowing a random
    // value to make read_frame allocate the full production maximum.
    let bounded = &data[..data.len().min(MAX_FUZZ_FRAME)];
    let mode = data.first().copied().unwrap_or_default() & 3;
    let declared = match mode {
        0 => 0_u32,
        1 => u32::try_from(MAX_FRAME_SIZE)
            .expect("production frame limit fits in u32")
            .saturating_add(1),
        _ if bounded.len() >= 12 => {
            u32::try_from(bounded.len()).expect("bounded fuzz frame fits in u32")
        }
        _ => 12,
    };

    let mut input = Vec::with_capacity(4 + bounded.len());
    input.extend_from_slice(&declared.to_be_bytes());
    input.extend_from_slice(bounded);
    let _ = runtime().block_on(read_frame(&mut FuzzReader::new(input)));
});
