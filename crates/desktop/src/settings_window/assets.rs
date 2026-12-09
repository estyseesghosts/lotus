//! The asset section: approved directories and content files.

use super::shared::LABEL_WIDTH;
use super::ClickEvent;
use super::Context;
use super::SharedString;
use super::Target;
use crate::theme;
use gpui::{div, AnyElement};
use gpui::{IntoElement, ParentElement, Styled};
use silvestris::controls::Button;
use silvestris::preferences::{Form, FormRow};
use silvestris::ActiveTheme;

use super::SettingsWindow;

impl SettingsWindow {
    /// Local content approvals, the application content folder and directory errors. Host
    /// wide, so it is shown only for Global scope; edits are local file-dialog actions.
    pub(super) fn assets_section(&mut self, cx: &mut Context<'_, Self>) -> Option<AnyElement> {
        if self.target != Target::Global {
            return None;
        }
        let host = self.host.clone()?;
        let theme = theme::palette(cx);
        let service = host.asset_service();
        let AssetListing {
            approvals,
            assets: listed,
            unavailable,
        } = asset_listing(&host);
        let files = approvals.files();
        let folders = approvals.directories();
        // Handles the refresh worker has not listed yet read as pending
        // (E5): the listing is briefly after an approval.
        let mut rows: Vec<FormRow> = vec![content_row(service, theme, cx), approve_row(cx)];
        for (handle, _) in files.iter().chain(folders.iter()) {
            let kind = if files.contains_key(handle) {
                "File"
            } else {
                "Folder"
            };
            rows.push(asset_row(handle, kind, &listed, cx));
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
        if let Some(error) = &self.prefs.asset_error {
            section = section.child(
                div()
                    .text_color(theme.error)
                    .child(format!("Could not save the approval: {error}")),
            );
        }
        Some(section.into_any_element())
    }

    /// Approve a file or directory through the shared Silvestris open
    /// panel (E5), configured like Open Content. The durable write runs
    /// on the background executor, as before.
    fn add_asset(
        &mut self,
        directory: bool,
        window: &mut gpui::Window,
        cx: &mut Context<'_, Self>,
    ) {
        use silvestris::file_panel::OpenPanel;

        let Some(host) = self.host.clone() else {
            return;
        };
        let provider = std::rc::Rc::new(silvestris::file_panel::StdFsProvider::new());
        let start_directory = provider.home().unwrap_or_else(|| provider.root());
        let store = std::rc::Rc::new(AssetPanelStore {
            owner: cx.weak_entity(),
            state: self.assets.panel.clone(),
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
        let owner = cx.weak_entity();
        panel
            .on_finish(move |outcome, cx| {
                if !outcome.accepted() {
                    return;
                }
                let Some(path) = outcome.first_path().cloned() else {
                    return;
                };
                let host = host.clone();
                let owner = owner.clone();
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
                    drop(owner.update(cx, |view, cx| {
                        view.prefs.asset_error = result.err().map(|error| error.to_string());
                        cx.notify();
                    }));
                })
                .detach();
            })
            .run_modal(window, cx);
    }
}

/// Persists the asset panel's state through the main window's desktop
/// preferences, mirroring `OpenPanelStates` for Open Content (E5).
struct AssetPanelStore {
    owner: gpui::WeakEntity<SettingsWindow>,
    state: std::rc::Rc<std::cell::RefCell<silvestris::file_panel::PanelState>>,
}

impl silvestris::file_panel::PanelStateStore for AssetPanelStore {
    fn load(&self, _: &gpui::App) -> silvestris::file_panel::PanelState {
        self.state.borrow().clone()
    }

    fn save(&self, state: silvestris::file_panel::PanelState, cx: &mut gpui::App) {
        *self.state.borrow_mut() = state.clone();
        drop(self.owner.update(cx, move |_view, cx| {
            if let Some(prefs) = crate::desktop_preferences::get(cx) {
                let state = state.clone();
                prefs.update(cx, |prefs, cx| {
                    prefs.mutate(cx, |store| {
                        store.values.assets_panel = state;
                    });
                });
            }
            cx.notify();
        }));
    }
}

/// Whether `handle` or a file under it is in the cached listing.
/// The application content folder with its refresh button.
fn content_row(
    service: &lotus_session::supervisor::AssetService,
    theme: theme::Palette,
    cx: &mut Context<'_, SettingsWindow>,
) -> FormRow {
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
                Button::new("assets-refresh", "Refresh").on_click(cx.listener(
                    |view, _: &ClickEvent, _, cx| {
                        if let Some(host) = &view.host {
                            host.asset_service().refresh_assets();
                        }
                        cx.notify();
                    },
                )),
            ),
    )
}

/// The add-file and add-folder buttons.
fn approve_row(cx: &mut Context<'_, SettingsWindow>) -> FormRow {
    FormRow::new(
        "Approve",
        div()
            .flex()
            .items_center()
            .gap(crate::ui_scale::ui_px(8.0, cx))
            .child(Button::new("assets-add-file", "Add File…").on_click(
                cx.listener(|view, _: &ClickEvent, window, cx| view.add_asset(false, window, cx)),
            ))
            .child(Button::new("assets-add-folder", "Add Folder…").on_click(
                cx.listener(|view, _: &ClickEvent, window, cx| view.add_asset(true, window, cx)),
            )),
    )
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

/// One approved handle with its remove button; unlisted handles read as pending.
fn asset_row(
    handle: &str,
    kind: &str,
    listed: &[String],
    cx: &mut Context<'_, SettingsWindow>,
) -> FormRow {
    let label = if is_listed(listed, handle) {
        handle.to_string()
    } else {
        format!("{handle} — Approved; refreshing…")
    };
    let id = SharedString::from(format!("assets-remove-{handle}"));
    let target = handle.to_string();
    FormRow::new(
        kind,
        div()
            .flex()
            .items_center()
            .gap(crate::ui_scale::ui_px(8.0, cx))
            .child(div().flex_1().child(label))
            .child(Button::new(id, "Remove").on_click(cx.listener(
                move |view, _: &ClickEvent, _, cx| remove_asset(view, target.clone(), cx),
            ))),
    )
}

/// Revoke one approval off the GPUI thread and record any error.
fn remove_asset(view: &mut SettingsWindow, target: String, cx: &mut Context<'_, SettingsWindow>) {
    let Some(host) = view.host.clone() else {
        return;
    };
    // Revocation rewrites assets.json and rescans; run it off GPUI.
    cx.spawn(async move |view, cx| {
        let result = cx
            .background_executor()
            .spawn(async move { host.asset_service().revoke_asset(&target) })
            .await;
        view.update(cx, |view, cx| {
            view.prefs.asset_error = result.err().map(|error| error.to_string());
            cx.notify();
        })
        .ok();
    })
    .detach();
}
