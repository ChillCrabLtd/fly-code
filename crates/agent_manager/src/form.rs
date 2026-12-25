//! The parts that the forms of the manager share.

use editor::{Editor, EditorEvent};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyContext, ScrollHandle, Task,
    Window,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use ui::{
    ToggleButtonGroup, ToggleButtonGroupSize, ToggleButtonGroupStyle, ToggleButtonSimple, Tooltip,
    WithScrollbar as _, prelude::*,
};

use crate::{CONTENT_WIDTH, Scope};

const FIELDS_WIDTH: Pixels = px(560.);
/// The distance between fields in the tab order, with room for the rows of [`KeyValues`].
pub(crate) const TAB_STEP: isize = 1000;
/// Groups with the same index share one order, so the form has one that nothing else uses.
const TAB_GROUP: isize = TAB_STEP;
const SCOPE_TAB_INDEX: isize = 100 * TAB_STEP;

/// What a form tells the manager that shows it.
pub(crate) enum FormEvent {
    Cancelled,
    Saved(crate::RowId),
}

/// A form that replaces the page of the manager while it is open.
pub(crate) trait Form: Render + EventEmitter<FormEvent> + Focusable + Sized {
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>);
    fn chrome(&self) -> &FormChrome;
    fn chrome_mut(&mut self) -> &mut FormChrome;

    /// Shows the outcome of saving, which emits an event if it worked.
    fn finish(
        &mut self,
        saved: Task<anyhow::Result<()>>,
        row: crate::RowId,
        cx: &mut Context<Self>,
    ) {
        let task = cx.spawn(async move |this, cx| {
            let result = saved.await;
            this.update(cx, |this, cx| {
                this.chrome_mut().saving = None;
                match result {
                    Ok(()) => cx.emit(FormEvent::Saved(row)),
                    Err(error) => this.chrome_mut().error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
            .ok();
        });
        let chrome = self.chrome_mut();
        chrome.error = None;
        chrome.saving = Some(task);
        cx.notify();
    }

    fn fail(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.chrome_mut().error = Some(message.into());
        cx.notify();
    }
}

/// The title, the buttons and the state around the fields of a form.
pub(crate) struct FormChrome {
    pub title: SharedString,
    pub description: SharedString,
    pub back_label: &'static str,
    pub save_label: &'static str,
    error: Option<SharedString>,
    saving: Option<Task<()>>,
    container_focus: FocusHandle,
    cancel_focus: FocusHandle,
    save_focus: FocusHandle,
    scroll_handle: ScrollHandle,
}

impl FormChrome {
    pub fn new(
        title: impl Into<SharedString>,
        description: impl Into<SharedString>,
        back_label: &'static str,
        save_label: &'static str,
        cx: &mut App,
    ) -> Self {
        Self {
            title: title.into(),
            description: description.into(),
            back_label,
            save_label,
            error: None,
            saving: None,
            container_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle().tab_index(isize::MAX - 1).tab_stop(true),
            save_focus: cx.focus_handle().tab_index(isize::MAX).tab_stop(true),
            scroll_handle: ScrollHandle::new(),
        }
    }

    /// Moves the focus to the next or the previous control, and around the ends of the form.
    fn move_focus(&self, is_forward: bool, window: &mut Window, cx: &mut App) {
        if is_forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        let container = self.container_focus.clone();
        let last = self.save_focus.clone();
        window.defer(cx, move |window, cx| {
            if !container.is_focused(window) && container.contains_focused(window, cx) {
                return;
            }
            if is_forward {
                container.focus(window, cx);
                window.focus_next(cx);
            } else {
                last.focus(window, cx);
            }
        });
    }

    pub fn render<F: Form>(
        &self,
        fields: impl IntoElement,
        window: &mut Window,
        cx: &mut Context<F>,
    ) -> AnyElement {
        let is_saving = self.saving.is_some();
        let mut key_context = KeyContext::default();
        key_context.add("AgentManagerForm");
        v_flex()
            .size_full()
            .key_context(key_context)
            .track_focus(&self.container_focus)
            .tab_index(TAB_GROUP)
            .tab_group()
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| {
                let is_in_text = window
                    .context_stack()
                    .iter()
                    .any(|context| context.contains("Editor"));
                if !is_in_text {
                    cx.propagate();
                } else if this.chrome().saving.is_none() {
                    this.save(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &menu::SecondaryConfirm, window, cx| {
                if this.chrome().saving.is_none() {
                    this.save(window, cx);
                }
            }))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(FormEvent::Cancelled)))
            .on_action(cx.listener(|this, _: &menu::SelectNext, window, cx| {
                this.chrome().move_focus(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &menu::SelectPrevious, window, cx| {
                this.chrome().move_focus(false, window, cx);
            }))
            .child(
                div()
                    .id("agent-manager-form")
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll_handle)
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(CONTENT_WIDTH)
                            .mx_auto()
                            .px_4()
                            .pt_4()
                            .pb_8()
                            .gap_5()
                            .child(
                                v_flex()
                                    .gap_2()
                                    .child(
                                        h_flex().ml_neg_1().child(
                                            Button::new("form-back", self.back_label)
                                                .label_size(LabelSize::Small)
                                                .color(Color::Muted)
                                                .start_icon(
                                                    Icon::new(IconName::ArrowLeft)
                                                        .size(IconSize::Small)
                                                        .color(Color::Muted),
                                                )
                                                .tooltip(Tooltip::for_action_title(
                                                    "Go Back without Saving",
                                                    &menu::Cancel,
                                                ))
                                                .on_click(cx.listener(|_, _, _, cx| {
                                                    cx.emit(FormEvent::Cancelled)
                                                })),
                                        ),
                                    )
                                    .child(
                                        v_flex()
                                            .gap_0p5()
                                            .child(
                                                Headline::new(self.title.clone())
                                                    .size(HeadlineSize::Small),
                                            )
                                            .child(
                                                Label::new(self.description.clone())
                                                    .size(LabelSize::Small)
                                                    .color(Color::Muted),
                                            ),
                                    ),
                            )
                            .child(div().w_full().max_w(FIELDS_WIDTH).child(fields))
                            .children(self.error.clone().map(|error| {
                                h_flex()
                                    .w_full()
                                    .items_start()
                                    .gap_2()
                                    .child(
                                        h_flex().h_5().child(
                                            Icon::new(IconName::XCircle)
                                                .size(IconSize::Small)
                                                .color(Color::Error),
                                        ),
                                    )
                                    .child(
                                        div().flex_1().min_w_0().child(
                                            Label::new(error)
                                                .size(LabelSize::Small)
                                                .color(Color::Error),
                                        ),
                                    )
                            }))
                            .child(
                                h_flex()
                                    .w_full()
                                    .max_w(FIELDS_WIDTH)
                                    .justify_end()
                                    .gap_2()
                                    .child(focus_ring(
                                        &self.cancel_focus,
                                        Button::new("form-cancel", "Cancel")
                                            .style(ButtonStyle::Subtle)
                                            .size(ButtonSize::Medium)
                                            .track_focus(&self.cancel_focus)
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                cx.emit(FormEvent::Cancelled)
                                            })),
                                        window,
                                        cx,
                                    ))
                                    .child(focus_ring(
                                        &self.save_focus,
                                        Button::new("form-save", self.save_label)
                                            .style(ButtonStyle::Tinted(ui::TintColor::Accent))
                                            .size(ButtonSize::Medium)
                                            .track_focus(&self.save_focus)
                                            .disabled(is_saving)
                                            .tooltip(Tooltip::for_action_title(
                                                self.save_label,
                                                &menu::SecondaryConfirm,
                                            ))
                                            .loading(is_saving)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.save(window, cx);
                                            })),
                                        window,
                                        cx,
                                    )),
                            ),
                    )
                    .vertical_scrollbar_for(&self.scroll_handle, window, cx),
            )
            .into_any_element()
    }
}

