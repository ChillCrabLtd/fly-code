mod agent_registry_components;
mod agent_registry_page;
mod components;
mod extension_version_selector;

use agent_registry_page::AgentRegistryPage;

use std::time::Duration;
use std::{any::TypeId, ops::Range, sync::Arc};

use command_palette_hooks::CommandPaletteFilter;
use editor::{Editor, EditorElement, EditorStyle};
use extension::registry::ExtensionMetadata;
use extension_host::{ExtensionIndexEntry, ExtensionManifest, ExtensionStore};
use fuzzy::{StringMatch, StringMatchCandidate, match_strings};
use git::{GitHostingProviderRegistry, parse_git_remote_url};
use gpui::{
    App, ClipboardItem, Context, DismissEvent, Entity, EventEmitter, Focusable, InteractiveElement,
    KeyContext, ParentElement, Render, Styled, Task, TaskExt, TextStyle, UniformListScrollHandle,
    WeakEntity, Window, actions, point, uniform_list,
};

use picker::{Picker, PickerDelegate};
use project::DirectoryLister;

use schemars::JsonSchema;
use serde::Deserialize;
use settings::Settings;
use theme_settings::ThemeSettings;
use ui::{
    Banner, CommonAnimationExt, ContextMenu, ListItem, ListItemSpacing, ScrollableHandle, Tooltip,
    WithScrollbar, prelude::*,
};
use util::ResultExt;
use workspace::{
    OpenPathPromptMode, Workspace,
    item::{Item, ItemEvent},
    workspace_error::{ErrorAction, ErrorSeverity, WorkspaceError},
};

use crate::agent_registry_components::RegistryFilter;
use crate::components::ExtensionCard;
use crate::extension_version_selector::{
    ExtensionVersionSelector, ExtensionVersionSelectorDelegate,
};

actions!(
    flycode,
    [
        /// Installs an extension from a local directory for development.
        InstallDevExtension,
    ]
);

/// Rebuilds an installed dev extension.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = flycode)]
#[serde(deny_unknown_fields)]
pub struct RebuildDevExtension {
    /// The ID of the dev extension to rebuild.
    ///
    /// Default: opens a picker if multiple dev extensions are installed.
    #[serde(default)]
    pub extension_id: Option<String>,
}

#[derive(Default)]
struct DevExtensionNotInstalledError {
    extension_id: Option<SharedString>,
}

impl WorkspaceError for DevExtensionNotInstalledError {
    fn primary_message(&self) -> SharedString {
        match &self.extension_id {
            Some(extension_id) => {
                format!("Dev extension '{extension_id}' is not installed.").into()
            }
            None => "No dev extensions are installed.".into(),
        }
    }

    fn primary_action(&self) -> ErrorAction {
        ErrorAction::new("Install Dev Extension", InstallDevExtension)
    }

    fn severity(&self) -> ErrorSeverity {
        ErrorSeverity::Warning
    }
}

fn update_rebuild_dev_extension_visibility(store: &Entity<ExtensionStore>, cx: &mut App) {
    let has_dev_extensions = store.read(cx).dev_extensions().next().is_some();
    CommandPaletteFilter::update_global(cx, |filter, _cx| {
        if has_dev_extensions {
            filter.show_action_types(&[TypeId::of::<RebuildDevExtension>()]);
        } else {
            filter.hide_action_types(&[TypeId::of::<RebuildDevExtension>()]);
        }
    });
}

