//! How the columns of the commits share the width.

use super::*;

/// The description gets at least this much before other columns are left out.
const MIN_DESCRIPTION_WIDTH: Pixels = px(320.);
const AUTHOR_WIDTHS: Range<Pixels> = px(120.)..px(200.);
const AUTHOR_FRACTION: f32 = 0.16;
pub(super) const AVATAR_SIZE: Pixels = px(16.);
/// The space on both sides of the content of a column.
const PADDING: Pixels = px(16.);
const HANDLE_WIDTH: Pixels = px(9.);
/// The scrollbar is here, so that it does not cover the last column.
const GUTTER_WIDTH: Pixels = px(8.);

/// Resizes the column with the authors.
struct DraggedAuthorHandle;

/// What the columns need to never cut a hash or a date.
#[derive(Clone, Copy)]
pub(super) struct NaturalWidths {
    hash: Pixels,
    date: Pixels,
}

impl NaturalWidths {
    pub fn measure(window: &mut Window, cx: &mut App) -> Self {
        let digits = ["0", "8", "a", "b", "d"].map(|digit| digit.repeat(SHORT_SHA_LENGTH));
        let date_style = GitGraphSettings::get_global(cx).date_style;
        let now = OffsetDateTime::now_utc();
        let days_ago = [0, 1, 28].map(|days| now - time::Duration::days(days));
        let months = (1..=12).filter_map(|month| {
            let month = time::Month::try_from(month).ok()?;
            let date = time::Date::from_calendar_date(2028, month, 28).ok()?;
            Some(date.with_hms(20, 48, 0).ok()?.assume_utc())
        });
        let years_ago = [300, 28 * 365].map(|days| now - time::Duration::days(days));
        let dates = days_ago
            .into_iter()
            .chain(months)
            .chain(years_ago)
            .map(|date| format_timestamp(date.unix_timestamp(), date_style, cx))
            .collect::<Vec<_>>();
        let mut widest = |texts: Vec<String>| {
            let space = gpui::size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
            let width = |text: String| {
                let label = Label::new(text)
                    .size(LabelSize::Small)
                    .weight(FontWeight::BOLD);
                label
                    .into_any_element()
                    .layout_as_root(space, window, cx)
                    .width
            };
            texts
                .into_iter()
                .map(width)
                .fold(px(0.), Pixels::max)
                .ceil()
                + PADDING
        };
        Self {
            hash: widest(digits.to_vec()),
            date: widest(dates),
        }
    }
}

/// The widths of the columns. Those that are not shown have none.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(super) struct Columns {
    pub description: Pixels,
    pub author: Option<Pixels>,
    /// Whether there is space for the names of the authors, or only for their pictures.
    pub has_author_names: bool,
    pub hash: Option<Pixels>,
    pub date: Option<Pixels>,
}

impl Columns {
    /// Shares the width. When there is little of it, first the hash goes, then the names of the
    /// authors, the date and at last the pictures of the authors.
    pub fn fit(
        width: Pixels,
        natural: NaturalWidths,
        is_hidden: [bool; COLUMN_COUNT],
        author_width: Option<Pixels>,
    ) -> Self {
        let [_, hides_author, hides_hash, hides_date] = is_hidden;
        let width = width - GUTTER_WIDTH;
        let mut columns = Self::default();
        for step in 0..=4 {
            columns.hash = (!hides_hash && step < 1).then_some(natural.hash);
            columns.has_author_names = !hides_author && step < 2;
            columns.date = (!hides_date && step < 3).then_some(natural.date);
            let fixed = columns.hash.unwrap_or_default() + columns.date.unwrap_or_default();
            columns.author = (!hides_author && step < 4).then(|| {
                if !columns.has_author_names {
                    return AVATAR_SIZE + px(2.) + PADDING;
                }
                let natural =
                    (width * AUTHOR_FRACTION).clamp(AUTHOR_WIDTHS.start, AUTHOR_WIDTHS.end);
                author_width
                    .unwrap_or(natural)
                    .min(width - fixed - MIN_DESCRIPTION_WIDTH)
                    .max(AUTHOR_WIDTHS.start)
            });
            columns.description = (width - fixed - columns.author.unwrap_or_default()).max(px(0.));
            if columns.description >= MIN_DESCRIPTION_WIDTH {
                break;
            }
        }
        columns
    }

