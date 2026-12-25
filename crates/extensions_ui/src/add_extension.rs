//! The dialog that says what an extension from outside is before it is installed.

use editor::{Editor, EditorEvent};
use extension_host::{
    ExtensionSource, ExtensionStore, PreparedExtension, UpdatePause, parse_archive_address,
};
use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Render, Task,
    WeakEntity, Window,
};
use ui::{KeyBinding, prelude::*};
use util::ResultExt as _;
use workspace::{ModalView, Workspace};

use crate::{open_page, row::describe_source, single_line_editor};

const WIDTH: Pixels = px(440.);
/// What a narrow window keeps free on both sides of the dialog together.
const MARGINS: Pixels = px(24.);
const LABEL_WIDTH: Pixels = px(76.);
/// Longer texts of a manifest would push the rest of the dialog away.
const MAX_TEXT_LENGTH: usize = 200;

enum Step {
    Address {
        editor: Entity<Editor>,
        error: Option<SharedString>,
        download: Option<Task<()>>,
    },
    Confirmation {
        prepared: PreparedExtension,
        _pause: UpdatePause,
    },
}

pub(crate) struct AddExtensionModal {
    workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
    step: Step,
}

impl AddExtensionModal {
    pub fn open_for_address(
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let handle = cx.weak_entity();
        workspace.toggle_modal(window, cx, |window, cx| {
            let editor = cx
                .new(|cx| single_line_editor("https://example.com/my-language.tar.gz", window, cx));
            cx.subscribe(&editor, |this: &mut Self, _, event, cx| {
                if let (EditorEvent::BufferEdited, Step::Address { error, .. }) =
                    (event, &mut this.step)
                {
                    *error = None;
                    cx.notify();
                }
            })
            .detach();
            Self {
                workspace: handle,
                focus_handle: cx.focus_handle(),
                step: Step::Address {
                    editor,
                    error: None,
                    download: None,
                },
            }
        });
    }

    pub fn open(
        workspace: &mut Workspace,
        prepared: PreparedExtension,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let handle = cx.weak_entity();
        let _pause = ExtensionStore::global(cx).read(cx).pause_updates();
        workspace.toggle_modal(window, cx, |_, cx| Self {
            workspace: handle,
            focus_handle: cx.focus_handle(),
            step: Step::Confirmation { prepared, _pause },
        });
    }