pub fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, _window, _cx| {
        workspace.register_action(
            |workspace: &mut Workspace,
             _: &flycode_actions::AcpRegistry,
             window: &mut Window,
             cx: &mut Context<Workspace>| {
                let existing = workspace
                    .active_pane()
                    .read(cx)
                    .items()
                    .find_map(|item| item.downcast::<AgentRegistryPage>());

                if let Some(existing) = existing {
                    existing.update(cx, |_, cx| {
                        project::AgentRegistryStore::global(cx)
                            .update(cx, |store, cx| store.refresh(cx));
                    });
                    workspace.activate_item(&existing, true, true, window, cx);
                } else {
                    let registry_page = cx.new(|cx| AgentRegistryPage::new(window, cx));
                    workspace.add_item_to_active_pane(
                        Box::new(registry_page),
                        None,
                        true,
                        window,
                        cx,
                    );
                }
            },
        );
    })
    .detach();

    let store = ExtensionStore::global(cx);
    update_rebuild_dev_extension_visibility(&store, cx);
    cx.observe(&store, |store, cx| {
        update_rebuild_dev_extension_visibility(&store, cx);
    })
    .detach();

    cx.observe_new(move |workspace: &mut Workspace, window, _cx| {
        if window.is_none() {
            return;
        }
        workspace
            .register_action(
                move |workspace, action: &flycode_actions::Extensions, window, cx| {
                    let existing = workspace
                        .active_pane()
                        .read(cx)
                        .items()
                        .find_map(|item| item.downcast::<ExtensionsPage>());

                    if let Some(existing) = existing {
                        existing.update(cx, |extensions_page, cx| {
                            if let Some(id) = action.id.as_ref() {
                                extensions_page.focus_extension(id, window, cx);
                            }
                        });

                        workspace.activate_item(&existing, true, true, window, cx);
                    } else {
                        let extensions_page =
                            ExtensionsPage::new(workspace, action.id.as_deref(), window, cx);
                        workspace.add_item_to_active_pane(
                            Box::new(extensions_page),
                            None,
                            true,
                            window,
                            cx,
                        )
                    }
                },
            )
            .register_action(move |workspace, _: &InstallDevExtension, window, cx| {
                let store = ExtensionStore::global(cx);
                let prompt = workspace.prompt_for_open_path(
                    gpui::PathPromptOptions {
                        files: false,
                        directories: true,
                        multiple: false,
                        prompt: None,
                    },
                    DirectoryLister::Local(
                        workspace.project().clone(),
                        workspace.app_state().fs.clone(),
                    ),
                    OpenPathPromptMode::SelectPath,
                    window,
                    cx,
                );

                let workspace_handle = cx.entity().downgrade();
                window
                    .spawn(cx, async move |cx| {
                        let extension_path = match prompt.await.map_err(anyhow::Error::from) {
                            Ok(Some(mut result)) => result.paths.pop()?,
                            Ok(None) => return None,
                            Err(err) => {
                                workspace_handle
                                    .update(cx, |workspace, cx| {
                                        workspace.show_error(
                                            workspace::workspace_error::PortalError::new(
                                                err.to_string(),
                                            ),
                                            cx,
                                        );
                                    })
                                    .ok();
                                return None;
                            }
                        };

                        let install_task = store.update(cx, |store, cx| {
                            store.install_dev_extension(extension_path, cx)
                        });

                        match install_task.await {
                            Ok(_) => {}
                            Err(err) => {
                                log::error!("Failed to install dev extension: {:?}", err);
                                workspace_handle
                                    .update(cx, |workspace, cx| {
                                        workspace.show_error(
                                            format!("Failed to install dev extension: {}", err),
                                            cx,
                                        );
                                    })
                                    .ok();
                            }
                        }

                        Some(())
                    })
                    .detach();
            })
            .register_action(move |workspace, action: &RebuildDevExtension, window, cx| {
                if let Some(target_id) = action.extension_id.as_deref() {
                    let extension_id = ExtensionStore::global(cx)
                        .read(cx)
                        .dev_extensions()
                        .find_map(|m| {
                            if m.id.as_ref() == target_id {
                                Some(m.id.clone())
                            } else {
                                None
                            }
                        });
                    if let Some(extension_id) = extension_id {
                        ExtensionStore::global(cx).update(cx, |store, cx| {
                            store.rebuild_dev_extension(extension_id, cx);
                        });
                    } else {
                        workspace.show_error(
                            DevExtensionNotInstalledError {
                                extension_id: Some(SharedString::from(target_id)),
                            },
                            cx,
                        );
                    }
                    return;
                }

                let dev_extensions = ExtensionStore::global(cx)
                    .read(cx)
                    .dev_extensions()
                    .cloned()
                    .collect::<Vec<_>>();

                match dev_extensions.len() {
                    0 => {
                        workspace.show_error(DevExtensionNotInstalledError::default(), cx);
                    }
                    1 => {
                        let extension_id = dev_extensions[0].id.clone();
                        ExtensionStore::global(cx).update(cx, |store, cx| {
                            store.rebuild_dev_extension(extension_id, cx);
                        });
                    }
                    _ => {
                        workspace.toggle_modal(window, cx, |window, cx| {
                            let delegate = DevExtensionRebuildPickerDelegate::new(dev_extensions);
                            Picker::uniform_list(delegate, window, cx)
                        });
                    }
                }
            });
    })
    .detach();
}

