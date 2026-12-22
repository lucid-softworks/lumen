# CI compute and publication checks

## Baseline and estimate

On 22 December 2026, the last 50 runs of each publisher covered roughly
04:57–14:45 UTC. Durations below sum job seconds across runners, excluding
skipped jobs and jobs with no recorded steps. These are unweighted runner
minutes. They exclude time waiting for a runner and do not measure billing.

| Workflow | Observed runs | Measured minutes | Hourly model | Projected saving |
| --- | --- | ---: | ---: | ---: |
| Nightly | 8 successes, 3 failures, 38 cancellations, 1 unfinished | 347.3 | 197.3 | 150.1 (43%) |
| Pages | 18 successes, 32 cancellations | 33.1 | 9.0 | 24.1 (73%) |

The unfinished Nightly was excluded. All 38 cancelled Nightlies had no jobs.
The failed attempts used 85.0 minutes on runners with steps, and cancelled
Pages runs used 8.8. Counting every push as a full build would overstate
the benefit substantially.

The model groups completed push events by the next scheduled tick. Six
Nightly and five Pages buckets had pushes. It budgets the observed median
successful run (1,961.5 and 95 seconds respectively) per occupied bucket,
plus six seconds per check for eleven hourly checks each. It assumes no
extra retries, no scheduler delay, and no additional cache wins. One extra
Nightly retry at the median would cost 32.7 minutes. A quiet hour adds two
small checks. Do not extrapolate this burst to the monthly bill.

For comparison, these are medians of summed job seconds in up to four
recent successful first attempts per event. The PR JIT sample had three.
Individual job medians need not sum to the run median.

| Workflow | Seconds per run | Expected effect |
| --- | ---: | --- |
| JIT targets | 1,473 PR / 1,388.5 push | One sampled PR spent 59 s across four cache uploads that PRs now omit. Net change depends on restores. |
| Workspace tests | 137.5 | No change budgeted |
| Windows runtime | 95.5 | Up to one remaining run per superseded PR revision |
| Dependencies | 6 | Smaller checkout and cancellation, no fixed saving assumed |
| Scripts | 9.5 PR / 11 push | Smaller checkout and PR cancellation |
| PR title / LLM authorship | 3 / 2 | Only overlapping revisions save time |
| release-plz / Release | 25.5 push / 2,142.5 dispatch | No release suppressed, no cache benefit assumed |
| Retry PR checks / Rust dependency advisories | Unsampled | Unchanged |

