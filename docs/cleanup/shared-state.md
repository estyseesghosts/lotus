# Shared state: Rc, Arc, RefCell, Cell and Mutex (I5)

Every shared field in the tree, with who shares it, whether the sharers run on
different threads, and why it stays. Generated from

```
cargo xtask structure --report --report shared-state
```

which prints one `REPORT-SHARED-STATE <file>:<line> <Owner>.<field>: <Kind> field`
line per field. At the time of writing the report had **257 rows**: **238 in
production code** and **19 in `crates/*/tests/`**. The summary counts production
only; the test-fixture rows are listed at the end because the report emits them
too. `File:line` is the report's position in the current tree. Measured
2026-12-09 on `cleanup/silvestris-0.2.1`.

## The GSG rule and the accepted reasons

GSG §Avoid `Rc` and `Arc`: "Prefer unique ownership and borrowing over Rc and
Arc for managing memory." The exception: use them when "the alternative
ownership and borrowing structure would be unreasonably complex to write,
understand, or maintain" - a judgment call made in review.

Every Reason below falls into one of three accepted categories:

- **cross-thread service** - the value is shared with another thread: the
  controller thread, the input thread, a worker or scan thread, a tokio task,
  the MCP server or the GDB listener. `Arc` is the ownership; a `Mutex` inside
  it is the synchronization.
- **framework API** - GPUI or Silvestris requires shared ownership: entity
  inputs are `'static`, `ViewProvider` cannot borrow the pane while rendering,
  file-panel state stores take `Rc<dyn PanelStateStore>`, callbacks take
  `Rc<dyn Fn>`, and image elements take `Arc<RenderImage>`. These run on the
  single GPUI UI thread.
