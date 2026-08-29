# NewerDB v0.2.0 orchestration

## Current phase

**`hardening_p0_before_requalification` — v0.2.0 prerelease published; stable
admission remains blocked.** The resource contract is exactly `4 CPU/8 GiB` for
both formal cgroup runs and the Kubernetes Guaranteed Pod. Formal 4C8G
execution exists but has not passed release admission. P0-A r28 is
`NOT_ACCEPTED / PERFORMANCE_FAILED` at `35.242141` TPS and `3230603us` p95;
r29 reproduced the cold-start tail, r30 completed its inner phase-metrics
workload but is `NOT_ACCEPTED` because harness and native-sampler finalization
failed, and r31 is complete: TPS `395.5794648939194` passed its comparison
threshold but p95 `217610us` failed the `205440us` threshold. r32 then
validated the touched-key checkpoint-restore pruning candidate and completed
cleanly at `310.703830819335` TPS and `929535us` p95, failing both diagnostic
thresholds. It was slower than r31, but no causal or regression attribution is
claimed. r33 then validated the checkpoint-row eviction fast path and completed
cleanly at `321.1363902442965` TPS and `1022994us` p95, again failing both
diagnostic thresholds. Its slower comparison with r31/r32 is not a causal
regression attribution. r34 then validated the manifest single-key lookup fast
path while retaining multi-key helper de-duplication and sorting, and
completed cleanly at `445.6816417984462` TPS and `244035us` p95: TPS passed
the diagnostic comparison threshold but p95 failed. Its comparison with
r31/r33 is observational and does not establish causality. r35 then validated
the primary-key checkpoint-sequence fast path and completed cleanly at
`422.2594483883738` TPS and `247007us` p95: TPS passed the diagnostic
comparison threshold but p95 failed. Its comparison with r34 is observational
and does not establish causality. P0-A therefore remains
`NOT_ACCEPTED / PERFORMANCE_FAILED` and formal requalification is blocked;
P0-B Kubernetes same-Pod recovery r2 is a mechanism-only `PASS` on the local
nonrelease stage image; the published-artifact r3 qualification is
`NOT_ACCEPTED / ENVIRONMENT_SETUP_FAILED` before Deployment creation; r4 is the
authoritative published-artifact `PASS`. r36 then validated the
`GROUP_COMMIT_DELAY` reduction from `2ms` to `1ms` and completed the same
non-formal diagnostic at `485.16352555336874` TPS / `249110us` p95: TPS passed
the comparison threshold but p95 failed, so r36 is
`NOT_ACCEPTED / PERFORMANCE_FAILED` and the candidate was not admitted. Its
comparison with r35 is observational and does not establish causality or a
regression; formal requalification remains blocked.
r37 then validated the same `GROUP_COMMIT_DELAY` candidate from `1ms` to
`Duration::ZERO` and completed the non-formal diagnostic at
`482.8981284195297` TPS / `238123us` p95: TPS passed the comparison threshold,
but p95 failed, so r37 is `NOT_ACCEPTED / PERFORMANCE_FAILED` and the
candidate was not admitted. Its comparison with r36 is observational and does
not establish causality or a regression; formal requalification remains
blocked.

r38 then validated the per-database runtime `RwLock` candidate while retaining
`GROUP_COMMIT_DELAY=Duration::ZERO`. The exact non-formal diagnostic completed
at `523.3632490161314` TPS / `208471us` p95: TPS passed `380.483`, but p95
missed `205440us`, so r38 is `NOT_ACCEPTED / PERFORMANCE_FAILED` and the
candidate was not admitted. It had 107 valid native 26-column samples, peak
node RSS `3875740 KiB`, minimum available memory `9916084 KiB`, and clear
error/OOM/cleanup evidence. The r38 comparison with r37 is observational and
does not establish causality or regression; formal requalification remains
blocked. Evidence:
`.workflow/newerdb-v0-2/results/p0a-rwlock-runtime-diagnostic-4c8g-r38.md`.

