//! Shows who has worked on the current branch, and when.

use crate::commit_tooltip::CommitAvatar;
use anyhow::Result;
use collections::HashMap;
use git::repository::Signature;
use gpui::{
    Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, ScrollHandle,
    SharedString, Task, Window, relative,
};
use project::git_store::Repository;
use time::OffsetDateTime;
use ui::{Tooltip, WithScrollbar as _, prelude::*};
use util::ResultExt as _;
use workspace::{ModalView, Workspace};

gpui::actions!(
    git,
    [
        /// Shows how many commits each person made, and when.
        ShowStatistics
    ]
);

const SHOWN_MONTHS: usize = 36;
/// Keeps the bars of a short history from being too wide.
const MAX_MONTH_WIDTH: Pixels = px(48.);

struct Author {
    name: SharedString,
    email: SharedString,
    commit_count: usize,
    first_commit: i64,
    last_commit: i64,
}

struct Month {
    label: SharedString,
    commit_count: usize,
}

struct Statistics {
    commit_count: usize,
    /// From the most to the fewest commits.
    authors: Vec<Author>,
    /// The latest months up to the newest commit, without gaps.
    months: Vec<Month>,
}

impl Statistics {
    fn new(signatures: Vec<Signature>) -> Self {
        let mut authors = HashMap::<SharedString, Author>::default();
        let mut commits_by_month = HashMap::<i32, usize>::default();
        for signature in &signatures {
            let timestamp = signature.timestamp;
            if let Ok(date) = OffsetDateTime::from_unix_timestamp(timestamp) {
                let month = date.year() * 12 + date.month() as i32 - 1;
                *commits_by_month.entry(month).or_default() += 1;
            }
            let author = authors
                .entry(signature.email.to_lowercase().into())
                .or_insert_with(|| Author {
                    name: signature.name.clone(),
                    email: signature.email.clone(),
                    commit_count: 0,
                    first_commit: timestamp,
                    last_commit: timestamp,
                });
            author.commit_count += 1;
            author.first_commit = author.first_commit.min(timestamp);
            author.last_commit = author.last_commit.max(timestamp);
        }
        let mut authors = authors.into_values().collect::<Vec<_>>();
        authors.sort_by(|a, b| {
            (b.commit_count, &a.name, &a.email).cmp(&(a.commit_count, &b.name, &b.email))
        });

        let first = commits_by_month.keys().min().copied();
        let last = commits_by_month.keys().max().copied();
        let months = first
            .zip(last)
            .map(|(first, last)| first.max(last + 1 - SHOWN_MONTHS as i32)..=last)
            .into_iter()
            .flatten()
            .map(|month| Month {
                label: format!("{:02}/{}", month.rem_euclid(12) + 1, month.div_euclid(12)).into(),
                commit_count: commits_by_month.get(&month).copied().unwrap_or_default(),
            })
            .collect();
        Self {
            commit_count: signatures.len(),
            authors,
            months,
        }
    }
}

pub(crate) struct StatisticsModal {
    statistics: Option<Result<Statistics, SharedString>>,
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
    _load_task: Task<()>,
}

pub(crate) fn show(
    workspace: &mut Workspace,
    _: &ShowStatistics,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    if let Some(repository) = workspace.project().read(cx).active_repository(cx) {
        workspace.toggle_modal(window, cx, |_, cx| StatisticsModal::new(repository, cx));
    }
}

impl StatisticsModal {
    fn new(repository: Entity<Repository>, cx: &mut Context<Self>) -> Self {
        let signatures = repository.update(cx, |repository, _| repository.commit_authors());
        Self {
            statistics: None,
            focus_handle: cx.focus_handle(),
            scroll_handle: ScrollHandle::new(),
            _load_task: cx.spawn(async move |this, cx| {
                let statistics = async {
                    let signatures = signatures.await??;
                    anyhow::Ok(
                        cx.background_spawn(async move { Statistics::new(signatures) })
                            .await,
                    )
                }
                .await;
                this.update(cx, |this, cx| {
                    this.statistics = Some(statistics.map_err(|error| error.to_string().into()));
                    cx.notify();
                })
                .log_err();
            }),
        }
    }