/// Shows the focus of a button whose style has no border of its own.
fn focus_ring(
    focus_handle: &FocusHandle,
    button: impl IntoElement,
    window: &Window,
    cx: &App,
) -> Div {
    div()
        .rounded_md()
        .border_1()
        .border_color(if focus_handle.is_focused(window) {
            cx.theme().colors().border_focused
        } else {
            gpui::transparent_black()
        })
        .child(button)
}

/// A single line of text with a message for what is wrong with it.
pub(crate) struct TextField {
    pub editor: Entity<Editor>,
    error: Rc<RefCell<Option<SharedString>>>,
    /// `Some` if the text can be hidden, with whether it is.
    masked: Option<Rc<Cell<bool>>>,
}

impl TextField {
    pub fn new<V: 'static>(
        placeholder: &str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text(placeholder, window, cx);
            if !text.is_empty() {
                editor.set_text(text, window, cx);
            }
            editor
        });
        let error = Rc::new(RefCell::new(None));
        cx.subscribe(&editor, {
            let error = error.clone();
            move |_, _, event, cx| {
                if matches!(event, EditorEvent::BufferEdited) {
                    error.take();
                    cx.notify();
                }
            }
        })
        .detach();
        Self {
            editor,
            error,
            masked: None,
        }
    }

    pub fn secret(mut self, is_masked: bool, cx: &mut App) -> Self {
        self.masked = Some(Rc::new(Cell::new(is_masked)));
        self.editor
            .update(cx, |editor, cx| editor.set_masked(is_masked, cx));
        self
    }

    pub fn text(&self, cx: &App) -> String {
        self.editor.read(cx).text(cx).trim().to_string()
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.editor.focus_handle(cx).focus(window, cx);
    }

    /// Keeps the message for a value that is not valid, and moves the focus to the field.
    pub fn accept<T>(
        &self,
        result: Result<T, SharedString>,
        is_valid: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<T> {
        match result {
            Ok(value) => {
                self.error.take();
                Some(value)
            }
            Err(error) => {
                self.error.replace(Some(error));
                if std::mem::take(is_valid) {
                    self.focus(window, cx);
                }
                None
            }
        }
    }

    /// Draws the field. `tab_index` is its place in the order of the form.
    pub fn render(&self, tab_index: isize, window: &Window, cx: &App) -> Div {
        let colors = cx.theme().colors();
        let focus_handle = self
            .editor
            .focus_handle(cx)
            .tab_index(tab_index)
            .tab_stop(true);
        let error = self.error.borrow().clone();
        let border_color = if error.is_some() {
            cx.theme().status().error_border
        } else if focus_handle.contains_focused(window, cx) {
            colors.border_focused
        } else {
            colors.border
        };
        v_flex()
            .w_full()
            .min_w_0()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .h_8()
                    .px_2()
                    .gap_1()
                    .rounded_md()
                    .border_1()
                    .border_color(border_color)
                    .bg(colors.editor_background)
                    .track_focus(&focus_handle)
                    .child(div().flex_1().min_w_0().child(self.editor.clone()))
                    .children(self.masked.clone().map(|masked| {
                        let editor = self.editor.clone();
                        let (icon, label) = if masked.get() {
                            (IconName::Eye, "Show")
                        } else {
                            (IconName::EyeOff, "Hide")
                        };
                        IconButton::new(("toggle-mask", editor.entity_id()), icon)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Muted)
                            .tab_index(tab_index)
                            .aria_label(label)
                            .tooltip(Tooltip::text(label))
                            .on_click(move |_, window, cx| {
                                masked.set(!masked.get());
                                editor.update(cx, |editor, cx| {
                                    editor.set_masked(masked.get(), cx);
                                });
                                window.refresh();
                            })
                    })),
            )
            .children(
                error.map(|error| Label::new(error).size(LabelSize::Small).color(Color::Error)),
            )
    }
}

