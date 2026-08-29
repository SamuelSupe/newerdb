# NewerDB v0.2.0 delivery and P0 hardening workflow

## Goal

Maintain an honest, runnable NewerDB v0.2.0 prerelease for the explicitly
scoped arm64 single-active deployment, then close the two P0 gates before any
stable-release requalification. The product must support a real MinIO-backed
10M-row single-table point read/write workload and a same-Pod container restart
recovery check. Functional artifacts may target arm64 and amd64, but the
performance statement is arm64-only.

## Success criteria

- Integrate the existing H-014 checkpoint selective-clone changes and retain
  their correctness boundaries. H-014's current formal gate is blocked and
  does not provide a product-capacity or optimization claim.
- Run the formal arm64 gate in Docker or an equivalent arm64 cgroup with the
  NewerDB daemon set to exactly `4 CPU` and `8 GiB`, single-active NewerDB,
  and MinIO as the durable object store: 10M rows, 256 connections, 64 active
  workers, and three 600-second rounds.
- Accept the formal gate only when median p95 is `<=205.44 ms`, median TPS is
  `>=380.483`, per-round variation is `<=15%`, every round has zero
  unrecovered/protocol errors, the 256/257 connection boundary is intact, and
  reconnect/cleanup checks pass.
- For the Kubernetes recovery gate, after a PID1 `SIGKILL`, verify that
  kubelet restarts the NewerDB container in the same Guaranteed Pod, SQL
  read/write recovers within `60s`, and persisted data validates before and
  after the restart.
- Produce functional arm64 and amd64 artifacts. Do not attach a performance
  claim to amd64.
- The GitHub `v0.2.0` prerelease was published on 2026-08-29 with failed and
  missing gates disclosed. P0-B r2 is a mechanism-only PASS on the nonrelease
  stage image; r3's published-artifact attempt failed during setup, and r4's
  published-artifact recovery qualification is now the authoritative PASS.
  Stable release admission and a `latest` container tag remain blocked by
  P0-A and the remaining full gates.

## Next-stage P0 hardening

The hardening stage now has a split disposition: P0-A remains not accepted and
blocks formal requalification, while P0-B r2 has a mechanism-only same-Pod
recovery PASS, r3's published-artifact attempt failed during setup, and r4
supplies the authoritative published-artifact same-Pod recovery PASS. A new
`3x600s` formal run remains prohibited until the P0-A exit criteria pass.

### P0-A — formal 4C8G latency and first-round stability — NOT_ACCEPTED / PERFORMANCE_FAILED

The r28 single-authoritative-lease-assertion diagnostic measured TPS
`35.242141` and overall p95 `3230603us`, missing the diagnostic thresholds.
The candidate code was reverted by the main agent after this result; no
optimization or capacity claim is carried forward. Formal requalification
remains blocked by this P0-A failure. Evidence:
`.workflow/newerdb-v0-2/results/single-lease-assert-diagnostic-4c8g-r28.md`.

The follow-up phase diagnostics provide the current P0-A evidence sequence.
r29 reproduced the cold-start/first-round tail but remained a non-formal
performance failure. r30 completed its inner workload and produced useful
phase counters, but its harness finalization and native sampler failed after
the workload; it is `NOT_ACCEPTED` as incomplete evidence, not a product
performance verdict. r31 reran with those fixes and completed all evidence:
10M/256/64/1x120, `395.5794648939194` TPS, and `217610us` p95. TPS met
`380.483`, while p95 exceeded `205440us`, so r31 is
`NOT_ACCEPTED / PERFORMANCE_FAILED`. It recorded phase deltas of stat
`+6943 / 3.871022s`, GET `+5070 / 10.740483s`, immutable PUT
`+2972 / 7.750102s`, head CAS `+2514 / 9.228930s`, and durable publish
`+2500 / 17.401642s`; the native sampler contained 106 valid data rows with
26 columns, peak node RSS `3739976 KiB`, and minimum available memory
`9967648 KiB`. The phase counters support remote I/O as contributor evidence,
but do not prove causality. Evidence:
`.workflow/newerdb-v0-2/results/p0a-baseline-diagnostic-4c8g-r29.md`,
`.workflow/newerdb-v0-2/results/p0a-phase-metrics-diagnostic-4c8g-r30.md`, and
`.workflow/newerdb-v0-2/results/p0a-phase-metrics-diagnostic-4c8g-r31.md`.

