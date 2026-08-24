# NewerDB TLS and authentication acceptance

- Started: 2026-08-23T04:58:32Z
- Docker context: orbstack
- Docker server: 29.4.0
- Images: rust:1.97.1-bookworm, minio/minio:RELEASE.2025-07-23T15-54-02Z, minio/mc:RELEASE.2025-08-13T08-35-41Z
- Durable backend: MinIO/S3 bucket root (ephemeral test prefix)
- Client and daemon use disposable containers; certificates and credentials are temporary.

## Assertions
- PASS build:   command="docker run rust:1.97.1-bookworm cargo build --workspace"; exit=0
- Certificate authority: ephemeral self-signed CA with a server certificate whose SAN contains newerdb-tls.
- PASS object storage: MinIO became ready and bucket creation succeeded.
- PASS stateless bootstrap: admin init wrote the instance descriptor to MinIO; no local durable directory was used.
- PASS listener policy: daemon bound 0.0.0.0 with TLS configured and allow_insecure_remote left false.
- PASS custom CA/server name: command="newerdb sql --tls --tls-ca ca.crt --tls-server-name newerdb-tls -c 'SELECT 1;'"; exit=0; output="EXPR 1"
- PASS wrong CA rejection: exit=1; output="Error: TLS handshake Caused by: invalid peer certificate: UnknownIssuer"
- PASS wrong server-name rejection: exit=1; output="Error: TLS handshake Caused by: invalid peer certificate: certificate not valid for name "wrong-name"; certificate is only valid for DnsName("newerdb-tls"), DnsName("localhost") or IpAddress(127.0.0.1)"
- PASS plaintext downgrade rejection: command="newerdb sql without --tls"; exit=1; output="Error: protocol handshake Caused by: 0: protocol I/O error: Broken pipe (os error 32) 1: Broken pipe (os error 32)"
- PASS authentication non-disclosure: unknown-user and known-user/wrong-password both exited nonzero with identical generic output="Error: protocol handshake Caused by: invalid protocol payload: authentication rejected"
- PASS authentication limiter: five additional wrong-password attempts from one stable client IP were rejected and a valid password remained blocked; final exit=1; output="Error: protocol handshake Caused by: invalid protocol payload: authentication rejected"

## Not verified by this run
- Mutual TLS/client-certificate authentication (the server intentionally uses no client auth in v1).
- TLS protocol-version/cipher downgrade matrix beyond rustls defaults.
- 256-connection saturation and full performance/fault-injection matrices.
- Authentication limiter expiry after the one-minute block; the run ends immediately after proving a valid login is blocked.
## Result: PASS
- All assertions below passed with a real TLS daemon, real MinIO, and a real CLI process.