r39 repeated the same per-database runtime `RwLock` plus
`GROUP_COMMIT_DELAY=Duration::ZERO` candidate for variance confirmation. The
one-round diagnostic completed at `438.6632081838687` TPS / `205232us` p95,
passing both single-round comparison thresholds by a 208us p95 margin. This
is not formal evidence and the candidate remains unadmitted; its comparison
with r38 is observational and does not establish causality or regression.
R39 had 106 valid native 26-column samples, peak node RSS `3967704 KiB`,
minimum available memory `9787712 KiB`, and clear error/OOM/cleanup evidence.
Evidence:
`.workflow/newerdb-v0-2/results/p0a-rwlock-runtime-diagnostic-4c8g-r39.md`.

r40 tested a temporary `commit_transactions_at` lease-precheck reduction from
`validate_lease` to `prepare_commit_lease`, while retaining the authoritative
publish-time `assert_etag` before head CAS. The one-round diagnostic completed
at `328.30786944835893` TPS / `551047us` p95 (`1388952us` update p95), missing
both diagnostic thresholds. Static/regression checks, native 26-column
sampling, zero-error/resource/OOM/cleanup evidence all passed, but the
candidate was `NOT_ACCEPTED / PERFORMANCE_FAILED` and was reverted. R40's
comparison with r39 is observational and does not establish causality;
formal requalification remains blocked. Evidence:
`.workflow/newerdb-v0-2/results/p0a-lease-precheck-diagnostic-4c8g-r40.md`.

On 2026-08-29 the user explicitly authorized committing and publishing v0.2;
the GitHub `v0.2.0` prerelease and versioned GHCR artifact are now published.
This did not convert failed or missing acceptance evidence into a pass, and it
does not authorize production-readiness claims or a `latest` container tag.
The next work is P0-A remediation and focused validation, not an immediate
formal rerun. The P0-B r2 PASS is scope-limited and does not authorize stable
release admission; r3 remains historical setup-failure evidence, while r4
closes the published-image P0-B functional recovery gate.

## Release contract

The only performance claim permitted by this workflow is for arm64 in Docker
or an equivalent cgroup with the NewerDB daemon set to exactly `4 CPU` and
`8 GiB`, one active NewerDB, and MinIO as the durable object store. The
measured workload is a 10M-row single-table point read/write workload. The
formal gate is 256 connections, 64 active workers, three 600-second rounds,
median p95 `<=205.44 ms`, median TPS `>=380.483`, per-round variation `<=15%`,
zero unrecovered/protocol errors, the 256/257 connection boundary, reconnect,
and cleanup. The Kubernetes Guaranteed Pod requirement is separate and
applies only to deployment and same-Pod PID1 `SIGKILL` recovery.

Kubernetes recovery is a PID1 `SIGKILL` of the NewerDB container followed by a
kubelet restart of that container in the same Pod. SQL read/write must recover
within `60s`, and data must validate before and after the restart. Functional
artifacts must cover arm64 and amd64; amd64 has no performance promise.

## P0 hardening order