    pub fn widths(&self) -> Vec<DefiniteLength> {
        [Some(self.description), self.author, self.hash, self.date]
            .map(|width| width.unwrap_or_default().into())
            .to_vec()
    }

    pub fn hidden(&self) -> TableRow<bool> {
        let hidden = [
            false,
            self.author.is_none(),
            self.hash.is_none(),
            self.date.is_none(),
        ];
        TableRow::from_vec(hidden.to_vec(), COLUMN_COUNT)
    }
}

impl GitGraph {
    /// Renders the line between the descriptions and the authors, to drag it.
    pub(super) fn render_author_handle(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !self.columns.has_author_names {
            return None;
        }
        let group = "author-resize-handle";
        Some(
            div()
                .id(group)
                .group(group)
                .debug_selector(|| group.into())
                .absolute()
                .top_0()
                .bottom_0()
                .left(self.columns.description - HANDLE_WIDTH / 2.)
                .w(HANDLE_WIDTH)
                .flex()
                .justify_center()
                .cursor_col_resize()
                .block_mouse_except_scroll()
                .child(
                    div()
                        .w(px(1.))
                        .h_full()
                        .group_hover(group, |line| line.bg(cx.theme().colors().border)),
                )
                .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                    if event.click_count() >= 2 {
                        this.author_width = None;
                        cx.notify();
                    }
                    cx.stop_propagation();
                }))
                .on_drag(DraggedAuthorHandle, |_, _, _, cx| cx.new(|_| gpui::Empty)),
        )
    }

    /// Makes the element with all columns follow the drag of the line.
    pub(super) fn follow_author_handle(element: Div, cx: &mut Context<Self>) -> Div {
        element
            .on_drag_move::<DraggedAuthorHandle>(cx.listener(
                |this, event: &DragMoveEvent<DraggedAuthorHandle>, _, cx| {
                    let columns = this.columns;
                    let fixed = columns.hash.unwrap_or_default() + columns.date.unwrap_or_default();
                    let right = event.bounds.right() - GUTTER_WIDTH - fixed;
                    let width = right - event.event.position.x;
                    let largest = right - event.bounds.left() - MIN_DESCRIPTION_WIDTH;
                    this.author_width = Some(width.min(largest).max(AUTHOR_WIDTHS.start));
                    cx.notify();
                },
            ))
            .on_drop::<DraggedAuthorHandle>(|_, _, _| {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_columns_are_shown_completely_or_not_at_all() {
        let natural = NaturalWidths {
            hash: px(70.),
            date: px(150.),
        };
        let fit = |width, hidden| Columns::fit(px(width) + GUTTER_WIDTH, natural, hidden, None);
        let shown = |columns: Columns| {
            [
                columns.has_author_names,
                columns.author.is_some(),
                columns.hash.is_some(),
                columns.date.is_some(),
            ]
        };
        let all = [false; COLUMN_COUNT];
        assert_eq!(shown(fit(1200., all)), [true, true, true, true]);
        assert_eq!(shown(fit(660., all)), [true, true, true, true]);
        assert_eq!(shown(fit(659., all)), [true, true, false, true]);
        assert_eq!(shown(fit(589., all)), [false, true, false, true]);
        assert_eq!(shown(fit(500., all)), [false, true, false, false]);
        assert_eq!(shown(fit(340., all)), [false; 4]);
        assert_eq!(fit(340., all).description, px(340.));

        let no_date = [false, false, false, true];
        assert_eq!(shown(fit(510., no_date)), [true, true, true, false]);
        for width in (320..1400).map(|width| width as f32) {
            let columns = fit(width, all);
            assert!(columns.hash.is_none_or(|hash| hash == natural.hash));
            assert!(columns.date.is_none_or(|date| date == natural.date));
            assert!(columns.description >= MIN_DESCRIPTION_WIDTH);
        }
        let wide = Columns::fit(px(800.), natural, all, Some(px(700.)));
        assert_eq!(wide.description, MIN_DESCRIPTION_WIDTH);
    }
}
