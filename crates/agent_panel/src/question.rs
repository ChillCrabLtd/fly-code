//! Questions that the agent asks with a form, or by asking to open a web page.

use crate::{
    AgentPanel, View,
    connections::AgentConnections,
    prose::{MAX_CONTENT_WIDTH, code_font},
    thread_view::ThreadView,
    tray::tray_card,
};
use acp_thread::{
    AcpThread, Elicitation, ElicitationEntryId, ElicitationStatus, ElicitationStore,
    is_renderable_elicitation_property,
};
use agent_client_protocol::v2::schema as acp_v2;
use editor::{Editor, EditorEvent};
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, ScrollHandle, SharedString,
    Subscription, Window,
};
use project::AgentId;
use std::collections::BTreeMap;
use ui::{Checkbox, KeyBinding, TintColor, ToggleState, Tooltip, prelude::*};

/// Where a question of the agent is kept until it is answered.
#[derive(Clone)]
pub(crate) enum QuestionOwner {
    Session(Entity<AcpThread>),
    /// The question came with a request that belongs to no session, such as signing in.
    Connection(Entity<ElicitationStore>),
}

impl QuestionOwner {
    fn elicitation<'a>(&self, id: &ElicitationEntryId, cx: &'a App) -> Option<&'a Elicitation> {
        let (_, elicitation) = match self {
            Self::Session(thread) => thread.read(cx).elicitation(id)?,
            Self::Connection(store) => store.read(cx).elicitation(id)?,
        };
        Some(elicitation)
    }

    fn respond(&self, id: &ElicitationEntryId, action: acp_v2::ElicitationAction, cx: &mut App) {
        let response = acp_v2::CreateElicitationResponse::new(action);
        match self {
            Self::Session(thread) => thread.update(cx, |thread, cx| {
                thread.respond_to_elicitation(id, response, cx)
            }),
            Self::Connection(store) => store.update(cx, |store, cx| {
                store.respond_to_elicitation(id, response, cx)
            }),
        }
    }
}