- **'static paint closure** - a paint callback must be `'static`; it writes
  state that a handler on the same thread reads later.

A field with none of these would be removed. The review notes at the end list
the rows closest to that line.

## Summary

| Crate | Arc | Mutex | Rc | RefCell | Cell |
|---|---|---|---|---|---|
| debugger | 3 | 1 | - | - | - |
| desktop | 139 | 8 | 14 | 1 | 2 |
| gdb | 6 | 1 | - | - | - |
| input | 7 | - | - | - | - |
| mcp | 4 | - | - | - | - |
| session | 17 | 35 | - | - | - |
| **total** | 176 | 45 | 14 | 1 | 2 |

Production fields only; the 19 test-only rows are listed at the end.

Every `Mutex` field is cross-thread. All 14 `Rc` fields, the
1 `RefCell` and the 2 `Cell` fields are on the single GPUI UI thread.

## How to read a row

`Field` is `Owner.field`. `Threads` is **different** when the sharers run on
more than one thread (or tokio task) and **same** when they all run on the GPUI
UI thread. A row whose reason is one of the three categories above is kept.

## debugger

| Field | File:line | Kind | Shared by | Threads | Reason |
|---|---|---|---|---|---|
| `ElfImage.verify` | `crates/debugger/src/elf_image.rs:26` | Arc | nobody: moved from `ImageSections` into `ElfImage`, then into `Symbols`; never cloned | same (single owner) | no reason found: the `Arc` is never cloned, so a `Box<[u8]>` would do. Kept as is and flagged for removal review (I5 records, it does not change code) |
| `ImageSections.verify` | `crates/debugger/src/elf_image.rs:120` | Arc | nobody: moved from `ImageSections` into `ElfImage`, then into `Symbols`; never cloned | same (single owner) | no reason found: the `Arc` is never cloned, so a `Box<[u8]>` would do. Kept as is and flagged for removal review (I5 records, it does not change code) |
| `Symbols.context` | `crates/debugger/src/symbols.rs:25` | Mutex | every supervisor async task that resolves an address on the bound image | different | cross-thread service: `addr2line::Context` is not `Sync`, so the mutex makes it shareable |
| `Symbols.verify` | `crates/debugger/src/symbols.rs:39` | Arc | nobody: moved in from `ElfImage`; read through `verification_ranges`, never cloned | same (single owner) | no reason found: the `Arc` is never cloned, so a `Box<[u8]>` would do. Kept as is and flagged for removal review (I5 records, it does not change code) |

## desktop

| Field | File:line | Kind | Shared by | Threads | Reason |
|---|---|---|---|---|---|
| `AudioFocusFollower.host` | `crates/desktop/src/desktop_controller/audio_focus_follower.rs:15` | Arc | the audio-focus follower on the controller thread and the supervisor's async tasks | different | cross-thread service: the supervisor handle is used from the controller thread and from the runtime tasks it drives |
| `CommandExecutor.active_debug` | `crates/desktop/src/desktop_controller/command_executor.rs:63` | Arc | the controller thread's executor, the per-operation tasks it spawns, and the UI thread through `ControllerHandle` | different | cross-thread service: commands execute off the UI thread while the window reads the same `active_debug` handle |
| `CommandExecutor.debug_sequence` | `crates/desktop/src/desktop_controller/command_executor.rs:62` | Arc | the controller thread's executor, the per-operation tasks it spawns, and the UI thread through `ControllerHandle` | different | cross-thread service: commands execute off the UI thread while the window reads the same `debug_sequence` handle |
| `CommandExecutor.gdb` | `crates/desktop/src/desktop_controller/command_executor.rs:55` | Arc | the controller thread's executor, the per-operation tasks it spawns, and the UI thread through `ControllerHandle` | different | cross-thread service: commands execute off the UI thread while the window reads the same `gdb` handle |
| `CommandExecutor.host` | `crates/desktop/src/desktop_controller/command_executor.rs:54` | Arc | the controller thread's executor, the per-operation tasks it spawns, and the UI thread through `ControllerHandle` | different | cross-thread service: commands execute off the UI thread while the window reads the same `host` handle |
| `CommandExecutor.pending` | `crates/desktop/src/desktop_controller/command_executor.rs:60` | Arc | the controller thread's executor, the per-operation tasks it spawns, and the UI thread through `ControllerHandle` | different | cross-thread service: commands execute off the UI thread while the window reads the same `pending` handle |
| `CommandExecutor.preview_visible` | `crates/desktop/src/desktop_controller/command_executor.rs:58` | Arc | the controller thread's executor, the per-operation tasks it spawns, and the UI thread through `ControllerHandle` | different | cross-thread service: commands execute off the UI thread while the window reads the same `preview_visible` handle |
| `CommandExecutor.published` | `crates/desktop/src/desktop_controller/command_executor.rs:56` | Arc | the controller thread's executor, the per-operation tasks it spawns, and the UI thread through `ControllerHandle` | different | cross-thread service: commands execute off the UI thread while the window reads the same `published` handle |
| `CommandExecutor.result_generation` | `crates/desktop/src/desktop_controller/command_executor.rs:61` | Arc | the controller thread's executor, the per-operation tasks it spawns, and the UI thread through `ControllerHandle` | different | cross-thread service: commands execute off the UI thread while the window reads the same `result_generation` handle |
| `CommandExecutor.reveal` | `crates/desktop/src/desktop_controller/command_executor.rs:64` | Arc | the controller thread's executor, the per-operation tasks it spawns, and the UI thread through `ControllerHandle` | different | cross-thread service: commands execute off the UI thread while the window reads the same `reveal` handle |
| `ControllerHandle.host` | `crates/desktop/src/desktop_controller/controller_handle.rs:34` | Arc | the UI thread (window and controller handle) and the controller thread | different | cross-thread service: `host` is the window's handle to controller-thread state |
| `ControllerHandle.inspector` | `crates/desktop/src/desktop_controller/controller_handle.rs:27` | Arc | the UI thread (window and controller handle) and the controller thread | different | cross-thread service: `inspector` is the window's handle to controller-thread state |
| `ControllerHandle.latest` | `crates/desktop/src/desktop_controller/controller_handle.rs:25` | Arc | the UI thread (window and controller handle) and the controller thread | different | cross-thread service: `latest` is the window's handle to controller-thread state |
| `ControllerHandle.presence` | `crates/desktop/src/desktop_controller/controller_handle.rs:29` | Arc | the UI thread (window and controller handle) and the controller thread | different | cross-thread service: `presence` is the window's handle to controller-thread state |
| `ControllerHandle.preview_visible` | `crates/desktop/src/desktop_controller/controller_handle.rs:31` | Arc | the UI thread (window and controller handle) and the controller thread | different | cross-thread service: `preview_visible` is the window's handle to controller-thread state |
| `ControllerHandle.routing` | `crates/desktop/src/desktop_controller/controller_handle.rs:33` | Arc | the UI thread (window and controller handle) and the controller thread | different | cross-thread service: `routing` is the window's handle to controller-thread state |
| `ControllerHandle.shutdown_flag` | `crates/desktop/src/desktop_controller/controller_handle.rs:40` | Arc | the UI thread (window and controller handle) and the controller thread | different | cross-thread service: `shutdown_flag` is the window's handle to controller-thread state |
| `ControllerHandle.shutdown_rx` | `crates/desktop/src/desktop_controller/controller_handle.rs:41` | Arc | the UI thread (window and controller handle) and the controller thread | different | cross-thread service: `shutdown_rx` is the window's handle to controller-thread state |
| `ControllerHandle.ui` | `crates/desktop/src/desktop_controller/controller_handle.rs:30` | Arc | the UI thread (window and controller handle) and the controller thread | different | cross-thread service: `ui` is the window's handle to controller-thread state |
| `ControllerHandle.visible` | `crates/desktop/src/desktop_controller/controller_handle.rs:32` | Arc | the UI thread (window and controller handle) and the controller thread | different | cross-thread service: `visible` is the window's handle to controller-thread state |
| `DetachedController.latest` | `crates/desktop/src/desktop_controller/controller_handle.rs:234` | Arc | a detached controller (test/headless) and the controller thread | different | cross-thread service: the detached handle shares `latest` with the running controller |
| `DetachedController.receiver` | `crates/desktop/src/desktop_controller/controller_handle.rs:233` | Arc | a detached controller (test/headless) and the controller thread | different | cross-thread service: the detached handle shares `receiver` with the running controller |
| `DetachedController.routing` | `crates/desktop/src/desktop_controller/controller_handle.rs:236` | Arc | a detached controller (test/headless) and the controller thread | different | cross-thread service: the detached handle shares `routing` with the running controller |
| `Controllers.routing` | `crates/desktop/src/desktop_controller/controllers.rs:10` | Arc | the controller thread, the input thread and the UI | different | cross-thread service: `InputRouting` is shared across the threads |
| `Controllers.service` | `crates/desktop/src/desktop_controller/controllers.rs:9` | Arc | the controller thread and the input thread | different | cross-thread service: the input controller service is shared with the input thread |
| `DebugImage.pixels` | `crates/desktop/src/desktop_controller/debug_image.rs:12` | Arc | the controller thread that decodes the GPU image and the UI thread that draws it | different | cross-thread: `gpui::RenderImage` is a shareable image resource handed to the UI |
| `DebugRequest.action` | `crates/desktop/src/desktop_controller/debug_request.rs:20` | Arc | the UI thread that queues the request and the controller thread that executes it | different | cross-thread command payload: the request crosses the command queue and is published back |
| `DesktopController.gdb` | `crates/desktop/src/desktop_controller/desktop_controller.rs:61` | Arc | the UI thread's controller and the controller thread (plus the tasks it spawns) | different | cross-thread service: `gdb` is shared between the window and the running controller |
| `DesktopController.host` | `crates/desktop/src/desktop_controller/desktop_controller.rs:60` | Arc | the UI thread's controller and the controller thread (plus the tasks it spawns) | different | cross-thread service: `host` is shared between the window and the running controller |
| `DesktopController.inspector` | `crates/desktop/src/desktop_controller/desktop_controller.rs:49` | Arc | the UI thread's controller and the controller thread (plus the tasks it spawns) | different | cross-thread service: `inspector` is shared between the window and the running controller |
| `DesktopController.latest` | `crates/desktop/src/desktop_controller/desktop_controller.rs:45` | Arc | the UI thread's controller and the controller thread (plus the tasks it spawns) | different | cross-thread service: `latest` is shared between the window and the running controller |
| `DesktopController.presence` | `crates/desktop/src/desktop_controller/desktop_controller.rs:54` | Arc | the UI thread's controller and the controller thread (plus the tasks it spawns) | different | cross-thread service: `presence` is shared between the window and the running controller |
| `DesktopController.preview_visible` | `crates/desktop/src/desktop_controller/desktop_controller.rs:57` | Arc | the UI thread's controller and the controller thread (plus the tasks it spawns) | different | cross-thread service: `preview_visible` is shared between the window and the running controller |
| `DesktopController.routing` | `crates/desktop/src/desktop_controller/desktop_controller.rs:59` | Arc | the UI thread's controller and the controller thread (plus the tasks it spawns) | different | cross-thread service: `routing` is shared between the window and the running controller |
| `DesktopController.shutdown` | `crates/desktop/src/desktop_controller/desktop_controller.rs:63` | Arc | the UI thread's controller and the controller thread (plus the tasks it spawns) | different | cross-thread service: `shutdown` is shared between the window and the running controller |
| `DesktopController.shutdown_complete` | `crates/desktop/src/desktop_controller/desktop_controller.rs:71` | Arc | the UI thread's controller and the controller thread (plus the tasks it spawns) | different | cross-thread service: `shutdown_complete` is shared between the window and the running controller |
| `DesktopController.shutdown_report_rx` | `crates/desktop/src/desktop_controller/desktop_controller.rs:69` | Arc | the UI thread's controller and the controller thread (plus the tasks it spawns) | different | cross-thread service: `shutdown_report_rx` is shared between the window and the running controller |
| `DesktopController.ui` | `crates/desktop/src/desktop_controller/desktop_controller.rs:56` | Arc | the UI thread's controller and the controller thread (plus the tasks it spawns) | different | cross-thread service: `ui` is shared between the window and the running controller |
| `DesktopController.visible` | `crates/desktop/src/desktop_controller/desktop_controller.rs:58` | Arc | the UI thread's controller and the controller thread (plus the tasks it spawns) | different | cross-thread service: `visible` is shared between the window and the running controller |
| `InspectorKeys.last_view` | `crates/desktop/src/desktop_controller/inspector_poller.rs:50` | Arc | the inspector poller on the controller thread and the published `Update` read by the UI thread | different | cross-thread: the last decoded inspection is moved into the update the window reads |
| `InspectorPoller.active_debug` | `crates/desktop/src/desktop_controller/inspector_poller.rs:70` | Arc | the controller thread's poller, the poll task it spawns, and the UI thread's `ControllerHandle` | different | cross-thread service: the poller runs off the UI thread and shares `active_debug` with it |
| `InspectorPoller.generation` | `crates/desktop/src/desktop_controller/inspector_poller.rs:69` | Arc | the controller thread's poller, the poll task it spawns, and the UI thread's `ControllerHandle` | different | cross-thread service: the poller runs off the UI thread and shares `generation` with it |
| `InspectorPoller.host` | `crates/desktop/src/desktop_controller/inspector_poller.rs:63` | Arc | the controller thread's poller, the poll task it spawns, and the UI thread's `ControllerHandle` | different | cross-thread service: the poller runs off the UI thread and shares `host` with it |
| `InspectorPoller.inspector` | `crates/desktop/src/desktop_controller/inspector_poller.rs:71` | Arc | the controller thread's poller, the poll task it spawns, and the UI thread's `ControllerHandle` | different | cross-thread service: the poller runs off the UI thread and shares `inspector` with it |
| `InspectorPoller.preview_visible` | `crates/desktop/src/desktop_controller/inspector_poller.rs:66` | Arc | the controller thread's poller, the poll task it spawns, and the UI thread's `ControllerHandle` | different | cross-thread service: the poller runs off the UI thread and shares `preview_visible` with it |
| `InspectorPoller.published` | `crates/desktop/src/desktop_controller/inspector_poller.rs:64` | Arc | the controller thread's poller, the poll task it spawns, and the UI thread's `ControllerHandle` | different | cross-thread service: the poller runs off the UI thread and shares `published` with it |
| `Assembled.gdb` | `crates/desktop/src/desktop_controller/lifecycle.rs:314` | Arc | controller assembly on the UI thread and the controller thread started from it | different | cross-thread service: assembly hands `gdb` to the controller thread while the window keeps a handle |
| `Assembled.inspector` | `crates/desktop/src/desktop_controller/lifecycle.rs:302` | Arc | controller assembly on the UI thread and the controller thread started from it | different | cross-thread service: assembly hands `inspector` to the controller thread while the window keeps a handle |
| `Assembled.latest` | `crates/desktop/src/desktop_controller/lifecycle.rs:300` | Arc | controller assembly on the UI thread and the controller thread started from it | different | cross-thread service: assembly hands `latest` to the controller thread while the window keeps a handle |
| `Assembled.presence` | `crates/desktop/src/desktop_controller/lifecycle.rs:304` | Arc | controller assembly on the UI thread and the controller thread started from it | different | cross-thread service: assembly hands `presence` to the controller thread while the window keeps a handle |
| `Assembled.preview_visible` | `crates/desktop/src/desktop_controller/lifecycle.rs:306` | Arc | controller assembly on the UI thread and the controller thread started from it | different | cross-thread service: assembly hands `preview_visible` to the controller thread while the window keeps a handle |
| `Assembled.routing` | `crates/desktop/src/desktop_controller/lifecycle.rs:313` | Arc | controller assembly on the UI thread and the controller thread started from it | different | cross-thread service: assembly hands `routing` to the controller thread while the window keeps a handle |
| `Assembled.shutdown` | `crates/desktop/src/desktop_controller/lifecycle.rs:308` | Arc | controller assembly on the UI thread and the controller thread started from it | different | cross-thread service: assembly hands `shutdown` to the controller thread while the window keeps a handle |
| `Assembled.shutdown_complete` | `crates/desktop/src/desktop_controller/lifecycle.rs:309` | Arc | controller assembly on the UI thread and the controller thread started from it | different | cross-thread service: assembly hands `shutdown_complete` to the controller thread while the window keeps a handle |
| `Assembled.ui` | `crates/desktop/src/desktop_controller/lifecycle.rs:305` | Arc | controller assembly on the UI thread and the controller thread started from it | different | cross-thread service: assembly hands `ui` to the controller thread while the window keeps a handle |
| `Assembled.visible` | `crates/desktop/src/desktop_controller/lifecycle.rs:307` | Arc | controller assembly on the UI thread and the controller thread started from it | different | cross-thread service: assembly hands `visible` to the controller thread while the window keeps a handle |
| `InputStack.controllers` | `crates/desktop/src/desktop_controller/lifecycle.rs:143` | Arc | controller assembly on the UI thread and the controller thread | different | cross-thread service: the input stack is built during assembly and used by the controller thread |
| `InputStack.gdb` | `crates/desktop/src/desktop_controller/lifecycle.rs:144` | Arc | controller assembly on the UI thread and the controller thread | different | cross-thread service: the input stack is built during assembly and used by the controller thread |
| `InputStack.routing` | `crates/desktop/src/desktop_controller/lifecycle.rs:142` | Arc | controller assembly on the UI thread and the controller thread | different | cross-thread service: the input stack is built during assembly and used by the controller thread |
| `LoopShared.host` | `crates/desktop/src/desktop_controller/lifecycle.rs:163` | Arc | the four background loops on the controller thread and the window's `DesktopController` | different | cross-thread service: the loops and the window share `host` |
| `LoopShared.preview_visible` | `crates/desktop/src/desktop_controller/lifecycle.rs:166` | Arc | the four background loops on the controller thread and the window's `DesktopController` | different | cross-thread service: the loops and the window share `preview_visible` |
| `LoopShared.published` | `crates/desktop/src/desktop_controller/lifecycle.rs:164` | Arc | the four background loops on the controller thread and the window's `DesktopController` | different | cross-thread service: the loops and the window share `published` |
| `LoopShared.visible` | `crates/desktop/src/desktop_controller/lifecycle.rs:167` | Arc | the four background loops on the controller thread and the window's `DesktopController` | different | cross-thread service: the loops and the window share `visible` |
| `StartChannels.activation` | `crates/desktop/src/desktop_controller/lifecycle.rs:362` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.active_debug` | `crates/desktop/src/desktop_controller/lifecycle.rs:356` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.controllers` | `crates/desktop/src/desktop_controller/lifecycle.rs:342` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.debug_sequence` | `crates/desktop/src/desktop_controller/lifecycle.rs:352` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.gdb` | `crates/desktop/src/desktop_controller/lifecycle.rs:343` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.generation` | `crates/desktop/src/desktop_controller/lifecycle.rs:355` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.inspector` | `crates/desktop/src/desktop_controller/lifecycle.rs:333` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.latest` | `crates/desktop/src/desktop_controller/lifecycle.rs:332` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.pending` | `crates/desktop/src/desktop_controller/lifecycle.rs:351` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.presence` | `crates/desktop/src/desktop_controller/lifecycle.rs:337` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.preview_sequence` | `crates/desktop/src/desktop_controller/lifecycle.rs:357` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.preview_visible` | `crates/desktop/src/desktop_controller/lifecycle.rs:339` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.result_generation` | `crates/desktop/src/desktop_controller/lifecycle.rs:353` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.reveal` | `crates/desktop/src/desktop_controller/lifecycle.rs:354` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.routing` | `crates/desktop/src/desktop_controller/lifecycle.rs:341` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.shutdown` | `crates/desktop/src/desktop_controller/lifecycle.rs:336` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.shutdown_complete` | `crates/desktop/src/desktop_controller/lifecycle.rs:360` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.ui` | `crates/desktop/src/desktop_controller/lifecycle.rs:338` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartChannels.visible` | `crates/desktop/src/desktop_controller/lifecycle.rs:340` | Arc | controller assembly on the UI thread, the background loops, and the `Assembled` handles returned to the window | different | cross-thread service: the handles are created during assembly and split across the UI and controller threads |
| `StartedHost.host` | `crates/desktop/src/desktop_controller/lifecycle.rs:266` | Arc | the desktop/controller side and the supervisor's async tasks | different | cross-thread service: the host handle is used from both |
| `OperationSlots.in_flight` | `crates/desktop/src/desktop_controller/operation.rs:20` | Arc | every controller loop on the controller thread and the metrics snapshot the window reads | different | cross-thread service: the slots are locked by several loops and their metrics are published to the window |
| `OperationSlots.metrics` | `crates/desktop/src/desktop_controller/operation.rs:21` | Arc | every controller loop on the controller thread and the metrics snapshot the window reads | different | cross-thread service: the slots are locked by several loops and their metrics are published to the window |
| `PreviewScheduler.host` | `crates/desktop/src/desktop_controller/preview_scheduler.rs:33` | Arc | the controller thread's scheduler, the preview tasks it spawns, and the UI handle | different | cross-thread service: previews are scheduled off the UI thread and `host` is shared with it |
| `PreviewScheduler.preview_sequence` | `crates/desktop/src/desktop_controller/preview_scheduler.rs:37` | Arc | the controller thread's scheduler, the preview tasks it spawns, and the UI handle | different | cross-thread service: previews are scheduled off the UI thread and `preview_sequence` is shared with it |
| `PreviewScheduler.preview_visible` | `crates/desktop/src/desktop_controller/preview_scheduler.rs:34` | Arc | the controller thread's scheduler, the preview tasks it spawns, and the UI handle | different | cross-thread service: previews are scheduled off the UI thread and `preview_visible` is shared with it |
| `PreviewScheduler.published` | `crates/desktop/src/desktop_controller/preview_scheduler.rs:35` | Arc | the controller thread's scheduler, the preview tasks it spawns, and the UI handle | different | cross-thread service: previews are scheduled off the UI thread and `published` is shared with it |
| `PreviewScheduler.visible` | `crates/desktop/src/desktop_controller/preview_scheduler.rs:36` | Arc | the controller thread's scheduler, the preview tasks it spawns, and the UI handle | different | cross-thread service: previews are scheduled off the UI thread and `visible` is shared with it |
| `ShutdownState.complete` | `crates/desktop/src/desktop_controller/status_ticker.rs:44` | Arc | the status ticker on the controller thread and the `DesktopController`/window shutdown path | different | cross-thread service: shutdown state is written by the controller thread and observed by the window |
| `ShutdownState.flag` | `crates/desktop/src/desktop_controller/status_ticker.rs:41` | Arc | the status ticker on the controller thread and the `DesktopController`/window shutdown path | different | cross-thread service: shutdown state is written by the controller thread and observed by the window |
| `ShutdownState.report` | `crates/desktop/src/desktop_controller/status_ticker.rs:42` | Arc | the ticker's shutdown sequence and the window's `ShutdownReceiver` | different | cross-thread service: a oneshot sender under a `Mutex`, taken by the first shutdown caller |
| `StatusTicker.activation` | `crates/desktop/src/desktop_controller/status_ticker.rs:60` | Arc | the controller thread's ticker, the loops it drives, and the UI thread's `DesktopController` | different | cross-thread service: the ticker runs off the UI thread and `activation` is shared with it |
| `StatusTicker.active_debug` | `crates/desktop/src/desktop_controller/status_ticker.rs:57` | Arc | the controller thread's ticker, the loops it drives, and the UI thread's `DesktopController` | different | cross-thread service: the ticker runs off the UI thread and `active_debug` is shared with it |
| `StatusTicker.controllers` | `crates/desktop/src/desktop_controller/status_ticker.rs:55` | Arc | the controller thread's ticker, the loops it drives, and the UI thread's `DesktopController` | different | cross-thread service: the ticker runs off the UI thread and `controllers` is shared with it |
| `StatusTicker.gdb` | `crates/desktop/src/desktop_controller/status_ticker.rs:54` | Arc | the controller thread's ticker, the loops it drives, and the UI thread's `DesktopController` | different | cross-thread service: the ticker runs off the UI thread and `gdb` is shared with it |
| `StatusTicker.generation` | `crates/desktop/src/desktop_controller/status_ticker.rs:70` | Arc | the controller thread's ticker, the loops it drives, and the UI thread's `DesktopController` | different | cross-thread service: the ticker runs off the UI thread and `generation` is shared with it |
| `StatusTicker.pending` | `crates/desktop/src/desktop_controller/status_ticker.rs:62` | Arc | the controller thread's ticker, the loops it drives, and the UI thread's `DesktopController` | different | cross-thread service: the ticker runs off the UI thread and `pending` is shared with it |
| `StatusTicker.presence` | `crates/desktop/src/desktop_controller/status_ticker.rs:56` | Arc | the controller thread's ticker, the loops it drives, and the UI thread's `DesktopController` | different | cross-thread service: the ticker runs off the UI thread and `presence` is shared with it |
| `StatusTicker.preview_sequence` | `crates/desktop/src/desktop_controller/status_ticker.rs:72` | Arc | the controller thread's ticker, the loops it drives, and the UI thread's `DesktopController` | different | cross-thread service: the ticker runs off the UI thread and `preview_sequence` is shared with it |
| `StatusTicker.reveal` | `crates/desktop/src/desktop_controller/status_ticker.rs:66` | Arc | the controller thread's ticker, the loops it drives, and the UI thread's `DesktopController` | different | cross-thread service: the ticker runs off the UI thread and `reveal` is shared with it |
| `StatusTicker.ui` | `crates/desktop/src/desktop_controller/status_ticker.rs:73` | Arc | the controller thread's ticker, the loops it drives, and the UI thread's `DesktopController` | different | cross-thread service: the ticker runs off the UI thread and `ui` is shared with it |
| `RegisterSnapshot.registers` | `crates/desktop/src/desktop_controller/update.rs:85` | Arc | the controller thread that fills the snapshot and the UI thread that reads it from `Update` | different | cross-thread published data: registers are decoded off the UI thread |
| `Update.assets` | `crates/desktop/src/desktop_controller/update.rs:31` | Arc | the controller threads that publish `Update` and the UI thread that reads it under its `Mutex` | different | cross-thread: one published snapshot per poll; `assets` is an `Arc` so the window clones it without copying the payload |
| `Update.cards` | `crates/desktop/src/desktop_controller/update.rs:29` | Arc | the controller threads that publish `Update` and the UI thread that reads it under its `Mutex` | different | cross-thread: one published snapshot per poll; `cards` is an `Arc` so the window clones it without copying the payload |
| `Update.debug_requests` | `crates/desktop/src/desktop_controller/update.rs:59` | Arc | the controller threads that publish `Update` and the UI thread that reads it under its `Mutex` | different | cross-thread: one published snapshot per poll; `debug_requests` is an `Arc` so the window clones it without copying the payload |
| `Update.sessions` | `crates/desktop/src/desktop_controller/update.rs:27` | Arc | the controller threads that publish `Update` and the UI thread that reads it under its `Mutex` | different | cross-thread: one published snapshot per poll; `sessions` is an `Arc` so the window clones it without copying the payload |
| `InputRouting.devices` | `crates/desktop/src/input_routing.rs:160` | Mutex | the input thread's router and the UI/controller threads that read or update routing | different | cross-thread service: `devices` is locked routing state touched by the input thread and the window |
| `InputRouting.host` | `crates/desktop/src/input_routing.rs:158` | Arc | the input routing service and the supervisor's async tasks | different | cross-thread service: the routing service holds the host handle used by the input thread |
| `InputRouting.layouts` | `crates/desktop/src/input_routing.rs:163` | Mutex | the input thread's router and the UI/controller threads that read or update routing | different | cross-thread service: `layouts` is locked routing state touched by the input thread and the window |
| `InputRouting.metrics` | `crates/desktop/src/input_routing.rs:159` | Mutex | the input thread's router and the UI/controller threads that read or update routing | different | cross-thread service: `metrics` is locked routing state touched by the input thread and the window |
| `InputRouting.pointer_trace` | `crates/desktop/src/input_routing.rs:166` | Mutex | the input thread and the F3 order tests (`test-support` feature) | different | cross-thread service: a bounded test-support trace locked by the input thread and read by tests |
| `InputRouting.router` | `crates/desktop/src/input_routing.rs:157` | Mutex | the input thread's router and the UI/controller threads that read or update routing | different | cross-thread service: `router` is locked routing state touched by the input thread and the window |
| `Inspection.breakpoints` | `crates/desktop/src/inspection/decode.rs:65` | Arc | the controller thread that decodes the reply and the UI thread that reads the published `Inspection` | different | cross-thread published data: `breakpoints` is an `Arc` so the published snapshot is cloned cheaply |
| `Inspection.data` | `crates/desktop/src/inspection/decode.rs:47` | Arc | the controller thread that decodes the reply and the UI thread that reads the published `Inspection` | different | cross-thread published data: `data` is an `Arc` so the published snapshot is cloned cheaply |
| `Inspection.draws` | `crates/desktop/src/inspection/decode.rs:61` | Arc | the controller thread that decodes the reply and the UI thread that reads the published `Inspection` | different | cross-thread published data: `draws` is an `Arc` so the published snapshot is cloned cheaply |
| `Inspection.rows` | `crates/desktop/src/inspection/decode.rs:49` | Arc | the controller thread that decodes the reply and the UI thread that reads the published `Inspection` | different | cross-thread published data: `rows` is an `Arc` so the published snapshot is cloned cheaply |
| `InspectionSnapshot.view` | `crates/desktop/src/inspection/inspection_snapshot.rs:18` | Arc | the controller thread that builds the snapshot and the UI thread that reads it | different | cross-thread published data: the decoded `Inspection` is shared by `Arc` |
| `CommandPalette.assets` | `crates/desktop/src/inspector/command_palette.rs:131` | Arc | the command palette entity and its render | same | framework API: the asset list is a read-only snapshot held by the entity |
| `InspectorInput.assets` | `crates/desktop/src/inspector/inspector_pane/inspector_pane.rs:49` | Arc | the window and the inspector pane and its panels | same | framework API: GPUI entity input carries read-only `Arc` snapshots of sessions, history and assets |
| `InspectorInput.history` | `crates/desktop/src/inspector/inspector_pane/inspector_pane.rs:47` | Arc | the window and the inspector pane and its panels | same | framework API: GPUI entity input carries read-only `Arc` snapshots of sessions, history and assets |
| `InspectorInput.sessions` | `crates/desktop/src/inspector/inspector_pane/inspector_pane.rs:44` | Arc | the window and the inspector pane and its panels | same | framework API: GPUI entity input carries read-only `Arc` snapshots of sessions, history and assets |
| `InspectorPane.surface_image` | `crates/desktop/src/inspector/inspector_pane/inspector_pane.rs:205` | Arc | the inspector pane and GPUI's renderer | same | framework API: `gpui::RenderImage` is an image handle owned by the entity |
| `PanelInput.history` | `crates/desktop/src/inspector/panel_input.rs:68` | Arc | the inspector pane and each panel entity | same | framework API: GPUI entity input carries read-only `Arc` snapshots of sessions and history |
| `PanelInput.sessions` | `crates/desktop/src/inspector/panel_input.rs:66` | Arc | the inspector pane and each panel entity | same | framework API: GPUI entity input carries read-only `Arc` snapshots of sessions and history |
| `InvestigationWindow.host` | `crates/desktop/src/investigation_window.rs:79` | Arc | the investigation window on the UI thread and the supervisor's tasks | different | cross-thread service: the window holds the supervisor handle |
| `LotusApp.shutdown` | `crates/desktop/src/lotus_app.rs:16` | Rc | the app delegate and the window on the UI thread | same | framework API: GPUI's delegate needs `'static` shared state; `Rc<RefCell<_>>` keeps it single-threaded |
| `HostView.assets` | `crates/desktop/src/lotus_window/host_view.rs:16` | Arc | the window and the child panes it pushes the snapshot into | same | framework API: GPUI entities take `'static` inputs, so the read-only per-poll snapshot is shared as `Arc` rather than borrowed; it is rebuilt, never mutated |
| `HostView.cards` | `crates/desktop/src/lotus_window/host_view.rs:15` | Arc | the window and the child panes it pushes the snapshot into | same | framework API: GPUI entities take `'static` inputs, so the read-only per-poll snapshot is shared as `Arc` rather than borrowed; it is rebuilt, never mutated |
| `HostView.sessions` | `crates/desktop/src/lotus_window/host_view.rs:14` | Arc | the window and the child panes it pushes the snapshot into | same | framework API: GPUI entities take `'static` inputs, so the read-only per-poll snapshot is shared as `Arc` rather than borrowed; it is rebuilt, never mutated |
| `LotusWindow.host` | `crates/desktop/src/lotus_window/lotus_window.rs:114` | Arc | the window and its child panes | same | framework API: the per-poll `HostView` snapshot is shared with child entity inputs as `Arc` |
| `OpenContent.open_state` | `crates/desktop/src/lotus_window/open_content.rs:75` | Rc | the open file panel and its state store | same | framework API: the file panel takes `Rc<dyn PanelStateStore>` |
| `OpenContent.provider` | `crates/desktop/src/lotus_window/open_content.rs:74` | Rc | the open and trace file panels and the filesystem provider | same | framework API: the Silvestris file panel takes `Rc<StdFsProvider>` |
| `OpenContent.trace_state` | `crates/desktop/src/lotus_window/open_content.rs:76` | Rc | the trace file panel and its state store | same | framework API: the file panel takes `Rc<dyn PanelStateStore>` |
| `OpenPanelStates.state` | `crates/desktop/src/lotus_window/open_content.rs:29` | Rc | the open-content panel and its state store | same | framework API: the file panel takes `Rc<dyn PanelStateStore>` |
| `TracePanelStates.state` | `crates/desktop/src/lotus_window/open_content.rs:53` | Rc | the trace panel and its state store | same | framework API: the file panel takes `Rc<dyn PanelStateStore>` |
| `CommandInputs.sessions` | `crates/desktop/src/lotus_window/shared_commands/command_inputs.rs:45` | Arc | the window's command sync and the descriptors it builds | same | framework API: the per-sync input struct is passed to descriptors; the session list is a shared read-only snapshot |
| `NavigationInput.cards` | `crates/desktop/src/navigation_pane/navigation_pane.rs:38` | Arc | the window and the navigation pane entity | same | framework API: GPUI entity input carries a `'static` read-only session/card snapshot |
| `NavigationInput.sessions` | `crates/desktop/src/navigation_pane/navigation_pane.rs:37` | Arc | the window and the navigation pane entity | same | framework API: GPUI entity input carries a `'static` read-only session/card snapshot |
| `Presence.shared` | `crates/desktop/src/presence.rs:172` | Arc | the UI thread and the presence thread | different | cross-thread service: the presence worker owns the connection while the UI sets desired state |
| `Shared.desired` | `crates/desktop/src/presence.rs:165` | Mutex | the `Presence` handle on the UI thread and the presence thread | different | cross-thread service: the mutex/condvar pair passes desired and reported presence state between the threads |
| `Shared.status` | `crates/desktop/src/presence.rs:167` | Mutex | the `Presence` handle on the UI thread and the presence thread | different | cross-thread service: the mutex/condvar pair passes desired and reported presence state between the threads |
| `RecordTestWindow.host` | `crates/desktop/src/record_test_window.rs:144` | Arc | the recording window on the UI thread and the supervisor's tasks | different | cross-thread service: the window holds the supervisor handle |
| `ScreenSpike.images` | `crates/desktop/src/screen_spike.rs:13` | Arc | the screen-spike view and GPUI's renderer | same | framework API: GPUI image elements take `Arc<RenderImage>` frames |
| `AssetPanelStore.notify` | `crates/desktop/src/settings_window/assets.rs:314` | Rc | the asset panel and the settings window | same | framework API: the file panel takes `Rc` state and an `Rc<dyn Fn>` notify callback |
| `AssetPanelStore.state` | `crates/desktop/src/settings_window/assets.rs:315` | Rc | the asset panel and the settings window | same | framework API: the file panel takes `Rc` state and an `Rc<dyn Fn>` notify callback |
| `AssetsState.panel` | `crates/desktop/src/settings_window/assets.rs:44` | Rc | the assets panel, its callbacks and the settings window render | same | framework API: panel state and intent queues are `Rc<RefCell<_>>` because the callbacks are `'static` and cannot borrow the window |
| `Panel.routing` | `crates/desktop/src/settings_window/controllers.rs:26` | Arc | the settings window on the UI thread and the input thread | different | cross-thread service: input routing is shared with the input thread |
| `Intents.items` | `crates/desktop/src/settings_window/intents.rs:14` | Rc | a settings pane, the control callbacks that push intents, and the window that drains them | same | framework API: the callbacks are `'static`, so the intent queue and wake callback are `Rc`; the window drains the queue on the UI thread |
| `Intents.wake` | `crates/desktop/src/settings_window/intents.rs:15` | Rc | a settings pane, the control callbacks that push intents, and the window that drains them | same | framework API: the callbacks are `'static`, so the intent queue and wake callback are `Rc`; the window drains the queue on the UI thread |
| `SettingsWindow.host` | `crates/desktop/src/settings_window/settings_window.rs:124` | Arc | the settings window (UI thread), the controller thread and the supervisor's tasks | different | cross-thread service: the settings UI holds the supervisor handle |
| `RootInputs.routing` | `crates/desktop/src/settings_window/shared.rs:91` | Arc | the settings window on the UI thread and the input thread | different | cross-thread service: input routing is shared with the input thread |
| `Shutdown.phase` | `crates/desktop/src/shutdown.rs:69` | Arc | the UI thread's shutdown sequence and the controller thread's shutdown report | different | cross-thread service: the phase is advanced by both the window and the controller |
| `UiMetrics.rendered_workspace` | `crates/desktop/src/ui_metrics.rs:73` | Mutex | the UI render thread and the controller thread (frontend metrics) | different | cross-thread metrics: the UI writes the rendered-workspace snapshot and the controller reads it |
| `ConsoleData.images` | `crates/desktop/src/workspace_pane/console.rs:132` | Arc | the console entity and GPUI's renderer | same | framework API: GPUI image elements take `Arc<RenderImage>` frames |
| `ConsoleProvider.views` | `crates/desktop/src/workspace_pane/console.rs:228` | Rc | the console provider and the workspace pane | same | framework API: `ViewProvider` cannot borrow the pane while rendering |
| `ConsoleView.touch` | `crates/desktop/src/workspace_pane/console_view.rs:108` | Rc | the canvas paint callback and the touch/click handler | same | 'static paint closure: `canvas` takes a `'static` closure, which writes the drawn rect that the click listener reads; `TouchTransform` is `Copy`, so `Rc<Cell<_>>` |
| `ConsoleView.views` | `crates/desktop/src/workspace_pane/console_view.rs:110` | RefCell | the console view (weak back reference) and the workspace pane/provider that owns the map | same | framework API: `ViewProvider` cannot borrow the pane while rendering; the view holds only a `Weak`, so it does not keep the map alive |
| `ConsoleSet.views` | `crates/desktop/src/workspace_pane/workspace_pane.rs:79` | Rc | the workspace pane and its console views/providers | same | framework API: `ViewProvider` cannot borrow the pane while rendering |
| `GestureState.resolved_sent` | `crates/desktop/src/workspace_pane/workspace_pane.rs:97` | Cell | the workspace pane's render and gesture methods (one entity) | same | framework API: GPUI render takes `&self`, so render-time choices are cached in `Cell`; single-threaded UI state |
| `GestureState.split_held` | `crates/desktop/src/workspace_pane/workspace_pane.rs:93` | Cell | the workspace pane's render and gesture methods (one entity) | same | framework API: GPUI render takes `&self`, so render-time choices are cached in `Cell`; single-threaded UI state |
| `TileView.images` | `crates/desktop/src/workspace_pane/workspace_pane.rs:708` | Arc | the tile view and the console it presents | same | framework API: GPUI image elements take `Arc<RenderImage>` frames |
| `WorkspaceInput.sessions` | `crates/desktop/src/workspace_pane/workspace_pane.rs:31` | Arc | the window and the workspace pane entity | same | framework API: GPUI entity input carries a `'static` read-only session snapshot |