1. **P0-A — formal 4C8G latency and first-round stability — formal blocked;
   latest r39 non-formal comparison PASS.** The single-authoritative-lease-assertion
   r28 diagnostic measured `35.242141` TPS and `3230603us` p95; that candidate
   was reverted. r29 reproduced the cold-start tail. r30 completed its inner
   instrumentation workload and produced phase counters, but its harness
   finalization and native sampler failed after the workload, so it is
   incomplete `NOT_ACCEPTED` evidence. r31 fixed those defects and completed
   10M/256/64/1x120 with `395.5794648939194` TPS and `217610us` p95: TPS met
   `380.483`, while p95 exceeded `205440us`. Its phase deltas were stat
   `+6943 / 3.871022s`, GET `+5070 / 10.740483s`, immutable PUT
   `+2972 / 7.750102s`, head CAS `+2514 / 9.228930s`, and durable publish
   `+2500 / 17.401642s`; native sampling had 106 valid 26-column data rows,
   peak node RSS `3739976 KiB`, and minimum available memory `9967648 KiB`.
   These counters support remote I/O as contributor evidence but do not prove
   causality. r32 tested the touched-key restore-pruning candidate with
   complete evidence: 105 valid 26-column samples, peak node RSS `3795576 KiB`,
   minimum available memory `9975628 KiB`, and zero errors/OOM/cleanup
   findings. The candidate remained `NOT_ACCEPTED / PERFORMANCE_FAILED` at
   `310.703830819335` TPS and `929535us` p95; its comparison with r31 does not
   establish causality. r33 then tested a checkpoint-row eviction fast path
   with complete evidence: 105 valid 26-column samples, peak node RSS
   `3726416 KiB`, minimum available memory `10085220 KiB`, zero errors/OOM,
   and clean resource teardown. It remained `NOT_ACCEPTED / PERFORMANCE_FAILED`
   at `321.1363902442965` TPS and `1022994us` p95. The r31-r33 comparisons do
   not establish causality. r34 then tested the manifest single-key lookup
   fast path while retaining multi-key helper de-duplication and sorting. It
   completed cleanly at `445.6816417984462` TPS and `244035us` p95: TPS passed
   `380.483`, but p95 exceeded `205440us`, so r34 is
   `NOT_ACCEPTED / PERFORMANCE_FAILED`. r35 then tested the primary-key
   checkpoint-sequence fast path: it completed cleanly at
   `422.2594483883738` TPS and `247007us` p95, with TPS passing but p95
   failing the diagnostic thresholds. It had `102` valid 26-column samples,
   peak node RSS `3921100 KiB`, minimum available memory `9825620 KiB`, and
   zero errors/OOM/cleanup findings. The r31-r35 comparisons are observational
   and do not establish causality or regression. r36 then tested the
   `GROUP_COMMIT_DELAY` reduction from `2ms` to `1ms` and completed cleanly at
   `485.16352555336874` TPS and `249110us` p95: TPS passed `380.483`, but p95
   exceeded `205440us`, so it is `NOT_ACCEPTED / PERFORMANCE_FAILED`. R36 had
   `108` valid 26-column samples, peak node RSS `3859880 KiB`, minimum
   available memory `9878628 KiB`, and zero errors/OOM/cleanup findings. Its
   comparison with r35 is observational and does not establish causality or
   regression. r37 then tested the same delay from `1ms` to
   `Duration::ZERO` and completed cleanly at `482.8981284195297` TPS and
   `238123us` p95: TPS passed `380.483`, but p95 exceeded `205440us`, so it is
   `NOT_ACCEPTED / PERFORMANCE_FAILED`. R37 had `106` valid 26-column samples,
   peak node RSS `3859100 KiB`, minimum available memory `9898416 KiB`, and
   zero errors/OOM/cleanup findings. Its phase deltas were stat
   `+8327 / 3.727731s`, GET `+5539 / 12.024990s`, immutable PUT
   `+3599 / 10.276986s`, head CAS `+3115 / 12.590510s`, and durable publish
   `+3101 / 22.115170s`. Its comparison with r36 is observational and does
   not establish causality or regression. r38 then tested the per-database
   runtime `RwLock` candidate while retaining zero-delay group commit and
   completed cleanly at `523.3632490161314` TPS and `208471us` p95: TPS passed
   `380.483`, but p95 exceeded `205440us`, so it is
   `NOT_ACCEPTED / PERFORMANCE_FAILED`. R38 had 107 valid 26-column samples,
   peak node RSS `3875740 KiB`, minimum available memory `9916084 KiB`, and
   zero errors/OOM/cleanup findings. Its comparison with r37 is observational
   and does not establish causality or regression. R39 repeated the same
   candidate for variance confirmation and completed cleanly at
   `438.6632081838687` TPS and `205232us` p95, passing both single-round
   comparison thresholds by a 208us p95 margin. R39 is non-formal evidence
   only; the candidate remains unadmitted and formal requalification remains
   blocked. Its comparison with r38 is observational and does not establish
  causality or regression. R40 then tested the lease-precheck reduction from
  `validate_lease` to `prepare_commit_lease` while retaining the authoritative
  publish-time ETag assertion and completed cleanly at `328.30786944835893`
  TPS / `551047us` p95 (`1388952us` update p95). It missed both diagnostic
  thresholds and was `NOT_ACCEPTED / PERFORMANCE_FAILED`; the candidate was
  reverted. R40's comparison with r39 is observational and does not establish
  causality or regression. The r29-r40 evidence is recorded in
   `.workflow/newerdb-v0-2/results/p0a-baseline-diagnostic-4c8g-r29.md`,
   `.workflow/newerdb-v0-2/results/p0a-phase-metrics-diagnostic-4c8g-r30.md`,
   and `.workflow/newerdb-v0-2/results/p0a-phase-metrics-diagnostic-4c8g-r31.md`,
   plus `.workflow/newerdb-v0-2/results/p0a-cold-restore-cache-diagnostic-4c8g-r32.md`,
   `.workflow/newerdb-v0-2/results/p0a-eviction-fastpath-diagnostic-4c8g-r33.md`,
   `.workflow/newerdb-v0-2/results/p0a-manifest-single-key-diagnostic-4c8g-r34.md`,
   `.workflow/newerdb-v0-2/results/p0a-primary-sequence-fastpath-diagnostic-4c8g-r35.md`,
   and `.workflow/newerdb-v0-2/results/p0a-group-commit-delay-diagnostic-4c8g-r36.md`,
   plus `.workflow/newerdb-v0-2/results/p0a-group-commit-delay-zero-diagnostic-4c8g-r37.md`
   `.workflow/newerdb-v0-2/results/p0a-rwlock-runtime-diagnostic-4c8g-r38.md`,
   `.workflow/newerdb-v0-2/results/p0a-rwlock-runtime-diagnostic-4c8g-r39.md`,
   and `.workflow/newerdb-v0-2/results/p0a-lease-precheck-diagnostic-4c8g-r40.md`.
   P0-A has not passed its focused diagnostic exit, so formal requalification
   remains blocked; the next action is a new focused candidate and diagnosis,
   not a direct formal rerun.
