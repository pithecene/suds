---
plan: maintenance-operations
---
# Maintenance Operations

Two narrow repairs to how `suds maintain` reports a run and how its schedule
starts, apart from the accounting redesign of
[reconciled-measurement](reconciled-measurement.md). They land in the order
that this plan lists, and they follow the owner's engineering handoff "Reconciled storage
measurement" of 30 November 2026. Its ticket names appear in parentheses.
Each pull request keeps its checkpoint record as that plan's Evidence section
states, under `records/evidence/maintenance-operations/`.

## Gate

The task **ordered-reports** starts now. The task **launchd-enable** waits on
no decision, since it changes no pressure policy, and it follows
**ordered-reports** in the stack.

## Tasks

- [ ] **ordered-reports**: Ordered reports with each partial run's reason (O01)
  - Outcome: An older run or a settings error before the lock never overwrites a newer report, and the report names the stop reason, the phase, the helper launches, and the budget's use.
  - Scope: `maintain-last.json` and the reasons that a run records. The task keeps an attempt's diagnostic apart from the latest committed run, under the maintenance lock or with a sequence number. It infers no cause for alternating partial runs.
  - Acceptance: Tests cover concurrent writers that complete in reverse order, a settings error, a cancelled run, and a failure to persist the report.
  - Rationale: `maintain-last.json` is the run-level diagnostic of a scheduled run, which prints only a summary, and #185 writes it outside the lock. The journal already records each refused removal, so the record must explain the traversal and the budget's stops.
- [ ] **launchd-enable**: Enablement of a disabled launchd agent (O02)
  - Outcome: The plan of `suds schedule --install` on macOS lists a `launchctl enable` step for the agent, and `suds schedule --install --apply` runs it before `launchctl bootstrap`.
  - Scope: The launchd plan alone. The preview runs no scheduler command, and repeated installation stays idempotent. On Linux the plan already runs `systemctl --user enable --now`, so the systemd plan keeps its steps.
  - Acceptance: Tests drive a mocked `launchctl` and show that the preview runs no command and that the applied plan runs the enable step before the bootstrap. The journal records the step.
  - Rationale: During the incident of 30 November 2026 launchd held the agent disabled, `launchctl bootstrap` refused it with error 5, and only a manual `launchctl enable` restored the schedule.