## gdb

| Field | File:line | Kind | Shared by | Threads | Reason |
|---|---|---|---|---|---|
| `Manager.host` | `crates/gdb/src/manager.rs:66` | Arc | the GDB manager in the desktop controller and the GDB listener/session tasks | different | cross-thread service: `host` is used from the controller and the listener tasks |
| `Manager.registry` | `crates/gdb/src/manager.rs:67` | Mutex | the GDB manager in the desktop controller and the GDB listener/session tasks | different | cross-thread service: `registry` is used from the controller and the listener tasks |
| `Registry.slots` | `crates/gdb/src/manager.rs:74` | Arc | the supervisor tasks and the desktop/MCP clients holding `SessionHandle`s | different | cross-thread service: handles are cloned out to session tasks |
| `Lifetime.binding` | `crates/gdb/src/server.rs:157` | Arc | a GDB session task and the server/manager it serves | different | cross-thread service: the session task shares `binding` with the server |
| `Lifetime.host` | `crates/gdb/src/server.rs:156` | Arc | a GDB session task and the server/manager it serves | different | cross-thread service: the session task shares `host` with the server |
| `Server.binding` | `crates/gdb/src/server.rs:28` | Arc | the GDB server handle, its accept task and the manager's lease check | different | cross-thread service: `binding` is shared between the server tasks and their callers |
| `Server.leased` | `crates/gdb/src/server.rs:27` | Arc | the GDB server handle, its accept task and the manager's lease check | different | cross-thread service: `leased` is shared between the server tasks and their callers |

