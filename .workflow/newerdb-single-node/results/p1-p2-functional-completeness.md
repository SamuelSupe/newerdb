# H-013D P1/P2 functional-completeness handoff

Date: 2026-08-25

This record synchronizes the H-013 functional surface with the current source
and focused behavior gates. It is evidence for the bounded single-active
product slice; it is not a production-readiness, ANSI-conformance, or
PostgreSQL/MySQL-compatibility claim.

## Verification gate

Environment: OrbStack, `rust:1.97.1-bookworm`, task-isolated Cargo home and
target directory.

The confirmed integrated gate is:

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy --workspace --all-targets -- -D warnings` | PASS |
| default parallel `cargo test --workspace` | **215 passed, 0 failed, 1 ignored** |
| `newerdb-engine` `engine_behavior` | **87 passed** |
| `newerdb-engine` `durable_recovery` | **34 passed** |

## Implemented P1/P2 surface

- `UPDATE ... FROM`, `DELETE ... USING`, bounded correlated `IN`/`EXISTS`/
  scalar subqueries, and `CROSS`/`INNER`/`LEFT LATERAL`; `RIGHT JOIN LATERAL`
  and `FULL JOIN LATERAL` return `0A000`.
- Grouped aggregation combined with top-level window evaluation, including
  hidden group keys and bounded partitioned hash-join/window spill. A single
  skewed partition over 64 MiB remains an explicit `54000` boundary.
- Catalog-only transactional DDL for `CREATE TABLE`, online `ADD COLUMN`,
  `CREATE VIEW`, and `CREATE TRIGGER`, with rollback/commit visibility,
  stale-catalog `40001`, and DDL/DML mixing `25001`.
- `RENAME COLUMN` updates PK, UNIQUE, FK, index, and CHECK references; view or
  trigger dependencies return `2BP01`. `ALTER TABLE ADD UNIQUE/CHECK/FK` and
  named foreign-key removal are supported.
- Durable partial/expression unique-index definitions, including recovery and
  DML maintenance within the bounded index contract.
- Foreign-key `RESTRICT`/`NO ACTION`, `CASCADE`, and `SET NULL` actions,
  including self-referential behavior.
- Row and `FOR EACH STATEMENT` triggers execute with the documented OLD/NEW
  boundary; transition tables are unsupported. `RETURNING` rows produced
  inside trigger bodies are safely discarded and never leak into the outer
  command result.
- A regular `CREATE INDEX` completes synchronously; `CREATE INDEX CONCURRENTLY`
  runs background completion from `Building`/`CatchingUp` to `Ready`.
  Compaction scheduling includes the configured six-hour maintenance cadence.

## Remaining boundaries

The following remain intentionally incomplete or unverified:

- `DROP COLUMN`, physical-rewrite or mixed DDL/DML forms, and DDL savepoints;
  `DROP CONSTRAINT` currently addresses named foreign keys only.
- Named windows, `RANGE`/other unexpanded window frames, and other syntax
  outside the supported window subset.
- Skewed partitions over 64 MiB, columnar/SIMD execution, and a full
  cost-based optimizer/join-reordering model.
- The real 1 TiB dataset and <=60-second takeover, long-stability/soak,
  broader S3 provider/WAN/multi-fault matrices, and broader security fuzz
  remain unverified.

Overall workflow status remains `in_progress`; these changes do not establish
production readiness or complete ANSI SQL.