/// A question that waits for the user.
pub(crate) struct Question {
    owner: QuestionOwner,
    id: ElicitationEntryId,
    agent_name: SharedString,
    message: SharedString,
    content: Content,
    /// Whether the user has tried to send the answer, so that mistakes are shown.
    shows_errors: bool,
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

enum Content {
    Form {
        title: Option<SharedString>,
        description: Option<SharedString>,
        fields: Vec<Field>,
    },
    Page(url::Url),
}

struct Field {
    name: String,
    label: SharedString,
    description: Option<SharedString>,
    is_required: bool,
    input: Input,
    focus_handle: FocusHandle,
}

struct ChoiceOption {
    value: String,
    title: SharedString,
    description: Option<SharedString>,
}

enum Input {
    Text {
        editor: Entity<Editor>,
        min_length: Option<u32>,
        max_length: Option<u32>,
        format: Option<acp_v2::StringFormat>,
        pattern: Option<fancy_regex::Regex>,
    },
    Number {
        editor: Entity<Editor>,
        is_integer: bool,
        minimum: Option<f64>,
        maximum: Option<f64>,
    },
    YesNo(Option<bool>),
    Choice {
        options: Vec<ChoiceOption>,
        selected: Option<usize>,
    },
    Choices {
        options: Vec<ChoiceOption>,
        selected: Vec<bool>,
        /// The option that the keyboard acts on.
        active: usize,
        minimum: Option<u64>,
        maximum: Option<u64>,
    },
}

impl Question {
    /// Prepares a question for the user, or returns `None` if it was answered already.
    fn new(
        owner: QuestionOwner,
        id: ElicitationEntryId,
        agent_name: SharedString,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<Self>> {
        let elicitation = owner.elicitation(&id, cx)?;
        if !matches!(elicitation.status, ElicitationStatus::Pending { .. }) {
            return None;
        }
        let message = SharedString::from(elicitation.request.message.clone());
        let patterns = elicitation.v1_string_patterns.clone();
        let content = match elicitation.request.mode.clone() {
            acp_v2::ElicitationMode::Form(form) => {
                let schema = form.requested_schema;
                let required = schema.required.unwrap_or_default();
                let mut properties = schema.properties.into_iter().collect::<Vec<_>>();
                properties.sort_by_key(|(name, _)| {
                    required
                        .iter()
                        .position(|required| required == name)
                        .unwrap_or(required.len())
                });
                let fields = properties
                    .into_iter()
                    .filter(|(_, property)| is_renderable_elicitation_property(property))
                    .filter_map(|(name, property)| {
                        let is_required = required.contains(&name);
                        Field::new(name, property, is_required, &patterns, window, cx)
                    })
                    .collect();
                Content::Form {
                    title: schema.title.map(Into::into),
                    description: schema.description.map(Into::into),
                    fields,
                }
            }
            acp_v2::ElicitationMode::Url(page) => Content::Page(url::Url::parse(&page.url).ok()?),
            _ => return None,
        };
        let question = cx.new(|cx| {
            let mut subscriptions = Vec::new();
            if let Content::Form { fields, .. } = &content {
                for field in fields {
                    if let Input::Text { editor, .. } | Input::Number { editor, .. } = &field.input
                    {
                        subscriptions.push(cx.subscribe(
                            editor,
                            |_, _, event: &EditorEvent, cx| {
                                if matches!(event, EditorEvent::BufferEdited) {
                                    cx.notify();
                                }
                            },
                        ));
                    }
                }
            }
            Self {
                owner,
                id,
                agent_name,
                message,
                content,
                shows_errors: false,
                focus_handle: cx.focus_handle(),
                scroll_handle: ScrollHandle::new(),
                _subscriptions: subscriptions,
            }
        });
        Some(question)
    }

    pub(crate) fn id(&self) -> &ElicitationEntryId {
        &self.id
    }

    fn respond(&mut self, action: acp_v2::ElicitationAction, cx: &mut Context<Self>) {
        let (owner, id) = (self.owner.clone(), self.id.clone());
        cx.defer(move |cx| owner.respond(&id, action, cx));
    }

    /// Says who asks, because the message can claim to be from anybody.
    fn asker(&self) -> String {
        let takes_text = match &self.content {
            Content::Form { fields, .. } => fields
                .iter()
                .any(|field| matches!(field.input, Input::Text { .. })),
            Content::Page(_) => false,
        };
        let agent = &self.agent_name;
        if takes_text {
            format!("{agent} asks, and reads the answer. Do not enter passwords.")
        } else {
            format!("{agent} asks")
        }
    }

    fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.content {
            Content::Page(url) => {
                cx.open_url(url.as_str());
                self.respond(acp_v2::ElicitationAction::Accept(Default::default()), cx);
            }
            Content::Form { fields, .. } => {
                let mut content = Vec::new();
                for (index, field) in fields.iter().enumerate() {
                    match field.value(cx) {
                        Ok(Some(value)) => {
                            content.push((field.name.clone(), value));
                        }
                        Ok(None) => {}
                        Err(_) => {
                            field.focus_handle.focus(window, cx);
                            self.scroll_handle.scroll_to_item(index);
                            self.shows_errors = true;
                            cx.notify();
                            return;
                        }
                    }
                }
                let mut answer = acp_v2::ElicitationAcceptAction::new();
                answer.content = Some(content.into_iter().collect());
                self.respond(acp_v2::ElicitationAction::Accept(answer), cx);
            }
        }
    }

    fn move_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Content::Form { fields, .. } = &self.content else {
            return;
        };
        let current = fields
            .iter()
            .position(|field| field.focus_handle.contains_focused(window, cx));
        let count = fields.len();
        let next = match current {
            _ if count == 0 => return,
            Some(index) if forward => (index + 1) % count,
            Some(index) => (index + count - 1) % count,
            None => 0,
        };
        fields[next].focus_handle.focus(window, cx);
        self.scroll_handle.scroll_to_item(next);
        cx.notify();
    }