## input

| Field | File:line | Kind | Shared by | Threads | Reason |
|---|---|---|---|---|---|
| `ControllerService.counters` | `crates/input/src/controller_service.rs:23` | Arc | the controller service, its input worker thread and the UI | different | cross-thread service: the service and worker share `counters` |
| `ControllerService.devices` | `crates/input/src/controller_service.rs:22` | Arc | the controller service, its input worker thread and the UI | different | cross-thread service: the service and worker share `devices` |
| `ControllerService.running` | `crates/input/src/controller_service.rs:24` | Arc | the controller service, its input worker thread and the UI | different | cross-thread service: the service and worker share `running` |
| `ControllerService.stop` | `crates/input/src/controller_service.rs:25` | Arc | the controller service, its input worker thread and the UI | different | cross-thread service: the service and worker share `stop` |
| `Router.mappings` | `crates/input/src/router/router.rs:253` | Arc | the router on the input thread and the UI thread reading or updating layouts | different | cross-thread service: mapping handles are cloned between the router and the UI |
| `Worker.counters` | `crates/input/src/worker.rs:21` | Arc | the input-thread worker and the controller service | different | cross-thread service: the worker shares `counters` with the service |
| `Worker.devices` | `crates/input/src/worker.rs:20` | Arc | the input-thread worker and the controller service | different | cross-thread service: the worker shares `devices` with the service |