2. **P0-B — Guaranteed 4C8G same-Pod recovery — mechanism PASS (r2); r3 setup
   failure; published artifact PASS (r4).** Runtime PID1
   `SIGKILL` recovered the same Pod UID with a changed container ID,
   `restartCount` `0→3`, Ready state, and durable SQL marker recovery in
   `37s`; the Pod was Guaranteed at `4 CPU/8 GiB` and cleanup passed. This r2
   result used the local nonrelease stage image. The r3 attempt verified the
   exact published arm64 manifest/config digests and passed bucket/admin-init,
   but its 4C8G Deployment apply failed before a NewerDB Pod was created or
   Ready; no recovery verdict exists for r3. The r4 attempt used that exact
   published image, reached the corrected 4C8G Deployment, and passed one
   runtime PID1 `SIGKILL`, same Pod UID recovery, changed container ID/start
   time, restart count `0→1`, Ready state, durable SQL marker read/update in
   `36s`, and cleanup. The stale port-forward repair remains in
   `scripts/acceptance/kubernetes-restart.sh`.
3. **Requalification.** Only after the P0-A exit is reviewable may WP-004
   schedule the exact `10M/256/64/3x600` formal gate. A formal run started
   before that exit is invalid workflow sequencing, even though P0-B passed.

The `1 TiB` scenario is deliberately excluded and is not a P0 exit criterion
or a v0.2 blocker.

## Ordered handoffs

1. **WP-001 — implementation integration.** Integrate the existing H-014
   checkpoint selective-clone changes and retain the CPU/memory competition
   guard. Preserve SQL, MVCC, WAL, fencing, cancellation, connection, and
   cleanup semantics. No performance claim is made at this stage.