    /// Lets the keyboard change what is chosen in the focused field, or the choice in it that the
    /// keyboard acts on.
    fn step_choice(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Content::Form { fields, .. } = &mut self.content else {
            return;
        };
        let Some(field) = fields
            .iter_mut()
            .find(|field| field.focus_handle.is_focused(window))
        else {
            return;
        };
        let moved = |index: usize, count: usize| {
            (index as isize + step).clamp(0, count.saturating_sub(1) as isize) as usize
        };
        match &mut field.input {
            Input::YesNo(value) => {
                *value = Some(match step {
                    -1 => true,
                    1 => false,
                    _ => !value.unwrap_or(false),
                });
            }
            Input::Choice { options, selected } => {
                *selected = Some(selected.map_or(0, |index| moved(index, options.len())));
            }
            Input::Choices {
                options,
                selected,
                active,
                ..
            } => {
                if step == 0 {
                    if let Some(selected) = selected.get_mut(*active) {
                        *selected = !*selected;
                    }
                } else {
                    *active = moved(*active, options.len());
                }
            }
            Input::Text { .. } | Input::Number { .. } => {}
        }
        cx.notify();
    }

    fn render_field(
        &self,
        index: usize,
        field: &Field,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let error = self.shows_errors.then(|| field.value(cx).err()).flatten();
        let has_error = error.is_some();
        v_flex()
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        div()
                            .min_w_0()
                            .child(Label::new(field.label.clone()).size(LabelSize::Small)),
                    )
                    .when(!field.is_required, |this| {
                        this.child(
                            Label::new("optional")
                                .size(LabelSize::Small)
                                .color(Color::Placeholder),
                        )
                    }),
            )
            .children(field.description.clone().map(|description| {
                Label::new(description)
                    .size(LabelSize::Small)
                    .color(Color::Muted)
            }))
            .child(self.render_input(index, field, has_error, window, cx))
            .children(
                error.map(|error| Label::new(error).size(LabelSize::Small).color(Color::Error)),
            )
    }

    fn render_input(
        &self,
        index: usize,
        field: &Field,
        has_error: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        let is_focused = field.focus_handle.contains_focused(window, cx);
        let border = if has_error {
            cx.theme().status().error
        } else if is_focused {
            colors.border_focused
        } else {
            colors.border
        };
        let group = || {
            v_flex()
                .id(("question-field", index))
                .key_context("ElicitationChoice")
                .track_focus(&field.focus_handle)
                .w_full()
                .rounded_md()
                .border_1()
                .border_color(if is_focused || has_error {
                    border
                } else {
                    colors.border_variant
                })
                .overflow_hidden()
        };
        match &field.input {
            Input::Text { editor, .. } | Input::Number { editor, .. } => div()
                .w_full()
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(border)
                .bg(colors.editor_background)
                .child(editor.clone())
                .into_any_element(),
            Input::YesNo(value) => group()
                .children([(true, "Yes"), (false, "No")].map(|(option, label)| {
                    self.option_row(index, usize::from(!option), false, cx)
                        .child(radio(*value == Some(option), cx))
                        .child(Label::new(label).size(LabelSize::Small))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose(index, usize::from(!option), window, cx)
                        }))
                }))
                .into_any_element(),
            Input::Choice { options, selected } => group()
                .children(options.iter().enumerate().map(|(option_ix, option)| {
                    self.option_row(index, option_ix, false, cx)
                        .child(radio(*selected == Some(option_ix), cx))
                        .child(option.render())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose(index, option_ix, window, cx)
                        }))
                }))
                .into_any_element(),
            Input::Choices {
                options,
                selected,
                active,
                ..
            } => group()
                .children(options.iter().enumerate().map(|(option_ix, option)| {
                    let is_active = is_focused && *active == option_ix;
                    let is_selected = selected.get(option_ix).copied().unwrap_or_default();
                    self.option_row(index, option_ix, is_active, cx)
                        .child(
                            Checkbox::new(
                                SharedString::from(format!("choice-{index}-{option_ix}")),
                                ToggleState::from(is_selected),
                            )
                            .visualization_only(true),
                        )
                        .child(option.render())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose(index, option_ix, window, cx)
                        }))
                }))
                .into_any_element(),
        }
    }

    fn option_row(
        &self,
        field: usize,
        option: usize,
        is_active: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let colors = cx.theme().colors();
        let hover = colors.ghost_element_hover;
        h_flex()
            .id(SharedString::from(format!("option-{field}-{option}")))
            .w_full()
            .min_h(rems_from_px(28_f32))
            .px_2()
            .py_1()
            .gap_2()
            .items_start()
            .cursor_pointer()
            .when(is_active, |this| this.bg(hover))
            .hover(move |style| style.bg(hover))
    }

    fn choose(&mut self, field: usize, option: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Content::Form { fields, .. } = &mut self.content else {
            return;
        };
        let Some(field) = fields.get_mut(field) else {
            return;
        };
        match &mut field.input {
            Input::YesNo(value) => *value = Some(option == 0),
            Input::Choice { selected, .. } => {
                *selected = if *selected == Some(option) && !field.is_required {
                    None
                } else {
                    Some(option)
                };
            }
            Input::Choices {
                selected, active, ..
            } => {
                *active = option;
                if let Some(selected) = selected.get_mut(option) {
                    *selected = !*selected;
                }
            }
            Input::Text { .. } | Input::Number { .. } => {}
        }
        field.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn render_page(&self, url: &url::Url, cx: &App) -> impl IntoElement + use<> {
        let colors = cx.theme().colors();
        v_flex()
            .w_full()
            .px_2p5()
            .pt_2()
            .gap_1()
            .child(
                Label::new(format!(
                    "This opens {} in your browser:",
                    url.host_str().unwrap_or_default()
                ))
                .size(LabelSize::Small)
                .color(Color::Muted),
            )
            .child(
                code_font(div(), cx)
                    .id("page-address")
                    .w_full()
                    .max_h(rems_from_px(120_f32))
                    .overflow_y_scroll()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border_variant)
                    .bg(colors.editor_background)
                    .text_color(colors.text)
                    .child(url.to_string()),
            )
    }
}