## mcp

| Field | File:line | Kind | Shared by | Threads | Reason |
|---|---|---|---|---|---|
| `LotusServer.attached_investigation` | `crates/mcp/src/server/lotus_server.rs:61` | Arc | the MCP server's per-request tasks and the supervisor/GDB/desktop handles | different | cross-thread service: rmcp dispatches requests on its own tasks; `attached_investigation` is shared with the host or other tasks |
| `LotusServer.gdb` | `crates/mcp/src/server/lotus_server.rs:58` | Arc | the MCP server's per-request tasks and the supervisor/GDB/desktop handles | different | cross-thread service: rmcp dispatches requests on its own tasks; `gdb` is shared with the host or other tasks |
| `LotusServer.host` | `crates/mcp/src/server/lotus_server.rs:56` | Arc | the MCP server's per-request tasks and the supervisor/GDB/desktop handles | different | cross-thread service: rmcp dispatches requests on its own tasks; `host` is shared with the host or other tasks |
| `LotusServer.screenshot_slots` | `crates/mcp/src/server/lotus_server.rs:60` | Arc | the MCP server's per-request tasks and the supervisor/GDB/desktop handles | different | cross-thread service: rmcp dispatches requests on its own tasks; `screenshot_slots` is shared with the host or other tasks |

## session

