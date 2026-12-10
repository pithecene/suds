---
plan: maintenance-operations
---
# Maintenance Operations

Two narrow repairs to how `suds maintain` reports a run and how its schedule
starts, apart from the accounting redesign of
[reconciled-measurement](reconciled-measurement.md). They land in the order
that this plan lists, and they follow the owner's engineering handoff "Reconciled storage
measurement" of 30 November 2026. Its ticket names appear in parentheses.
Each task keeps its checkpoint record outside the repository, as that plan's
Evidence section states.

## Gate

The task **ordered-reports** starts now. The task **launchd-enable** waits on
no decision, since it changes no pressure policy, and it follows
**ordered-reports** in the stack.

## Tasks

- [x] **ordered-reports**: Ordered reports with each partial run's reason (O01)
  - Outcome: An older run or a settings error before the lock never overwrites a newer report, and the report names the stop reason, the phase, the helper launches, and the budget's use.
  - Scope: `maintain-last.json` and the reasons that a run records. The task keeps an attempt's diagnostic apart from the latest committed run, under the maintenance lock or with a sequence number. It infers no cause for alternating partial runs.
  - Acceptance: Tests cover concurrent writers that complete in reverse order, a settings error, a cancelled run, and a failure to persist the report.
  - Rationale: `maintain-last.json` is the run-level diagnostic of a scheduled run, which prints only a summary, and #185 writes it outside the lock. The journal already records each refused removal, so the record must explain the traversal and the budget's stops.
  - PR: #187
- [ ] **launchd-enable**: Enablement of a disabled launchd agent (O02)
  - Outcome: The plan of `suds schedule --install` on macOS lists a `launchctl enable` step for the agent, and `suds schedule --install --apply` runs it before `launchctl bootstrap`.
  - Scope: The launchd plan alone. The preview runs no scheduler command, and repeated installation stays idempotent. On Linux the plan already runs `systemctl --user enable --now`, so the systemd plan keeps its steps.
  - Acceptance: Tests drive a mocked `launchctl` and show that the preview runs no command and that the applied plan runs the enable step before the bootstrap. The journal records the step.
  - Rationale: `launchctl bootstrap` refuses a disabled agent, and the installation plans no step that enables it, so only a person who runs `launchctl enable` restores the schedule.
  - PR: #201
- [ ] **runner-policy-adoption**: Suds' workflows under Bosun's runner policy
  - Outcome: Each workflow of Suds that runs Bosun states the runner policy that Bosun's task **runner-policy** defines, so a runner without Suds runs Bosun with Suds' enforcement disabled and the free-space floor still enforced.
  - Scope: The workflows under `.github/workflows` and the Bosun pin in `mise.toml`, which those workflows must match, and no code of Suds. Suds' own session carries the task, since it changes Suds' files. The task waits for a release of Bosun that carries **runner-policy**, which pithecene/bosun#1109 plans, and it follows that policy's own mechanism.
  - Acceptance: A run of each workflow shows Bosun reading the stated policy and enforcing `storage.min_free`, and a runner without the policy or Suds refuses governed work immediately, naming the missing policy.
  - Rationale: The owner directed an explicit policy for each runner, never the variable `CI`, since any process can set a variable.
  - PR: #239
