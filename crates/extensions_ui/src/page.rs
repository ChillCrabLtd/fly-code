//! The tab that lists the official extensions and the ones from outside.

use editor::{Editor, EditorEvent};
use extension_host::{CatalogExtension, ExtensionSource, ExtensionStatus, ExtensionStore};
use gpui::{
    App, Bounds, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, Pixels,
    PromptLevel, ScrollHandle, Subscription, Task, WeakEntity, Window, canvas, point,
};
use std::sync::Arc;
use ui::{
    ContextMenu, PopoverMenu, PopoverMenuHandle, Tooltip, WithScrollbar as _, prelude::*,
    right_click_menu,
};
use util::ResultExt as _;
use workspace::{
    Workspace,
    item::{Item, ItemEvent},
};

use crate::{
    AddExtension, AddExtensionFromAddress, FocusSearch, Uninstall, Update,
    add_extension::{AddExtensionModal, shorten},
    row::{
        Row, RowAction, RowIcon, RowId, describe_source, installed_suffixes, render_group,
        render_message_row, render_title, search_rank,
    },
    single_line_editor,
};

const CONTENT_WIDTH: Pixels = px(800.);

pub(crate) struct ExtensionsPage {
    workspace: WeakEntity<Workspace>,
    store: Entity<ExtensionStore>,
    search: Entity<Editor>,
    /// The text that the rows were last searched for.
    query: String,
    /// Has the focus while the user moves through the rows.
    list_focus: FocusHandle,
    selected: Option<RowId>,
    /// The selection moved and may be out of view.
    reveals_selection: bool,
    /// The extension from outside whose source is being looked at for an update.
    checked_extension: Option<(Arc<str>, Task<()>)>,
    /// The extension from outside that had no update when it was looked for one.
    up_to_date_extension: Option<Arc<str>>,
    add_menu: PopoverMenuHandle<ContextMenu>,
    scroll_handle: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl ExtensionsPage {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let store = ExtensionStore::global(cx);
            store.update(cx, |store, cx| store.refresh_catalog_if_stale(cx));
            let search =
                cx.new(|cx| single_line_editor("Search by language or file suffix…", window, cx));
            let subscriptions = vec![
                cx.observe(&store, |_, _, cx| cx.notify()),
                cx.subscribe(&search, |this: &mut Self, _, event, cx| {
                    if !matches!(event, EditorEvent::BufferEdited) {
                        return;
                    }
                    let query = this.search.read(cx).text(cx);
                    if query != this.query {
                        this.query = query;
                        this.selected = None;
                        this.scroll_handle.set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    }
                }),
            ];
            Self {
                workspace,
                store,
                search,
                query: String::new(),
                list_focus: cx.focus_handle(),
                selected: None,
                reveals_selection: false,
                checked_extension: None,
                up_to_date_extension: None,
                add_menu: PopoverMenuHandle::default(),
                scroll_handle: ScrollHandle::new(),
                _subscriptions: subscriptions,
            }
        })
    }

    /// Selects the row of an extension and scrolls to it.
    pub fn show_extension(
        &mut self,
        extension_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.query.clear();
        self.search
            .update(cx, |search, cx| search.set_text("", window, cx));
        let (official, own) = self.rows(cx);
        let row = own
            .into_iter()
            .chain(official)
            .find(|row| row.id.extension_id().as_ref() == extension_id);
        if let Some(row) = row {
            self.reveals_selection = true;
            self.select(row.id, window, cx);
        }
    }

    fn search_words(&self, cx: &App) -> Vec<String> {
        self.search
            .read(cx)
            .text(cx)
            .to_lowercase()
            .split_whitespace()
            .map(str::to_string)
            .collect()
    }

    /// The rows that fit the search: the official extensions and the ones from outside.
    fn rows(&self, cx: &App) -> (Vec<Row>, Vec<Row>) {
        let words = self.search_words(cx);
        let store = self.store.read(cx);
        let listed = store
            .catalog()
            .map(|catalog| catalog.extensions.as_slice())
            .unwrap_or_default();

        let mut official = listed
            .iter()
            .filter_map(|extension| {
                let names = [extension.id.as_ref(), extension.name.as_ref()]
                    .into_iter()
                    .chain(extension.languages.iter().map(|name| name.as_ref()));
                let suffixes = extension.suffixes.iter().map(|suffix| suffix.as_ref());
                let rank = search_rank(&words, names, suffixes)?;
                Some((rank, official_row(extension, store, cx)))
            })
            .collect::<Vec<_>>();
        let mut own = Vec::new();
        for extension in store.installed_extensions().values() {
            let id = &extension.manifest.id;
            let is_official = extension.source == ExtensionSource::Official;
            if is_official && listed.iter().any(|listed| listed.id == *id) {
                continue;
            }
            let languages = store
                .extension_index
                .languages
                .iter()
                .filter(|(_, language)| language.extension == *id && !language.hidden);
            let names = [id.as_ref(), extension.manifest.name.as_str()]
                .into_iter()
                .chain(languages.map(|(name, _)| name.as_ref()));
            let suffixes = installed_suffixes(id, &store.extension_index);
            let Some(rank) = search_rank(&words, names, suffixes) else {
                continue;
            };
            let row = installed_row(extension, store);
            if is_official {
                official.push((rank, row));
            } else {
                own.push((rank, row));
            }
        }
        let sorted = |mut rows: Vec<(u8, Row)>| {
            rows.sort_by_cached_key(|(rank, row)| (*rank, row.name.to_lowercase()));
            rows.into_iter().map(|(_, row)| row).collect::<Vec<_>>()
        };
        (sorted(official), sorted(own))
    }

    fn row(&self, id: &RowId, cx: &App) -> Option<Row> {
        let (official, own) = self.rows(cx);
        official.into_iter().chain(own).find(|row| row.id == *id)
    }

    fn select(&mut self, row: RowId, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(row);
        self.list_focus.focus(window, cx);
        cx.notify();
    }

    /// Selects the row that is `find` steps away, or the nearest end of the list.
    fn move_selection(
        &mut self,
        find: impl FnOnce(Option<usize>, usize) -> usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (official, own) = self.rows(cx);
        let rows = official.into_iter().chain(own).collect::<Vec<_>>();
        if rows.is_empty() {
            return;
        }
        let current = self
            .selected
            .as_ref()
            .and_then(|selected| rows.iter().position(|row| row.id == *selected));
        let index = find(current, rows.len()).min(rows.len() - 1);
        self.reveals_selection = true;
        self.select(rows[index].id.clone(), window, cx);
    }

    fn select_next(&mut self, _: &menu::SelectNext, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(|index, _| index.map_or(0, |index| index + 1), window, cx);
    }

    fn select_previous(
        &mut self,
        _: &menu::SelectPrevious,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_selection(
            |index, count| index.map_or(count, |index| index.saturating_sub(1)),
            window,
            cx,
        );
    }

    fn confirm(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        match self.selected.clone() {
            Some(id) => {
                let action = self.row(&id, cx).and_then(|row| row.action);
                if let Some(action) = action {
                    self.run(action, id.extension_id().clone(), window, cx);
                }
            }
            None => self.move_selection(|_, _| 0, window, cx),
        }
    }

    fn cancel(&mut self, _: &menu::Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if !self.search_words(cx).is_empty() {
            self.search
                .update(cx, |search, cx| search.set_text("", window, cx));
        } else if self.selected.take().is_none() {
            cx.propagate();
        }
        self.list_focus.focus(window, cx);
        cx.notify();
    }

    fn run(
        &mut self,
        action: RowAction,
        extension_id: Arc<str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            RowAction::Install => self.install(extension_id, cx),
            RowAction::Replace => self.replace(extension_id, window, cx),
            RowAction::Update => self.update_extension(extension_id, window, cx),
            RowAction::Rebuild => self.store.update(cx, |store, cx| {
                store.rebuild_dev_extension(extension_id, cx).detach();
            }),
        }
    }

    /// The row shows the progress, and the reason if it fails.
    fn install(&mut self, extension_id: Arc<str>, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.install_official_extension(extension_id, cx).detach();
        });
    }

    fn replace(&mut self, extension_id: Arc<str>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.row(&RowId::Official(extension_id.clone()), cx) else {
            return;
        };
        self.ask(
            format!("Replace your own {} extension?", row.name),
            "The official one takes its place and is updated from then on.",
            "Replace",
            window,
            cx,
            move |this, cx| this.install(extension_id, cx),
        );
    }

    /// Asks, and holds updates back until there is an answer.
    fn ask(
        &self,
        message: String,
        detail: &str,
        button: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_confirm: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let pause = self.store.read(cx).pause_updates();
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some(detail),
            &[button, "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            drop(pause);
            if answer == Ok(0) {
                this.update(cx, on_confirm).ok();
            }
        })
        .detach();
    }

    fn update_extension(
        &mut self,
        extension_id: Arc<str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_official = self
            .store
            .read(cx)
            .installed_extensions()
            .get(&extension_id)
            .is_some_and(|extension| extension.source == ExtensionSource::Official);
        if is_official {
            return self.install(extension_id, cx);
        }
        if self.checked_extension.is_some() {
            return;
        }
        let preparation = self.store.update(cx, |store, cx| {
            store.dismiss_failure(&extension_id, cx);
            store.prepare_extension_update(&extension_id, cx)
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = preparation.await;
            this.update_in(cx, |this, window, cx| {
                let checked = this.checked_extension.take();
                cx.notify();
                let workspace = this.workspace.clone();
                match result {
                    Ok(None) => this.up_to_date_extension = checked.map(|(id, _)| id),
                    Ok(Some(prepared)) => window.defer(cx, move |window, cx| {
                        workspace
                            .update(cx, |workspace, cx| {
                                AddExtensionModal::open(workspace, prepared, window, cx);
                            })
                            .log_err();
                    }),
                    Err(error) => {
                        workspace
                            .update(cx, |workspace, cx| {
                                workspace.show_error(error.to_string(), cx);
                            })
                            .log_err();
                    }
                }
            })
            .ok();
        });
        self.up_to_date_extension = None;
        self.checked_extension = Some((extension_id, task));
        cx.notify();
    }

    fn update_selected(&mut self, _: &Update, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.selected.as_ref().and_then(|id| self.row(id, cx));
        if let Some(row) = row
            && let Some(action @ (RowAction::Update | RowAction::Rebuild)) = row.action
        {
            self.run(action, row.id.extension_id().clone(), window, cx);
        }
    }

    fn uninstall_selected(&mut self, _: &Uninstall, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.selected.as_ref().and_then(|id| self.row(id, cx));
        let Some(row) = row.filter(Row::is_installed) else {
            return;
        };
        let extension_id = row.id.extension_id().clone();
        let uninstall = move |this: &mut Self, cx: &mut Context<Self>| {
            let task = this
                .store
                .update(cx, |store, cx| store.uninstall_extension(extension_id, cx));
            let workspace = this.workspace.clone();
            cx.spawn(async move |_, cx| {
                if let Err(error) = task.await {
                    workspace
                        .update(cx, |workspace, cx| workspace.show_error(error, cx))
                        .ok();
                }
            })
            .detach();
        };
        let detail = match (&row.id, &row.source) {
            (RowId::Official(_), _) => return uninstall(self, cx),
            (_, ExtensionSource::Folder { .. }) => "Its folder stays where it is.".to_string(),
            (_, ExtensionSource::Unknown) => {
                "Fly Code does not know where it came from, so you cannot get it back from here."
                    .to_string()
            }
            (_, source) => format!("It came from {}.", describe_source(source)),
        };
        let message = format!("Uninstall {}?", row.name);
        self.ask(message, &detail, "Uninstall", window, cx, uninstall);
    }

    fn row_menu(
        &self,
        id: &RowId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ContextMenu>> {
        let row = self.row(id, cx).filter(Row::is_installed)?;
        let copied = match &row.source {
            ExtensionSource::Address { address, .. } => Some(("Copy Address", address.clone())),
            ExtensionSource::File { path, .. } | ExtensionSource::Folder { path } => {
                Some(("Copy Path", path.to_string_lossy().into_owned()))
            }
            ExtensionSource::Official | ExtensionSource::Unknown => None,
        };
        let folder = match &row.source {
            ExtensionSource::Folder { path } | ExtensionSource::File { path, .. } => {
                Some(path.clone())
            }
            _ => None,
        };
        let uninstall_label = match id {
            RowId::Official(_) => "Uninstall",
            RowId::Own(_) => "Uninstall…",
        };
        let this = cx.weak_entity();
        let id = id.clone();
        let focus_handle = self.list_focus.clone();
        Some(ContextMenu::build(window, cx, move |menu, _, _| {
            let has_source = copied.is_some();
            menu.context(focus_handle)
                .when_some(folder, |menu, path| {
                    menu.entry(
                        ui::utils::reveal_in_file_manager_label(false),
                        None,
                        move |_, cx| cx.reveal_path(&path),
                    )
                })
                .when_some(copied, |menu, (label, text)| {
                    menu.entry(label, None, move |_, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    })
                })
                .when(has_source, |menu| menu.separator())
                .entry(
                    uninstall_label,
                    Some(Box::new(Uninstall)),
                    move |window, cx| {
                        this.update(cx, |this, cx| {
                            this.select(id.clone(), window, cx);
                            this.uninstall_selected(&Uninstall, window, cx);
                        })
                        .ok();
                    },
                )
        }))
    }

    fn render_menu_button(&self, id: &RowId, cx: &Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let row = id.clone();
        PopoverMenu::new(id.element_id("more"))
            .anchor(gpui::Anchor::TopRight)
            .trigger_with_tooltip(
                IconButton::new(id.element_id("more-trigger"), IconName::Ellipsis)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .aria_label("More Actions"),
                Tooltip::text("More Actions"),
            )
            .menu(move |window, cx| {
                this.update(cx, |this, cx| {
                    this.selected = Some(row.clone());
                    cx.notify();
                    this.row_menu(&row, window, cx)
                })
                .ok()
                .flatten()
            })
    }

    fn render_controls(&self, row: &Row, cx: &Context<Self>) -> Div {
        let extension_id = row.id.extension_id();
        let is_checked = self
            .checked_extension
            .as_ref()
            .is_some_and(|(id, _)| id == extension_id && matches!(row.id, RowId::Own(_)));
        let button = |label: &'static str| {
            Button::new(row.id.element_id("action"), label)
                .label_size(LabelSize::Small)
                .style(ButtonStyle::Outlined)
        };
        let action = if let Some(label) = row.progress_label() {
            Some(button(label).loading(true).disabled(true))
        } else if is_checked {
            Some(button("Checking…").loading(true).disabled(true))
        } else {
            row.action.map(|action| {
                let label = if row.failure.is_some() {
                    "Try Again"
                } else {
                    action.label()
                };
                let id = extension_id.clone();
                button(label)
                    .aria_label(format!("{label} {}", row.name))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run(action, id.clone(), window, cx);
                    }))
                    .map(|this| match (action, &row.source) {
                        (RowAction::Rebuild, _) => this.tooltip(Tooltip::for_action_title_in(
                            "Build Again from Its Folder",
                            &Update,
                            &self.list_focus,
                        )),
                        (RowAction::Update, ExtensionSource::Official) => {
                            this.tooltip(Tooltip::for_action_title_in(
                                "Download the New Version",
                                &Update,
                                &self.list_focus,
                            ))
                        }
                        (RowAction::Update, _) => this.tooltip(Tooltip::for_action_title_in(
                            "Look for a New Version Where It Came From",
                            &Update,
                            &self.list_focus,
                        )),
                        (RowAction::Install | RowAction::Replace, _) => {
                            this.tooltip(Tooltip::for_action_title_in(
                                "Download and Install",
                                &menu::Confirm,
                                &self.list_focus,
                            ))
                        }
                    })
            })
        };
        let is_quiet = action.is_none() && row.is_installed();
        let is_up_to_date = matches!(row.id, RowId::Own(_))
            && self.up_to_date_extension.as_ref() == Some(extension_id);
        h_flex()
            .gap_1p5()
            .when(is_up_to_date, |this| {
                this.child(
                    Label::new("Up to date")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
            })
            .when(is_quiet && matches!(row.id, RowId::Official(_)), |this| {
                this.child(
                    h_flex()
                        .gap_1()
                        .child(
                            Icon::new(IconName::Check)
                                .size(IconSize::Small)
                                .color(Color::Success),
                        )
                        .child(
                            Label::new("Installed")
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        ),
                )
            })
            .children(action)
            .when(row.is_installed(), |this| {
                this.child(self.render_menu_button(&row.id, cx))
            })
    }

    fn render_row(&self, row: &Row, window: &Window, cx: &Context<Self>) -> AnyElement {
        const MAX_VISIBLE_LENGTH: usize = 24;
        let colors = cx.theme().colors();
        let id = row.id.clone();
        let is_selected = self.selected.as_ref() == Some(&id);
        let is_focused = is_selected && self.list_focus.is_focused(window);
        let (selected_background, hover_background) =
            (colors.ghost_element_selected, colors.ghost_element_hover);
        let this = cx.weak_entity();
        let reveal = (is_selected && self.reveals_selection).then(|| {
            let this = this.clone();
            let scroll_handle = self.scroll_handle.clone();
            canvas(
                move |bounds, window, cx| {
                    reveal(&scroll_handle, bounds);
                    window.defer(cx, move |_, cx| {
                        this.update(cx, |this, cx| {
                            this.reveals_selection = false;
                            cx.notify();
                        })
                        .ok();
                    });
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
        });
        let name = div()
            .id(id.element_id("name"))
            .min_w_0()
            .child(Label::new(row.name.clone()).truncate())
            .when(row.name.len() > MAX_VISIBLE_LENGTH, |this| {
                this.tooltip(Tooltip::text(row.name.clone()))
            });
        let content = h_flex()
            .id(id.element_id("row"))
            .w_full()
            .min_w_0()
            .relative()
            .px(px(7.))
            .py(px(3.))
            .gap_3()
            .rounded_md()
            .border_1()
            .border_color(if is_focused {
                colors.border_focused
            } else {
                gpui::transparent_black()
            })
            .when(is_selected, |this| this.bg(selected_background))
            .when(!is_selected, |this| {
                this.hover(|style| style.bg(hover_background))
            })
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, window, cx| this.select(id.clone(), window, cx)
            }))
            .child(render_title(row, name, cx))
            .child(
                h_flex()
                    .id(id.element_id("controls"))
                    .flex_none()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(self.render_controls(row, cx)),
            )
            .children(reveal);
        div()
            .w_full()
            .min_w_0()
            .p_1()
            .child(
                right_click_menu(id.element_id("context-menu"))
                    .trigger(move |_, _, _| content)
                    .maybe_menu(move |window, cx| {
                        this.update(cx, |this, cx| {
                            this.selected = Some(id.clone());
                            cx.notify();
                            this.row_menu(&id, window, cx)
                        })
                        .ok()
                        .flatten()
                    }),
            )
            .into_any_element()
    }

    fn render_official(
        &self,
        rows: Vec<Row>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let store = self.store.read(cx);
        let is_loading = store.is_refreshing_catalog();
        let error = store.catalog_error().cloned();
        let has_catalog = store.catalog().is_some();
        let is_searching = !self.search_words(cx).is_empty();
        if is_searching && rows.is_empty() {
            return None;
        }

        let mut elements = Vec::new();
        if let Some(error) = &error {
            elements.push(render_message_row(
                Some(IconName::Warning),
                if has_catalog {
                    format!("The list may be out of date. {error}").into()
                } else {
                    format!("The list of languages could not be loaded. {error}").into()
                },
            ));
        } else if rows.is_empty() || !has_catalog {
            let text = if !has_catalog {
                "Loading the list of languages…"
            } else {
                "There are no languages yet."
            };
            elements.push(render_message_row(None, text.into()));
        }
        elements.extend(rows.iter().map(|row| self.render_row(row, window, cx)));
        let retry = error.is_some().then(|| {
            Button::new("refresh-catalog", "Try Again")
                .label_size(LabelSize::Small)
                .color(Color::Muted)
                .size(ButtonSize::Compact)
                .loading(is_loading)
                .disabled(is_loading)
                .tooltip(Tooltip::text("Load the List Again"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.store
                        .update(cx, |store, cx| drop(store.refresh_catalog(cx)));
                }))
                .into_any_element()
        });
        Some(render_group("Languages", retry, elements, cx))
    }

    fn render_own(&self, rows: Vec<Row>, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let is_searching = !self.search_words(cx).is_empty();
        let elements = if rows.is_empty() {
            if is_searching {
                return None;
            }
            vec![render_message_row(
                None,
                "Extensions that you add from a file, a folder or an address are listed here."
                    .into(),
            )]
        } else {
            rows.iter()
                .map(|row| self.render_row(row, window, cx))
                .collect()
        };
        Some(render_group("Your Extensions", None, elements, cx))
    }

    fn render_search(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let focus_handle = self.search.focus_handle(cx);
        let border = if focus_handle.contains_focused(window, cx) {
            colors.border_focused
        } else {
            colors.border
        };
        h_flex()
            .w_full()
            .h_8()
            .pl_2()
            .pr_1()
            .gap_1p5()
            .rounded_md()
            .border_1()
            .border_color(border)
            .bg(colors.editor_background)
            .track_focus(&focus_handle)
            .child(
                Icon::new(IconName::MagnifyingGlass)
                    .size(IconSize::Small)
                    .color(Color::Muted),
            )
            .child(div().flex_1().min_w_0().child(self.search.clone()))
            .when(!self.search_words(cx).is_empty(), |this| {
                this.child(
                    IconButton::new("clear-search-field", IconName::Close)
                        .icon_size(IconSize::Small)
                        .icon_color(Color::Muted)
                        .aria_label("Clear Search")
                        .tooltip(Tooltip::for_action_title_in(
                            "Clear Search",
                            &menu::Cancel,
                            &focus_handle,
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.cancel(&menu::Cancel, window, cx);
                        })),
                )
            })
    }

    fn render_add_button(&self) -> impl IntoElement {
        let focus_handle = self.list_focus.clone();
        PopoverMenu::new("add-extension")
            .anchor(gpui::Anchor::TopRight)
            .with_handle(self.add_menu.clone())
            .trigger_with_tooltip(
                Button::new("add-extension-trigger", "Add Extension…")
                    .style(ButtonStyle::Outlined)
                    .size(ButtonSize::Medium)
                    .label_size(LabelSize::Small)
                    .start_icon(
                        Icon::new(IconName::Plus)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    ),
                Tooltip::text("Add an Extension That Is Not Official"),
            )
            .menu(move |window, cx| {
                let focus_handle = focus_handle.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    menu.context(focus_handle)
                        .action("File or Folder…", Box::new(AddExtension))
                        .action("Address…", Box::new(AddExtensionFromAddress))
                }))
            })
    }

    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .gap_3()
            .child(
                v_flex()
                    .w_full()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .w_full()
                            .h_7()
                            .justify_between()
                            .gap_4()
                            .child(Headline::new("Extensions").size(HeadlineSize::Small))
                            .child(self.render_add_button()),
                    )
                    .child(
                        Label::new(
                            "Every programming language is an extension. Install the ones that \
                             you use.",
                        )
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                    ),
            )
            .child(self.render_search(window, cx))
    }

    fn render_no_matches(&self, cx: &mut Context<Self>) -> Div {
        let query = self.search.read(cx).text(cx);
        v_flex()
            .w_full()
            .py_12()
            .gap_2()
            .items_center()
            .child(
                Icon::new(IconName::MagnifyingGlass)
                    .size(IconSize::XLarge)
                    .color(Color::Muted),
            )
            .child(
                div()
                    .max_w_full()
                    .text_center()
                    .child(Label::new(format!("Nothing matches “{}”", shorten(&query)))),
            )
            .child(
                Button::new("clear-search", "Clear Search")
                    .style(ButtonStyle::Outlined)
                    .label_size(LabelSize::Small)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.cancel(&menu::Cancel, window, cx);
                    })),
            )
    }
}