    fn cancel(&mut self, _: &menu::Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn confirm(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        match &self.step {
            Step::Address { .. } => self.download(window, cx),
            Step::Confirmation { .. } => self.install(window, cx),
        }
    }

    fn download(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Step::Address {
            editor,
            error,
            download,
        } = &mut self.step
        else {
            return;
        };
        let text = editor.read(cx).text(cx);
        if download.is_some() || text.trim().is_empty() {
            return;
        }
        cx.notify();
        let address = match parse_archive_address(&text) {
            Ok(address) => address,
            Err(problem) => {
                *error = Some(problem.to_string().into());
                return;
            }
        };
        *error = None;
        let preparation = ExtensionStore::global(cx).update(cx, |store, cx| {
            store.prepare_extension_from_address(address, cx)
        });
        *download = Some(cx.spawn_in(window, async move |this, cx| {
            let result = preparation.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(prepared) => {
                        let _pause = ExtensionStore::global(cx).read(cx).pause_updates();
                        this.step = Step::Confirmation { prepared, _pause };
                        this.focus_handle.focus(window, cx);
                    }
                    Err(problem) => {
                        log::warn!("could not load an extension: {problem:#}");
                        if let Step::Address {
                            error, download, ..
                        } = &mut this.step
                        {
                            *error = Some(problem.to_string().into());
                            *download = None;
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let step = std::mem::replace(
            &mut self.step,
            Step::Address {
                editor: cx.new(|cx| single_line_editor("", window, cx)),
                error: None,
                download: None,
            },
        );
        let Step::Confirmation { prepared, _pause } = step else {
            return;
        };
        let extension_id = prepared.manifest().id.clone();
        let name = shorten(&prepared.manifest().name);
        let installation = ExtensionStore::global(cx).update(cx, |store, cx| {
            store.install_prepared_extension(prepared, cx)
        });
        let workspace = self.workspace.clone();
        window
            .spawn(cx, async move |cx| {
                let result = installation.await;
                workspace
                    .update_in(cx, |workspace, window, cx| match result {
                        Ok(()) => open_page(workspace, Some(&extension_id), window, cx),
                        Err(error) => {
                            workspace.show_error(format!("{name} was not added. {error}"), cx);
                        }
                    })
                    .log_err();
            })
            .detach();
        cx.emit(DismissEvent);
    }

    fn render_address(
        &self,
        editor: &Entity<Editor>,
        error: Option<&SharedString>,
        is_loading: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let colors = cx.theme().colors();
        v_flex()
            .w_full()
            .gap_2()
            .child(Headline::new("Add Extension from Address").size(HeadlineSize::XSmall))
            .child(
                h_flex()
                    .w_full()
                    .h_8()
                    .px_2()
                    .rounded_md()
                    .border_1()
                    .border_color(if error.is_some() {
                        cx.theme().status().error_border
                    } else {
                        colors.border_focused
                    })
                    .bg(colors.editor_background)
                    .child(div().flex_1().min_w_0().child(editor.clone())),
            )
            .child(match error {
                Some(error) => Label::new(error.clone())
                    .size(LabelSize::Small)
                    .color(Color::Error),
                None => Label::new(
                    "The address of a .tar.gz archive. Fly Code remembers it, so that you can \
                     update the extension later.",
                )
                .size(LabelSize::Small)
                .color(Color::Muted),
            })
            .child(self.render_buttons("Continue", is_loading, cx))
    }

    fn render_confirmation(&self, prepared: &PreparedExtension, cx: &mut Context<Self>) -> Div {
        let manifest = prepared.manifest();
        let store = ExtensionStore::global(cx).read(cx);
        let languages = prepared.languages().names.join(", ");
        let has_program = manifest.lib.kind.is_some();
        let facts = [
            ("ID", manifest.id.to_string()),
            ("Version", shorten(&manifest.version)),
            (
                "Languages",
                if languages.is_empty() {
                    "None of its own".to_string()
                } else {
                    shorten(&languages)
                },
            ),
            ("Source", describe_source(prepared.source())),
        ];

        let installed = store.installed_extensions().get(&manifest.id);
        let is_official = store
            .catalog()
            .is_some_and(|catalog| catalog.extension(&manifest.id).is_some())
            || installed.is_some_and(|installed| installed.source == ExtensionSource::Official);
        let replacement = match installed {
            Some(installed) if installed.source != ExtensionSource::Official => Some(format!(
                "It replaces version {} that you have now.",
                shorten(&installed.manifest.version)
            )),
            _ if is_official => Some(
                "It takes the place of the official extension with the same ID, and does not get \
                 the updates of that one."
                    .to_string(),
            ),
            _ => None,
        };
        let mut warning = String::new();
        if prepared.is_built_here() {
            warning.push_str("Fly Code builds it now, which runs programs from this folder. ");
        }
        if has_program {
            warning.push_str(
                "The extension contains a program. It can use the internet, read the files of your \
                 projects, and download and start other programs, which have access to everything \
                 that you have access to. ",
            );
        } else if prepared.languages().has_tasks {
            warning
                .push_str("The extension offers tasks, which run commands when you start them. ");
        }
        warning.push_str("Only install it if you trust its source.");

        let button = if prepared.is_built_here() {
            "Build and Install"
        } else {
            "Install"
        };
        v_flex()
            .w_full()
            .gap_3()
            .child(
                Headline::new(format!("Install “{}”?", shorten(&manifest.name)))
                    .size(HeadlineSize::XSmall),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .children(facts.into_iter().map(|(label, text)| {
                        h_flex()
                            .w_full()
                            .items_start()
                            .gap_2()
                            .child(div().flex_none().w(LABEL_WIDTH).child(
                                Label::new(label).size(LabelSize::Small).color(Color::Muted),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Label::new(text).size(LabelSize::Small)),
                            )
                    })),
            )
            .children(replacement.map(|text| Label::new(text).size(LabelSize::Small)))
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_2()
                    .child(
                        h_flex().flex_none().h_4().child(
                            Icon::new(IconName::Warning)
                                .size(IconSize::Small)
                                .color(Color::Warning),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(warning).size(LabelSize::Small)),
                    ),
            )
            .child(self.render_buttons(button, false, cx))
    }

    fn render_buttons(
        &self,
        confirm_label: &'static str,
        is_loading: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focus_handle = self.focus_handle(cx);
        h_flex()
            .w_full()
            .pt_1()
            .gap_2()
            .justify_end()
            .child(
                Button::new("cancel", "Cancel")
                    .label_size(LabelSize::Small)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.cancel(&menu::Cancel, window, cx);
                    })),
            )
            .child(
                Button::new("confirm", confirm_label)
                    .style(ButtonStyle::Filled)
                    .label_size(LabelSize::Small)
                    .loading(is_loading)
                    .disabled(is_loading)
                    .key_binding(
                        KeyBinding::for_action_in(&menu::Confirm, &focus_handle, cx)
                            .size(rems_from_px(12_f32)),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.confirm(&menu::Confirm, window, cx);
                    })),
            )
    }
}

/// Makes a text of a manifest fit into one place, whatever its author wrote.
pub(crate) fn shorten(text: &str) -> String {
    let is_invisible = |c: char| matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}');
    let text = text
        .split(|c: char| c.is_whitespace() || c.is_control() || is_invisible(c))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    util::truncate_and_trailoff(&text, MAX_TEXT_LENGTH)
}

impl EventEmitter<DismissEvent> for AddExtensionModal {}
impl ModalView for AddExtensionModal {}

impl Focusable for AddExtensionModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.step {
            Step::Address { editor, .. } => editor.focus_handle(cx),
            Step::Confirmation { .. } => self.focus_handle.clone(),
        }
    }
}

impl Render for AddExtensionModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let available_width = window.viewport_size().width - MARGINS;
        let content = match &self.step {
            Step::Address {
                editor,
                error,
                download,
            } => self.render_address(editor, error.as_ref(), download.is_some(), cx),
            Step::Confirmation { prepared, .. } => self.render_confirmation(prepared, cx),
        };
        v_flex()
            .key_context("AddExtensionModal")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::confirm))
            .elevation_3(cx)
            .w(WIDTH.min(available_width))
            .p_4()
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_texts_of_a_manifest_stay_on_one_line() {
        assert_eq!(shorten("  A\n\nlanguage\u{7} "), "A language");
        assert_eq!(
            shorten("\u{202e}A"),
            "A",
            "the text could be shown reversed"
        );
        assert!(shorten(&"a".repeat(10_000)).chars().count() <= MAX_TEXT_LENGTH + 1);
    }
}