2. **WP-002 — Kubernetes contract.** Produce the arm64 deployment shape with
   a Guaranteed `4 CPU/8 GiB` Pod, single-active behavior, MinIO durability,
   probes, and same-Pod kubelet restart semantics. This Kubernetes resource
   contract is separate from the Docker/equivalent-cgroup formal performance
   environment. The r2 same-Pod recovery proof passed as mechanism evidence;
   the r3 published-artifact setup failure is historical; r4 is the
   authoritative published-artifact recovery result.
3. **WP-004 — verification.** Record the arm64 formal, Kubernetes recovery,
   and arm64+amd64 functional outcomes. The r2 recovery result is a
   mechanism-only PASS, r3 is historical setup-failed evidence, and r4 is the
   authoritative published-artifact PASS; P0-A must close before any new
   formal requalification is scheduled.
4. **WP-003 — release and publication.** The user-authorized v0.2.0 GitHub
   prerelease and versioned GHCR artifact are published with unmet gates
   disclosed. It must not be described as release admission or production
   ready.
5. **P0-A/P0-B — hardening.** P0-A r28 remains a failed diagnostic; r30 is
   incomplete instrumentation evidence because of post-workload harness and
   sampler finalization defects; r31 misses the p95 gate, r32/r33 miss both
   diagnostic performance thresholds, and r34/r35/r36/r37 miss p95 despite meeting
   the TPS comparison threshold, so all remain `NOT_ACCEPTED /
   PERFORMANCE_FAILED`. R38 also met the TPS comparison threshold but missed
   p95 at `208471us`, so it remains `NOT_ACCEPTED / PERFORMANCE_FAILED`.
   r36's complete evidence includes `108` valid
   26-column samples, peak node RSS `3859880 KiB`, and minimum available memory
   `9878628 KiB`; its comparison with r35 is observational, without causal or
   regression attribution. R37's complete evidence includes `106` valid
   26-column samples, peak node RSS `3859100 KiB`, and minimum available memory
   `9898416 KiB`; its comparison with r36 is observational, without causal or
   regression attribution. R38's complete evidence includes `107` valid
   26-column samples, peak node RSS `3875740 KiB`, and minimum available
   memory `9916084 KiB`; its comparison with r37 is observational, without
   causal or regression attribution. R39's complete evidence includes `106`
   valid 26-column samples, peak node RSS `3967704 KiB`, and minimum available
   memory `9787712 KiB`; it passed the single-round TPS/p95 comparison only and
   remains unadmitted, with its comparison to r38 observational and without
   causal or regression attribution. The next action is a variance review or
   new focused behavior candidate
   for cold block restore/cache or commit-queue waits, followed by one
   non-formal candidate validation. P0-B r2 is a
   completed mechanism PASS, r3 is historical
   `NOT_ACCEPTED / ENVIRONMENT_SETUP_FAILED` setup evidence, and r4 is the
   authoritative published-image recovery PASS. Do not start the formal rerun
   before the P0-A exit.

## Branching rules

- The current `15.66 GiB` OrbStack capacity is sufficient for the exact
  `4 CPU/8 GiB` contract, so no resize approval or smaller substitute is
  required. Keep stable admission blocked while P0-A is failed and until the
  exact 4C8G arm64 formal gates pass; the published prerelease remains a
  preview even though P0-B passed.
- If H-014 correctness integration fails, stop before release packaging and
  record the failing semantic boundary. H-014's contaminated formal attempts
  cannot be promoted to v0.2 performance evidence.
- If any formal threshold, error, connection, reconnect, cleanup, or round
  variation check fails, stable release admission remains blocked. Missing
  data is not a pass. The published v0.2.0 prerelease may disclose this state,
  but it does not authorize another formal rerun before the P0-A exit.