#[derive(Clone, Copy)]
enum DisplayedExtension {
    /// Index into the installed search results. `remote_index` points to the
    /// extension's metadata from the latest fetch, if it was part of it.
    Installed {
        index: usize,
        remote_index: Option<usize>,
    },
    /// Index into the remote extensions.
    Remote(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExtensionFetchState {
    Fetching,
    Succeeded,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FetchDebounce {
    Immediate,
    /// Debounce the fetch if there is a search query.
    WhenSearching,
}

pub struct ExtensionsPage {
    workspace: WeakEntity<Workspace>,
    extension_store: Entity<ExtensionStore>,
    provider_registry: Arc<GitHostingProviderRegistry>,
    list: UniformListScrollHandle,
    fetch_state: ExtensionFetchState,
    filter: RegistryFilter,
    /// Installed extensions matching the current search. The ones that Fly Code does not
    /// support come last.
    installed_search_results: Vec<ExtensionIndexEntry>,
    /// Results of the latest fetch, empty if it failed.
    remote_extensions: Vec<ExtensionMetadata>,
    displayed_extensions: Vec<DisplayedExtension>,
    query_editor: Entity<Editor>,
    _subscriptions: [gpui::Subscription; 2],
    extension_fetch_task: Option<Task<()>>,
    local_search_task: Option<Task<()>>,
}

impl ExtensionsPage {
    pub fn new(
        workspace: &Workspace,
        focus_extension_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let extension_store = ExtensionStore::global(cx);
            let subscriptions = [
                cx.observe(&extension_store, |_: &mut Self, _, cx| cx.notify()),
                cx.subscribe(
                    &extension_store,
                    |this: &mut Self, _, event, cx| match event {
                        extension_host::Event::ExtensionsUpdated => {
                            this.update_local_search_results(cx)
                        }
                        extension_host::Event::ExtensionInstallFailed(extension_id, error) => {
                            let message = format!("Could not install {extension_id}: {error}");
                            this.workspace
                                .update(cx, |workspace, cx| workspace.show_error(message, cx))
                                .ok();
                        }
                        _ => {}
                    },
                ),
            ];

            let query_editor = cx.new(|cx| {
                let mut input = Editor::single_line(window, cx);
                input.set_placeholder_text("Search language extensions…", window, cx);
                if let Some(id) = focus_extension_id {
                    input.set_text(format!("id:{id}"), window, cx);
                }
                input
            });
            cx.subscribe(&query_editor, Self::on_query_change).detach();

            let scroll_handle = UniformListScrollHandle::new();
            let provider_registry = GitHostingProviderRegistry::default_global(cx);

            let mut this = Self {
                workspace: workspace.weak_handle(),
                extension_store,
                provider_registry,
                list: scroll_handle,
                fetch_state: ExtensionFetchState::Fetching,
                filter: RegistryFilter::All,
                installed_search_results: Vec::new(),
                remote_extensions: Vec::new(),
                displayed_extensions: Vec::new(),
                extension_fetch_task: None,
                local_search_task: None,
                _subscriptions: subscriptions,
                query_editor,
            };
            this.update_local_search_results(cx);
            this.fetch_extensions(FetchDebounce::Immediate, None, cx);
            this
        })
    }

    fn get_repository_icon(&self, repository_url: &str) -> IconName {
        parse_git_remote_url(Arc::clone(&self.provider_registry), repository_url)
            .map(|(provider, _)| ui::git_hosting_provider_icon(provider.name().as_str()))
            .unwrap_or(IconName::Link)
    }

    /// Runs the search against the locally installed extensions, independently of
    /// the remote fetch, so local results show up without waiting for the server.
    fn update_local_search_results(&mut self, cx: &mut Context<Self>) {
        let search = self.search_query(cx);
        let mut installed_extensions = self
            .extension_store
            .read(cx)
            .installed_extensions()
            .values()
            .cloned()
            .collect::<Vec<_>>();

        self.local_search_task = Some(cx.spawn(async move |this, cx| {
            let mut results = match search.as_deref() {
                None => {
                    installed_extensions
                        .sort_by_cached_key(|extension| extension.manifest.name.to_lowercase());
                    installed_extensions
                }
                Some(search) => {
                    if let Some(extension_id) = search.strip_prefix("id:") {
                        installed_extensions
                            .into_iter()
                            .filter(|extension| extension.manifest.id.as_ref() == extension_id)
                            .collect()
                    } else {
                        let match_candidates = installed_extensions
                            .iter()
                            .enumerate()
                            .map(|(index, extension)| {
                                StringMatchCandidate::new(index, &extension.manifest.name)
                            })
                            .collect::<Vec<_>>();
                        let max_results = match_candidates.len();
                        let matches = match_strings(
                            Arc::new(match_candidates),
                            search,
                            false,
                            true,
                            max_results,
                            Default::default(),
                            cx.background_executor().clone(),
                        )
                        .await;
                        matches
                            .into_iter()
                            .filter_map(|matched| {
                                installed_extensions.get(matched.candidate_id).cloned()
                            })
                            .collect()
                    }
                }
            };

            results.sort_by_key(|extension| !extension.manifest.provides_language_support());

            this.update(cx, |this, cx| {
                this.installed_search_results = results;
                this.rebuild_displayed_extensions(cx);
            })
            .ok();
        }));
    }

    fn rebuild_displayed_extensions(&mut self, cx: &mut Context<Self>) {
        let installed_extensions = self.extension_store.read(cx).installed_extensions();
        let installed_rows = self.installed_search_results.iter().enumerate();
        let remote_rows = self.remote_extensions.iter().enumerate();
        let installed_row = |(index, extension): (usize, &ExtensionIndexEntry)| {
            let remote_index = (!extension.dev).then(|| {
                self.remote_extensions
                    .iter()
                    .position(|remote| remote.id == extension.manifest.id)
            });
            DisplayedExtension::Installed {
                index,
                remote_index: remote_index.flatten(),
            }
        };
        let remote_row = |(index, _)| DisplayedExtension::Remote(index);

        self.displayed_extensions = match self.filter {
            RegistryFilter::All if self.fetch_state == ExtensionFetchState::Failed => {
                installed_rows
                    .filter(|(_, extension)| extension.manifest.provides_language_support())
                    .map(installed_row)
                    .collect()
            }
            RegistryFilter::All => installed_rows
                .filter(|(_, extension)| {
                    extension.dev && extension.manifest.provides_language_support()
                })
                .map(installed_row)
                .chain(remote_rows.map(remote_row))
                .collect(),
            RegistryFilter::Installed => installed_rows.map(installed_row).collect(),
            RegistryFilter::NotInstalled => remote_rows
                .filter(|(_, extension)| !installed_extensions.contains_key(&extension.id))
                .map(remote_row)
                .collect(),
        };
        cx.notify();
    }

    fn scroll_to_top(&mut self, cx: &mut Context<Self>) {
        self.list.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    /// Fetches the remote extensions for the current search. Any fetch still in
    /// flight is cancelled.
    fn fetch_extensions(
        &mut self,
        debounce: FetchDebounce,
        on_complete: Option<Box<dyn FnOnce(&mut Self, &mut Context<Self>)>>,
        cx: &mut Context<Self>,
    ) {
        let search = self.search_query(cx);
        self.fetch_state = ExtensionFetchState::Fetching;
        cx.notify();

        self.extension_fetch_task = Some(cx.spawn(async move |this, cx| {
            if debounce == FetchDebounce::WhenSearching && search.is_some() {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
            }

            let Ok(remote_extensions) = this.update(cx, |this, cx| {
                let extension_store = &this.extension_store;
                if let Some(id) = search
                    .as_deref()
                    .and_then(|search| search.strip_prefix("id:"))
                {
                    let versions = extension_store
                        .update(cx, |store, cx| store.fetch_extension_versions(id, cx));
                    cx.foreground_executor().spawn(async move {
                        let versions = versions.await?;
                        let latest = versions
                            .into_iter()
                            .max_by_key(|version| version.published_at)
                            .filter(|latest| latest.manifest.provides_language_support());
                        Ok(latest.into_iter().collect::<Vec<_>>())
                    })
                } else {
                    extension_store.update(cx, |store, cx| {
                        store.fetch_extensions(search.as_deref(), cx)
                    })
                }
            }) else {
                return;
            };
            let fetch_result = remote_extensions.await;

            this.update(cx, |this, cx| {
                match fetch_result {
                    Ok(remote_extensions) => {
                        this.fetch_state = ExtensionFetchState::Succeeded;
                        this.remote_extensions = remote_extensions;
                    }
                    Err(error) => {
                        log::error!("failed to fetch extensions: {error:#}");
                        this.fetch_state = ExtensionFetchState::Failed;
                        this.remote_extensions.clear();
                    }
                }
                this.rebuild_displayed_extensions(cx);
                if this.fetch_state == ExtensionFetchState::Succeeded
                    && let Some(on_complete) = on_complete
                {
                    on_complete(this, cx);
                }
            })
            .ok();
        }));
    }

    fn render_extensions(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<ExtensionCard> {
        let extension_store = self.extension_store.read(cx);
        range
            .filter_map(|index| {
                let row = *self.displayed_extensions.get(index)?;
                self.render_extension(row, extension_store, cx)
            })
            .collect()
    }

    fn render_extension(
        &self,
        row: DisplayedExtension,
        extension_store: &ExtensionStore,
        cx: &Context<Self>,
    ) -> Option<ExtensionCard> {
        let remote_index = match row {
            DisplayedExtension::Installed {
                index,
                remote_index: None,
            } => {
                let extension = self.installed_search_results.get(index)?;
                let manifest = extension.manifest.clone();
                let repository_icon = manifest
                    .repository
                    .as_deref()
                    .map(|url| self.get_repository_icon(url));
                let card = if !manifest.provides_language_support() {
                    ExtensionCard::for_unsupported(manifest, extension_store)
                } else if extension.dev {
                    ExtensionCard::for_dev(manifest, extension_store)
                } else {
                    ExtensionCard::for_installed(manifest, extension_store)
                };
                return Some(match repository_icon {
                    Some(icon) => card.repository_icon(icon),
                    None => card,
                });
            }
            DisplayedExtension::Installed {
                remote_index: Some(remote_index),
                ..
            }
            | DisplayedExtension::Remote(remote_index) => remote_index,
        };

        let extension = self.remote_extensions.get(remote_index)?;
        let weak_self = cx.weak_entity();
        Some(
            ExtensionCard::for_remote(extension, extension_store, cx)
                .repository_icon(self.get_repository_icon(&extension.manifest.repository))
                .context_menu(move |extension_id, window, cx| {
                    let this = weak_self.upgrade()?;
                    Some(Self::render_remote_extension_context_menu(
                        &this,
                        extension_id,
                        window,
                        cx,
                    ))
                }),
        )
    }

    fn render_remote_extension_context_menu(
        this: &Entity<Self>,
        extension_id: Arc<str>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<ContextMenu> {
        ContextMenu::build(window, cx, |context_menu, window, _| {
            context_menu
                .entry(
                    "Install Another Version…",
                    None,
                    window.handler_for(this, {
                        let extension_id = extension_id.clone();
                        move |this, window, cx| {
                            this.show_extension_version_list(extension_id.clone(), window, cx)
                        }
                    }),
                )
                .entry("Copy Extension ID", None, move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(extension_id.to_string()));
                })
        })
    }

    fn show_extension_version_list(
        &mut self,
        extension_id: Arc<str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };

        cx.spawn_in(window, async move |this, cx| {
            let extension_versions_task = this.update(cx, |this, cx| {
                this.extension_store.update(cx, |store, cx| {
                    store.fetch_extension_versions(&extension_id, cx)
                })
            })?;

            let extension_versions = extension_versions_task.await?;

            workspace.update_in(cx, |workspace, window, cx| {
                let fs = workspace.project().read(cx).fs().clone();
                workspace.toggle_modal(window, cx, |window, cx| {
                    let delegate = ExtensionVersionSelectorDelegate::new(
                        fs,
                        cx.entity().downgrade(),
                        extension_versions,
                    );

                    ExtensionVersionSelector::new(delegate, window, cx)
                });
            })?;

            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn render_search(&self, cx: &mut Context<Self>) -> Div {
        let mut key_context = KeyContext::new_with_defaults(cx.platform_info().os);
        key_context.add("ExtensionsPage");

        h_flex()
            .key_context(key_context)
            .on_action(
                cx.listener(|this, _: &editor::actions::Cancel, window, cx| {
                    if this.search_query(cx).is_some() {
                        this.query_editor
                            .update(cx, |editor, cx| editor.clear(window, cx));
                    } else {
                        cx.propagate();
                    }
                }),
            )
            .h_8()
            .min_w(rems_from_px(384_f32))
            .flex_1()
            .pl_1p5()
            .pr_2()
            .gap_2()
            .border_1()
            .border_color(cx.theme().colors().border)
            .rounded_md()
            .child(Icon::new(IconName::MagnifyingGlass).color(Color::Muted))
            .child(
                div()
                    .flex_1()
                    .child(self.render_text_input(&self.query_editor, cx)),
            )
            .when(self.fetch_state == ExtensionFetchState::Fetching, |this| {
                this.child(
                    Icon::new(IconName::LoadCircle)
                        .size(IconSize::Small)
                        .color(Color::Muted)
                        .with_rotate_animation(2),
                )
            })
    }

    fn retry_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("retry-fetch-extensions", "Retry")
            .style(ButtonStyle::Outlined)
            .on_click(cx.listener(|this, _, _, cx| {
                this.fetch_extensions(FetchDebounce::Immediate, None, cx);
            }))
    }

    fn render_text_input(
        &self,
        editor: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let settings = ThemeSettings::get_global(cx);
        let text_style = TextStyle {
            color: if editor.read(cx).read_only(cx) {
                cx.theme().colors().text_disabled
            } else {
                cx.theme().colors().text
            },
            font_family: settings.ui_font.family.clone(),
            font_features: settings.ui_font.features.clone(),
            font_fallbacks: settings.ui_font.fallbacks.clone(),
            font_size: rems(0.875).into(),
            font_weight: settings.ui_font.weight,
            line_height: relative(1.3),
            ..Default::default()
        };

        EditorElement::new(
            editor,
            EditorStyle {
                background: cx.theme().colors().editor_background,
                local_player: cx.theme().players().local(),
                text: text_style,
                ..Default::default()
            },
        )
    }

    fn on_query_change(
        &mut self,
        _: Entity<Editor>,
        event: &editor::EditorEvent,
        cx: &mut Context<Self>,
    ) {
        if let editor::EditorEvent::Edited { .. } = event {
            self.refresh_search(cx);
        }
    }

    fn refresh_search(&mut self, cx: &mut Context<Self>) {
        self.update_local_search_results(cx);
        self.fetch_extensions(
            FetchDebounce::WhenSearching,
            Some(Box::new(|this, cx| {
                this.scroll_to_top(cx);
            })),
            cx,
        );
    }

    pub fn focus_extension(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.query_editor.update(cx, |editor, cx| {
            editor.set_text(format!("id:{id}"), window, cx)
        });
        self.refresh_search(cx);
    }

    pub fn search_query(&self, cx: &mut App) -> Option<String> {
        let search = self.query_editor.read(cx).text(cx);
        if search.trim().is_empty() {
            None
        } else {
            Some(search)
        }
    }

    fn render_empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let has_search = self.search_query(cx).is_some();

        let fetch_is_relevant = self.filter != RegistryFilter::Installed;
        let fetch_failure_is_relevant =
            self.fetch_state == ExtensionFetchState::Failed && fetch_is_relevant;
        let is_loading = self.fetch_state == ExtensionFetchState::Fetching && fetch_is_relevant;
        let message = if is_loading {
            "Loading extensions…"
        } else if fetch_failure_is_relevant {
            "Could not load extensions. Check your connection and try again."
        } else {
            match (self.filter, has_search) {
                (RegistryFilter::Installed, true) => "No installed extension matches your search.",
                (RegistryFilter::Installed, false) => "No extensions installed yet.",
                (RegistryFilter::NotInstalled, true) => "No other extension matches your search.",
                (RegistryFilter::NotInstalled, false) => "All extensions are installed.",
                (RegistryFilter::All, true) => "No extension matches your search.",
                (RegistryFilter::All, false) => "No extensions available.",
            }
        };

        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                h_flex()
                    .gap_1p5()
                    .when(is_loading, |this| {
                        this.child(
                            Icon::new(IconName::LoadCircle)
                                .size(IconSize::Small)
                                .color(Color::Accent)
                                .with_rotate_animation(3),
                        )
                    })
                    .when(fetch_failure_is_relevant, |this| {
                        this.child(
                            Icon::new(IconName::Warning)
                                .size(IconSize::Small)
                                .color(Color::Warning),
                        )
                    })
                    .child(Label::new(message).color(Color::Muted)),
            )
            .when(fetch_failure_is_relevant, |this| {
                this.child(self.retry_button(cx))
            })
    }
}

struct DevExtensionRebuildPickerDelegate {
    entries: Vec<Arc<ExtensionManifest>>,
    candidates: Arc<Vec<StringMatchCandidate>>,
    matches: Vec<StringMatch>,
    selected_index: usize,
}

impl DevExtensionRebuildPickerDelegate {
    fn new(manifests: Vec<Arc<ExtensionManifest>>) -> Self {
        let candidates = manifests
            .iter()
            .enumerate()
            .map(|(index, manifest)| StringMatchCandidate::new(index, &manifest.name))
            .collect::<Vec<_>>();
        let matches = candidates
            .iter()
            .map(|candidate| StringMatch {
                candidate_id: candidate.id,
                score: 0.0,
                positions: Vec::new(),
                string: candidate.string.clone(),
            })
            .collect();

        Self {
            entries: manifests,
            candidates: Arc::new(candidates),
            matches,
            selected_index: 0,
        }
    }
}

impl PickerDelegate for DevExtensionRebuildPickerDelegate {
    type ListItem = ListItem;