| Field | File:line | Kind | Shared by | Threads | Reason |
|---|---|---|---|---|---|
| `AssetCatalog.document` | `crates/session/src/asset_catalog.rs:50` | Mutex | asset approval and scan paths across supervisor tasks | different | cross-thread service: serializes read and write of the catalog document between concurrent approvals |
| `Builds.jobs` | `crates/session/src/build.rs:180` | Mutex | build tasks and the supervisor/MCP pollers | different | cross-thread service: ids and the job map are locked by concurrent build callers |
| `Builds.next` | `crates/session/src/build.rs:178` | Mutex | build tasks and the supervisor/MCP pollers | different | cross-thread service: ids and the job map are locked by concurrent build callers |
| `Job.finished_ms` | `crates/session/src/build.rs:143` | Mutex | the build task and the supervisor/MCP pollers reading job status | different | cross-thread service: job progress is written by the build task and read by pollers |
| `Job.log` | `crates/session/src/build.rs:145` | Mutex | the build task and the supervisor/MCP pollers reading job status | different | cross-thread service: job progress is written by the build task and read by pollers |
| `Job.state` | `crates/session/src/build.rs:144` | Mutex | the build task and the supervisor/MCP pollers reading job status | different | cross-thread service: job progress is written by the build task and read by pollers |
| `ControlledWorker.group` | `crates/session/src/controlled_worker.rs:80` | Arc | the worker process and the session's kill/cleanup path | different | cross-thread service: the process handle is used from another thread during stop |
| `ControlledWorker.job` | `crates/session/src/controlled_worker.rs:93` | Arc | the worker process and the session's kill/cleanup path | different | cross-thread service: the process handle is used from another thread during stop |
| `SymbolSlot.image` | `crates/session/src/debug_image.rs:155` | Arc | the worker task that binds the image and the UI/MCP readers of the published inspection | different | cross-thread published data: the parsed image is shared by `Arc` with inspection snapshots |
| `Guest.stop` | `crates/session/src/mock_native.rs:42` | Arc | the mock worker's guest thread and the session that stops it | different | cross-thread service: an atomic stop flag |
| `NativeSession.kill` | `crates/session/src/native_session/native_session.rs:47` | Arc | the native worker and the supervisor's stop/replace path | different | cross-thread service: the kill switch is shared across a Vulkan-fallback replacement |
| `Budgets.holders` | `crates/session/src/policy.rs:280` | Mutex | session tasks competing for the host's budgets | different | cross-thread service: the ledger is locked by concurrent session tasks |
| `ProcessGroup.live` | `crates/session/src/process_group.rs:17` | Mutex | the worker process and the kill/cleanup path | different | cross-thread service: liveness is checked and cleared from different threads |
| `SettingsStore.writing` | `crates/session/src/settings_store.rs:431` | Mutex | concurrent settings writers across supervisor tasks | different | cross-thread service: serializes file writes |
| `AssetIndex.hook` | `crates/session/src/supervisor/asset_index.rs:34` | Mutex | the supervisor and its asset-scan worker thread | different | cross-thread service: the scan worker and the supervisor exchange state under the mutex |
| `AssetIndex.snapshot` | `crates/session/src/supervisor/asset_index.rs:30` | Mutex | the supervisor and its asset-scan worker thread | different | cross-thread service: the scan worker and the supervisor exchange state under the mutex |
| `AssetIndex.wake` | `crates/session/src/supervisor/asset_index.rs:32` | Mutex | the supervisor and its asset-scan worker thread | different | cross-thread service: the scan worker and the supervisor exchange state under the mutex |
| `AssetIndex.worker` | `crates/session/src/supervisor/asset_index.rs:33` | Mutex | the supervisor and its asset-scan worker thread | different | cross-thread service: the scan worker and the supervisor exchange state under the mutex |
| `AssetService.artifacts` | `crates/session/src/supervisor/asset_service.rs:33` | Mutex | the asset-scan worker, build tasks and the supervisor's session tasks | different | cross-thread service: `artifacts` is shared by the services that scan, build and serve assets |
| `AssetService.builds` | `crates/session/src/supervisor/asset_service.rs:34` | Arc | the asset-scan worker, build tasks and the supervisor's session tasks | different | cross-thread service: `builds` is shared by the services that scan, build and serve assets |
| `BuildDeps.builds` | `crates/session/src/supervisor/debug_router/build_operations.rs:30` | Arc | a build operation task and the supervisor's `Builds` | different | cross-thread service: a borrowed `Arc<Builds>` handle |
| `PresentationFocus.audio_focus` | `crates/session/src/supervisor/presentation_focus.rs:18` | Mutex | the desktop thread and the supervisor/worker tasks | different | cross-thread service: focus state is set by the frontend and applied by worker tasks |
| `PresentationFocus.focus_request` | `crates/session/src/supervisor/presentation_focus.rs:17` | Mutex | the desktop thread and the supervisor/worker tasks | different | cross-thread service: focus state is set by the frontend and applied by worker tasks |
| `PresentationFocus.focused` | `crates/session/src/supervisor/presentation_focus.rs:20` | Mutex | the desktop thread and the supervisor/worker tasks | different | cross-thread service: focus state is set by the frontend and applied by worker tasks |
| `Registry.sessions` | `crates/session/src/supervisor/registry.rs:22` | Arc | the supervisor tasks and the desktop/MCP clients holding `SessionHandle`s | different | cross-thread service: handles are cloned out to session tasks |
| `SessionRegistry.registry` | `crates/session/src/supervisor/registry.rs:67` | Mutex | the supervisor and the tasks/clients that look up sessions | different | cross-thread service: the registry map is locked by all of them |
| `RootOwnership.ownership` | `crates/session/src/supervisor/root_ownership.rs:14` | Mutex | host startup and shutdown paths | different | cross-thread service: the root lock is taken at startup and released at shutdown |
| `SessionHandle.budgets` | `crates/session/src/supervisor/session_handle.rs:18` | Arc | the session and the host's budget ledger | different | cross-thread service: the budget ledger is shared by the session and host tasks |
| `SessionHandle.info` | `crates/session/src/supervisor/session_handle.rs:17` | Mutex | the supervisor, the session's supervision/input/worker tasks and debug clients | different | cross-thread service: the handle is shared by every task serving the session; `info` is locked state |
| `SessionHandle.kill` | `crates/session/src/supervisor/session_handle.rs:40` | Arc | the session's tasks and the supervisor's stop path | different | cross-thread service: the kill switch is shared with the supervisor |
| `SessionHandle.lease` | `crates/session/src/supervisor/session_handle.rs:23` | Mutex | the supervisor, the session's supervision/input/worker tasks and debug clients | different | cross-thread service: the handle is shared by every task serving the session; `lease` is locked state |
| `SessionHandle.mailbox` | `crates/session/src/supervisor/session_handle.rs:37` | Mutex | the supervisor, the session's supervision/input/worker tasks and debug clients | different | cross-thread service: the handle is shared by every task serving the session; `mailbox` is locked state |
| `SessionHandle.native` | `crates/session/src/supervisor/session_handle.rs:20` | Mutex | the supervisor, the session's supervision/input/worker tasks and debug clients | different | cross-thread service: the handle is shared by every task serving the session; `native` is locked state |
| `SessionHandle.previewed` | `crates/session/src/supervisor/session_handle.rs:30` | Mutex | the supervisor, the session's supervision/input/worker tasks and debug clients | different | cross-thread service: the handle is shared by every task serving the session; `previewed` is locked state |
| `SessionHandle.recording` | `crates/session/src/supervisor/session_handle.rs:46` | Mutex | the supervisor, the session's supervision/input/worker tasks and debug clients | different | cross-thread service: the handle is shared by every task serving the session; `recording` is locked state |
| `SessionHandle.settings` | `crates/session/src/supervisor/session_handle.rs:44` | Mutex | the supervisor, the session's supervision/input/worker tasks and debug clients | different | cross-thread service: the handle is shared by every task serving the session; `settings` is locked state |
| `SessionHandle.source_breakpoints` | `crates/session/src/supervisor/session_handle.rs:28` | Mutex | the supervisor, the session's supervision/input/worker tasks and debug clients | different | cross-thread service: the handle is shared by every task serving the session; `source_breakpoints` is locked state |
| `SessionHandle.symbols` | `crates/session/src/supervisor/session_handle.rs:24` | Mutex | the supervisor, the session's supervision/input/worker tasks and debug clients | different | cross-thread service: the handle is shared by every task serving the session; `symbols` is locked state |
| `SessionHandle.tasks` | `crates/session/src/supervisor/session_handle.rs:38` | Mutex | the supervisor, the session's supervision/input/worker tasks and debug clients | different | cross-thread service: the handle is shared by every task serving the session; `tasks` is locked state |
| `SessionHandle.telemetry` | `crates/session/src/supervisor/session_handle.rs:21` | Mutex | the supervisor, the session's supervision/input/worker tasks and debug clients | different | cross-thread service: the handle is shared by every task serving the session; `telemetry` is locked state |
| `SessionHandleInput.budgets` | `crates/session/src/supervisor/session_handle.rs:62` | Arc | the supervisor creating the handle and the handle's tasks | different | cross-thread service: the handle is constructed from pieces shared with the supervisor |
| `SessionHandleInput.kill` | `crates/session/src/supervisor/session_handle.rs:66` | Arc | the supervisor creating the handle and the handle's tasks | different | cross-thread service: the handle is constructed from pieces shared with the supervisor |
| `Affected.handle` | `crates/session/src/supervisor/settings_change.rs:55` | Arc | the settings-change task and the supervisor | different | cross-thread service: the changed handles are inspected from the settings task |
| `SettingsService.settings_edits` | `crates/session/src/supervisor/settings_service.rs:31` | Mutex | concurrent settings edits across supervisor tasks | different | cross-thread service: a tokio mutex serializes edits |
| `Supervisor.budgets` | `crates/session/src/supervisor/supervisor.rs:58` | Arc | the supervisor, its session handles and the frontend/worker tasks | different | cross-thread service: `budgets` is shared host-wide state |
| `Supervisor.builds` | `crates/session/src/supervisor/supervisor.rs:52` | Arc | the supervisor, its session handles and the frontend/worker tasks | different | cross-thread service: `builds` is shared host-wide state |
| `Supervisor.frontend_metrics` | `crates/session/src/supervisor/supervisor.rs:54` | Mutex | the supervisor, its session handles and the frontend/worker tasks | different | cross-thread service: `frontend_metrics` is shared host-wide state |
| `Supervisor.shader_publish` | `crates/session/src/supervisor/supervisor.rs:56` | Mutex | the supervisor, its session handles and the frontend/worker tasks | different | cross-thread service: `shader_publish` is shared host-wide state |
| `WorkspaceAuthority.workspace` | `crates/session/src/supervisor/workspace_authority.rs:22` | Mutex | the controller thread and the supervisor tasks | different | cross-thread service: the workspace is locked by frontend and host |
| `WorkspaceAuthority.workspace_resolved` | `crates/session/src/supervisor/workspace_authority.rs:23` | Mutex | the controller thread and the supervisor tasks | different | cross-thread service: the workspace is locked by frontend and host |
| `Telemetry.gpu_capture` | `crates/session/src/telemetry.rs:105` | Arc | the worker task filling telemetry and the UI/frontends reading it | different | cross-thread published data: `gpu_capture` is a read-only payload shared by `Arc` |
| `Telemetry.worker_features` | `crates/session/src/telemetry.rs:102` | Arc | the worker task filling telemetry and the UI/frontends reading it | different | cross-thread published data: `worker_features` is a read-only payload shared by `Arc` |

