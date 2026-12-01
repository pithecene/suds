---
plan: linux-filesystem-lab
---
# Linux Filesystem Lab

Real Linux filesystems qualify the providers of
[reconciled-measurement](reconciled-measurement.md), apart from its stack.
The tasks follow the owner's engineering handoff "Reconciled storage
measurement" of 30 November 2026, and its ticket names appear in
parentheses. Each pull request keeps its checkpoint record as that plan's
Evidence section states, under `records/evidence/linux-filesystem-lab/`.

## Gate

The read-only part of **linux-lab** starts now. As in
[reconciled-measurement](reconciled-measurement.md), each task merges before
the next one starts, so **linux-lab** can supply qualification's evidence
while the quota audit continues. The laboratory's provisioning waits for
the owner's approval of a privileged disposable laboratory, and no job
formats or mounts a production device.

## Laboratory Matrix

| Filesystem | Minimum fixture |
| :--- | :--- |
| ext4 | Hard links across units, sparse and preallocated files, renames, nested writes, and bind mounts, with project quotas only where a person configured them |
| XFS with `reflink=1` | Verified reflink creation, deletion of a shared extent, partial copy-on-write divergence, extent pagination, and project quota coverage with its counters' semantics |
| Btrfs | Reflinks within and across subvolumes, snapshots that retain storage, a qgroup hierarchy with an inconsistent or rescanning state, and the filesystem's namespace beside each subvolume's |

Each job runs a fixed seeded fixture with independently calculated
expectations where possible, and compares quiescent scans. It records the
kernel, the filesystem's features, each provider's status, the raw counter
samples, the budgets, and the cleanup's outcome. No test that a capability
gates passes without an explicit skip record.

## Tasks

- [ ] **linux-lab**: Linux filesystem laboratory (L01)
  - Outcome: Portable tests run unprivileged on Linux, and a laboratory runs real ext4, XFS with reflinks, and Btrfs jobs from a reproducible runbook.
  - Scope: Existing CI and a disposable runner or virtual machine. Each job probes its capability and reports the filesystem, the kernel, its flags, and each skip's reason. Jobs use bounded disposable images in an isolated namespace or virtual machine and clean up on error. The read-only baseline needs no provisioning.
  - Acceptance: Jobs cover hard links, sparse files, reflinks, nested subvolumes, bind mounts, churn, permission errors, and quota telemetry, and no capability-gated test passes without an explicit skip record.
  - Rationale: Linux providers differ from APFS, and only a real filesystem shows a provider's behavior.
- [ ] **native-quotas**: Audit of native quota accounting (L02)
  - After: linux-lab
  - Outcome: A decision memo compares Btrfs qgroups and the project quotas of XFS and ext4 with traversal on quiet data.
  - Scope: Read-only capabilities. Suds' `quota.rs` reads Btrfs qgroups alone, and Suds cannot see a project quota of XFS or ext4. The laboratory's runbook reads those counters with each filesystem's own tools, and a reader in Suds needs a separate task with the owner's approval. The audit covers qgroup consistency, scope coverage, the differences between native metrics, and unsupported kernels. It provisions nothing, enables no quota, and adds no admission path. The core replacement waits on none of it.
  - Acceptance: Real isolated quota fixtures document where native counters and traversal differ and what each costs, as measured. Activating a native provider needs the owner's separate approval.
  - Rationale: A native counter's semantics differ from traversal's, and the audit measures whether it costs less.
