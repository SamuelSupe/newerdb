# NewerDB H-012A mTLS/TLS-version/read-timeout acceptance

- Started: 2026-08-25T02:26:58Z
- Docker context: orbstack
- Docker server: 29.4.0
- Rust image: rust:1.97.1-bookworm
- TLS client image: rust:1.97.1-bookworm (Python/OpenSSL inside OrbStack network)
- Backend: disposable local FS mounted into one read-only daemon container
- Config: tls_min_version=1.3, client_read_timeout_seconds=2, mTLS client CA enabled
- Result document: .workflow/newerdb-single-node/results/p1-security-r5.md
- Raw logs: target/p1-security-h012a-mtls-20260825-r5/build.log, admin-init.log, daemon.log, client-*.log

## Commands and assertions
- PASS build: docker run rust:1.97.1-bookworm cargo build --locked --workspace; exit=0; log=target/p1-security-h012a-mtls-20260825-r5/build.log
- PASS certificate material: ephemeral CA, serverAuth server certificate, valid clientAuth certificate, and rogue clientAuth certificate were generated.
- PASS durable FS bootstrap: newerdb admin init --backend fs; exit=0; log=target/p1-security-h012a-mtls-20260825-r5/admin-init.log
- PASS daemon startup/readiness: TLS/mTLS daemon became ready on dynamically mapped ports; node=newerdb-p1-security-node-h012a-mtls-20260825-r5
- PASS TLS1.3 + valid client certificate: exit=0; PROTOCOL_OK mode=valid tls_version=TLSv1.3 ping=ok
- PASS no client certificate rejected by mTLS: transport exit=42; EXPECTED_TLS_REJECTION mode=no-cert stage=application error=SSLError: [SSL: TLSV13_ALERT_CERTIFICATE_REQUIRED] tlsv13 alert certificate required (_ssl.c:2546)
- PASS wrong-CA client certificate rejected by mTLS: transport exit=42; EXPECTED_TLS_REJECTION mode=wrong-ca stage=application error=SSLError: [SSL: TLSV1_ALERT_UNKNOWN_CA] tlsv1 alert unknown ca (_ssl.c:2546)
- PASS TLS1.2 rejected while tls_min_version=1.3: transport exit=42; EXPECTED_TLS_REJECTION mode=tls12 stage=application error=SSLError: [SSL: TLSV1_ALERT_PROTOCOL_VERSION] tlsv1 alert protocol version (_ssl.c:992)
- PASS authenticated idle connection reaped within 2s: REAPED mode=idle elapsed_ms=1960
- PASS authenticated incomplete frame reaped within 2s: REAPED mode=partial elapsed_ms=1962
- PASS reconnect after server-side timeout cleanup: PROTOCOL_OK mode=reconnect tls_version=TLSv1.3 ping=ok
- PASS prepared statement session limit: PREPARED_LIMIT_OK prepared=256 rejected=257 sqlstate=54000 ping=ok query=ok
- PASS prepared SQL byte limit: PREPARED_SQL_LIMIT_OK name_bytes=12 sql_bytes=8388616 rejected=54000 ping=ok query=ok
- PASS prepared statement name byte limit: PREPARED_NAME_LIMIT_OK name_bytes=8388608 sql_bytes=8 rejected=54000 ping=ok query=ok

## Scope and cleanup
- Assertions use ephemeral CA/server/valid-client/rogue-client keys; no credential values are recorded.
- Expected mTLS/TLS1.2 rejection statuses are harness status 42, distinct from an unexpected client success.
- NOT RUN protocol_frame fuzz in this H-012A script: selected 60s PASS is recorded in .workflow/newerdb-single-node/results/fuzz.md; broader fuzz/soak remains pending.
- Raw logs are retained at target/p1-security-h012a-mtls-20260825-r5; temporary certificates/data/config are removed by the EXIT trap.
- Docker cleanup is performed for node newerdb-p1-security-node-h012a-mtls-20260825-r5 and network newerdb-p1-security-h012a-mtls-20260825-r5; no MinIO or persistent volume is used.
## Result: PASS
- All mTLS, TLS-version, authenticated read-timeout, reconnect, and prepared-statement assertions passed.
