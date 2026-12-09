//! Acceptance evidence for the pinned Silvestris Open panel that Lotus adopts
//! for File > Open. These tests drive the deterministic `MemoryProvider` so
//! view/geometry/selection/persistence behaviour is proven at the exact pin
//! without depending on the host filesystem. Lotus's own target revalidation
//! is covered by `open_result_never_retargets_a_stale_or_replaced_session`.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::div;
use gpui::prelude::Context;
use gpui::prelude::Render;
use gpui::prelude::Styled;
use gpui::prelude::VisualContext;
use gpui::px;
use gpui::size;
use gpui::AppContext as _;
use gpui::Entity;
use gpui::Modifiers;
use gpui::TestAppContext;
use gpui::VisualTestContext;
use gpui::Window;
use silvestris::chrome::WindowFrame;
use silvestris::file_panel::FileEntry;
use silvestris::file_panel::FilePanel;
use silvestris::file_panel::FileProvider;
use silvestris::file_panel::FileViewMode;
use silvestris::file_panel::MemoryPanelStateStore;
use silvestris::file_panel::MemoryProvider;
use silvestris::file_panel::OpenPanel;
use silvestris::file_panel::PanelOutcome;
use silvestris::file_panel::PlaceSection;
use silvestris::file_panel::StdFsProvider;
use silvestris::icons::Icon;
use silvestris::ThemeId;
use silvestris::ThemePreference;

struct Body;

impl Render for Body {
    fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl gpui::IntoElement {
        div().size_full()
    }
}

struct Owner {
    body: Entity<Body>,
}

impl Render for Owner {
    fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl gpui::IntoElement {
        WindowFrame::new("Document").child(self.body.clone())
    }
}

type Outcome = Rc<RefCell<Option<PanelOutcome>>>;

fn provider() -> MemoryProvider {
    let provider = MemoryProvider::new();
    provider.add_location(
        "/",
        "Computer",
        Icon::Volume,
        None,
        vec![
            FileEntry::folder("docs", "Documents"),
            FileEntry::document("note", "note.txt"),
            FileEntry::document("photo", "photo.png"),
        ],
    );
    provider.add_location(
        "/docs",
        "Documents",
        Icon::Documents,
        Some("/".into()),
        vec![FileEntry::document("inner", "inner.txt")],
    );
    provider
}

fn install(app: &mut TestAppContext) {
    app.update(|cx| silvestris::theme::install(ThemePreference::explicit(ThemeId::AQUA_LIGHT), cx));
    app.update(silvestris::modal::install);
    app.update(|cx| cx.set_reduce_motion(true));
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
}

fn present(app: &mut TestAppContext) -> Present {
    install(app);
    let (_owner, cx) = app.add_window_view(|_, cx| Owner {
        body: cx.new(|_| Body),
    });
    let owner = cx.window_handle();
    let outcome: Outcome = Rc::default();
    let slot = outcome.clone();
    let store = Rc::new(MemoryPanelStateStore::new());
    let panel = cx.update(|window, cx| {
        OpenPanel::new(Rc::new(provider()))
            .directory("/")
            .title("Lotus: Open Content")
            .can_choose_files(true)
            .can_choose_directories(false)
            .allows_multiple(false)
            .allowed_types(["3dsx"])
            .allows_other_types(false)
            .state_store(store.clone())
            .on_finish(move |result, _| *slot.borrow_mut() = Some(result.clone()))
            .begin_sheet(owner, window, cx)
    });
    draw(cx);
    Present {
        panel,
        outcome,
        cx: cx.clone(),
    }
}

/// The mounted file panel and the handles a test needs.
struct Present {
    panel: Entity<FilePanel>,
    outcome: Outcome,
    cx: VisualTestContext,
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector}"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
    draw(cx);
}

