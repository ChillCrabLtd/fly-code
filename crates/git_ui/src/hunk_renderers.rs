//! The buttons on the changes of a diff between the working tree, the index and `HEAD`.

use buffer_diff::DiffHunkStatus;
use editor::{DiffHunkRenderer, Editor};
use gpui::{AnyElement, App, Entity};
use project::project_settings::ProjectSettings;
use settings::Settings;
use std::ops::Range;
use ui::{Tooltip, Window, prelude::*};

/// Offers to unstage a change.
pub(crate) struct StagedDiffHunkRenderer;

impl DiffHunkRenderer for StagedDiffHunkRenderer {
    fn render_hunk_controls(
        &self,
        row: u32,
        status: &DiffHunkStatus,
        hunk_range: Range<editor::Anchor>,
        _is_created_file: bool,
        editor: &Entity<Editor>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        if !ProjectSettings::get_global(cx)
            .git
            .show_stage_restore_buttons
        {
            return None;
        }
        let hunk_range = hunk_range.start..hunk_range.start;
        let controls = h_flex()
            .gap_0p5()
            .child(
                Button::new(("unstage", row as u64), "Unstage")
                    .size(ButtonSize::Compact)
                    .alpha(if status.is_pending() { 0.66 } else { 1.0 })
                    .tooltip(Tooltip::text("Unstage Hunk"))
                    .on_click({
                        let editor = editor.clone();
                        move |_event, window, cx| {
                            editor.update(cx, |editor, cx| {
                                editor.stage_or_unstage_diff_hunks(
                                    false,
                                    vec![hunk_range.clone()],
                                    window,
                                    cx,
                                );
                            });
                        }
                    }),
            )
            .into_any_element();
        Some(controls)
    }
}

/// Offers to stage a change or to throw it away.
pub(crate) struct UnstagedDiffHunkRenderer;

impl DiffHunkRenderer for UnstagedDiffHunkRenderer {
    fn render_hunk_controls(
        &self,
        row: u32,
        status: &DiffHunkStatus,
        hunk_range: Range<editor::Anchor>,
        is_created_file: bool,
        editor: &Entity<Editor>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        if !ProjectSettings::get_global(cx)
            .git
            .show_stage_restore_buttons
        {
            return None;
        }
        let hunk_range_for_restore = hunk_range.clone();
        let hunk_range = hunk_range.start..hunk_range.start;
        let controls = h_flex()
            .gap_0p5()
            .child(
                Button::new(("stage", row as u64), "Stage")
                    .size(ButtonSize::Compact)
                    .alpha(if status.is_pending() { 0.66 } else { 1.0 })
                    .tooltip(Tooltip::text("Stage Hunk"))
                    .on_click({
                        let editor = editor.clone();
                        move |_event, window, cx| {
                            editor.update(cx, |editor, cx| {
                                editor.stage_or_unstage_diff_hunks(
                                    true,
                                    vec![hunk_range.clone()],
                                    window,
                                    cx,
                                );
                            });
                        }
                    }),
            )
            .child(
                Button::new(("restore", row as u64), "Restore")
                    .size(ButtonSize::Compact)
                    .tooltip(Tooltip::text("Restore Hunk"))
                    .on_click({
                        let editor = editor.clone();
                        let hunk_range = hunk_range_for_restore;
                        move |_event, window, cx| {
                            editor.update(cx, |editor, cx| {
                                let snapshot = editor.buffer().read(cx).snapshot(cx);
                                let hunks: Vec<_> = editor
                                    .diff_hunks_in_ranges(
                                        std::slice::from_ref(&hunk_range),
                                        &snapshot,
                                    )
                                    .collect();
                                if !hunks.is_empty() {
                                    editor.apply_restore(hunks, window, cx);
                                }
                            });
                        }
                    })
                    .disabled(is_created_file),
            )
            .into_any_element();
        Some(controls)
    }

    fn render_hunk_as_staged(&self, _status: &DiffHunkStatus, _cx: &App) -> bool {
        false
    }
}