## Test-only fields

The report also emits these 19 fields from test fixtures under
`crates/*/tests/`. They are not production code and are listed only so the
record matches the report row for row.

| Field | File:line | Kind | Shared by | Threads | Reason |
|---|---|---|---|---|---|
| `RoutingFixture.host` | `crates/desktop/tests/input_routing.rs:87` | Arc | the test thread and its tokio runtime or router thread | different | test fixture (G3), not production: handles are shared with the runtime and the router thread |
| `RoutingFixture.routing` | `crates/desktop/tests/input_routing.rs:89` | Arc | the test thread and its tokio runtime or router thread | different | test fixture (G3), not production: handles are shared with the runtime and the router thread |
| `RoutingFixture.runtime` | `crates/desktop/tests/input_routing.rs:88` | Arc | the test thread and its tokio runtime or router thread | different | test fixture (G3), not production: handles are shared with the runtime and the router thread |
| `RoutingFixture.service` | `crates/desktop/tests/input_routing.rs:91` | Arc | the test thread and its tokio runtime or router thread | different | test fixture (G3), not production: handles are shared with the runtime and the router thread |
| `RoutingFixture.shutdown` | `crates/desktop/tests/input_routing.rs:92` | Arc | the test thread and its tokio runtime or router thread | different | test fixture (G3), not production: handles are shared with the runtime and the router thread |
| `RoutingHost.host` | `crates/desktop/tests/input_routing.rs:109` | Arc | the test thread and its tokio runtime | different | test fixture (G3), not production: handles are shared with the runtime |
| `RoutingHost.runtime` | `crates/desktop/tests/input_routing.rs:110` | Arc | the test thread and its tokio runtime | different | test fixture (G3), not production: handles are shared with the runtime |
| `StartedRouting.routing` | `crates/desktop/tests/input_routing.rs:151` | Arc | the test thread and the started router thread | different | test fixture (G3), not production: handles are shared with the router thread |
| `StartedRouting.service` | `crates/desktop/tests/input_routing.rs:153` | Arc | the test thread and the started router thread | different | test fixture (G3), not production: handles are shared with the router thread |
| `StartedRouting.shutdown` | `crates/desktop/tests/input_routing.rs:154` | Arc | the test thread and the started router thread | different | test fixture (G3), not production: handles are shared with the router thread |
| `StreamStop.shutdown` | `crates/desktop/tests/input_routing.rs:1113` | Arc | the test and its feeder/router threads | different | test fixture, not production: flags stop the feeder and router threads |
| `StreamStop.streaming` | `crates/desktop/tests/input_routing.rs:1112` | Arc | the test and its feeder/router threads | different | test fixture, not production: flags stop the feeder and router threads |
| `SavedDefaultsFixture.host` | `crates/desktop/tests/native_inspector.rs:6725` | Arc | the test and its controller/runtime | different | test fixture (G3), not production: the host handle is used by the test and its runtime |
| `SavedTexture.view` | `crates/desktop/tests/native_inspector.rs:1478` | Arc | the controller thread that produced the inspection and the test thread | different | test fixture, not production: the decoded inspection is read after the controller published it |
| `RecordFixture.host` | `crates/desktop/tests/record_test.rs:47` | Arc | the test and its controller thread/runtime | different | test fixture (G3), not production: handles are shared with the runtime |
| `RecordFixture.routing` | `crates/desktop/tests/record_test.rs:50` | Arc | the test and its controller thread/runtime | different | test fixture (G3), not production: handles are shared with the runtime |
| `Host.host` | `crates/session/tests/card_clone.rs:15` | Arc | the test and its runtime/supervisor tasks | different | test fixture, not production: the host handle is used by the test and its runtime |
| `Host.host` | `crates/session/tests/settings_layers.rs:19` | Arc | the test and its runtime/supervisor tasks | different | test fixture, not production: the host handle is used by the test and its runtime |
| `Host.host` | `crates/session/tests/supervision.rs:22` | Arc | the test and its runtime/supervisor tasks | different | test fixture, not production: the host handle is used by the test and its runtime |

