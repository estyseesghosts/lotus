//! A/B proof for the tiling-model migration (phase 3, task 3.3).
//!
//! The pre-migration `Workspace` from `b2a9add` is preserved verbatim below as
//! [`legacy`], private to this test. One serialized operation sequence is driven
//! through both implementations; every request must round-trip to the same JSON,
//! and every response (or refusal) must serialize identically. The legacy type is
//! test-only evidence, never a second editable production layout.

use lotus_session::workspace as current;
const LIVE: [&str; 3] = ["a", "b", "c"];

/// Requests are JSON text so the public wire shape is what is compared, not Rust
/// constructor equality.
const SEQUENCE: &[(&str, Option<u64>)] = &[
    (r#"{"op":"single","session":"a"}"#, None),
    (r#"{"op":"tile","first":"a","second":"b"}"#, Some(1)),
    (
        r#"{"op":"tile","first":"a","second":"b","axis":"auto"}"#,
        None,
    ),
    (
        r#"{"op":"set_screen_layout","viewport":"first","screens":"stacked"}"#,
        None,
    ),
    (
        r#"{"op":"set_screen_layout","viewport":"second","screens":"side_by_side"}"#,
        None,
    ),
    (r#"{"op":"focus_viewport","viewport":"second"}"#, None),
    (r#"{"op":"tile","first":"b","second":"a"}"#, None),
    (r#"{"op":"set_ratio","ratio":0.3}"#, None),
    (r#"{"op":"swap"}"#, None),
    (r#"{"op":"set_axis","axis":"vertical"}"#, None),
    (r#"{"op":"untile","keep":"a"}"#, None),
    (
        r#"{"op":"tile","first":"a","second":"c","axis":"horizontal","ratio":0.4,"screens":["auto","stacked"]}"#,
        None,
    ),
    (r#"{"op":"single","session":"c"}"#, None),
    (r#"{"op":"untile"}"#, None),
    (r#"{"op":"swap"}"#, None),
    (r#"{"op":"tile","first":"a","second":"a"}"#, None),
    (r#"{"op":"focus_viewport","viewport":"second"}"#, None),
    (r#"{"op":"set_ratio","ratio":0.95}"#, None),
];

#[test]
fn old_and_new_workspaces_serialize_identically_for_one_operation_sequence() {
    let mut old = legacy::Workspace::default();
    let mut new = current::Workspace::default();
    for (request, expected_revision) in SEQUENCE {
        let old_op: legacy::Operation = serde_json::from_str(request).expect("legacy request");
        let new_op: current::Operation = serde_json::from_str(request).expect("current request");
        assert_eq!(
            serde_json::to_value(&old_op).expect("legacy request json"),
            serde_json::to_value(&new_op).expect("current request json"),
            "request shape changed for {request}"
        );

        let old_result = old
            .apply(&old_op, *expected_revision, |id| LIVE.contains(&id))
            .map(|snapshot| serde_json::to_value(snapshot).expect("legacy snapshot"));
        let new_result = new
            .apply(&new_op, *expected_revision, |id| LIVE.contains(&id))
            .map(|snapshot| serde_json::to_value(snapshot).expect("current snapshot"));

        match (old_result, new_result) {
            (Ok(old), Ok(new)) => assert_eq!(old, new, "response changed for {request}"),
            (Err(old), Err(new)) => assert_eq!(
                old.to_string(),
                new.to_string(),
                "refusal changed for {request}"
            ),
            (old, new) => panic!("outcome changed for {request}: {old:?} vs {new:?}"),
        }
    }
}

/// The exact pre-migration implementation, copied from `crates/session/src/workspace.rs`
/// at `b2a9add` with only the module wrapper added. It exists to make the A/B
/// comparison above honest; do not extend it.
mod legacy {
    use serde::{Deserialize, Serialize};

    pub(crate) const RATIO_MIN: f32 = 0.2;
    pub(crate) const RATIO_MAX: f32 = 0.8;
    pub(crate) const RATIO_DEFAULT: f32 = 0.5;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub(crate) enum Axis {
        #[default]
        Auto,
        Horizontal,
        Vertical,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub(crate) enum ScreenLayout {
        #[default]
        Auto,
        Stacked,
        SideBySide,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub(crate) enum Viewport {
        #[default]
        First,
        Second,
    }

    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(tag = "mode", rename_all = "snake_case")]
    pub(crate) enum Layout {
        #[default]
        Empty,
        Single {
            session: String,
            screens: ScreenLayout,
        },
        Split {
            first: String,
            second: String,
            axis: Axis,
            ratio: f32,
            screens: [ScreenLayout; 2],
        },
    }

    impl Layout {
        pub(crate) fn screens_of(&self, id: &str) -> Option<ScreenLayout> {
            match self {
                Layout::Single { session, screens } if session == id => Some(*screens),
                Layout::Split {
                    first,
                    second,
                    screens,
                    ..
                } => {
                    if first == id {
                        Some(screens[0])
                    } else if second == id {
                        Some(screens[1])
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }

        pub(crate) fn session_at(&self, viewport: Viewport) -> Option<&str> {
            match self {
                Layout::Single { session, .. } if viewport == Viewport::First => Some(session),
                Layout::Split { first, second, .. } => Some(if viewport == Viewport::First {
                    first
                } else {
                    second
                }),
                _ => None,
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
    pub(crate) struct SplitDefaults {
        pub axis: Axis,
        pub ratio: f32,
    }

    impl Default for SplitDefaults {
        fn default() -> Self {
            Self {
                axis: Axis::default(),
                ratio: RATIO_DEFAULT,
            }
        }
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub(crate) struct Snapshot {
        pub revision: u64,
        pub layout: Layout,
        pub focused_viewport: Viewport,
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(tag = "op", rename_all = "snake_case")]
    pub(crate) enum Operation {
        Tile {
            first: String,
            second: String,
            #[serde(default)]
            axis: Option<Axis>,
            #[serde(default)]
            ratio: Option<f32>,
            #[serde(default)]
            screens: Option<[ScreenLayout; 2]>,
        },
        Single {
            session: String,
        },
        Untile {
            #[serde(default)]
            keep: Option<String>,
        },
        Swap,
        SetAxis {
            axis: Axis,
        },
        SetRatio {
            ratio: f32,
        },
        SetScreenLayout {
            viewport: Viewport,
            screens: ScreenLayout,
        },
        FocusViewport {
            viewport: Viewport,
        },
    }

    #[derive(Debug, Clone, PartialEq, thiserror::Error)]
    pub(crate) enum WorkspaceError {
        #[error(
            "workspace changed: expected revision {expected}, current {current}; read it again"
        )]
        Stale { expected: u64, current: u64 },
        #[error("no session {0}")]
        UnknownSession(String),
        #[error("a split needs two different sessions, both were {0}")]
        Duplicate(String),
        #[error("split ratio {0} outside {RATIO_MIN}..={RATIO_MAX}")]
        Ratio(f32),
        #[error("the workspace is not split")]
        NotSplit,
        #[error("{0} is not shown in the split")]
        NotVisible(String),
    }

    #[derive(Debug, Clone)]
    pub(crate) struct Workspace {
        revision: u64,
        layout: Layout,
        focused: Viewport,
        defaults: SplitDefaults,
    }

    impl Default for Workspace {
        fn default() -> Self {
            Self {
                revision: 0,
                layout: Layout::Empty,
                focused: Viewport::First,
                defaults: SplitDefaults::default(),
            }
        }
    }

    fn check_ratio(ratio: f32) -> Result<f32, WorkspaceError> {
        if (RATIO_MIN..=RATIO_MAX).contains(&ratio) {
            Ok(ratio)
        } else {
            Err(WorkspaceError::Ratio(ratio))
        }
    }

    fn require_known(live: &dyn Fn(&str) -> bool, id: &str) -> Result<(), WorkspaceError> {
        if live(id) {
            Ok(())
        } else {
            Err(WorkspaceError::UnknownSession(id.to_string()))
        }
    }

    struct TileInput<'a> {
        first: &'a str,
        second: &'a str,
        axis: Option<Axis>,
        ratio: Option<f32>,
        screens: Option<[ScreenLayout; 2]>,
    }

    fn apply_tile(
        layout: &mut Layout,
        focused: &mut Viewport,
        defaults: &SplitDefaults,
        input: &TileInput<'_>,
        live: &dyn Fn(&str) -> bool,
    ) -> Result<(), WorkspaceError> {
        let TileInput {
            first,
            second,
            axis,
            ratio,
            screens,
        } = *input;
        require_known(live, first)?;
        require_known(live, second)?;
        if first == second {
            return Err(WorkspaceError::Duplicate(first.to_string()));
        }
        let ratio = ratio.map(check_ratio).transpose()?;
        let (current_axis, current_ratio) = match &*layout {
            Layout::Split { axis, ratio, .. } => (*axis, *ratio),
            _ => (defaults.axis, defaults.ratio),
        };
        let carried = [
            layout.screens_of(first).unwrap_or(ScreenLayout::Auto),
            layout.screens_of(second).unwrap_or(ScreenLayout::Auto),
        ];
        let focused_session = layout.session_at(*focused).map(str::to_string);
        if focused_session.as_deref() == Some(first) {
            *focused = Viewport::First;
        } else if focused_session.as_deref() == Some(second) {
            *focused = Viewport::Second;
        }
        *layout = Layout::Split {
            first: first.to_string(),
            second: second.to_string(),
            axis: axis.unwrap_or(current_axis),
            ratio: ratio.unwrap_or(current_ratio),
            screens: screens.unwrap_or(carried),
        };
        Ok(())
    }

    fn apply_single(
        layout: &mut Layout,
        focused: &mut Viewport,
        session: &str,
        live: &dyn Fn(&str) -> bool,
    ) -> Result<(), WorkspaceError> {
        require_known(live, session)?;
        let screens = layout.screens_of(session).unwrap_or(ScreenLayout::Auto);
        *layout = Layout::Single {
            session: session.to_string(),
            screens,
        };
        *focused = Viewport::First;
        Ok(())
    }

    fn apply_untile(
        layout: &mut Layout,
        focused: &mut Viewport,
        keep: &Option<String>,
    ) -> Result<(), WorkspaceError> {
        let Layout::Split {
            first,
            second,
            screens,
            ..
        } = &*layout
        else {
            return Err(WorkspaceError::NotSplit);
        };
        let keep = keep.as_deref().unwrap_or(first);
        let index = if keep == first {
            0
        } else if keep == second {
            1
        } else {
            return Err(WorkspaceError::NotVisible(keep.to_string()));
        };
        let session = keep.to_string();
        let screens = screens[index];
        *layout = Layout::Single { session, screens };
        *focused = Viewport::First;
        Ok(())
    }

    fn apply_swap(layout: &mut Layout, focused: &mut Viewport) -> Result<(), WorkspaceError> {
        let Layout::Split {
            first,
            second,
            screens,
            ratio,
            ..
        } = layout
        else {
            return Err(WorkspaceError::NotSplit);
        };
        std::mem::swap(first, second);
        screens.swap(0, 1);
        *ratio = 1.0 - *ratio;
        *focused = match *focused {
            Viewport::First => Viewport::Second,
            Viewport::Second => Viewport::First,
        };
        Ok(())
    }

    fn apply_set_axis(layout: &mut Layout, new: &Axis) -> Result<(), WorkspaceError> {
        let Layout::Split { axis, .. } = layout else {
            return Err(WorkspaceError::NotSplit);
        };
        *axis = *new;
        Ok(())
    }

    fn apply_set_ratio(layout: &mut Layout, new: &f32) -> Result<(), WorkspaceError> {
        let new = check_ratio(*new)?;
        let Layout::Split { ratio, .. } = layout else {
            return Err(WorkspaceError::NotSplit);
        };
        *ratio = new;
        Ok(())
    }

    fn apply_set_screens(
        layout: &mut Layout,
        viewport: &Viewport,
        screens: &ScreenLayout,
    ) -> Result<(), WorkspaceError> {
        match layout {
            Layout::Split { screens: tiles, .. } => {
                tiles[usize::from(*viewport == Viewport::Second)] = *screens;
            }
            Layout::Single { screens: tile, .. } if *viewport == Viewport::First => {
                *tile = *screens;
            }
            _ => return Err(WorkspaceError::NotSplit),
        }
        Ok(())
    }

    fn apply_focus_viewport(
        layout: &Layout,
        focused: &mut Viewport,
        viewport: &Viewport,
    ) -> Result<(), WorkspaceError> {
        if *viewport == Viewport::Second && !matches!(layout, Layout::Split { .. }) {
            return Err(WorkspaceError::NotSplit);
        }
        *focused = *viewport;
        Ok(())
    }

    impl Workspace {
        fn snapshot(&self) -> Snapshot {
            Snapshot {
                revision: self.revision,
                layout: self.layout.clone(),
                focused_viewport: self.focused,
            }
        }

        pub(crate) fn apply(
            &mut self,
            operation: &Operation,
            expected_revision: Option<u64>,
            live: impl Fn(&str) -> bool,
        ) -> Result<Snapshot, WorkspaceError> {
            if let Some(expected) = expected_revision.filter(|e| *e != self.revision) {
                return Err(WorkspaceError::Stale {
                    expected,
                    current: self.revision,
                });
            }
            let mut layout = self.layout.clone();
            let mut focused = self.focused;
            match operation {
                Operation::Tile {
                    first,
                    second,
                    axis,
                    ratio,
                    screens,
                } => apply_tile(
                    &mut layout,
                    &mut focused,
                    &self.defaults,
                    &TileInput {
                        first,
                        second,
                        axis: *axis,
                        ratio: *ratio,
                        screens: *screens,
                    },
                    &live,
                )?,
                Operation::Single { session } => {
                    apply_single(&mut layout, &mut focused, session, &live)?
                }
                Operation::Untile { keep } => apply_untile(&mut layout, &mut focused, keep)?,
                Operation::Swap => apply_swap(&mut layout, &mut focused)?,
                Operation::SetAxis { axis: new } => apply_set_axis(&mut layout, new)?,
                Operation::SetRatio { ratio: new } => apply_set_ratio(&mut layout, new)?,
                Operation::SetScreenLayout { viewport, screens } => {
                    apply_set_screens(&mut layout, viewport, screens)?
                }
                Operation::FocusViewport { viewport } => {
                    apply_focus_viewport(&layout, &mut focused, viewport)?
                }
            }
            if layout != self.layout || focused != self.focused {
                self.layout = layout;
                self.focused = focused;
                self.revision += 1;
            }
            Ok(self.snapshot())
        }
    }
}
