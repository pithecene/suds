# Ordered Reports Checkpoint

The task **ordered-reports** of
[maintenance-operations](../../plans/maintenance-operations.md) records each
maintenance run in the order of the maintenance lock and states why a run
ended short. Pull request #186 adds the plan, and no other pull request
depends on this one.

## Commits

- Base: c59c6d6, the merge of #185.
- Checked: 4f8fd7e, which holds every code change of the task.

## Scope

Suds-core records each run in `maintain-last.json` while the run holds the
lock. An attempt that fails before the lock writes only
`maintain-attempt.json`. The report gains `incomplete`, `budget`, and
`record_failure`, and the budget tracker notes the limit that first stopped
a run. The status of a run that ends with an incomplete reading becomes 1,
where the outcome alone had left it 0.

Non-goals: the change infers no cause for the alternating partial runs of
30 November 2026, changes no accounting, and changes no pressure policy.

## Invariants

- **I09 Errors**: each incomplete reason names one condition, a budget's stop keeps its own cause, and a failure to write a record joins the run's own failure and status.
- **I10 Bounded work**: the report states the entries, the time, and the helper launches against their limits, with the launches that the limit refused.

## Acceptance

| Criterion | Test |
| :--- | :--- |
| A run that returns last never replaces a later run's record | `crates/suds-core/tests/maintain.rs` `a_run_that_returns_last_never_replaces_the_record_of_a_later_run` |
| A settings error leaves the last run's record | `apps/cli/tests/maintain.rs` `a_failed_attempt_records_its_stage_apart_from_the_last_run` |
| An attempt that never holds the lock keeps the last run's record | `crates/suds-core/tests/maintain.rs` `an_attempt_that_never_holds_the_lock_keeps_the_last_run_record` |
| A failure under the lock records its stage alone | `apps/cli/tests/maintain.rs` `a_run_that_fails_under_the_lock_records_only_its_stage` |
| A cancelled run records its stop, its cause, and its phase | `crates/suds-core/tests/maintain.rs` `a_cancelled_run_records_its_stop_and_the_phase_that_saw_it` |
| A cancellation after finished work stops nothing | `crates/suds-core/tests/maintain.rs` `a_cancellation_after_an_observation_finished_stops_nothing` |
| The reasons and the status agree with the final reading | `an_invalidated_cursor_with_nothing_left_records_a_partial_run`, `a_complete_measurement_after_reclamation_supersedes_the_cursor_conditions` |
| A failure to persist the report keeps the result | `apps/cli/tests/maintain.rs` `an_unwritable_record_and_a_closed_stderr_leave_the_result_as_it_is` |

## Commands

Each command ran in the worktree of the task on 1 December 2026.

| Command | Exit status |
| :--- | :--- |
| `cargo test --locked -p suds-core --lib maintain::tests` | 0, with 2 tests passing |
| `cargo test --locked -p suds-core --lib helper::tests` | 0, with 2 tests passing |
| `cargo test --locked -p suds-core --test maintain --test bounded_helpers -p suds --test maintain` | 0, with 23, 20, and 6 tests passing |
| `task check`, through `bosun load admit` | 0, with 33 test binaries passing |
| `bosun check` | 0 |

## Environment

The checks ran on macOS 26.7.3, Darwin 25.6.0, with APFS. The Linux jobs of CI run the same
tests. No capability-gated test applies to this change.

## Cost

The base, c59c6d6, already wrote `maintain-last.json` after the lock, and the
change moves that write under the lock and adds fields. Release builds of both ran `suds maintain --observe` three times each. The
synthetic tree held three repositories with twelve 4096-byte objects apiece,
and an isolated home directory kept the state apart. The script lives outside the repository, and its results follow.

| Build | `maintain-last.json` | Peak resident memory | Wall time |
| :--- | :--- | :--- | :--- |
| c59c6d6 | 882 bytes | 8.40 to 8.44 MB | 0.05 to 0.31 s |
| This change | 1141 bytes | 8.39 to 8.44 MB | 0.10 to 0.44 s |

The record grows by 259 bytes. The load average stood between 9 and 15
during the runs, so the wall times support no comparison.

## Review

The first `codex review`, on df5f40e, reported one P1, eight P2, and two P3
findings, and 2355ec3 fixes each one. The second, on 6902a38, reported five P2
and two P3 findings, and f206f2f fixes each one. The third, on b7f5dec, reported three P2 findings
with one cause, the helper runner's stops that the tracker never saw, and one
P3 finding. d461a62 fixes them by giving the helpers the tracker. The fourth, on
20df9b0, reported five P2 findings on how the helpers note their stops and one
P3 finding. 1d263ba notes each stop at the check that acts on it. The fifth, on 9c31b35,
reported three P2 findings and one P3 finding. 2d05e0a fixes the stopped slot and
the startup signal of the cancellation test. The sixth, on c3e1333, asked for a
unit test of that guard, which 4f8fd7e adds. A seventh review covers that commit
and this record.

## Rollback

Reverting the commit restores the record that the command line writes after
the lock. A `maintain-attempt.json` that the change wrote stays in the state
directory, and no reader depends on it.

## Next

The task **launchd-enable** of the same plan.

## Unresolved

One `task check` ran beside a review and a baseline measurement. There the
test `an_unattended_run_removes_exactly_what_its_rules_name` kept a build
directory that it expects the run to remove, that of the checkout `changed`.
The run kept state and removed nothing extra. The test then passed three
times alone and in every other suite run. Its cause stays open, and a
verification helper that misses its time under heavy load would explain it.

Two findings of the fifth review need a fault-injection hook inside the
helper worker, so they wait for a follow-up change.

- "Exercise the worker's deadline path under controlled synchronization, issue cancellation after that check but before cleanup finishes, and assert that the tracker retains `Deadline`."
- "Exercise each stream with a dropped sender and assert both the reader failure and the absence of a recorded operation deadline."
