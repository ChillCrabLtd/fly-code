//! How the panel renders markdown and code.

use crate::thread_view::ThreadView;
use gpui::{App, Entity, FontFeatures, FontWeight, StyleRefinement, TextStyleRefinement, Window};
use markdown::{
    CodeBlockRenderer, CopyButtonVisibility, HeadingLevelStyles, Markdown, MarkdownElement,
    MarkdownFont, MarkdownStyle, ProseStyle, WrapButtonVisibility,
};
use ui::prelude::*;
use workspace::Workspace;

/// The widest that the conversation and the composer get, to keep lines readable.
pub(crate) const MAX_CONTENT_WIDTH: Rems = Rems(47.5);
/// The font size of code, which is a little smaller than the text around it.
pub(crate) const CODE_SIZE: Rems = Rems(0.8125);

const LINE_HEIGHT: Rems = Rems(1.375);

/// How prominent a piece of markdown is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    /// What the agent answers.
    Answer,
    /// What the user wrote, where every line break counts.
    Message,
    /// Thoughts and the details of tool calls.
    Quiet,
}

pub(crate) fn markdown(
    markdown: &Entity<Markdown>,
    tone: Tone,
    workspace: gpui::WeakEntity<Workspace>,
    window: &Window,
    cx: &App,
) -> MarkdownElement {
    MarkdownElement::new(markdown.clone(), style(tone, window, cx))
        .code_block_renderer(CodeBlockRenderer::Default {
            copy_button_visibility: CopyButtonVisibility::AlwaysVisible,
            wrap_button_visibility: WrapButtonVisibility::Hidden,
            border: true,
        })
        .on_url_click(move |url, window, cx| ThreadView::open_link(&workspace, &url, window, cx))
}

fn style(tone: Tone, window: &Window, cx: &App) -> MarkdownStyle {
    let colors = cx.theme().colors();
    let mut style = MarkdownStyle::themed(MarkdownFont::Editor, window, cx);
    let size = match tone {
        Tone::Answer | Tone::Message => TextSize::Default.rems(cx),
        Tone::Quiet => rems_from_px(13_f32),
    };
    let text = match tone {
        Tone::Answer => colors.text.opacity(0.88),
        Tone::Message => colors.text,
        Tone::Quiet => colors.text_muted,
    };

    style.base_text_style.font_size = size.into();
    style.base_text_style.line_height = LINE_HEIGHT.into();
    style.base_text_style.color = text;
    style.container_style.text.font_size = Some(size.into());
    style.container_style.text.line_height = Some(LINE_HEIGHT.into());
    style.container_style.text.color = Some(text);
    style.paragraph_line_height = LINE_HEIGHT.into();
    style.soft_break_as_hard_break = tone == Tone::Message;
    style.prose = Some(ProseStyle {
        block_gap: rems_from_px(if tone == Tone::Quiet { 8_f32 } else { 12_f32 }),
        item_gap: rems_from_px(5_f32),
        item_indent: rems_from_px(20_f32),
        marker_color: colors.text_muted,
        strong: TextStyleRefinement {
            font_weight: Some(FontWeight::SEMIBOLD),
            color: Some(colors.text),
            ..Default::default()
        },
        caption_color: colors.text_muted,
        line_color: colors.border_variant,
    });

    let heading = |size: f32| {
        Some(TextStyleRefinement {
            font_size: Some(rems_from_px(size).into()),
            font_weight: Some(FontWeight::SEMIBOLD),
            line_height: Some(LINE_HEIGHT.into()),
            color: Some(colors.text),
            ..Default::default()
        })
    };
    style.heading_level_styles = Some(match tone {
        Tone::Answer => HeadingLevelStyles {
            h1: heading(18.),
            h2: heading(16.),
            h3: heading(15.),
            h4: heading(14.),
            h5: heading(14.),
            h6: heading(14.),
        },
        Tone::Message | Tone::Quiet => HeadingLevelStyles {
            h1: heading(14.),
            h2: heading(14.),
            h3: heading(14.),
            h4: heading(14.),
            h5: heading(14.),
            h6: heading(14.),
        },
    });
    let mut heading = StyleRefinement::default();
    heading.margin.top = Some(rems_from_px(8_f32).into());
    heading.margin.bottom = Some(rems_from_px(-4_f32).into());
    style.heading = heading;

    style.inline_code.font_size = Some(rems_from_px(12.5_f32).into());
    style.inline_code.font_features = Some(FontFeatures::disable_ligatures());
    style.inline_code.color = Some(match tone {
        Tone::Quiet => colors.text_muted,
        _ => colors.text,
    });
    style.inline_code.background_color = Some(colors.text.opacity(0.1));

    style.link.background_color = None;
    style.link.underline = None;
    style.block_quote.color = Some(colors.text_muted);
    style.block_quote_border_color = colors.border;
    style.rule_color = colors.border_variant;
    style.table_cell_padding = gpui::point(px(10.), px(5.));

    style.code_block.text.font_size = Some(CODE_SIZE.into());
    style.code_block.text.line_height = Some(rems_from_px(19_f32).into());
    style.code_block.text.font_features = Some(FontFeatures::disable_ligatures());
    style.code_block.padding.left = Some(rems_from_px(12_f32).into());
    style.code_block.margin = Default::default();
    style.code_block.background = Some(colors.editor_background.into());
    style
}

/// Shows the characters that could hide or reorder parts of a text from an agent. The user decides
/// by what this text says.
pub(crate) fn visible(text: &str) -> SharedString {
    let is_deceptive = |character: char| {
        (character.is_control() && !matches!(character, '\n' | '\t'))
            || matches!(
                character,
                '\u{ad}'
                    | '\u{61c}'
                    | '\u{180e}'
                    | '\u{200b}'
                    | '\u{200e}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}'
                    | '\u{feff}'
                    | '\u{e0000}'..='\u{e007f}'
            )
    };
    let mut result = String::with_capacity(text.len());
    for character in text.chars() {
        if is_deceptive(character) {
            result.extend(character.escape_unicode());
        } else {
            result.push(character);
        }
    }
    result.into()
}

/// Text in the font of the editor, with every character drawn as it was typed.
pub(crate) fn code_font<E: Styled>(element: E, cx: &App) -> E {
    element
        .font_buffer(cx)
        .font_features(FontFeatures::disable_ligatures())
        .text_size(rems_from_px(12_f32))
        .line_height(rems_from_px(18_f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deceptive_characters_are_shown() {
        assert_eq!(
            visible("ls\n\t-l äé 👩\u{200d}💻"),
            "ls\n\t-l äé 👩\u{200d}💻"
        );
        assert_eq!(
            visible("a\u{202e}b\u{1b}[8m\r"),
            "a\\u{202e}b\\u{1b}[8m\\u{d}"
        );
    }
}
