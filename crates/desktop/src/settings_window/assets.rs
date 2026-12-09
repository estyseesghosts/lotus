//! The asset section: approved directories and content files.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use super::shared::LABEL_WIDTH;
use super::ClickEvent;
use super::SharedString;
use super::Target;
use crate::theme;
use gpui::{div, AnyElement, App};
use gpui::{IntoElement, ParentElement, Styled};
use silvestris::controls::Button;
use silvestris::file_panel::PanelState;
use silvestris::preferences::{Form, FormRow};
use silvestris::ActiveTheme;

/// The file panel's first state, loaded from the desktop preferences.
pub(super) fn initial_panel(
    preferences: &gpui::Entity<crate::desktop_preferences::DesktopPreferences>,
    cx: &App,
) -> Rc<RefCell<PanelState>> {
    Rc::new(RefCell::new(
        preferences.read(cx).values().assets_panel.clone(),
    ))
}

/// What the asset section asks its window to do. The section owns no host or
/// window side effects, so it queues them and the window applies them.
pub(super) enum AssetIntent {
    Refresh,
    AddFile,
    AddFolder,
    Remove(String),
    /// The approval write finished with this error, if any.
    Error(Option<String>),
}

/// Asset-list state: the last listing shown, the approval panel state and the
/// pending requests.
pub(super) struct AssetsState {
    pub(super) seen: Vec<String>,
    pub(super) panel: Rc<RefCell<PanelState>>,
    intents: super::intents::Intents<AssetIntent>,
}

impl AssetsState {
    pub(super) fn new(panel: Rc<RefCell<PanelState>>) -> Self {
        Self {
            seen: Vec::new(),
            panel,
            intents: super::intents::Intents::default(),
        }
    }

    /// Remember a new listing. Returns whether the shown list changed.
    pub(super) fn observe(&mut self, assets: Vec<String>) -> bool {
        if self.seen == assets {
            return false;
        }
        self.seen = assets;
        true
    }

    pub(super) fn drain(&mut self) -> Vec<AssetIntent> {
        self.intents.drain()
    }

    pub(super) fn set_wake(&mut self, wake: Rc<dyn Fn(&mut App)>) {
        self.intents = super::intents::Intents::new(wake);
    }

