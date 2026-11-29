//! Acceptance evidence for the pinned Silvestris Open panel that Lotus adopts
//! for File > Open. These tests drive the deterministic `MemoryProvider` so
//! view/geometry/selection/persistence behaviour is proven at the exact pin
//! without depending on the host filesystem. Lotus's own target revalidation
//! is covered by `open_result_never_retargets_a_stale_or_replaced_session`.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    div, prelude::*, px, size, Context, Entity, Modifiers, Render, TestAppContext, VisualContext,
    VisualTestContext, Window,
};
use silvestris::chrome::WindowFrame;
use silvestris::file_panel::{
    FileEntry, FilePanel, FileViewMode, MemoryPanelStateStore, MemoryProvider, OpenPanel,
    PanelOutcome,
};
use silvestris::icons::Icon;
use silvestris::{ThemeId, ThemePreference};

struct Body;

impl Render for Body {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
        div().size_full()
    }
}

struct Owner {
    body: Entity<Body>,
}

impl Render for Owner {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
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

fn present(
    app: &mut TestAppContext,
) -> (
    Entity<FilePanel>,
    Outcome,
    Rc<MemoryPanelStateStore>,
    VisualTestContext,
) {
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
    (panel, outcome, store, cx.clone())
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
    let (panel, _outcome, _store, mut cx) = present(&mut app);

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
    let (owner_view, cx) = app.add_window_view(|_, cx| Owner {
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
    let _ = owner_view;
}

#[test]
fn cancellation_never_accepts_a_selection() {
    let mut app = TestAppContext::single();
    let (_panel, outcome, _store, mut cx) = present(&mut app);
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