/// A labelled part of a form.
pub(crate) fn field(
    label: impl Into<SharedString>,
    hint: Option<SharedString>,
    control: impl IntoElement,
) -> Div {
    v_flex()
        .w_full()
        .min_w_0()
        .gap_1p5()
        .child(
            v_flex()
                .child(Label::new(label).size(LabelSize::Small))
                .children(
                    hint.map(|hint| Label::new(hint).size(LabelSize::Small).color(Color::Muted)),
                ),
        )
        .child(control)
}

/// The choice of where a server or a skill is saved.
pub(crate) fn scope_field<V: 'static>(
    selected: Scope,
    hint: impl Into<SharedString>,
    on_select: fn(&mut V, Scope, &mut Context<V>),
    cx: &mut Context<V>,
) -> Div {
    let buttons = Scope::ALL.map(|scope| {
        ToggleButtonSimple::new(
            scope.label(),
            cx.listener(move |this, _, _, cx| {
                on_select(this, scope, cx);
                cx.notify();
            }),
        )
    });
    field(
        "Available In",
        Some(hint.into()),
        h_flex().child(segmented(
            "form-scope",
            SCOPE_TAB_INDEX,
            buttons,
            selected as usize,
        )),
    )
}

/// A row of exclusive choices.
pub(crate) fn segmented<const COUNT: usize>(
    id: &'static str,
    mut tab_index: isize,
    buttons: [ToggleButtonSimple; COUNT],
    selected: usize,
) -> impl IntoElement {
    ToggleButtonGroup::single_row(id, buttons)
        .style(ToggleButtonGroupStyle::Outlined)
        .size(ToggleButtonGroupSize::Custom(rems_from_px(28_f32)))
        .label_size(LabelSize::Small)
        .auto_width()
        .tab_index(&mut tab_index)
        .selected_index(selected)
}

