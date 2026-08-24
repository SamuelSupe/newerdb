# NewerDB runtime security and protocol acceptance

- Started: 2026-08-23T16:00:34Z
- Docker context: orbstack
- Docker server: 29.4.0
- Images: rust:1.97.1-bookworm, minio/minio:RELEASE.2025-07-23T15-54-02Z, minio/mc:RELEASE.2025-08-13T08-35-41Z
- Durable backend: real MinIO/S3 bucket root (ephemeral test prefix)
- Daemon and client root filesystems are read-only; only tmpfs is writable locally.

## Assertions
- PASS build: command=OrbStack cargo build --workspace; exit=0
- Certificate authority: ephemeral self-signed CA; server SAN includes newerdb-tls.
- PASS object storage: MinIO became ready and bucket creation succeeded.
- PASS stateless bootstrap: admin init wrote instance metadata to MinIO without local durable state.
- PASS TLS listener: remote listener used TLS and the daemon container had a read-only rootfs.
- PASS authentication non-disclosure: unknown-user and known-user/wrong-password returned identical generic client diagnostics.
- PASS protocol version rejection: raw TLS frame with version=2 was closed by the daemon; evidence=REJECT_CLOSE_SECONDS=0.00
- PASS oversized-frame rejection: raw TLS frame length=16MiB+1 was closed before payload allocation; evidence=REJECT_CLOSE_SECONDS=0.00
- PASS partial-frame timeout: bounded handshake closed the slow client; PARTIAL_FRAME_CLOSE_SECONDS=10.00; active_connections returned to 0.
- PASS independent Cancel: a second TLS connection canceled a multi-statement request during its durable object-store work; SQLSTATE=57014.
- PASS authentication limiter block: five wrong-password attempts caused a valid login from the same client identity to fail.
- PASS authentication limiter expiry/unblock: valid login succeeded after 65s; output=EXPR 1

## Not verified by this run
- mTLS/client-certificate authentication (v1 server intentionally uses no client-auth configuration).
- Full 256-connection/64-active saturation and 3x600s performance matrix (covered by separate saturation/baseline work packages).
- TLS cipher/version downgrade matrix beyond rustls defaults.
## Result: PASS
- All assertions below passed with a real TLS daemon, real MinIO, and raw protocol clients where noted.
