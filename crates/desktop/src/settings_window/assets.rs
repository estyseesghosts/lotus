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
    pub(super) fn assets_section(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.target != Target::Global {
            return None;
        }
        let host = self.host.clone()?;
        let theme = theme::palette(cx);
        let (files, folders) = host.local_approvals();
        let unavailable = host.unavailable_asset_directories();
        let mut rows: Vec<FormRow> = Vec::new();
        rows.push(FormRow::new(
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
                        .child(host.content_directory().display().to_string()),
                )
                .child(
                    Button::new("assets-refresh", "Refresh").on_click(cx.listener(
                        |view, _: &ClickEvent, _, cx| {
                            if let Some(host) = &view.host {
                                host.refresh_assets();
                            }
                            cx.notify();
                        },
                    )),
                ),
        ));
        rows.push(FormRow::new(
            "Approve",
            div()
                .flex()
                .items_center()
                .gap(crate::ui_scale::ui_px(8.0, cx))
                .child(
                    Button::new("assets-add-file", "Add File…").on_click(
                        cx.listener(|view, _: &ClickEvent, _, cx| view.add_asset(false, cx)),
                    ),
                )
                .child(
                    Button::new("assets-add-folder", "Add Folder…").on_click(
                        cx.listener(|view, _: &ClickEvent, _, cx| view.add_asset(true, cx)),
                    ),
                ),
        ));
        for (handle, _) in files.iter().chain(folders.iter()) {
            let id = SharedString::from(format!("assets-remove-{handle}"));
            let target = handle.clone();
            rows.push(FormRow::new(
                if files.contains_key(handle) {
                    "File"
                } else {
                    "Folder"
                },
                div()
                    .flex()
                    .items_center()
                    .gap(crate::ui_scale::ui_px(8.0, cx))
                    .child(div().flex_1().child(handle.clone()))
                    .child(Button::new(id, "Remove").on_click(cx.listener(
                        move |view, _: &ClickEvent, _, cx| {
                            let Some(host) = view.host.clone() else {
                                return;
                            };
                            let target = target.clone();
                            // Revocation rewrites assets.json and rescans; run it off GPUI.
                            cx.spawn(async move |view, cx| {
                                let result = cx
                                    .background_executor()
                                    .spawn(async move { host.revoke_asset(&target) })
                                    .await;
                                let _ = view.update(cx, |view, cx| {
                                    view.prefs.asset_error =
                                        result.err().map(|error| error.to_string());
                                    cx.notify();
                                });
                            })
                            .detach();
                        },
                    ))),
            ));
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

    /// Approve a file or directory chosen in the system picker. Runs off the render path;
    /// a failed durable write is reported instead of showing the handle as approved.
    fn add_asset(&mut self, directory: bool, cx: &mut Context<Self>) {
        let Some(host) = self.host.clone() else {
            return;
        };
        let prompt = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: !directory,
            directories: directory,
            multiple: false,
            prompt: Some(if directory {
                "Approve a folder (its direct .3dsx files become assets)".into()
            } else {
                "Approve homebrew (.3dsx)".into()
            }),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = prompt.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            // The durable write and the catalog rescan touch the filesystem; keep them
            // off GPUI so a slow or unavailable directory cannot stall the window.
            let result = cx
                .background_executor()
                .spawn(async move {
                    if directory {
                        host.approve_asset_directory(&path)
                    } else {
                        host.approve_local_asset(&path)
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.prefs.asset_error = result.err().map(|error| error.to_string());
                cx.notify();
            });
        })
        .detach();
    }
}
