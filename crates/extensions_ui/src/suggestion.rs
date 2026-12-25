//! Offers the official extension for a file that no installed one knows.

use collections::HashSet;
use db::kvp::KeyValueStore;
use editor::Editor;
use extension_host::{CatalogExtension, ExtensionStore};
use gpui::{App, AppContext as _, Context, Entity, Global, TaskExt as _, Window};
use std::{path::Path, sync::Arc};
use ui::SharedString;
use workspace::{
    Workspace,
    notifications::{NotificationId, simple_message_notification::MessageNotification},
};

const DECLINED_NAMESPACE: &str = "declined_extension_suggestions";

/// The extensions that were offered since Fly Code was started.
#[derive(Default)]
struct Offered {
    extension_ids: HashSet<Arc<str>>,
    last: Option<Arc<str>>,
}

impl Global for Offered {}

pub(crate) fn init(cx: &mut App) {
    cx.set_global(Offered::default());
    cx.observe_new(|_: &mut Workspace, window, cx| {
        let Some(window) = window else {
            return;
        };
        cx.subscribe_in(&cx.entity(), window, |workspace, _, event, window, cx| {
            if matches!(event, workspace::Event::ActiveItemChanged) {
                suggest(workspace, window, cx);
            }
        })
        .detach();
        let store = ExtensionStore::global(cx);
        cx.subscribe_in(
            &store,
            window,
            |workspace, _, event, window, cx| match event {
                extension_host::Event::CatalogUpdated => suggest(workspace, window, cx),
                extension_host::Event::ExtensionInstalled(id) => {
                    workspace.dismiss_notification(&notification_id(id), cx);
                }
                _ => {}
            },
        )
        .detach();
    })
    .detach();
}

fn suggest(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(editor) = workspace.active_item_as::<Editor>(cx) else {
        return;
    };
    let Some(extension) = suggested_extension(workspace, &editor, cx) else {
        return;
    };
    let is_new = cx
        .global_mut::<Offered>()
        .extension_ids
        .insert(extension.id.clone());
    if !is_new || is_declined(&extension.id, cx) {
        return;
    }
    cx.on_next_frame(window, move |workspace, _, cx| {
        show(workspace, extension.id, extension.name, cx);
    });
}

fn suggested_extension(
    workspace: &Workspace,
    editor: &Entity<Editor>,
    cx: &App,
) -> Option<CatalogExtension> {
    let buffer = editor.read(cx).buffer().read(cx).as_singleton()?;
    let file_name = buffer.read(cx).file()?.file_name(cx).to_string();
    let languages = &workspace.app_state().languages;
    if languages
        .language_for_file_path(Path::new(&file_name))
        .is_some()
    {
        return None;
    }
    let store = ExtensionStore::global(cx).read(cx);
    let extension = store.catalog()?.extension_for_file_name(&file_name)?;
    let can_be_installed = !store.installed_extensions().contains_key(&extension.id)
        && !store.outstanding_operations().contains_key(&extension.id)
        && ExtensionStore::newest_version(extension, cx).is_some();
    can_be_installed.then(|| extension.clone())
}

fn is_declined(extension_id: &str, cx: &App) -> bool {
    KeyValueStore::global(cx)
        .scoped(DECLINED_NAMESPACE)
        .read(extension_id)
        .ok()
        .flatten()
        .is_some()
}

fn notification_id(extension_id: &Arc<str>) -> NotificationId {
    struct Suggestion;
    NotificationId::composite::<Suggestion>(SharedString::from(extension_id.clone()))
}

/// Shows one suggestion at a time, so a new one replaces the last one.
fn show(
    workspace: &mut Workspace,
    extension_id: Arc<str>,
    name: SharedString,
    cx: &mut Context<Workspace>,
) {
    let last = cx
        .global_mut::<Offered>()
        .last
        .replace(extension_id.clone());
    if let Some(last) = last {
        workspace.dismiss_notification(&notification_id(&last), cx);
    }
    let handle = cx.weak_entity();
    workspace.show_notification(notification_id(&extension_id), cx, |cx| {
        cx.new(|cx| {
            MessageNotification::new(format!("Install {name}?"), cx)
                .show_suppress_button(false)
                .primary_message("Install")
                .primary_on_click({
                    let extension_id = extension_id.clone();
                    move |_, cx| {
                        let installation = ExtensionStore::global(cx).update(cx, |store, cx| {
                            store.install_official_extension(extension_id.clone(), cx)
                        });
                        let (handle, name) = (handle.clone(), name.clone());
                        cx.spawn(async move |_, cx| {
                            let Err(error) = installation.await else {
                                return;
                            };
                            handle
                                .update(cx, |workspace, cx| {
                                    let message = format!("{name} was not installed. {error}");
                                    workspace.show_error(message, cx);
                                })
                                .ok();
                        })
                        .detach();
                    }
                })
                .secondary_message("Don't Ask Again")
                .secondary_on_click(move |_, cx| {
                    let store = KeyValueStore::global(cx);
                    let extension_id = extension_id.to_string();
                    cx.background_spawn(async move {
                        store
                            .scoped(DECLINED_NAMESPACE)
                            .write(extension_id, "true".to_string())
                            .await
                    })
                    .detach_and_log_err(cx);
                })
        })
    });
}