r32 validated the touched-key checkpoint-restore pruning candidate with the
same non-formal 10M/256/64/1x120 shape. Execution completed cleanly, with
`310.703830819335` TPS and `929535us` p95, so both the TPS and p95 diagnostic
thresholds failed. Static/regression checks, zero-error classification,
resource/OOM evidence, native 26-column sampling, and cleanup all passed.
The result is `NOT_ACCEPTED / PERFORMANCE_FAILED`; r32 was slower than r31,
but the evidence does not prove a causal regression. Evidence:
`.workflow/newerdb-v0-2/results/p0a-cold-restore-cache-diagnostic-4c8g-r32.md`.

r33 validated the checkpoint-row eviction fast path, which combines touched-key
eviction and loaded-row cleanup under one lazy-table read observation while
retaining the existing snapshot and checkpoint-load guards. Its non-formal
10M/256/64/1x120 execution completed with `321.1363902442965` TPS and
`1022994us` p95, missing both diagnostic thresholds. Static/regression checks,
zero-error classification, native 26-column sampling, resource/OOM evidence,
and cleanup all passed. The result is
`NOT_ACCEPTED / PERFORMANCE_FAILED`; compared with r31 it was slower, but no
causal or regression attribution is claimed. Evidence:
`.workflow/newerdb-v0-2/results/p0a-eviction-fastpath-diagnostic-4c8g-r33.md`.

r34 validated the manifest single-key lookup fast path, while retaining the
multi-key helper plus `BTreeSet` de-duplication and sort semantics. Its
non-formal 10M/256/64/1x120 execution completed with `445.6816417984462` TPS
and `244035us` p95. TPS met the diagnostic comparison threshold, but p95
missed it, so the result is `NOT_ACCEPTED / PERFORMANCE_FAILED`.
Static/regression checks, zero-error classification, native 26-column
sampling, resource/OOM evidence, and cleanup all passed. The r34 comparison
with r31/r33 is observational and does not establish causality or a
regression. Evidence:
`.workflow/newerdb-v0-2/results/p0a-manifest-single-key-diagnostic-4c8g-r34.md`.

r35 validated the primary-key checkpoint-sequence fast path: `execute_cancellable`
now captures the checkpoint read sequence only for secondary access, while
primary-key point access skips the runtime lock and secondary access retains
its existing sequence assertion. The non-formal 10M/256/64/1x120 execution
completed cleanly with `422.2594483883738` TPS and `247007us` p95. TPS met the
diagnostic comparison threshold, but p95 missed it, so r35 is
`NOT_ACCEPTED / PERFORMANCE_FAILED`. Static/regression checks, zero-error
classification, native 26-column sampling, resource/OOM evidence, and cleanup
all passed. Compared with r34, TPS was lower and p95 slightly higher; the
comparison is observational and does not establish causality or a regression.
Evidence:
`.workflow/newerdb-v0-2/results/p0a-primary-sequence-fastpath-diagnostic-4c8g-r35.md`.