fn official_row(extension: &CatalogExtension, store: &ExtensionStore, cx: &App) -> Row {
    let id = &extension.id;
    let newest = ExtensionStore::newest_version(extension, cx);
    let installed = store.installed_extensions().get(id);
    let is_replaced =
        installed.is_some_and(|installed| installed.source != ExtensionSource::Official);
    let status = if is_replaced {
        ExtensionStatus::NotInstalled
    } else {
        store.extension_status(id)
    };
    let action = match (&status, newest) {
        (_, None) => None,
        (ExtensionStatus::NotInstalled, _) if is_replaced => Some(RowAction::Replace),
        (ExtensionStatus::NotInstalled, _) => Some(RowAction::Install),
        (ExtensionStatus::Installed(_), _) if store.available_update(id, cx).is_some() => {
            Some(RowAction::Update)
        }
        _ => None,
    };
    let note = if is_replaced {
        Some("Your own extension with the same ID is used instead.")
    } else if newest.is_none() {
        Some("It needs a newer version of Fly Code.")
    } else {
        None
    };
    Row {
        id: RowId::Official(id.clone()),
        name: extension.name.clone(),
        description: extension.description.clone(),
        version: match &status {
            ExtensionStatus::Installed(version) => Some(version.clone().into()),
            _ => newest.map(|newest| newest.version.to_string().into()),
        },
        icon: RowIcon::for_official(extension, store.catalog_icon(extension)),
        status,
        action,
        note: note.map(Into::into),
        failure: store.failure(id).filter(|_| !is_replaced).cloned(),
        source: ExtensionSource::Official,
    }
}

