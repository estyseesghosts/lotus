//! Debug command routing: classification, shared preconditions, and
//! the per-route handler leaves. `Supervisor::debug_inner` resolves
//! the handle, applies the scoped-target check for presentation and
//! build commands, then the shared precondition sequence, and
//! dispatches to exactly one handler leaf.

pub(super) mod build_operations;
pub(super) mod content_operations;
pub(super) mod debug_route;
pub(super) mod execution;
pub(super) mod fork_operation;
pub(super) mod host_presentation;
pub(super) mod lease_operations;
pub(super) mod source_operations;
pub(super) mod symbol_operations;

pub(super) use debug_route::DebugRoute;

pub(super) use debug_route::check_preconditions;
pub(super) use debug_route::check_scoped_target;
pub(super) use debug_route::classify;

pub(super) use debug_route::dispatch;
pub(super) use debug_route::Dispatch;