impl Field {
    fn new(
        name: String,
        property: acp_v2::ElicitationPropertySchema,
        is_required: bool,
        patterns: &BTreeMap<String, String>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Self> {
        let titled = |options: Vec<acp_v2::EnumOption>| {
            options
                .into_iter()
                .map(|option| ChoiceOption {
                    value: option.value,
                    title: option.title.into(),
                    description: option.description.map(Into::into),
                })
                .collect::<Vec<_>>()
        };
        let plain = |values: Vec<String>| {
            values
                .into_iter()
                .map(|value| ChoiceOption {
                    title: value.clone().into(),
                    value,
                    description: None,
                })
                .collect::<Vec<_>>()
        };
        let (title, description, input) = match property {
            acp_v2::ElicitationPropertySchema::String(property) => {
                let options = property
                    .one_of
                    .map(titled)
                    .or_else(|| property.enum_values.map(plain));
                let input = match options {
                    Some(options) => Input::Choice {
                        selected: property.default.and_then(|default| {
                            options.iter().position(|option| option.value == default)
                        }),
                        options,
                    },
                    None => Input::Text {
                        editor: input_editor(
                            property.default.unwrap_or_default(),
                            match property.format {
                                Some(acp_v2::StringFormat::Email) => "name@example.com",
                                Some(acp_v2::StringFormat::Uri) => "https://example.com",
                                Some(acp_v2::StringFormat::Date) => "2030-12-31",
                                Some(acp_v2::StringFormat::DateTime) => "2030-12-31T23:59:00Z",
                                _ => "",
                            },
                            window,
                            cx,
                        ),
                        min_length: property.min_length,
                        max_length: property.max_length,
                        format: property.format,
                        pattern: patterns
                            .get(&name)
                            .and_then(|pattern| fancy_regex::Regex::new(pattern).ok()),
                    },
                };
                (property.title, property.description, input)
            }
            acp_v2::ElicitationPropertySchema::Number(property) => (
                property.title,
                property.description,
                Input::Number {
                    editor: input_editor(
                        property
                            .default
                            .map(|value| value.to_string())
                            .unwrap_or_default(),
                        "",
                        window,
                        cx,
                    ),
                    is_integer: false,
                    minimum: property.minimum,
                    maximum: property.maximum,
                },
            ),
            acp_v2::ElicitationPropertySchema::Integer(property) => (
                property.title,
                property.description,
                Input::Number {
                    editor: input_editor(
                        property
                            .default
                            .map(|value| value.to_string())
                            .unwrap_or_default(),
                        "",
                        window,
                        cx,
                    ),
                    is_integer: true,
                    minimum: property.minimum.map(|value| value as f64),
                    maximum: property.maximum.map(|value| value as f64),
                },
            ),
            acp_v2::ElicitationPropertySchema::Boolean(property) => (
                property.title,
                property.description,
                Input::YesNo(property.default),
            ),
            acp_v2::ElicitationPropertySchema::Array(property) => {
                let options = match property.items {
                    acp_v2::MultiSelectItems::String(items) => plain(items.values),
                    acp_v2::MultiSelectItems::Titled(items) => titled(items.options),
                    _ => return None,
                };
                let default = property.default.unwrap_or_default();
                let input = Input::Choices {
                    selected: options
                        .iter()
                        .map(|option| default.contains(&option.value))
                        .collect(),
                    options,
                    active: 0,
                    minimum: property.min_items,
                    maximum: property.max_items,
                };
                (property.title, property.description, input)
            }
            _ => return None,
        };
        let focus_handle = match &input {
            Input::Text { editor, .. } | Input::Number { editor, .. } => editor.focus_handle(cx),
            _ => cx.focus_handle(),
        };
        Some(Self {
            label: title.unwrap_or_else(|| name.clone()).into(),
            name,
            description: description.map(Into::into),
            is_required,
            input,
            focus_handle,
        })
    }

    /// What the user has entered, `None` if that is nothing, or what is wrong with it.
    fn value(&self, cx: &App) -> Result<Option<acp_v2::ElicitationContentValue>, SharedString> {
        let nothing = |message: &'static str| {
            if self.is_required {
                Err(message.into())
            } else {
                Ok(None)
            }
        };
        match &self.input {
            Input::Text {
                editor,
                min_length,
                max_length,
                format,
                pattern,
            } => {
                let text = editor.read(cx).text(cx);
                if text.trim().is_empty() {
                    return nothing("This is needed");
                }
                check_text(&text, *min_length, *max_length, format.as_ref())?;
                if let Some(pattern) = pattern
                    && !pattern.is_match(&text).unwrap_or(true)
                {
                    return Err(format!("This must match the pattern {}", pattern.as_str()).into());
                }
                Ok(Some(acp_v2::ElicitationContentValue::String(text)))
            }
            Input::Number {
                editor,
                is_integer,
                minimum,
                maximum,
            } => {
                let text = editor.read(cx).text(cx);
                let text = text.trim();
                if text.is_empty() {
                    return nothing("This is needed");
                }
                parse_number(text, *is_integer, *minimum, *maximum).map(Some)
            }
            Input::YesNo(Some(value)) => Ok(Some(acp_v2::ElicitationContentValue::Boolean(*value))),
            Input::YesNo(None) => nothing("Choose yes or no"),
            Input::Choice { options, selected } => {
                match selected.and_then(|index| options.get(index)) {
                    Some(option) => Ok(Some(acp_v2::ElicitationContentValue::String(
                        option.value.clone(),
                    ))),
                    None => nothing("Choose one"),
                }
            }
            Input::Choices {
                options,
                selected,
                minimum,
                maximum,
                ..
            } => {
                let values = options
                    .iter()
                    .zip(selected)
                    .filter(|(_, selected)| **selected)
                    .map(|(option, _)| option.value.clone())
                    .collect::<Vec<_>>();
                let count = values.len() as u64;
                if count == 0 && !self.is_required {
                    return Ok(None);
                }
                if let Some(minimum) = minimum.filter(|minimum| count < *minimum) {
                    return Err(format!("Choose at least {minimum}").into());
                }
                if let Some(maximum) = maximum.filter(|maximum| count > *maximum) {
                    return Err(format!("Choose at most {maximum}").into());
                }
                Ok(Some(acp_v2::ElicitationContentValue::StringArray(values)))
            }
        }
    }
}

