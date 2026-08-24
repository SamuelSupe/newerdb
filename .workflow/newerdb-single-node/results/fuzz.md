# cargo-fuzz gate

Date: 2026-08-23

Environment: OrbStack Docker context (`orbstack`), Docker server `29.4.0`,
`aarch64`. The disposable runner image was
`microsystem-dev@sha256:1de3c9dc245979de80e0b5d292b6ed45f3298138d2ecefce27ec4985a5405cf4`.
The fuzz build used the reproducible toolchain
`nightly-2026-08-22-aarch64-unknown-linux-gnu`,
`rustc 1.100.0-nightly (c656540d6 2026-08-21)`, and `cargo-fuzz 0.12.0`.
`cargo-fuzz` itself was installed with the image's pinned `1.97.1` toolchain;
installing cargo-fuzz 0.12.0 with the newer nightly fails in its historical
`rustix 0.36.5` dependency, so this keeps installation and fuzz execution
toolchains separate and explicit.

The fuzz package is isolated under `fuzz/` with an empty `[workspace]` table;
it is not a member of the production Cargo workspace. The targets call the
public `newerdb_sql::parse_sql` and `newerdb_protocol::read_frame` APIs.

## Targets and bounds

- `sql_parser`: arbitrary bytes are capped at 32 KiB and passed through
  `String::from_utf8_lossy`, so valid UTF-8, truncated sequences, and invalid
  byte sequences all reach the hand-written lexer/parser without an input-size
  driven allocation. The generated corpus contains 3,752 files, including 634
  invalid-UTF-8 inputs.
- `protocol_frame`: arbitrary bytes are capped at 64 KiB. The target exercises
  the early invalid-length paths (`0` and `MAX_FRAME_SIZE + 1`) as well as
  bounded and truncated v1 frames through a small `AsyncRead` adapter. It never
  allows fuzz data to request the production 16 MiB allocation.
- Both runs used `-timeout=10 -rss_limit_mb=2048 -print_final_stats=1` and an
  artifact prefix under `fuzz/artifacts/`.

The command shape used in the disposable container was:

```text
docker run --rm \
  -v newerdb-fuzz-rustup:/usr/local/rustup \
  -v newerdb-fuzz-cargo:/usr/local/cargo \
  -v newerdb-fuzz-target:/tmp/newerdb-fuzz-target \
  -v "$PWD":/src -w /src/fuzz \
  microsystem-dev:rust-1.97.1 \
  sh -lc 'export PATH=/usr/local/cargo/bin:$PATH
    export RUSTUP_TOOLCHAIN=nightly-2026-08-22-aarch64-unknown-linux-gnu
    export CARGO_TARGET_DIR=/tmp/newerdb-fuzz-target
    cargo fuzz build <target>
    cargo fuzz run <target> -- -max_total_time=60 -timeout=10 \
      -rss_limit_mb=2048 -artifact_prefix=/src/fuzz/artifacts/<target>/ \
      -print_final_stats=1'
```

## Results

| Target | Run | Executions | Result | Peak RSS |
| --- | --- | ---: | --- | ---: |
| `protocol_frame` | 60 seconds | 4,550,860 | PASS; no panic, timeout, OOM, or crash artifact | 562 MiB |
| `sql_parser` | 30-second deterministic reproduction from seed `373906572` (the normal run was configured for 60 seconds) | 1,392,182 | FAIL; AddressSanitizer stack-overflow | 599 MiB |
| `sql_parser` follow-up | fresh empty corpus, 60 seconds after the parser depth fix | 2,333,412 | PASS; no panic, timeout, OOM, or crash artifact | 576 MiB |

The original SQL failure is retained as the 941-byte artifact
[`crash-2800c485b31d101c74aca22d4b34b501cc115d8a`](../../../fuzz/artifacts/sql_parser/crash-2800c485b31d101c74aca22d4b34b501cc115d8a).
It is a deeply nested expression containing `(` and originally caused an
AddressSanitizer stack overflow instead of a parser `Result`. After the parser
depth fix, exact replay completed normally with one input, exit 0, and 38 MiB
peak RSS. The fresh SQL follow-up ran at 38,252 executions/second, reached
coverage 2,364 and 11,106 features with a 2,803-input/333 KiB corpus, and
produced no new artifact. This closes the selected SQL regression gate while
preserving the original failure evidence.

An earlier run with `-rss_limit_mb=512` stopped on libFuzzer's own
out-of-memory limit at 852,142 executions (527 MiB peak); it is not counted as
the target result. The accepted rerun raised only the harness RSS limit to
2,048 MiB and exposed the independent SQL stack-overflow finding above.

No protocol crash or corpus artifact was produced. The protocol corpus retains
the seed and libFuzzer's minimized coverage inputs under
`fuzz/corpus/protocol_frame/`; SQL's corpus and the crash artifact are retained
under `fuzz/corpus/sql_parser/` and `fuzz/artifacts/sql_parser/`.