r36 validated the `GROUP_COMMIT_DELAY` reduction from `2ms` to `1ms` with the
same non-formal 10M/256/64/1x120 shape. Execution completed cleanly at
`485.16352555336874` TPS and `249110us` p95: TPS passed the diagnostic
comparison threshold, but p95 missed it, so r36 is
`NOT_ACCEPTED / PERFORMANCE_FAILED` and the candidate was not admitted. The
static/regression chain passed; the native sampler contained 108 valid data
rows with 26 columns, peak node RSS was `3859880 KiB`, minimum available
memory was `9878628 KiB`, and error/OOM/cleanup evidence was clear. Its phase
deltas were stat `+6222 / 3.814225s`, GET `+5110 / 9.675781s`, immutable PUT
`+2768 / 10.749997s`, head CAS `+2272 / 9.710253s`, and durable publish
`+2258 / 18.566647s`. Compared with r35, TPS was higher but p95 was `2103us`
higher; the comparison is observational and does not establish causality or a
regression. Evidence:
`.workflow/newerdb-v0-2/results/p0a-group-commit-delay-diagnostic-4c8g-r36.md`.

r37 validated the `GROUP_COMMIT_DELAY` reduction from `1ms` to
`Duration::ZERO` with the same non-formal 10M/256/64/1x120 shape. Execution
completed cleanly at `482.8981284195297` TPS and `238123us` p95: TPS passed
the diagnostic comparison threshold, but p95 missed it, so r37 is
`NOT_ACCEPTED / PERFORMANCE_FAILED` and the candidate was not admitted. The
static/regression chain passed; native sampling contained 106 valid data rows
with 26 columns, peak node RSS was `3859100 KiB`, minimum available memory was
`9898416 KiB`, and error/OOM/cleanup evidence was clear. Its phase deltas were
stat `+8327 / 3.727731s`, GET `+5539 / 12.024990s`, immutable PUT
`+3599 / 10.276986s`, head CAS `+3115 / 12.590510s`, and durable publish
`+3101 / 22.115170s`. Compared with r36, TPS was slightly lower and p95 was
lower; the comparison is observational and does not establish causality or a
regression. Evidence:
`.workflow/newerdb-v0-2/results/p0a-group-commit-delay-zero-diagnostic-4c8g-r37.md`.

r40 tested the `commit_transactions_at` lease-precheck candidate, temporarily
using `prepare_commit_lease` before `publish_batch_at` while retaining the
authoritative `assert_etag` before head CAS. The same non-formal 10M/256/64/1x120
execution completed cleanly at `328.30786944835893` TPS and `551047us` p95
(`1388952us` update p95), missing both diagnostic thresholds. Static and
regression checks, zero-error classification, native 26-column sampling,
resource/OOM evidence, and cleanup all passed. Its phase deltas were stat
`+4358 / 1.921320s`, GET `+5301 / 15.911730s`, immutable PUT
`+2528 / 6.964943s`, head CAS `+2167 / 7.682145s`, and durable publish
`+2153 / 13.739638s`. The result is `NOT_ACCEPTED / PERFORMANCE_FAILED`; the
candidate was reverted to the original `validate_lease` path after collection.
The comparison with r39 is observational and does not establish causality.
Evidence:
`.workflow/newerdb-v0-2/results/p0a-lease-precheck-diagnostic-4c8g-r40.md`.

- Diagnose the observed p95 and severe first-round/cold-start tail under the
  exact arm64 Docker/equivalent-cgroup shape: NewerDB `4 CPU/8 GiB`, one active
  NewerDB, MinIO authority, 10M rows, 256 connections, and 64 active workers.
- Focused runs must capture cold-start, checkpoint/compaction, cache, WAL,
  object-store, CPU/RSS, error, and cleanup timelines. They may use the
  existing one-round/120-second diagnostic shape, but are not formal evidence.
- Exit requires a reproducible bottleneck hypothesis, a focused candidate
  validation showing the relevant tail/stability improvement without errors,
  and a reviewable artifact. r38 did not close that exit because p95 remained
  above the diagnostic threshold. r39 repeated the same candidate and passed
  the single-round TPS/p95 comparison, but it is variance evidence only and
  does not close the formal exit. r40 then failed both diagnostic thresholds
  and was reverted; it does not change r39's status as the latest single-round
  comparison pass. Only then may the exact formal gate be scheduled:
  `3x600s`, median p95 `<=205.44 ms`, median TPS `>=380.483`, round variation
  `<=15%`, zero unrecovered/protocol errors, connection boundary, reconnect,
  and cleanup.