#[test]
fn all_three_views_share_one_selection_at_the_panel_minimum() {
    let mut app = TestAppContext::single();
    let Present { panel, mut cx, .. } = present(&mut app);

    // The framework opens in Columns; every view is reachable from the toolbar.
    assert_eq!(
        cx.read(|cx| panel.read(cx).model().read(cx).view()),
        FileViewMode::Columns
    );
    assert!(cx.debug_bounds("column-browser").is_some());
    click(&mut cx, "segment-list");
    assert_eq!(
        cx.read(|cx| panel.read(cx).model().read(cx).view()),
        FileViewMode::List
    );
    assert!(cx.debug_bounds("table-row-note").is_some());
    click(&mut cx, "segment-icons");
    assert_eq!(
        cx.read(|cx| panel.read(cx).model().read(cx).view()),
        FileViewMode::Icons
    );
    assert!(cx.debug_bounds("icon-grid").is_some());
    click(&mut cx, "segment-columns");
    assert_eq!(
        cx.read(|cx| panel.read(cx).model().read(cx).view()),
        FileViewMode::Columns
    );

    // One selection is shared across the view switch: choose in list, switch
    // to icons and columns, and the same file stays selected.
    click(&mut cx, "segment-list");
    click(&mut cx, "table-row-note");
    assert_eq!(cx.read(|cx| panel.read(cx).selected_count(cx)), 1);
    for selector in ["segment-icons", "segment-columns", "segment-list"] {
        click(&mut cx, selector);
        let ids = cx.read(|cx| {
            panel
                .read(cx)
                .model()
                .read(cx)
                .selected_ids(cx)
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        });
        assert_eq!(ids, ["note"], "view {selector} lost the shared selection");
    }
}

#[test]
fn open_dialog_at_the_minimum_does_not_clip_the_toolbar_or_buttons() {
    let mut app = TestAppContext::single();
    install(&mut app);
    let (_owner_view, cx) = app.add_window_view(|_, cx| Owner {
        body: cx.new(|_| Body),
    });
    let owner = cx.window_handle();
    let _panel = cx.update(|window, cx| {
        OpenPanel::new(Rc::new(provider()))
            .directory("/")
            .title("Lotus: Open Content")
            .run_modal(window, cx)
    });
    let dialog = cx
        .cx
        .windows()
        .into_iter()
        .find(|window| *window != owner)
        .expect("application-modal Open dialog");
    let mut dialog_cx = VisualTestContext::from_window(dialog, &cx.cx);
    draw(&mut dialog_cx);
    dialog_cx.update(|window, _| window.resize(size(px(560.), px(360.))));
    draw(&mut dialog_cx);
    let buttons = dialog_cx
        .debug_bounds("panel-buttons")
        .expect("panel buttons");
    let viewport = dialog_cx.update(|window, _| window.viewport_size());
    assert!(
        buttons.bottom() <= viewport.height,
        "buttons clipped at 560x360: {} > {}",
        buttons.bottom(),
        viewport.height
    );
    assert!(dialog_cx.debug_bounds("segment-icons").is_some());
    assert!(dialog_cx.debug_bounds("segment-columns").is_some());
}

#[test]
fn cancellation_never_accepts_a_selection() {
    let mut app = TestAppContext::single();
    let Present {
        outcome, mut cx, ..
    } = present(&mut app);
    click(&mut cx, "table-row-note");
    cx.simulate_keystrokes("escape");
    draw(&mut cx);
    assert!(
        outcome
            .borrow()
            .as_ref()
            .is_none_or(|result| !result.accepted()),
        "Escape must not dispatch a load"
    );
}