    /// Approve a file or directory through the shared Silvestris open panel
    /// (E5), configured like Open Content. The durable write runs on the
    /// background executor and reports back as an intent.
    pub(super) fn add(
        &mut self,
        host: Option<Arc<lotus_session::supervisor::Supervisor>>,
        directory: bool,
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        use silvestris::file_panel::OpenPanel;

        let Some(host) = host else {
            return;
        };
        let provider = Rc::new(silvestris::file_panel::StdFsProvider::new());
        let start_directory = provider.home().unwrap_or_else(|| provider.root());
        let notify = {
            let intents = self.intents.clone();
            Rc::new(move |cx: &mut App| intents.wake(cx)) as Rc<dyn Fn(&mut App)>
        };
        let store = Rc::new(AssetPanelStore {
            notify,
            state: self.panel.clone(),
        });
        let mut panel = OpenPanel::new(provider)
            .directory(start_directory)
            .title(if directory {
                "Lotus: Approve a Folder"
            } else {
                "Lotus: Approve Homebrew"
            })
            .can_choose_files(!directory)
            .can_choose_directories(directory)
            .allows_multiple(false)
            .allows_other_types(false)
            .state_store(store);
        if !directory {
            panel = panel.allowed_types(["3dsx"]);
        }
        let intents = self.intents.clone();
        panel
            .on_finish(move |outcome, cx| {
                if !outcome.accepted() {
                    return;
                }
                let Some(path) = outcome.first_path().cloned() else {
                    return;
                };
                let host = host.clone();
                let intents = intents.clone();
                cx.spawn(async move |cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            if directory {
                                host.asset_service().approve_asset_directory(&path)
                            } else {
                                host.asset_service().approve_local_asset(&path)
                            }
                        })
                        .await;
                    cx.update(|cx| {
                        intents.send(
                            AssetIntent::Error(result.err().map(|error| error.to_string())),
                            cx,
                        );
                    });
                })
                .detach();
            })
            .run_modal(window, cx);
    }

    /// Revoke one approval off the GPUI thread and report any error.
    pub(super) fn remove(
        &mut self,
        host: Option<Arc<lotus_session::supervisor::Supervisor>>,
        target: String,
        cx: &mut App,
    ) {
        let Some(host) = host else {
            return;
        };
        let intents = self.intents.clone();
        // Revocation rewrites assets.json and rescans; run it off GPUI.
        cx.spawn(async move |cx| {
            let result = cx
                .background_executor()
                .spawn(async move { host.asset_service().revoke_asset(&target) })
                .await;
            cx.update(|cx| {
                intents.send(
                    AssetIntent::Error(result.err().map(|error| error.to_string())),
                    cx,
                );
            });
        })
        .detach();
    }

    /// Local content approvals, the application content folder and directory errors. Host
    /// wide, so it is shown only for Global scope; edits are local file-dialog actions.
    pub(super) fn section(
        &mut self,
        target: &Target,
        host: Option<&lotus_session::supervisor::Supervisor>,
        asset_error: Option<&str>,
        cx: &mut App,
    ) -> Option<AnyElement> {
        if *target != Target::Global {
            return None;
        }
        let host = host?;
        let theme = theme::palette(cx);
        let service = host.asset_service();
        let AssetListing {
            approvals,
            assets: listed,
            unavailable,
        } = asset_listing(host);
        let files = approvals.files();
        let folders = approvals.directories();
        // Handles the refresh worker has not listed yet read as pending
        // (E5): the listing is briefly after an approval.
        let mut rows: Vec<FormRow> =
            vec![self.content_row(service, theme, cx), self.approve_row(cx)];
        for (handle, _) in files.iter().chain(folders.iter()) {
            let kind = if files.contains_key(handle) {
                "File"
            } else {
                "Folder"
            };
            rows.push(self.asset_row(handle, kind, &listed, cx));
        }
        let mut section = div()
            .flex()
            .flex_col()
            .gap(crate::ui_scale::ui_px(8.0, cx))
            .child(
                div()
                    .font_weight(theme.heading_weight)
                    .text_size(crate::ui_scale::font_px(cx.theme().type_.size_small, cx))
                    .child("Content"),
            )
            .child(Form::new(LABEL_WIDTH).separators(true).rows(rows));
        for (handle, error) in unavailable {
            section = section.child(
                div()
                    .text_color(theme.warning)
                    .child(format!("{handle} is unavailable: {error}")),
            );
        }
        if let Some(error) = asset_error {
            section = section.child(
                div()
                    .text_color(theme.error)
                    .child(format!("Could not save the approval: {error}")),
            );
        }
        Some(section.into_any_element())
    }

    /// The application content folder with its refresh button.
    fn content_row(
        &self,
        service: &lotus_session::supervisor::AssetService,
        theme: theme::Palette,
        cx: &mut App,
    ) -> FormRow {
        let intents = self.intents.clone();
        FormRow::new(
            "Content folder",
            div()
                .flex()
                .items_center()
                .gap(crate::ui_scale::ui_px(8.0, cx))
                .child(
                    div()
                        .flex_1()
                        .text_size(crate::ui_scale::font_px(cx.theme().type_.size_small, cx))
                        .text_color(theme.text_secondary)
                        .child(service.content_directory().display().to_string()),
                )
                .child(
                    Button::new("assets-refresh", "Refresh").on_click(
                        move |_: &ClickEvent, _, cx| intents.send(AssetIntent::Refresh, cx),
                    ),
                ),
        )
    }

    /// The add-file and add-folder buttons.
    fn approve_row(&self, cx: &mut App) -> FormRow {
        let file_intents = self.intents.clone();
        let folder_intents = self.intents.clone();
        FormRow::new(
            "Approve",
            div()
                .flex()
                .items_center()
                .gap(crate::ui_scale::ui_px(8.0, cx))
                .child(Button::new("assets-add-file", "Add File…").on_click(
                    move |_: &ClickEvent, _, cx| file_intents.send(AssetIntent::AddFile, cx),
                ))
                .child(Button::new("assets-add-folder", "Add Folder…").on_click(
                    move |_: &ClickEvent, _, cx| folder_intents.send(AssetIntent::AddFolder, cx),
                )),
        )
    }

    /// One approved handle with its remove button; unlisted handles read as pending.
    fn asset_row(&self, handle: &str, kind: &str, listed: &[String], cx: &mut App) -> FormRow {
        let label = if is_listed(listed, handle) {
            handle.to_string()
        } else {
            format!("{handle} — Approved; refreshing…")
        };
        let id = SharedString::from(format!("assets-remove-{handle}"));
        let target = handle.to_string();
        let intents = self.intents.clone();
        FormRow::new(
            kind,
            div()
                .flex()
                .items_center()
                .gap(crate::ui_scale::ui_px(8.0, cx))
                .child(div().flex_1().child(label))
                .child(
                    Button::new(id, "Remove").on_click(move |_: &ClickEvent, _, cx| {
                        intents.send(AssetIntent::Remove(target.clone()), cx);
                    }),
                ),
        )
    }
}

/// Persists the asset panel's state through the desktop preferences,
/// mirroring `OpenPanelStates` for Open Content (E5).
pub(super) struct AssetPanelStore {
    pub(super) notify: Rc<dyn Fn(&mut App)>,
    pub(super) state: Rc<RefCell<PanelState>>,
}

impl silvestris::file_panel::PanelStateStore for AssetPanelStore {
    fn load(&self, _: &App) -> PanelState {
        self.state.borrow().clone()
    }

    fn save(&self, state: PanelState, cx: &mut App) {
        *self.state.borrow_mut() = state.clone();
        if let Some(prefs) = crate::desktop_preferences::get(cx) {
            prefs.update(cx, |prefs, cx| {
                prefs.mutate(cx, |store| {
                    store.values.assets_panel = state;
                });
            });
        }
        (self.notify)(cx);
    }
}

fn is_listed(listed: &[String], handle: &str) -> bool {
    listed
        .iter()
        .any(|entry| entry == handle || entry.starts_with(&format!("{handle}/")))
}

/// Approvals, cached listing, and unavailable directories for the assets pane.
fn asset_listing(host: &lotus_session::supervisor::Supervisor) -> AssetListing<'_> {
    let service = host.asset_service();
    AssetListing {
        approvals: service.local_approvals(),
        assets: service.assets(),
        unavailable: service.unavailable_asset_directories(),
    }
}

/// Approvals, cached listing, and unavailable directories for the assets pane.
struct AssetListing<'a> {
    approvals: lotus_session::supervisor::LocalApprovals<'a>,
    assets: Vec<String>,
    unavailable: std::collections::BTreeMap<String, String>,
}