### P0-B — Guaranteed 4C8G same-Pod recovery — mechanism PASS (r2); r3 setup failure; published-artifact PASS (r4)

The Kubernetes r2 qualification passed with a runtime PID1 `SIGKILL`, unchanged
Pod UID, changed container ID, `restartCount` `0→3`, Ready state, durable SQL
marker recovery in `37s`, a Guaranteed `4 CPU/8 GiB` Pod, and cleanup PASS. The
full evidence is recorded in
`.workflow/newerdb-v0-2/results/kubernetes-recovery-4c8g-r2.md`. This r2 result
used the local nonrelease stage image and is mechanism evidence only. The r3
qualification pulled and verified the exact published arm64 manifest/config
digests, and its bucket plus `admin init` setup passed, but the 4C8G Deployment
apply failed before a NewerDB Pod was created or Ready. That historical r3
result is `NOT_ACCEPTED / ENVIRONMENT_SETUP_FAILED`, with no recovery verdict;
its evidence is recorded in
`.workflow/newerdb-v0-2/results/kubernetes-recovery-release-arm64-4c8g-r3.md`.
The final r4 qualification used the same exact published manifest/config
identity, reached the corrected 4C8G Guaranteed Deployment, and passed the
single runtime PID1 `SIGKILL` same-Pod recovery in `36s`; it is the
authoritative published-artifact P0-B result. Evidence:
`.workflow/newerdb-v0-2/results/kubernetes-recovery-release-arm64-4c8g-r4.md`.
The stale port-forward repair remains in `scripts/acceptance/kubernetes-restart.sh`.

- The r2 run revalidated a Kubernetes Guaranteed Pod with NewerDB requests
  equal to limits of exactly `4 CPU/8 GiB`, MinIO reachable, and the intended
  single-active contract.
- The r2 run injected a real NewerDB container PID1 `SIGKILL`; kubelet
  restarted the container in the same Pod, with unchanged Pod UID, changed
  container ID, incremented `restartCount` `0→3`, and Ready state.
- The r2 exit passed SQL read/write and durable-marker/data validation within
  `37s` of the fault, plus namespace cleanup. A command that returns success
  without a real PID1/container transition is not evidence.
- The r3 published-artifact attempt did not reach Deployment readiness or
  fault injection; it remains historical setup-failure evidence.
- The r4 published-artifact exit passed image identity, arm64/Guaranteed
  4C8G readiness, same Pod UID, changed container ID/start time, increased
  `restartCount`, Ready state, durable-marker SQL read/update within `36s`,
  and exact namespace/TLS cleanup. This closes P0-B's published-image
  recovery gate, but not P0-A or stable release admission.

Formal rerun remains prohibited until P0-A has passed its focused diagnostic
exit; the P0-B PASS does not by itself authorize formal or stable release
admission. The intentionally excluded `1 TiB` scenario is not a P0 exit
criterion or a v0.2 blocker.

## Current context

- The v0.1 code and release documentation are the starting point.
- H-014 has passing focused/full `newerdb-engine` checks in OrbStack,
  including checkpoint selective-clone coverage. The clean v0.2 formal r3-r5
  executions completed but remain unaccepted for performance; no optimization
  or capacity claim is valid.
- The acceptance guard now rejects non-task containers using `>=1 GiB` memory
  or `>=100%` CPU; its fast preflight was verified without creating NewerDB
  resources.
- The user replaced the earlier `8 CPU/16 GiB` resource shape with exact
  `4 CPU/8 GiB` limits for both formal performance and the Kubernetes
  Guaranteed Pod. The current `15.66 GiB` OrbStack total is sufficient to
  attempt this scoped gate without resizing OrbStack. The earlier 8C16G short
  qualification remains historical evidence only and must not satisfy the new
  contract.
