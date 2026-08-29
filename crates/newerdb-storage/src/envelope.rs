use std::fmt;

use crc32c::crc32c;

use crate::StorageError;

/// Magic prefix for every NewerDB object.
pub const ENVELOPE_MAGIC: [u8; 8] = *b"NDBOBJ01";
/// Current object-envelope format.
pub const ENVELOPE_FORMAT_V1: u16 = 1;
/// Fixed header size in bytes for format v1.
pub const ENVELOPE_HEADER_LEN: usize = 32;
const FLAG_ZSTD: u8 = 0x01;

/// Object families persisted by the storage kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ObjectKind {
    InstanceDescriptor = 1,
    SystemHead = 2,
    LeaseRecord = 3,
    DatabaseHead = 4,
    Manifest = 5,
    WalBatch = 6,
    WalTransaction = 7,
    RowMutation = 8,
    IndexMutation = 9,
    Snapshot = 10,
    Sst = 11,
}

impl ObjectKind {
    /// Alias for [`ObjectKind::WalBatch`].
    pub const WAL: Self = Self::WalBatch;
    /// Alias for [`ObjectKind::Sst`].
    pub const SST: Self = Self::Sst;

    /// Whether this object family uses zstd in the v1 envelope.
    #[must_use]
    pub const fn is_compressed(self) -> bool {
        self.compress()
    }

    pub(crate) fn from_byte(value: u8) -> Result<Self, StorageError> {
        match value {
            1 => Ok(Self::InstanceDescriptor),
            2 => Ok(Self::SystemHead),
            3 => Ok(Self::LeaseRecord),
            4 => Ok(Self::DatabaseHead),
            5 => Ok(Self::Manifest),
            6 => Ok(Self::WalBatch),
            7 => Ok(Self::WalTransaction),
            8 => Ok(Self::RowMutation),
            9 => Ok(Self::IndexMutation),
            10 => Ok(Self::Snapshot),
            11 => Ok(Self::Sst),
            other => Err(StorageError::InvalidEnvelope(format!(
                "unknown object kind {other}"
            ))),
        }
    }

    pub(crate) const fn compress(self) -> bool {
        matches!(
            self,
            Self::Manifest | Self::WalBatch | Self::WalTransaction | Self::Sst
        )
    }
}

impl fmt::Display for ObjectKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

/// Parsed v1 envelope header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvelopeHeader {
    /// Format version.
    pub format_version: u16,
    /// Object family.
    pub object_kind: ObjectKind,
    /// Uncompressed payload length.
    pub payload_len: u64,
    /// Stored payload length after optional compression.
    pub stored_len: u64,
    /// CRC32C of the uncompressed payload.
    pub crc32c: u32,
    /// Whether the payload is zstd compressed.
    pub compressed: bool,
}

/// An encoded object envelope and its validated payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    /// Header from the encoded bytes.
    pub header: EnvelopeHeader,
    /// Uncompressed payload.
    pub payload: Vec<u8>,
}

impl Envelope {
    /// Encode a payload using the v1 envelope format.
    pub fn encode(kind: ObjectKind, payload: &[u8]) -> Result<Vec<u8>, StorageError> {
        encode_envelope(kind, payload)
    }

    /// Decode and validate an encoded envelope.
    pub fn decode(encoded: &[u8]) -> Result<Self, StorageError> {
        decode_envelope(encoded)
    }
}

/// Encode a payload using the stable NewerDB v1 envelope.
pub fn encode_envelope(kind: ObjectKind, payload: &[u8]) -> Result<Vec<u8>, StorageError> {
    let compressed = kind.compress();
    let stored = if compressed {
        zstd::stream::encode_all(payload, 3)?
    } else {
        payload.to_vec()
    };
    let payload_len = u64::try_from(payload.len())
        .map_err(|_| StorageError::InvalidEnvelope("payload is too large".to_string()))?;
    let stored_len = u64::try_from(stored.len())
        .map_err(|_| StorageError::InvalidEnvelope("stored payload is too large".to_string()))?;

    let mut encoded = Vec::with_capacity(ENVELOPE_HEADER_LEN + stored.len());
    encoded.extend_from_slice(&ENVELOPE_MAGIC);
    encoded.extend_from_slice(&ENVELOPE_FORMAT_V1.to_le_bytes());
    encoded.push(kind as u8);
    encoded.push(if compressed { FLAG_ZSTD } else { 0 });
    encoded.extend_from_slice(&payload_len.to_le_bytes());
    encoded.extend_from_slice(&stored_len.to_le_bytes());
    encoded.extend_from_slice(&crc32c(payload).to_le_bytes());
    encoded.extend_from_slice(&stored);
    Ok(encoded)
}

