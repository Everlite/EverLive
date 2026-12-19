# Architecture Decision Records (ADRs)

This directory records architectural and security-boundary decisions for EverLive that outlive a single pull request—interfaces, schemas, trust boundaries, and system-integration policies where changing course later requires coordinated migrations or ABI/version bumps.

## Lifecycle

- **Proposed:** Under discussion in a PR or issue; not yet binding.
- **Accepted:** Active decision governing the codebase.
- **Deprecated:** Scheduled for replacement under [`docs/DEPRECATION.md`](../DEPRECATION.md).
- **Superseded:** Replaced by a newer ADR (link to the replacement).

## Index

| ADR | Title | Status | Date |
|---|---|---|---|
| [0001](0001-framestore-abi.md) | Shared-Memory Frame Store ABI | Accepted | 2026-11-27 |
| [0002](0002-card-manifest-schema.md) | Declarative Card Manifest Schema & Codegen | Accepted | 2026-12-09 |
| [0003](0003-ipc-auth.md) | Local IPC & Cross-User Handoff Authentication | Accepted | 2026-11-27 |
| [0004](0004-memlock-policy.md) | DMA Memory Locking (`cap_ipc_lock` & Bounded Fallback) | Accepted | 2026-11-27 |
| [0005](0005-loopback-policy.md) | Optional `v4l2loopback` & Module-Free Virtual Camera Policy | Accepted | 2026-11-27 |

## Template for New ADRs

Create `docs/adr/NNNN-short-title.md` with the following sections:

```markdown
# ADR-NNNN: Short Title

- **Status:** Proposed | Accepted | Deprecated | Superseded
- **Date:** YYYY-MM-DD

## Context

What problem, constraint, or failure mode forced a decision?

## Decision

What was chosen, and what invariants must callers/maintainers preserve?

## Consequences

What trade-offs, compatibility rules, or follow-up obligations follow?
```