- A 4C8G short-qualification result is recorded separately and is not the
  10M-row formal performance evidence. Formal r3-r5 are completed executions
  and remain unaccepted; P0-A r28 is `NOT_ACCEPTED / PERFORMANCE_FAILED`
  (`35.242141` TPS, `3230603us` p95) and its candidate code was reverted. The
  r30 instrumentation diagnostic is `NOT_ACCEPTED` because harness and native
  sampler finalization failed after its inner workload; r31 is complete but
  misses the p95 gate; r32 and r33 are complete candidate diagnostics that
  remain `NOT_ACCEPTED / PERFORMANCE_FAILED` at `310.703830819335` TPS /
  `929535us` p95 and `321.1363902442965` TPS / `1022994us` p95 respectively;
  r34 met the TPS comparison threshold at `445.6816417984462` but missed p95
  at `244035us`, so it is also `NOT_ACCEPTED / PERFORMANCE_FAILED`; r35 met
  the TPS comparison threshold at `422.2594483883738` but missed p95 at
  `247007us`; r36 then tested the `GROUP_COMMIT_DELAY` reduction from `2ms` to
  `1ms` and measured `485.16352555336874` TPS / `249110us` p95. r36 therefore
  remains `NOT_ACCEPTED / PERFORMANCE_FAILED`. r37 then tested the same delay
  from `1ms` to `Duration::ZERO` and measured `482.8981284195297` TPS /
  `238123us` p95: TPS passed the comparison threshold but p95 failed, so r37
  is also `NOT_ACCEPTED / PERFORMANCE_FAILED`. P0-A remains blocked and the
  r34-r40 comparisons are observational, without causal or regression
  attribution. The r37 run had 106 valid native 26-column samples, peak node
  RSS `3859100 KiB`, minimum available memory `9898416 KiB`, and clear
  error/OOM/cleanup evidence. r38 then tested the per-database runtime `RwLock`
  candidate while retaining `GROUP_COMMIT_DELAY=Duration::ZERO` and measured
  `523.3632490161314` TPS / `208471us` p95: TPS passed the comparison
  threshold, but p95 missed `205440us`, so r38 is also
  `NOT_ACCEPTED / PERFORMANCE_FAILED`. Its comparison with r37 is
  observational and does not establish causality or regression; the run had
  107 valid native 26-column samples, peak node RSS `3875740 KiB`, minimum
  available memory `9916084 KiB`, and clear error/OOM/cleanup evidence.
  P0-B r2 is a
  mechanism-only passing recovery result on the nonrelease stage image; r3 is
  historical `NOT_ACCEPTED / ENVIRONMENT_SETUP_FAILED` evidence, and r4 is the
  authoritative published-artifact P0-B PASS. The next action remains a
  focused behavior candidate for cold block restore/cache or commit-queue
  waits, followed by one non-formal candidate validation, not a direct formal
  rerun. The r32 touched-key restore-pruning, r33 eviction-fast-path, r34
  manifest single-key lookup, r35 primary-key checkpoint-sequence, r36 1ms
  group-commit-delay, r37 zero-delay group-commit, and r38 per-database
  runtime-RwLock candidate was not accepted; r39 is a non-formal variance
  confirmation only and does not constitute admission. r40 then tested the
  lease-precheck reduction from `validate_lease` to `prepare_commit_lease`
  while retaining the authoritative publish-time ETag assertion, measured
  `328.30786944835893` TPS / `551047us` p95, and was
  `NOT_ACCEPTED / PERFORMANCE_FAILED`; that candidate was reverted. R40's
  comparison with r39 is observational and does not establish causality.

## Constraints and exclusions

- v0.2's performance contract is only arm64, with one active NewerDB and
  MinIO-backed durability. Run formal performance under an exact NewerDB
  `4 CPU/8 GiB` Docker or equivalent cgroup. The Kubernetes deployment and
  same-Pod recovery gate separately requires a Guaranteed Pod with those
  `4 CPU/8 GiB` resources.
