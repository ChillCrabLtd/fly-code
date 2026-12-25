//! The page to install extensions, which add programming languages, and what leads to it.

mod add_extension;
mod page;
mod row;
mod suggestion;

use editor::Editor;
use extension_host::ExtensionStore;
use gpui::{App, Context, TaskExt as _, Window, actions};
use project::DirectoryLister;
use schemars::JsonSchema;
use serde::Deserialize;
use workspace::{OpenPathPromptMode, Workspace};

use add_extension::AddExtensionModal;
use page::ExtensionsPage;

/// Adds an extension from an archive or a folder on this computer.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = flycode, deprecated_aliases = ["flycode::InstallDevExtension"])]
#[serde(deny_unknown_fields)]
pub struct AddExtension;

actions!(
    flycode,
    [
        /// Adds an extension from the address of its archive.
        AddExtensionFromAddress,
    ]
);

actions!(
    extensions,
    [
        /// Moves the focus to the search field.
        FocusSearch,
        /// Updates or rebuilds the selected extension.
        Update,
        /// Uninstalls the selected extension.
        Uninstall,
    ]
);

/// Builds an extension again that is used in its own folder.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = flycode)]
#[serde(deny_unknown_fields)]
pub struct RebuildDevExtension {
    /// The ID of the extension to rebuild.
    ///
    /// Default: the only one there is. With several, this opens the page that lists them.
    #[serde(default)]
    pub extension_id: Option<String>,
}

pub fn init(cx: &mut App) {
    suggestion::init(cx);
    cx.observe_new(|workspace: &mut Workspace, window, _| {
        if window.is_none() {
            return;
        }
        workspace
            .register_action(
                |workspace, action: &flycode_actions::Extensions, window, cx| {
                    open_page(workspace, action.id.as_deref(), window, cx);
                },
            )
            .register_action(|workspace, _: &AddExtension, window, cx| {
                add_from_disk(workspace, window, cx);
            })
            .register_action(|workspace, _: &AddExtensionFromAddress, window, cx| {
                AddExtensionModal::open_for_address(workspace, window, cx);
            })
            .register_action(|workspace, action: &RebuildDevExtension, window, cx| {
                rebuild(workspace, action.extension_id.as_deref(), window, cx);
            });
    })
    .detach();
}

/// Shows the page, with the extension selected if there is one with the id.
fn open_page(
    workspace: &mut Workspace,
    extension_id: Option<&str>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let existing = workspace.items_of_type::<ExtensionsPage>(cx).next();
    let page = match existing {
        Some(page) => {
            workspace.activate_item(&page, true, true, window, cx);
            page
        }
        None => {
            let page = ExtensionsPage::new(cx.weak_entity(), window, cx);
            workspace.add_item_to_active_pane(Box::new(page.clone()), None, true, window, cx);
            page
        }
    };
    if let Some(extension_id) = extension_id {
        page.update(cx, |page, cx| page.show_extension(extension_id, window, cx));
    }
}

fn add_from_disk(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let paths = workspace.prompt_for_open_path(
        gpui::PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        },
        DirectoryLister::Local(
            workspace.project().clone(),
            workspace.app_state().fs.clone(),
        ),
        OpenPathPromptMode::SelectPath,
        window,
        cx,
    );
    cx.spawn_in(window, async move |workspace, cx| {
        let path = paths.await?.and_then(|mut result| result.paths.pop());
        let Some(path) = path else {
            return Ok(());
        };
        let preparation = cx.update(|_, cx| {
            ExtensionStore::global(cx)
                .update(cx, |store, cx| store.prepare_extension_from_path(path, cx))
        })?;
        let prepared = preparation.await;
        workspace.update_in(cx, |workspace, window, cx| match prepared {
            Ok(prepared) => AddExtensionModal::open(workspace, prepared, window, cx),
            Err(error) => workspace.show_error(error.to_string(), cx),
        })
    })
    .detach_and_log_err(cx);
}

fn rebuild(
    workspace: &mut Workspace,
    extension_id: Option<&str>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let store = ExtensionStore::global(cx);
    let candidates = store
        .read(cx)
        .dev_extensions()
        .map(|manifest| manifest.id.clone())
        .filter(|id| extension_id.is_none_or(|wanted| id.as_ref() == wanted))
        .collect::<Vec<_>>();
    match candidates.as_slice() {
        [extension_id] => {
            let extension_id = extension_id.clone();
            let task = store.update(cx, |store, cx| {
                store.rebuild_dev_extension(extension_id, cx)
            });
            cx.spawn(async move |workspace, cx| {
                if let Err(error) = task.await {
                    workspace
                        .update(cx, |workspace, cx| {
                            workspace.show_error(error.to_string(), cx);
                        })
                        .ok();
                }
            })
            .detach();
        }
        [] => workspace.show_error("There is no extension that is used from its folder.", cx),
        _ => open_page(workspace, None, window, cx),
    }
}

/// An editor for one line, as the fields of this crate use it.
fn single_line_editor(placeholder: &str, window: &mut Window, cx: &mut Context<Editor>) -> Editor {
    let mut editor = Editor::single_line(window, cx);
    editor.set_placeholder_text(placeholder, window, cx);
    editor
}