impl ChoiceOption {
    fn render(&self) -> impl IntoElement + use<> {
        v_flex()
            .flex_1()
            .min_w_0()
            .child(Label::new(self.title.clone()).size(LabelSize::Small))
            .children(self.description.clone().map(|description| {
                Label::new(description)
                    .size(LabelSize::Small)
                    .color(Color::Muted)
            }))
    }
}

fn check_text(
    text: &str,
    min_length: Option<u32>,
    max_length: Option<u32>,
    format: Option<&acp_v2::StringFormat>,
) -> Result<(), SharedString> {
    let length = text.chars().count() as u32;
    if let Some(minimum) = min_length.filter(|minimum| length < *minimum) {
        return Err(format!("This needs at least {minimum} characters").into());
    }
    if let Some(maximum) = max_length.filter(|maximum| length > *maximum) {
        return Err(format!("This is limited to {maximum} characters").into());
    }
    let (is_valid, expected) = match format {
        Some(acp_v2::StringFormat::Email) => (
            text.split_once('@').is_some_and(|(name, host)| {
                !name.is_empty()
                    && !host.is_empty()
                    && !host.contains('@')
                    && !text.contains(char::is_whitespace)
            }),
            "This must be an email address",
        ),
        Some(acp_v2::StringFormat::Uri) => {
            (url::Url::parse(text).is_ok(), "This must be a web address")
        }
        Some(acp_v2::StringFormat::Date) => (
            chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok(),
            "This must be a date like 2030-12-31",
        ),
        Some(acp_v2::StringFormat::DateTime) => (
            chrono::DateTime::parse_from_rfc3339(text).is_ok(),
            "This must be a time like 2030-12-31T23:59:00Z",
        ),
        _ => return Ok(()),
    };
    if is_valid {
        Ok(())
    } else {
        Err(expected.into())
    }
}