- Functional arm64+amd64 coverage is required; amd64 performance evidence is
  explicitly out of scope.
- Exclude 1 TiB, TPC-C/general transactions, AWS S3, Pod deletion or node
  failure, multi-node HA or automatic leader election, local persistence, and
  any claim beyond the single-table point read/write workload.
- Do not embed secrets, credentials, machine-local absolute paths, or raw
  benchmark dumps in committed workflow artifacts.
- External publication is limited to the user-authorized `v0.2.0` prerelease
  and versioned GHCR tag. Do not claim production readiness or publish
  `latest` until all gates pass.

## Work packets

1. `WP-001-implementation`: integrate H-014 implementation and correctness
   boundaries without making an unverified performance claim.
2. `WP-002-kubernetes`: define the arm64 Guaranteed Pod, MinIO dependency,
   single-active behavior, probes, and same-Pod restart contract.
3. `WP-003-release`: publish the authorized dual-architecture prerelease while
   disclosing unmet gates.
4. `WP-004-verification`: record the arm64 formal, Kubernetes recovery, and
   arm64+amd64 functional gate outcomes and machine-readable evidence.
5. `P0-A`: remediate the r28 performance failure using the r29-r40
   phase-attribution evidence, then validate a new focused cold block
   restore/cache or commit-queue candidate before any formal rerun. The r32
   touched-key restore-pruning, r33 eviction-fast-path, r34 manifest
   single-key lookup, r35 primary-key checkpoint-sequence, r36 1ms
   group-commit-delay, r37 zero-delay group-commit, and r38 per-database
   runtime-RwLock candidate was not accepted; r39 is a non-formal variance
   confirmation only and does not authorize formal requalification. R40's
   lease-precheck candidate was not accepted and was reverted.
6. `P0-B`: retain r2 as mechanism-only evidence and r3 as historical setup
   failure; record r4 as the authoritative published-image Guaranteed 4C8G
   same-Pod PID1 recovery PASS.

## Integration policy

Each packet owns only its named concern and must adapt to concurrent changes.
The integration pass accepts only evidence that matches this contract. A
blocked infrastructure gate is recorded as `BLOCKED`; it is not converted into
a product failure. P0-A's not-accepted performance evidence keeps formal and stable
  admission blocked; P0-B r2's passing recovery evidence is scope-limited to
  the nonrelease stage image, r3 remains a historical setup failure, and r4's
  published-artifact PASS is scope-limited to functional recovery. The r4 PASS
  does not convert the published prerelease into release admission.

## Verification

This documentation packet performs only static workflow validation:
`jq empty state.json` and `git diff --check`. Runtime testing belongs to the
verification packets and is not implied by creating these documents. The
hardening phase is not complete until P0-A supplies a passing focused
diagnostic exit. r30 remains incomplete evidence because its post-workload
harness and native-sampler finalization failed; r31 misses the p95 gate; r32
  and r33 fail both diagnostic performance thresholds; r34, r35, r36, r37,
  and r38 miss p95 despite meeting the TPS comparison threshold, all with
  complete evidence. r39 is a complete non-formal repeat whose TPS
  (`438.6632081838687`) and p95 (`205232us`) pass the single-round comparison,
  but it does not satisfy the formal three-round gate or stable admission. r40
  is complete execution evidence at `328.30786944835893` TPS / `551047us` p95,
  failed both diagnostic thresholds, and its candidate was reverted. The r39
  variance means formal remains blocked.
P0-B r2's same-Pod evidence remains mechanism-only, r3 is
historical setup-failure evidence, and r4 is the authoritative published-
artifact recovery PASS. Stable admission additionally requires the full formal
and functional gates.

## Reusable artifacts

Keep the workflow directory as the reusable v0.2 delivery recipe. Store only
human-readable packet instructions, status, result schema, and links to
committed evidence; keep credentials and bulky raw logs outside the committed
workflow documents.