    fn cancel(&mut self, _: &menu::Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn render_months(statistics: &Statistics, cx: &App) -> impl IntoElement {
        let most = statistics
            .months
            .iter()
            .map(|month| month.commit_count)
            .max()
            .unwrap_or_default()
            .max(1);
        let accent = cx.theme().colors().text_accent;
        let empty = cx.theme().colors().border;
        let max_width = MAX_MONTH_WIDTH * statistics.months.len() as f32;
        let bars = statistics.months.iter().enumerate().map(|(index, month)| {
            let tooltip = format!("{}: {}", month.label, commits(month.commit_count));
            h_flex()
                .id(("month", index))
                .h_full()
                .flex_1()
                .items_end()
                .child(
                    div()
                        .w_full()
                        .min_h(px(1.))
                        .h(relative(month.commit_count as f32 / most as f32))
                        .rounded_t_xs()
                        .bg(if month.commit_count > 0 {
                            accent
                        } else {
                            empty
                        }),
                )
                .tooltip(Tooltip::text(tooltip))
        });
        let label = |month: Option<&Month>| {
            Label::new(month.map(|month| month.label.clone()).unwrap_or_default())
                .size(LabelSize::XSmall)
                .color(Color::Muted)
        };
        let chart = v_flex()
            .w_full()
            .max_w(max_width)
            .gap_1()
            .child(h_flex().h(px(90.)).w_full().gap_0p5().children(bars))
            .child(
                h_flex()
                    .justify_between()
                    .child(label(statistics.months.first()))
                    .when(statistics.months.len() > 1, |this| {
                        this.child(label(statistics.months.last()))
                    }),
            );
        div().px_3().pt_3().child(chart)
    }

    fn render_author(
        statistics: &Statistics,
        author: &Author,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement + use<> {
        let share = author.commit_count as f32 / statistics.commit_count.max(1) as f32;
        let date = |timestamp| crate::git_graph::format_commit_date(timestamp, cx);
        let period = format!(
            "First commit: {}\nLast commit: {}",
            date(author.first_commit),
            date(author.last_commit)
        );
        let name = author.name.clone();
        let email = author.email.clone();
        let avatar = CommitAvatar::new(&SharedString::default(), Some(email.clone()), None)
            .author_name(name.clone())
            .size(px(24.))
            .render(window, cx);
        let colors = cx.theme().colors();
        h_flex()
            .id(SharedString::from(format!("{name} {email}")))
            .w_full()
            .px_3()
            .py_1p5()
            .gap_2()
            .child(avatar)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .child(Label::new(name).size(LabelSize::Small).flex_none())
                            .child(
                                div().flex_1().min_w_0().child(
                                    Label::new(email)
                                        .size(LabelSize::Small)
                                        .color(Color::Muted)
                                        .truncate(),
                                ),
                            )
                            .child(
                                Label::new(commits(author.commit_count))
                                    .size(LabelSize::Small)
                                    .flex_none(),
                            )
                            .child(
                                h_flex().flex_none().w(px(32.)).justify_end().child(
                                    Label::new(format!("{:.0}%", share * 100.))
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(4.))
                            .rounded_full()
                            .bg(colors.element_background)
                            .child(
                                div()
                                    .h_full()
                                    .min_w(px(4.))
                                    .w(relative(share))
                                    .rounded_full()
                                    .bg(colors.text_accent),
                            ),
                    ),
            )
            .tooltip(Tooltip::text(period))
    }
}

fn commits(count: usize) -> String {
    match count {
        1 => "1 commit".to_string(),
        _ => format!("{count} commits"),
    }
}

impl EventEmitter<DismissEvent> for StatisticsModal {}
impl ModalView for StatisticsModal {}

impl Focusable for StatisticsModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for StatisticsModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let message = |text: SharedString| {
            div()
                .p_3()
                .child(Label::new(text).color(Color::Muted))
                .into_any_element()
        };
        let mut summary = None;
        let content = match &self.statistics {
            None => message("Reading the history…".into()),
            Some(Err(error)) => message(error.clone()),
            Some(Ok(statistics)) if statistics.commit_count == 0 => {
                message("There are no commits yet".into())
            }
            Some(Ok(statistics)) => {
                let people = match statistics.authors.len() {
                    1 => "1 person".to_string(),
                    count => format!("{count} people"),
                };
                summary = Some(format!("{} by {people}", commits(statistics.commit_count)));
                v_flex()
                    .child(Self::render_months(statistics, cx))
                    .child(
                        div()
                            .w_full()
                            .child(
                                v_flex()
                                    .id("authors")
                                    .max_h(rems(24.))
                                    .py_1p5()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll_handle)
                                    .children(statistics.authors.iter().map(|author| {
                                        Self::render_author(statistics, author, window, cx)
                                    })),
                            )
                            .vertical_scrollbar_for(&self.scroll_handle, window, cx),
                    )
                    .into_any_element()
            }
        };
        v_flex()
            .key_context("GitStatistics")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::cancel))
            .elevation_2(cx)
            .w(rems(40.))
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .border_b_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(Headline::new("Statistics").size(HeadlineSize::XSmall))
                    .children(summary.map(|summary| {
                        Label::new(summary)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                    })),
            )
            .child(content)
    }
}