/// The row of an extension from outside, or of an official one that the catalog does not have.
fn installed_row(extension: &extension_host::ExtensionIndexEntry, store: &ExtensionStore) -> Row {
    let manifest = &extension.manifest;
    let is_official = extension.source == ExtensionSource::Official;
    let is_supported = manifest.provides_language_support();
    Row {
        id: if is_official {
            RowId::Official(manifest.id.clone())
        } else {
            RowId::Own(manifest.id.clone())
        },
        name: shorten(&manifest.name).into(),
        description: if is_official {
            shorten(manifest.description.as_deref().unwrap_or_default()).into()
        } else {
            describe_source(&extension.source).into()
        },
        version: Some(shorten(&manifest.version).into()),
        icon: RowIcon {
            names: vec![manifest.id.to_lowercase()],
            suffixes: installed_suffixes(&manifest.id, &store.extension_index)
                .map(|suffix| suffix.to_string().into())
                .collect(),
            downloaded: None,
        },
        status: store.extension_status(&manifest.id),
        action: match &extension.source {
            ExtensionSource::Folder { .. } => Some(RowAction::Rebuild),
            ExtensionSource::File { .. } | ExtensionSource::Address { .. } => {
                Some(RowAction::Update)
            }
            ExtensionSource::Official | ExtensionSource::Unknown => None,
        },
        note: (!is_supported).then(|| "It is not used, because it does not add a language.".into()),
        failure: store.failure(&manifest.id).cloned(),
        source: extension.source.clone(),
    }
}