/// Decode and validate an object envelope, including decompression and CRC32C.
pub fn decode_envelope(encoded: &[u8]) -> Result<Envelope, StorageError> {
    if encoded.len() < ENVELOPE_HEADER_LEN {
        return Err(StorageError::InvalidEnvelope(
            "truncated header".to_string(),
        ));
    }
    if encoded[..ENVELOPE_MAGIC.len()] != ENVELOPE_MAGIC {
        return Err(StorageError::InvalidEnvelope("bad magic".to_string()));
    }

    let format_version = u16::from_le_bytes([encoded[8], encoded[9]]);
    if format_version != ENVELOPE_FORMAT_V1 {
        return Err(StorageError::InvalidEnvelope(format!(
            "unsupported format version {format_version}"
        )));
    }
    let object_kind = ObjectKind::from_byte(encoded[10])?;
    let flags = encoded[11];
    if flags & !FLAG_ZSTD != 0 {
        return Err(StorageError::InvalidEnvelope(format!(
            "unknown envelope flags 0x{flags:02x}"
        )));
    }
    let payload_len =
        u64::from_le_bytes(encoded[12..20].try_into().map_err(|_| {
            StorageError::InvalidEnvelope("invalid payload length field".to_string())
        })?);
    let stored_len =
        u64::from_le_bytes(encoded[20..28].try_into().map_err(|_| {
            StorageError::InvalidEnvelope("invalid stored length field".to_string())
        })?);
    let expected_crc = u32::from_le_bytes(
        encoded[28..32]
            .try_into()
            .map_err(|_| StorageError::InvalidEnvelope("invalid CRC field".to_string()))?,
    );

    let stored_len_usize = usize::try_from(stored_len)
        .map_err(|_| StorageError::InvalidEnvelope("stored payload is too large".to_string()))?;
    let end = ENVELOPE_HEADER_LEN
        .checked_add(stored_len_usize)
        .ok_or_else(|| StorageError::InvalidEnvelope("length overflow".to_string()))?;
    if end != encoded.len() {
        return Err(StorageError::InvalidEnvelope(format!(
            "stored length {stored_len} does not match object size {}",
            encoded.len().saturating_sub(ENVELOPE_HEADER_LEN)
        )));
    }

    let stored = &encoded[ENVELOPE_HEADER_LEN..end];
    let payload = if flags & FLAG_ZSTD != 0 {
        zstd::stream::decode_all(stored)?
    } else {
        stored.to_vec()
    };
    if u64::try_from(payload.len()).ok() != Some(payload_len) {
        return Err(StorageError::InvalidEnvelope(format!(
            "payload length mismatch: header {payload_len}, decoded {}",
            payload.len()
        )));
    }
    let actual_crc = crc32c(&payload);
    if actual_crc != expected_crc {
        return Err(StorageError::InvalidEnvelope(format!(
            "CRC32C mismatch: expected {expected_crc:#010x}, got {actual_crc:#010x}"
        )));
    }

    Ok(Envelope {
        header: EnvelopeHeader {
            format_version,
            object_kind,
            payload_len,
            stored_len,
            crc32c: expected_crc,
            compressed: flags & FLAG_ZSTD != 0,
        },
        payload,
    })
}

#[cfg(test)]
mod tests {
    use super::{ObjectKind, decode_envelope, encode_envelope};

    #[test]
    fn corrupt_payload_is_rejected_by_crc() {
        let mut encoded = encode_envelope(ObjectKind::WalBatch, b"durable wal payload")
            .expect("envelope should encode");
        *encoded.last_mut().expect("payload is non-empty") ^= 0x40;
        assert!(decode_envelope(&encoded).is_err());
    }

    #[test]
    fn wal_payload_is_zstd_compressed_and_round_trips() {
        let payload = vec![b'a'; 4096];
        let encoded = encode_envelope(ObjectKind::WalBatch, &payload).expect("encode");
        let decoded = decode_envelope(&encoded).expect("decode");
        assert!(decoded.header.compressed);
        assert_eq!(decoded.payload, payload);
    }

    #[test]
    fn manifest_payload_is_zstd_compressed_and_round_trips() {
        let payload = vec![b'a'; 4096];
        let encoded = encode_envelope(ObjectKind::Manifest, &payload).expect("encode");
        let decoded = decode_envelope(&encoded).expect("decode");
        assert!(decoded.header.compressed);
        assert_eq!(decoded.payload, payload);
    }
}