## Framework exceptions

`xtask/exceptions.toml` carries the GSG exception for each framework-forced
share: `ConsoleViews`, `HostView`, `OpenContent`, `LotusApp`,
`ShutdownGlobal`, `SettingsWindow` and `AssetPanelStore`. Entries are per
framework object, not per field; the tables above cite the same APIs.
`Intents` (settings panes) is framework-forced too but has no entry yet;
adding one touches xtask, which this task does not.

## Review notes

- `ConsoleView.views` is a `Weak<RefCell<ConsoleViews>>`, not shared ownership: the
  report lists it by its `RefCell` type. The provider/workspace owns the map; the
  view only borrows it while rendering.
- The image `Arc`s (`ConsoleData.images`, `TileView.images`, `ScreenSpike.images`,
  `DebugImage.pixels`, `InspectorPane.surface_image`) are single-threaded but are
  kept by GPUI's image API, which takes `Arc<RenderImage>` handles.
- `HostView`'s three `Arc` fields and `LotusWindow.host` share a read-only snapshot
  on the UI thread only. They are framework-shaped, not cross-thread; re-check them
  if child entity inputs ever become borrows.
- `GestureState.split_held` and `.resolved_sent` are `Cell`s because GPUI render takes
  `&self`. A `&mut self` redesign would remove them, but that is a framework change.
- `ElfImage.verify`, `ImageSections.verify` and `Symbols.verify` carry the same
  section bytes through moves (`ImageSections` into `ElfImage`, `ElfImage` into
  `Symbols`). The `Arc` is never cloned, so these three are removal candidates: a
  `Box<[u8]>` would do. They are left in place and recorded here.
- The earlier draft of this record had stale owner counts (it said input 8 `Arc`,
  MCP 6, session 27 `Arc` / 48 `Mutex`, desktop 12 `Rc` / 2 `RefCell`, and no
  `Cell`). The report above is the current measurement.