    fn name() -> &'static str {
        "dev-extension-rebuild"
    }

    fn match_count(&self) -> usize {
        self.matches.len()
    }

    fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn set_selected_index(
        &mut self,
        ix: usize,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) {
        self.selected_index = ix;
    }

    fn selected_index_changed(
        &self,
        _ix: usize,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Option<Box<dyn Fn(&mut Window, &mut App) + 'static>> {
        None
    }

    fn update_matches(
        &mut self,
        query: String,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Task<()> {
        let background = cx.background_executor().clone();
        let candidates = self.candidates.clone();

        cx.spawn_in(window, async move |this, cx| {
            let matches = match_strings(
                candidates,
                &query,
                false,
                true,
                100,
                Default::default(),
                background,
            )
            .await;

            this.update(cx, |this, _cx| {
                this.delegate.matches = matches;
                this.delegate.selected_index = this
                    .delegate
                    .selected_index
                    .min(this.delegate.matches.len().saturating_sub(1));
            })
            .log_err();
        })
    }

    fn confirm(&mut self, _secondary: bool, _window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some(mat) = self.matches.get(self.selected_index) else {
            return;
        };

        let extension_id = self.entries[mat.candidate_id].id.clone();
        ExtensionStore::global(cx).update(cx, |store, cx| {
            store.rebuild_dev_extension(extension_id, cx);
        });

        cx.emit(DismissEvent);
    }

    fn dismissed(&mut self, _window: &mut Window, _cx: &mut Context<Picker<Self>>) {}

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        Arc::from("Rebuild dev extension…")
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        let mat = self.matches.get(ix)?;
        let entry = self.entries.get(mat.candidate_id)?;

        let item = ListItem::new(("dev-extension-list-item", mat.candidate_id))
            .inset(true)
            .spacing(ListItemSpacing::Sparse)
            .toggle_state(selected)
            .child(
                h_flex()
                    .w_full()
                    .py_px()
                    .justify_between()
                    .gap_2()
                    .child(Label::new(entry.name.clone()))
                    .child(
                        Label::new(format!("{} • v{}", entry.id, entry.version))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
            );

        Some(item)
    }

    fn no_matches_text(&self, _window: &mut Window, _cx: &mut App) -> Option<SharedString> {
        Some("No dev extensions found".into())
    }
}

impl Render for ExtensionsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .bg(cx.theme().colors().editor_background)
            .child(
                v_flex()
                    .p_4()
                    .gap_4()
                    .border_b_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(
                        h_flex()
                            .w_full()
                            .gap_1p5()
                            .justify_between()
                            .child(Headline::new("Extensions").size(HeadlineSize::Large))
                            .child(
                                Button::new("install-dev-extension", "Install Dev Extension")
                                    .style(ButtonStyle::Outlined)
                                    .size(ButtonSize::Medium)
                                    .tab_index(0isize)
                                    .tooltip(Tooltip::text(
                                        "Build and install a language extension from a folder",
                                    ))
                                    .on_click(|_event, window, cx| {
                                        window.dispatch_action(Box::new(InstallDevExtension), cx)
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .gap_2()
                            .child(self.render_search(cx))
                            .child(self.filter.buttons(cx, |this, filter, cx| {
                                this.filter = filter;
                                this.rebuild_displayed_extensions(cx);
                                this.scroll_to_top(cx);
                            })),
                    ),
            )
            .child(v_flex().px_4().size_full().overflow_y_hidden().map(|this| {
                let count = self.displayed_extensions.len();

                if count == 0 {
                    this.child(self.render_empty_state(cx)).into_any_element()
                } else {
                    let scroll_handle = &self.list;
                    this.when(
                        self.fetch_state == ExtensionFetchState::Failed
                            && self.filter == RegistryFilter::All,
                        |this| {
                            this.child(
                                div().pt_4().child(
                                    Banner::new()
                                        .severity(Severity::Warning)
                                        .child(
                                            Label::new(
                                                "Could not load extensions. Showing installed ones only.",
                                            )
                                            .mt_0p5(),
                                        )
                                        .action_slot(self.retry_button(cx)),
                                ),
                            )
                        },
                    )
                    .child(
                        uniform_list("entries", count, cx.processor(Self::render_extensions))
                            .flex_grow_1()
                            .pb_4()
                            .track_scroll(scroll_handle),
                    )
                    .vertical_scrollbar_for(scroll_handle, window, cx)
                    .into_any_element()
                }
            }))
    }
}

impl EventEmitter<ItemEvent> for ExtensionsPage {}

impl Focusable for ExtensionsPage {
    fn focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        self.query_editor.read(cx).focus_handle(cx)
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

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(workspace::item::ItemEvent)) {
        f(*event)
    }
}