/// Rows of names and values, such as environment variables or headers.
pub(crate) struct KeyValues {
    id: &'static str,
    add_label: &'static str,
    key_placeholder: &'static str,
    rows: Vec<(TextField, TextField)>,
    add_focus: FocusHandle,
}

impl KeyValues {
    pub fn new<V: 'static>(
        id: &'static str,
        add_label: &'static str,
        key_placeholder: &'static str,
        values: impl IntoIterator<Item = (String, String)>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let mut values = values.into_iter().collect::<Vec<_>>();
        values.sort();
        let rows = values
            .iter()
            .map(|(key, value)| {
                (
                    TextField::new(key_placeholder, key, window, cx),
                    TextField::new("Value", value, window, cx).secret(true, cx),
                )
            })
            .collect();
        Self {
            id,
            add_label,
            key_placeholder,
            rows,
            add_focus: cx.focus_handle(),
        }
    }

    /// Returns the rows that have a name.
    pub fn values(
        &mut self,
        is_valid: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) -> collections::HashMap<String, String> {
        let mut values = collections::HashMap::default();
        for (key, value) in &mut self.rows {
            let name = key.text(cx);
            let text = value.text(cx);
            let result = if name.is_empty() && !text.is_empty() {
                Err("Enter a name.".into())
            } else if values.contains_key(&name) {
                Err("This name is already used.".into())
            } else {
                Ok(())
            };
            key.accept(result, is_valid, window, cx);
            if !name.is_empty() {
                values.insert(name, text);
            }
        }
        values
    }

    pub fn render<V: 'static>(
        &self,
        tab_index: isize,
        rows: fn(&mut V) -> &mut Self,
        window: &Window,
        cx: &mut Context<V>,
    ) -> Div {
        v_flex()
            .w_full()
            .gap_2()
            .children(self.rows.iter().enumerate().map(|(index, (key, value))| {
                let tab_index = tab_index + index as isize * 3;
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_2()
                    .child(
                        key.render(tab_index, window, cx)
                            .flex_1()
                            .flex_basis(relative(0.)),
                    )
                    .child(
                        value
                            .render(tab_index + 1, window, cx)
                            .flex_1()
                            .flex_basis(relative(0.)),
                    )
                    .child(
                        h_flex().h_8().child(
                            IconButton::new((self.id, index), IconName::Close)
                                .icon_size(IconSize::Small)
                                .icon_color(Color::Muted)
                                .tab_index(tab_index + 2)
                                .aria_label("Remove")
                                .tooltip(Tooltip::text("Remove"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let this = rows(this);
                                    if index < this.rows.len() {
                                        this.rows.remove(index);
                                    }
                                    this.add_focus.focus(window, cx);
                                    cx.notify();
                                })),
                        ),
                    )
            }))
            .child(
                h_flex().child(
                    Button::new(self.id, self.add_label)
                        .style(ButtonStyle::Outlined)
                        .label_size(LabelSize::Small)
                        .track_focus(
                            &self
                                .add_focus
                                .clone()
                                .tab_index(tab_index + self.rows.len() as isize * 3)
                                .tab_stop(true),
                        )
                        .start_icon(
                            Icon::new(IconName::Plus)
                                .size(IconSize::Small)
                                .color(Color::Muted),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let placeholder = rows(this).key_placeholder;
                            let key = TextField::new(placeholder, "", window, cx);
                            let value = TextField::new("Value", "", window, cx).secret(true, cx);
                            key.focus(window, cx);
                            rows(this).rows.push((key, value));
                            cx.notify();
                        })),
                ),
            )
    }
}