In the four latest successful push Nightlies the median wait to first job
was 107 s. Intel Mac and Linux x64 build medians were 574.5 and 494.5 s.
In [one JIT run](https://github.com/lucid-softworks/lumen/actions/runs/51067430789)
the Intel archive finished at 13:25:01 UTC and shard 1 started at 13:39:38.
Queue improvements depend on hosted capacity. Keep measuring start delays
separately from execution.

## Publication invariants

- Nightly runs at minute 17 UTC. Before the five builds, check the live
  prerelease, metadata, tag SHA and all nine uploaded, nonempty assets with
  digests. Missing or staged assets force a retry. API errors fail the
  check. The existing publisher still verifies uploads, moves the tag with
  a lease and sets the full test262.fyi commit in `target_commitish`.
- Pages runs at minute 47. Only the latest successful deployment can
  justify skipping. A later failed, pending or missing status forces a
  retry. The top-level Git tree IDs cover nested sources, manifests,
  lockfiles, Cargo config, scripts, workflows, assets and new directories.
  Only docs, reports, CONTRIBUTING.md and SECURITY.md are excluded. Keep
  this exclusion list in sync if builds start reading those paths.
  Unrelated crate edits can conservatively rebuild WASM.
- A static-only edit reuses an exact cached bundle when available. Never
  cache the version stamp. Stamp each new deployment with the checkout SHA
  and UTC date. Both manual workflows force a build. Use main to publish.
  Their concurrency groups let active publishers finish.
- Keep release-plz on every main push. A tag must precede the next changelog
  calculation, and a tag created with the workflow token needs the explicit
  Release dispatch. Keep the existing serialization and app token boundary.

## Compilation and checks

[Sample Nightly](https://github.com/lucid-softworks/lumen/actions/runs/51064111623)
kache hits were 47/91 Linux x64, 20/33 Linux ARM, 13/26 on each Mac and
1/1 Windows. [Pages](https://github.com/lucid-softworks/lumen/actions/runs/51086023940)
hit 31/34 (29.6% by compile cost). The JIT sample hit 0/263. These are
cacheable compilations in individual runs, not a fleet average.

- Only successful main jobs save compiler snapshots. Other refs restore
  compatible entries under [GitHub cache scope rules](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching).
  PR snapshots of 0.76–1.05 GB each previously competed with main for space.
  The key scopes kache by OS, architecture, Rust and Cargo versions,
  manifests, Cargo config, profile, flags and build variant. Prefer the same
  lockfile and fall back within that scope. Kache checks individual compiler
  inputs. Use a distinct variant for new targets or feature selections.
  Release and Nightly share library compilations. Executable caching stays
  JIT-only. Preserve separate shell, embedded runtime and PGO builds.
- Workspace and Windows runtime have no automatic trusted main producer for
  their different test profiles and features. Adding PR uploads would pay
  for mostly isolated caches (70 non-skipped runs across 48 head branch
  names in each 100-run sample). Re-evaluate with persistent trusted storage.
  Keep both Windows test commands so integration test filters never exclude
  the TLS suite.
- JIT PRs test a synthetic merge ref. Neither a head SHA nor a matching tree
  proves the resulting main SHA ran the entire matrix under the same
  workflow. Squashes, rebases, merge commits, concurrent merges and direct
  pushes keep push validation. A single Cargo test invocation compiles and
  runs the suite. Keep Windows ARM native, Intel archive generation, native
  rerun fallback and three Intel shards.
- Keep the separate check names and retry workflow allowlist. Title and
  authorship use no checkout or permissions. Combining them would change
  status identities. They, dependency comparison and script tests are
  candidates for hosted Linux ARM64 evaluation. The two planned Macs cannot
  replace native Linux or Windows coverage. Keep untrusted jobs isolated
  from persistent release credentials and storage.

## Verification

Run `actionlint`, `node --test scripts/rerun-ci.test.mjs` and
`for t in scripts/*.test.sh; do bash "$t" || exit 1; done`. From a GitHub
checkout, these read-only probes should skip at a complete current
publication and request builds for changed inputs.

```sh
export GITHUB_SHA=$(git rev-parse HEAD) GITHUB_EVENT_NAME=schedule
python3 scripts/publish-nightly.py --check
python3 scripts/pages-build.py
```

After rollout compare two unchanged ticks and one changed tick. Confirm
skipped matrices and deployments, inspect the live version stamp, and check
that a failed publication retries at the next tick. Manual dispatch publishes
real artifacts. On two successive commits to one PR, confirm the older run
cancels while a second PR continues. Verify the platform matrix and compare
kache **hit rate by compile cost**, transfer times and eviction before
expanding caching.

For a fresh sample, list runs and fetch each run's jobs, including cancelled
runs. Use the attempt-specific endpoint for reruns. Inspect the post-cache
step in job logs for compiler hits.

```sh
gh api 'repos/{owner}/{repo}/actions/workflows/nightly.yml/runs?per_page=50' \
  --jq '.workflow_runs[] | [.id,.run_attempt,.event,.created_at,.conclusion]'
gh api "repos/{owner}/{repo}/actions/runs/$run_id/attempts/$attempt/jobs?per_page=100" \
  --jq '.jobs[] | [.name,.conclusion,.started_at,.completed_at,(.steps|length)]'
```
