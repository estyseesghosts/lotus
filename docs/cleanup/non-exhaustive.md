# `#[non_exhaustive]` decision (I7)

No enum gets `#[non_exhaustive]`. Every enum that crosses a crate boundary in
this workspace is owned by the same team and consumed inside the same
workspace, so GSG §Apply `#[non_exhaustive]` to publicly-exposed enums's
exception applies: the set of users is small and the owner fixes the
resulting breakages in the same change (an LSC).

The protocol crate's wire enums are versioned through the protocol schema
(`docs/` and the generated schema), not through Rust attributes, so a Rust
`#[non_exhaustive]` would not describe the wire contract (`AGENTS.md` on
keeping FFI structs plain and versioned).