#[test]
fn last_used_view_is_restored_for_the_same_panel_purpose() {
    let mut app = TestAppContext::single();
    install(&mut app);
    let (_owner, cx) = app.add_window_view(|_, cx| Owner {
        body: cx.new(|_| Body),
    });
    let owner = cx.window_handle();
    let store = Rc::new(MemoryPanelStateStore::new());
    let present = |window: &mut Window, cx: &mut gpui::App| {
        OpenPanel::new(Rc::new(provider()))
            .directory("/")
            .title("Lotus: Open Content")
            .state_store(store.clone())
            .begin_sheet(owner, window, cx)
    };
    let panel = cx.update(|window, cx| present(window, cx));
    draw(cx);
    assert_eq!(
        cx.read(|cx| panel.read(cx).model().read(cx).view()),
        FileViewMode::Columns
    );

    // Changing the view updates the store, and the next invocation of the same
    // purpose reopens in that view.
    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.set_view(FileViewMode::List, cx)));
    assert_eq!(store.state().view, FileViewMode::List);
    draw(cx);
    cx.update(|window, cx| panel.update(cx, |panel, cx| panel.close(window, cx)));
    draw(cx);
    let reopened = cx.update(|window, cx| present(window, cx));
    draw(cx);
    assert_eq!(
        cx.read(|cx| reopened.read(cx).model().read(cx).view()),
        FileViewMode::List,
        "the next invocation opens in the last-used view"
    );
}

/// A directory with enough files to need several icon-grid columns at the
/// documented 560 px Open minimum.
fn wide_provider() -> MemoryProvider {
    let provider = MemoryProvider::new();
    let names: Vec<FileEntry> = (0..8)
        .map(|index| FileEntry::document(format!("file-{index}"), format!("File {index}.3dsx")))
        .collect();
    provider.add_location("/", "Computer", Icon::Volume, None, names);
    provider
}

fn present_with(
    app: &mut TestAppContext,
    provider: MemoryProvider,
) -> (Entity<FilePanel>, VisualTestContext) {
    install(app);
    let (_owner, cx) = app.add_window_view(|_, cx| Owner {
        body: cx.new(|_| Body),
    });
    let owner = cx.window_handle();
    let panel = cx.update(|window, cx| {
        OpenPanel::new(Rc::new(provider))
            .directory("/")
            .title("Lotus: Open Content")
            .can_choose_files(true)
            .can_choose_directories(false)
            .allows_multiple(false)
            .begin_sheet(owner, window, cx)
    });
    draw(cx);
    (panel, cx.clone())
}

#[test]
fn icon_view_uses_multiple_columns_at_the_minimum_width() {
    let mut app = TestAppContext::single();
    install(&mut app);
    let (_owner, cx) = app.add_window_view(|_, cx| Owner {
        body: cx.new(|_| Body),
    });
    let owner = cx.window_handle();
    let _panel = cx.update(|window, cx| {
        OpenPanel::new(Rc::new(wide_provider()))
            .directory("/")
            .title("Lotus: Open Content")
            .run_modal(window, cx)
    });
    let dialog = cx
        .cx
        .windows()
        .into_iter()
        .find(|window| *window != owner)
        .expect("application-modal Open dialog");
    let mut cx = VisualTestContext::from_window(dialog, &cx.cx);
    draw(&mut cx);
    cx.update(|window, _| window.resize(size(px(560.), px(360.))));
    draw(&mut cx);
    click(&mut cx, "segment-icons");
    assert!(cx.debug_bounds("icon-grid").is_some());
    let first = cx
        .debug_bounds("icon-cell-file-0")
        .expect("first icon cell");
    let second = cx
        .debug_bounds("icon-cell-file-1")
        .expect("second icon cell");
    assert_eq!(
        first.top(),
        second.top(),
        "at 560 px the first two files share a row: got {first:?} and {second:?}"
    );
    assert!(
        second.left() > first.left(),
        "the second file sits in another column, not a one-column stack"
    );
    let browser = cx.debug_bounds("icon-grid").expect("icon grid");
    assert!(
        second.right() <= browser.right() + px(1.0),
        "the second column stays inside the browser viewport"
    );
}

