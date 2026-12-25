//! What all trees in the git views look like: branches, tags and the files of commits.

use git::status::FileStatus;
use gpui::{ClickEvent, Div, Entity, FontWeight, Stateful, Window, point, size};
use smallvec::SmallVec;
use std::ops::Range;
use ui::{IndentGuideColors, IndentGuideLayout, IndentGuides, RenderedIndentGuide, prelude::*};

/// All rows have the same height, as `uniform_list` needs.
pub(crate) const ROW_HEIGHT: Pixels = px(24.);
/// How much further to the right each level starts.
const INDENT: Pixels = px(16.);
const PADDING: Pixels = px(8.);
/// The width of the column with the chevrons, which rows without one keep empty.
const CHEVRON_WIDTH: Pixels = px(12.);
/// How far an indent guide stays away from the rows around it.
const GUIDE_PADDING: Pixels = px(4.);

/// What the first column of a row shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Chevron {
    Open,
    Closed,
    /// The row has nothing to open, but lines up with those that do.
    Blank,
    /// No row of the list can be opened, so that there is no such column.
    Omitted,
}

impl Chevron {
    pub(crate) fn new(is_open: bool) -> Self {
        if is_open { Self::Open } else { Self::Closed }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowSelection {
    None,
    /// The row is selected, but the keyboard controls something else.
    Unfocused,
    Focused,
}

type OnToggle = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A row that starts with its chevron. The caller adds the icon, the name and the rest.
pub(crate) struct TreeRow {
    id: ElementId,
    depth: usize,
    chevron: Chevron,
    selection: RowSelection,
    on_toggle: Option<OnToggle>,
}

impl TreeRow {
    pub(crate) fn new(id: impl Into<ElementId>, depth: usize, chevron: Chevron) -> Self {
        Self {
            id: id.into(),
            depth,
            chevron,
            selection: RowSelection::None,
            on_toggle: None,
        }
    }

    pub(crate) fn selection(mut self, is_selected: bool, is_focused: bool) -> Self {
        self.selection = match (is_selected, is_focused) {
            (false, _) => RowSelection::None,
            (true, false) => RowSelection::Unfocused,
            (true, true) => RowSelection::Focused,
        };
        self
    }

    /// Makes the chevron a button of its own, for rows where a click does something else.
    pub(crate) fn on_toggle(
        mut self,
        on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Box::new(on_toggle));
        self
    }

    pub(crate) fn render(self, cx: &App) -> Stateful<Div> {
        let colors = cx.theme().colors();
        let hovered = colors.ghost_element_hover;
        let icon = match self.chevron {
            Chevron::Open => Some(IconName::ChevronDown),
            Chevron::Closed => Some(IconName::ChevronRight),
            Chevron::Blank | Chevron::Omitted => None,
        };
        h_flex()
            .id(self.id)
            .h(ROW_HEIGHT)
            .w_full()
            .pl(PADDING + INDENT * self.depth as f32)
            .pr(PADDING)
            .gap_1()
            .overflow_hidden()
            .cursor_pointer()
            .map(|row| match self.selection {
                RowSelection::None => row.hover(|style| style.bg(hovered)),
                RowSelection::Unfocused => row.bg(colors.element_hover),
                RowSelection::Focused => row.bg(colors.element_selected),
            })
            .when(self.chevron != Chevron::Omitted, |row| {
                row.child(
                    h_flex()
                        .id("chevron")
                        .flex_none()
                        .h_full()
                        .w(CHEVRON_WIDTH)
                        .children(
                            icon.map(|icon| {
                                Icon::new(icon).size(IconSize::XSmall).color(Color::Muted)
                            }),
                        )
                        .when_some(self.on_toggle, |chevron, on_toggle| {
                            chevron.on_click(move |event, window, cx| {
                                cx.stop_propagation();
                                on_toggle(event, window, cx);
                            })
                        }),
                )
            })
    }
}

/// Renders the names in a row, which are cut off before what comes after them is.
pub(crate) fn tree_names() -> Div {
    h_flex().flex_1().min_w_0().gap_1p5()
}

/// Renders more about a row than its name.
pub(crate) fn tree_detail(detail: impl Into<SharedString>) -> Label {
    tree_label(detail).color(Color::Muted)
}

/// Renders the column with the icon of a row.
pub(crate) fn tree_icon(icon: Icon) -> impl IntoElement {
    h_flex()
        .flex_none()
        .size(px(16.))
        .justify_center()
        .child(icon.size(IconSize::Small))
}

/// Renders what has happened to a file, at the end of its row.
pub(crate) fn tree_status(status: FileStatus) -> impl IntoElement {
    h_flex()
        .flex_none()
        .size(px(16.))
        .justify_center()
        .child(crate::git_status_icon(status))
}

/// Renders the name of a row.
pub(crate) fn tree_label(name: impl Into<SharedString>) -> Label {
    Label::new(name).size(LabelSize::Small).truncate()
}

/// Renders the name of a group of rows, such as all branches.
pub(crate) fn tree_section_label(name: impl Into<SharedString>) -> Label {
    Label::new(name)
        .size(LabelSize::Small)
        .weight(FontWeight::SEMIBOLD)
        .color(Color::Muted)
}

/// Draws a line below the chevron of each open row, along all that is in it. The one next to
/// the active row stands out.
pub(crate) fn tree_guides<V: Render>(
    view: Entity<V>,
    depths: impl Fn(&V, Range<usize>) -> SmallVec<[usize; 64]> + 'static,
    active_row: impl Fn(&V) -> Option<(usize, usize)> + 'static,
    cx: &App,
) -> IndentGuides {
    ui::indent_guides(INDENT, IndentGuideColors::panel(cx))
        .with_compute_indents_fn(view.clone(), move |this, range, _, _| depths(this, range))
        .with_render_fn(view, move |this, params, _: &mut Window, _| {
            let active_row = active_row(this);
            let item_height = params.item_height;
            let guides = params.indent_guides.into_iter().map(|layout| {
                let is_active =
                    active_row.is_some_and(|(row, depth)| is_next_to(&layout, row, depth));
                let gap = if layout.continues_offscreen {
                    px(0.)
                } else {
                    GUIDE_PADDING
                };
                let origin = point(
                    PADDING + INDENT * layout.offset.x as f32 + (CHEVRON_WIDTH / 2.).floor(),
                    item_height * layout.offset.y as f32 + gap,
                );
                let height = item_height * layout.length as f32 - gap * 2.;
                RenderedIndentGuide {
                    bounds: gpui::Bounds::new(origin, size(px(1.), height)),
                    layout,
                    is_active,
                    hitbox: None,
                }
            });
            guides.collect()
        })
}

fn is_next_to(guide: &IndentGuideLayout, row: usize, depth: usize) -> bool {
    guide.offset.x + 1 == depth && (guide.offset.y..guide.offset.y + guide.length).contains(&row)
}