fn parse_number(
    text: &str,
    is_integer: bool,
    minimum: Option<f64>,
    maximum: Option<f64>,
) -> Result<acp_v2::ElicitationContentValue, SharedString> {
    let (number, value) = if is_integer {
        let integer = text
            .parse::<i64>()
            .map_err(|_| SharedString::from("This must be a whole number"))?;
        (
            integer as f64,
            acp_v2::ElicitationContentValue::Integer(integer),
        )
    } else {
        let number = text
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .ok_or_else(|| SharedString::from("This must be a number"))?;
        (number, acp_v2::ElicitationContentValue::Number(number))
    };
    if let Some(minimum) = minimum.filter(|minimum| number < *minimum) {
        return Err(format!("This must be at least {minimum}").into());
    }
    if let Some(maximum) = maximum.filter(|maximum| number > *maximum) {
        return Err(format!("This must be at most {maximum}").into());
    }
    Ok(value)
}

fn input_editor(
    text: String,
    placeholder: &str,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Editor> {
    cx.new(|cx| {
        let mut editor = Editor::auto_height(1, 6, window, cx);
        editor.set_placeholder_text(placeholder, window, cx);
        editor.set_soft_wrap();
        editor.set_show_gutter(false, cx);
        editor.set_show_wrap_guides(false, cx);
        editor.set_show_indent_guides(false, cx);
        editor.set_text_style_refinement(gpui::TextStyleRefinement {
            font_size: Some(TextSize::Small.rems(cx).into()),
            ..Default::default()
        });
        editor.set_text(text, window, cx);
        editor
    })
}

fn radio(is_selected: bool, cx: &App) -> impl IntoElement + use<> {
    let colors = cx.theme().colors();
    h_flex().size_5().flex_none().justify_center().child(
        h_flex()
            .size(rems_from_px(14_f32))
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(if is_selected {
                colors.text_accent
            } else {
                colors.border
            })
            .when(is_selected, |this| {
                this.child(
                    div()
                        .size(rems_from_px(6_f32))
                        .rounded_full()
                        .bg(colors.text_accent),
                )
            }),
    )
}

impl Focusable for Question {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        match &self.content {
            Content::Form { fields, .. } => fields
                .first()
                .map_or(&self.focus_handle, |field| &field.focus_handle)
                .clone(),
            Content::Page(_) => self.focus_handle.clone(),
        }
    }
}