#[test]
fn navigating_deeper_in_columns_keeps_the_active_branch_visible() {
    let mut app = TestAppContext::single();
    let provider = MemoryProvider::new();
    provider.add_location(
        "/",
        "Computer",
        Icon::Volume,
        None,
        vec![FileEntry::folder("one", "One")],
    );
    provider.add_location(
        "/one",
        "One",
        Icon::Documents,
        Some("/".into()),
        vec![FileEntry::folder("two", "Two")],
    );
    provider.add_location(
        "/one/two",
        "Two",
        Icon::Documents,
        Some("/one".into()),
        vec![FileEntry::folder("three", "Three")],
    );
    provider.add_location(
        "/one/two/three",
        "Three",
        Icon::Documents,
        Some("/one/two".into()),
        vec![FileEntry::document("leaf", "leaf.3dsx")],
    );
    let (panel, mut cx) = present_with(&mut app, provider);

    for (depth, row) in ["one", "two", "three"].into_iter().enumerate() {
        click(
            &mut cx,
            Box::leak(format!("table-row-{row}").into_boxed_str()),
        );
        cx.update(|_, cx| panel.update(cx, |panel, cx| panel.activate_selection(cx)));
        draw(&mut cx);
        // Column widths are known only after layout; the upstream reveal repeats
        // on the next turn, so let it settle before asserting the branch is in view.
        draw(&mut cx);
        let column = Box::leak(format!("browser-column-{}", depth + 1).into_boxed_str());
        assert!(
            cx.debug_bounds(column).is_some(),
            "{column} did not open for the active branch"
        );
        let shown = cx.read(|cx| {
            panel
                .read(cx)
                .browser()
                .unwrap()
                .read(cx)
                .visible_ids(cx)
                .into_iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
        });
        assert!(
            shown.iter().any(|id| id == row),
            "the active branch {row} is not shown in any open column: {shown:?}"
        );
    }
    assert_eq!(
        cx.read(|cx| panel.read(cx).model().read(cx).location().to_string()),
        "/one/two/three"
    );
    assert!(cx
        .read(|cx| panel.read(cx).browser().unwrap().read(cx).visible_ids(cx))
        .iter()
        .any(|id| id == "leaf"));
}

/// Block on a provider task inside the GPUI test context.
fn wait<T: 'static>(cx: &mut VisualTestContext, task: gpui::Task<T>) -> T {
    let slot = Rc::new(RefCell::new(None));
    let sink = slot.clone();
    cx.spawn(move |_| async move {
        *sink.borrow_mut() = Some(task.await);
    })
    .detach();
    cx.run_until_parked();
    let result = slot.borrow_mut().take();
    result.expect("provider task completed")
}

#[test]
fn std_fs_provider_exposes_the_host_roots_and_home_places() {
    let mut app = TestAppContext::single();
    install(&mut app);
    let (_owner, cx) = app.add_window_view(|_, cx| Owner {
        body: cx.new(|_| Body),
    });
    let provider = StdFsProvider::new();
    assert!(provider.home().is_some() || cfg!(target_os = "linux"));
    let task = cx.update(|_, cx| provider.places(cx));
    let places = wait(cx, task).expect("host places");
    let labels: Vec<String> = places.iter().map(|place| place.label.to_string()).collect();
    if cfg!(windows) {
        // Windows drives are Devices; known folders are Places.
        assert!(
            places.iter().any(|place| {
                place.section == PlaceSection::Devices
                    && (place.label.ends_with(':') || place.label.contains("(C:)"))
            }),
            "no drive place found in {labels:?}"
        );
        assert!(
            places.iter().any(|place| place.label == "Home"),
            "no Home place found in {labels:?}"
        );
    } else if cfg!(target_os = "linux") {
        assert!(
            places.iter().any(|place| place.label == "File System"),
            "no root mount place found in {labels:?}"
        );
        assert!(
            places.iter().any(|place| place.label == "Home"),
            "no Home place found in {labels:?}"
        );
        assert!(provider.location_for("/").is_some());
    }
    for place in &places {
        assert!(
            provider.resolve(&place.id).is_some(),
            "place {} has an opaque id this provider cannot resolve",
            place.label
        );
    }
}