/// Scrolls as little as needed to show all of `bounds`.
fn reveal(scroll_handle: &ScrollHandle, bounds: Bounds<Pixels>) {
    let margin = px(12.);
    let viewport = scroll_handle.bounds();
    let mut offset = scroll_handle.offset();
    if bounds.top() < viewport.top() + margin {
        offset.y += viewport.top() + margin - bounds.top();
    } else if bounds.bottom() > viewport.bottom() - margin {
        offset.y -= bounds.bottom() - viewport.bottom() + margin;
    } else {
        return;
    }
    offset.y = offset.y.min(px(0.));
    scroll_handle.set_offset(offset);
}

impl Render for ExtensionsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (official, own) = self.rows(cx);
        let has_matches = !official.is_empty() || !own.is_empty();
        let groups = [
            self.render_official(official, window, cx),
            self.render_own(own, window, cx),
        ];
        let is_typing = self.search.focus_handle(cx).is_focused(window);
        div()
            .size_full()
            .key_context("ExtensionsPage")
            .bg(cx.theme().colors().editor_background)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(|this, _: &menu::SelectFirst, window, cx| {
                this.move_selection(|_, _| 0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &menu::SelectLast, window, cx| {
                this.move_selection(|_, count| count, window, cx);
            }))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::update_selected))
            .on_action(cx.listener(Self::uninstall_selected))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.search.focus_handle(cx).focus(window, cx);
                this.search.update(cx, |search, cx| {
                    search.select_all(&editor::actions::SelectAll, window, cx);
                });
            }))
            .child(
                div()
                    .id("extensions-list")
                    .size_full()
                    .track_focus(&self.list_focus)
                    .when(!is_typing, |this| this.key_context("ExtensionsList"))
                    .child(
                        div()
                            .id("extensions-page")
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
                                    .child(self.render_header(window, cx))
                                    .map(|this| {
                                        if has_matches || self.search_words(cx).is_empty() {
                                            this.children(groups.into_iter().flatten())
                                        } else {
                                            this.child(self.render_no_matches(cx))
                                        }
                                    }),
                            ),
                    )
                    .vertical_scrollbar_for(&self.scroll_handle, window, cx),
            )
    }
}

impl EventEmitter<ItemEvent> for ExtensionsPage {}

impl Focusable for ExtensionsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.list_focus.clone()
    }
}

impl Item for ExtensionsPage {
    type Event = ItemEvent;

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        "Extensions".into()
    }

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        Some(Icon::new(IconName::Blocks))
    }

    fn show_toolbar(&self) -> bool {
        false
    }

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        f(*event)
    }
}