impl Render for Question {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus_handle(cx);
        let (body, accept, icon) = match &self.content {
            Content::Page(url) => (
                self.render_page(url, cx).into_any_element(),
                "Open Page",
                IconName::Link,
            ),
            Content::Form { fields, .. } => (
                v_flex()
                    .id("question-fields")
                    .w_full()
                    .max_h(rems_from_px(360_f32))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll_handle)
                    .px_2p5()
                    .pt_2()
                    .gap_3()
                    .children(
                        fields
                            .iter()
                            .enumerate()
                            .map(|(index, field)| self.render_field(index, field, window, cx)),
                    )
                    .into_any_element(),
                "Send Answer",
                IconName::Chat,
            ),
        };
        let heading = match &self.content {
            Content::Form {
                title, description, ..
            } if title.is_some() || description.is_some() => Some(
                v_flex()
                    .w_full()
                    .px_2p5()
                    .pt_1()
                    .children(title.clone().map(|title| {
                        Label::new(title)
                            .size(LabelSize::Small)
                            .weight(gpui::FontWeight::SEMIBOLD)
                    }))
                    .children(description.clone().map(|description| {
                        Label::new(description)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                    })),
            ),
            _ => None,
        };
        let agent = &self.agent_name;
        tray_card(cx)
            .key_context("Elicitation")
            .track_focus(&self.focus_handle)
            .border_color(cx.theme().colors().text_accent.opacity(0.55))
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| this.accept(window, cx)))
            .on_action(cx.listener(|this, _: &menu::SelectNext, window, cx| {
                this.move_focus(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::SelectPrevious, window, cx| {
                this.move_focus(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::NextChoice, window, cx| {
                this.step_choice(1, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::PreviousChoice, window, cx| {
                this.step_choice(-1, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::ToggleChoice, window, cx| {
                this.step_choice(0, window, cx)
            }))
            .child(
                h_flex()
                    .w_full()
                    .pl_2p5()
                    .pr_1()
                    .pt_1p5()
                    .gap_2()
                    .items_start()
                    .child(
                        h_flex()
                            .h_6()
                            .flex_none()
                            .child(Icon::new(icon).size(IconSize::Small).color(Color::Accent)),
                    )
                    .child(
                        div()
                            .id("question-text")
                            .flex_1()
                            .min_w_0()
                            .py_0p5()
                            .max_h(rems_from_px(120_f32))
                            .overflow_y_scroll()
                            .child(
                                Label::new(self.asker())
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            )
                            .child(
                                Label::new(self.message.clone()).weight(gpui::FontWeight::SEMIBOLD),
                            ),
                    )
                    .child(
                        IconButton::new("cancel-question", IconName::Close)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Muted)
                            .aria_label("Cancel")
                            .tooltip(Tooltip::text("Cancel Without an Answer"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.respond(acp_v2::ElicitationAction::Cancel, cx)
                            })),
                    ),
            )
            .children(heading)
            .child(body)
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .p_2p5()
                    .gap_1p5()
                    .child(
                        Button::new("accept-question", accept)
                            .label_size(LabelSize::Small)
                            .size(ButtonSize::Medium)
                            .style(ButtonStyle::Tinted(TintColor::Accent))
                            .when(matches!(self.content, Content::Form { .. }), |this| {
                                this.key_binding(
                                    KeyBinding::for_action_in(&menu::Confirm, &focus, cx)
                                        .size(rems_from_px(11_f32)),
                                )
                            })
                            .on_click(cx.listener(|this, _, window, cx| this.accept(window, cx))),
                    )
                    .child(
                        Button::new("decline-question", "Decline")
                            .label_size(LabelSize::Small)
                            .size(ButtonSize::Medium)
                            .style(ButtonStyle::Outlined)
                            .tooltip(Tooltip::text(format!(
                                "Tell {agent} That You Do Not Want to Answer"
                            )))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.respond(acp_v2::ElicitationAction::Decline, cx)
                            })),
                    ),
            )
    }
}