- r31, r32, r33, r34, r35, r36, r37, r38, and r39 are complete execution evidence, not formal evidence:
  r31 met the TPS comparison threshold but missed p95, r32 and r33 missed both
  diagnostic thresholds, and r34/r35/r36/r37/r38 met the TPS comparison
  threshold but missed p95. R39 passed both single-round comparison thresholds
  but does not satisfy the formal three-round gate or stable admission. r30
  remains incomplete due to evidence-collection defects.
  None of
  these results permits formal requalification.
- If PID1 restart is not performed by kubelet in the same Pod, or SQL/data
  validation exceeds 60 seconds, the recovery gate fails. Pod deletion and
  node-failure behavior are outside this release contract.
- The exact published arm64 image reached the 4C8G Deployment Ready state and
  passed the r4 recovery contract; this closes the published-artifact P0-B
  functional gate. The r2 stage-image result remains mechanism-only and the r3
  setup failure remains historical evidence.
- If either arm64 or amd64 functional coverage fails, no dual-architecture
  functional release is allowed. Missing amd64 performance data is expected
  and must not be described as a regression or a guarantee.
- Only when every required gate is `PASS` may WP-003 promote beyond prerelease
  or publish a `latest` container tag.

## H-014 integration record

The source workflow `.workflow/newerdb-tail-latency-h014` is currently
`BLOCKED`. Its checkpoint selective-clone regression and focused/full
`newerdb-engine` checks passed in OrbStack. The clean v0.2 formal r3-r5
executions completed but were not accepted for performance. P0-A r28 is
`NOT_ACCEPTED / PERFORMANCE_FAILED` (`35.242141` TPS, `3230603us` p95), and its
single-lease-assert candidate code was reverted. The H-014 optimization and
capacity claims remain false until the clean v0.2 arm64 formal gate passes.

The acceptance competition sentinel rejects a non-task container using
`>=1 GiB` memory or `>=100%` CPU. Its fast preflight named both a large-memory
GraphDB writer and high-CPU low-memory competitors before build, with no
NewerDB resource leak. This guard is an environment safety check, not a
performance result.

## Evidence and integration policy

Each packet owns only its named files and evidence. Agents must preserve
concurrent changes and use repository-relative paths. Integrate only results
that identify architecture, resource requests/limits, dataset, connection
mix, round timing, errors, recovery timeline, image/artifact digest, and
cleanup state. Credentials and secrets remain injected at runtime and never
enter these documents.

The results schema in `results/README.md` distinguishes `NOT_STARTED`,
`BLOCKED`, `INCONCLUSIVE`, `NOT_ACCEPTED`, and `PASS`. A formal run that does
not complete all rounds is not a performance pass. The P0-B r2 runtime result
is recorded in `.workflow/newerdb-v0-2/results/kubernetes-recovery-4c8g-r2.md`;
it is mechanism-only evidence and not a release authorization. The published-
image r3 setup failure is recorded in
`.workflow/newerdb-v0-2/results/kubernetes-recovery-release-arm64-4c8g-r3.md`.
The authoritative published-image r4 recovery result is recorded in
`.workflow/newerdb-v0-2/results/kubernetes-recovery-release-arm64-4c8g-r4.md`.
A successful build or P0-B functional pass alone is not a release authorization.

## Scope exclusions

Do not silently expand this workflow to 1 TiB, TPC-C or general transactions,
AWS S3, Pod deletion, node failure, multi-node HA, automatic leader election,
local persistence, or amd64 performance. These exclusions are deliberate and
must be repeated in release notes and result summaries.

## Verification of this workflow packet

This documentation pass is complete only after `jq empty state.json` and
`git diff --check` succeed. It does not run the formal workload or Kubernetes
tests; P0-A and the later formal gates remain runtime work owned by the
verification packets. The P0-B r2 runtime evidence is recorded as a
mechanism-only PASS, r3 is historical setup-failure evidence, and r4 is the
authoritative published-image recovery PASS, without changing the
release-admission boundary.
