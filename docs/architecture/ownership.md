# Ownership notes

Decisions about which component owns which invariant, recorded where
the state-owner map would otherwise be ambiguous. Newest first.

## Workspace bridge ordering (F1, 2026-12-07)

`WorkspaceBridge::acknowledge` orders snapshots by public revision
only. The in-process host cannot restart under a live window — the
window's supervisor is created once per window, and a host restart
with a smaller revision therefore means a new process, a new window
and a fresh bridge — so phase doc 3.4.5's "compare host generation
first, then Lotus revision" has nothing to compare. The generation
parameter production passed was the public revision itself, which
made the generation-first branch dead in practice while its tests
claimed otherwise.

Rules now enforced by the bridge:

- a lower revision than the acknowledged one is `StaleRevision`;
- the same revision with a different layout is `StaleRevision` (a
  public revision is immutable);
- the identical snapshot again is `TelemetryOnly`;
- anything newer applies and clears pending proposals/gestures.

A future feature that replaces a window's controller in-process must
add a real generation carried in `Update`, together with a test,
before the bridge grows a generation comparison again.

Recorded in `docs/silvestris-0.2.1/evidence/errata.md` as well.
**Decision recorded by the F1 repair task; owner confirmation pending.**