impl ThreadView {
    pub(crate) fn add_question(
        &mut self,
        id: ElicitationEntryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = QuestionOwner::Session(self.thread.clone());
        let question = Question::new(owner, id, self.agent_name.clone(), window, cx);
        self.questions.extend(question);
        cx.notify();
    }

    pub(crate) fn remove_question(
        &mut self,
        id: &ElicitationEntryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let had_focus = self.is_answering(window, cx);
        self.questions
            .retain(|question| question.read(cx).id() != id);
        if had_focus {
            self.composer.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    /// The question that waits longest. The others follow once it is answered.
    fn current_question(&self, cx: &App) -> Option<Entity<Question>> {
        self.questions.first().cloned().or_else(|| {
            self.connections
                .read(cx)
                .questions(self.agent())
                .next()
                .cloned()
        })
    }

    /// Whether the user is in the form of a question.
    pub(crate) fn is_answering(&self, window: &Window, cx: &App) -> bool {
        self.current_question(cx)
            .is_some_and(|question| question.read(cx).focus_handle.contains_focused(window, cx))
    }

    pub(crate) fn render_question(&self, cx: &App) -> Option<AnyElement> {
        Some(self.current_question(cx)?.into_any_element())
    }
}

impl AgentPanel {
    /// What the agent asks before there is a session, for example while the user signs in.
    pub(crate) fn render_early_question(&self, cx: &App) -> Option<AnyElement> {
        if matches!(self.view, View::Thread(_)) {
            return None;
        }
        let agent = self.agent.as_ref()?;
        let question = self.connections.read(cx).questions(agent).next()?.clone();
        Some(
            h_flex()
                .w_full()
                .flex_none()
                .justify_center()
                .px_2p5()
                .pb_2p5()
                .child(
                    div()
                        .w_full()
                        .max_w(MAX_CONTENT_WIDTH)
                        .min_w_0()
                        .child(question),
                )
                .into_any_element(),
        )
    }
}

impl AgentConnections {
    /// Questions of an agent that belong to no session.
    pub(crate) fn questions(&self, agent: &AgentId) -> impl Iterator<Item = &Entity<Question>> {
        self.questions
            .iter()
            .filter(move |(owner, _)| owner == agent)
            .map(|(_, question)| question)
    }

    pub(crate) fn add_question(
        &mut self,
        agent: AgentId,
        store: Entity<ElicitationStore>,
        id: ElicitationEntryId,
        cx: &mut Context<Self>,
    ) {
        let name = self.agent_name(&agent, cx);
        let (this, window) = (cx.entity(), self.window);
        cx.defer(move |cx| {
            let owner = QuestionOwner::Connection(store);
            let question = window.update(cx, |_, window, cx| {
                Question::new(owner, id, name, window, cx)
            });
            if let Ok(Some(question)) = question {
                this.update(cx, |this, cx| {
                    this.questions.push((agent, question));
                    cx.notify();
                });
            }
        });
    }

    pub(crate) fn remove_question(&mut self, id: &ElicitationEntryId, cx: &mut Context<Self>) {
        self.questions
            .retain(|(_, question)| question.read(cx).id() != id);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_checked() {
        assert!(check_text("abc", Some(3), Some(3), None).is_ok());
        assert!(check_text("ab", Some(3), None, None).is_err());
        assert!(check_text("abcd", None, Some(3), None).is_err());
        let email = Some(&acp_v2::StringFormat::Email);
        assert!(check_text("me@example.com", None, None, email).is_ok());
        assert!(check_text("me@", None, None, email).is_err());
        let date = Some(&acp_v2::StringFormat::Date);
        assert!(check_text("2030-02-28", None, None, date).is_ok());
        assert!(check_text("2030-02-31", None, None, date).is_err());
    }

    #[test]
    fn numbers_are_checked() {
        assert!(parse_number("3", true, Some(1.), Some(5.)).is_ok());
        assert!(parse_number("3.5", true, None, None).is_err());
        assert!(parse_number("3.5", false, None, Some(3.)).is_err());
        assert!(parse_number("NaN", false, None, None).is_err());
    }
}
