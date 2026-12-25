//! The field above a list that leaves out what does not match.

use editor::Editor;
use gpui::{AbsoluteLength, Entity, TextStyleRefinement, Window};
use ui::{Tooltip, prelude::*};

pub(crate) fn filter_editor(window: &mut Window, cx: &mut App) -> Entity<Editor> {
    cx.new(|cx| {
        let mut editor = Editor::single_line(window, cx);
        editor.set_placeholder_text("Filter", window, cx);
        editor.set_text_style_refinement(field_text_style(cx));
        editor
    })
}

/// The text in all fields of the git views is as large as that of the rows around them.
pub(crate) fn field_text_style(cx: &App) -> TextStyleRefinement {
    TextStyleRefinement {
        font_size: Some(AbsoluteLength::Rems(TextSize::Small.rems(cx))),
        ..Default::default()
    }
}

/// Renders the field with a button that empties it, which Escape does too.
pub(crate) fn render_filter_field(editor: &Entity<Editor>, cx: &App) -> impl IntoElement + use<> {
    let is_empty = editor.read(cx).is_empty(cx);
    let clear = {
        let editor = editor.clone();
        move |window: &mut Window, cx: &mut App| {
            editor.update(cx, |editor, cx| editor.clear(window, cx));
        }
    };
    h_flex()
        .flex_1()
        .min_w_0()
        .h(px(20.))
        .gap_1p5()
        .when(!is_empty, |field| {
            let clear = clear.clone();
            field.on_action(move |_: &menu::Cancel, window, cx| {
                cx.stop_propagation();
                clear(window, cx);
            })
        })
        .child(
            Icon::new(IconName::MagnifyingGlass)
                .size(IconSize::XSmall)
                .color(Color::Muted),
        )
        .child(div().flex_1().min_w_0().child(editor.clone()))
        .when(!is_empty, |field| {
            field.child(
                IconButton::new("clear-filter", IconName::Close)
                    .icon_size(IconSize::XSmall)
                    .icon_color(Color::Muted)
                    .shape(ui::IconButtonShape::Square)
                    .tooltip(Tooltip::text("Clear Filter"))
                    .on_click(move |_, window, cx| clear(window, cx)),
            )
        })
}

/// Says that the filter leaves nothing, if that is why a list is empty.
pub(crate) fn render_no_matches(
    editor: &Entity<Editor>,
    is_empty: bool,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    (is_empty && !editor.read(cx).is_empty(cx)).then(|| {
        h_flex().flex_none().w_full().justify_center().p_3().child(
            Label::new("Nothing matches the filter")
                .size(LabelSize::Small)
                .color(Color::Placeholder),
        )
    })
}
