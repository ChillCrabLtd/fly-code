use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use gpui::{App, EntityId, Global, ReadGlobal, SharedString, Task};
use language::{
    BinaryStatus, ExtensionLanguagesUpdateOutcome, LanguageIconColor, LanguageName,
    LanguageRegistration,
};
use lsp::LanguageServerName;
use parking_lot::RwLock;

use crate::Extension;

#[derive(Default)]
struct GlobalExtensionHostProxy(Arc<ExtensionHostProxy>);

impl Global for GlobalExtensionHostProxy {}

/// A proxy for interacting with the extension host.
///
/// This object implements each of the individual proxy types so that their
/// methods can be called directly on it.
#[derive(Default)]
pub struct ExtensionHostProxy {
    grammar_proxy: RwLock<Option<Arc<dyn ExtensionGrammarProxy>>>,
    language_proxy: RwLock<Option<Arc<dyn ExtensionLanguageProxy>>>,
    language_icon_proxy: RwLock<Option<Arc<dyn ExtensionLanguageIconProxy>>>,
    language_server_proxy: RwLock<Option<Arc<dyn ExtensionLanguageServerProxy>>>,
}

impl ExtensionHostProxy {
    /// Returns the global [`ExtensionHostProxy`].
    pub fn global(cx: &App) -> Arc<Self> {
        GlobalExtensionHostProxy::global(cx).0.clone()
    }

    /// Returns the global [`ExtensionHostProxy`].
    ///
    /// Inserts a default [`ExtensionHostProxy`] if one does not yet exist.
    pub fn default_global(cx: &mut App) -> Arc<Self> {
        cx.default_global::<GlobalExtensionHostProxy>().0.clone()
    }

    pub fn new() -> Self {
        Self {
            grammar_proxy: RwLock::default(),
            language_proxy: RwLock::default(),
            language_icon_proxy: RwLock::default(),
            language_server_proxy: RwLock::default(),
        }
    }

    pub fn register_grammar_proxy(&self, proxy: impl ExtensionGrammarProxy) {
        self.grammar_proxy.write().replace(Arc::new(proxy));
    }

    pub fn register_language_proxy(&self, proxy: impl ExtensionLanguageProxy) {
        self.language_proxy.write().replace(Arc::new(proxy));
    }

    pub fn register_language_icon_proxy(&self, proxy: impl ExtensionLanguageIconProxy) {
        self.language_icon_proxy.write().replace(Arc::new(proxy));
    }

    pub fn register_language_server_proxy(&self, proxy: impl ExtensionLanguageServerProxy) {
        self.language_server_proxy.write().replace(Arc::new(proxy));
    }
}

/// The icon that an extension gives to the files of one of its languages.
pub struct ExtensionLanguageIcon {
    pub path: PathBuf,
    pub color: Option<LanguageIconColor>,
    pub path_suffixes: Vec<SharedString>,
}

pub trait ExtensionLanguageIconProxy: Send + Sync + 'static {
    /// Replaces the language icons of all extensions.
    fn set_language_icons(&self, language_icons: Vec<ExtensionLanguageIcon>, cx: &mut App);
}

impl ExtensionLanguageIconProxy for ExtensionHostProxy {
    fn set_language_icons(&self, language_icons: Vec<ExtensionLanguageIcon>, cx: &mut App) {
        let Some(proxy) = self.language_icon_proxy.read().clone() else {
            return;
        };

        proxy.set_language_icons(language_icons, cx)
    }
}

pub trait ExtensionGrammarProxy: Send + Sync + 'static {
    fn register_grammars(&self, grammars: Vec<(Arc<str>, PathBuf)>);
}

impl ExtensionGrammarProxy for ExtensionHostProxy {
    #[ztracing::instrument(skip_all)]
    fn register_grammars(&self, grammars: Vec<(Arc<str>, PathBuf)>) {
        let Some(proxy) = self.grammar_proxy.read().clone() else {
            return;
        };

        proxy.register_grammars(grammars)
    }
}

pub trait ExtensionLanguageProxy: Send + Sync + 'static {
    /// Applies the removals before the registrations, as a single update.
    ///
    /// The returned outcome contains exactly one status per registration, in the
    /// order the registrations were passed.
    fn update_languages(
        &self,
        languages_to_remove: &[LanguageName],
        grammars_to_remove: &[Arc<str>],
        registrations: Vec<LanguageRegistration>,
    ) -> ExtensionLanguagesUpdateOutcome;
}

impl ExtensionLanguageProxy for ExtensionHostProxy {
    #[ztracing::instrument(skip_all)]
    fn update_languages(
        &self,
        languages_to_remove: &[LanguageName],
        grammars_to_remove: &[Arc<str>],
        registrations: Vec<LanguageRegistration>,
    ) -> ExtensionLanguagesUpdateOutcome {
        let Some(proxy) = self.language_proxy.read().clone() else {
            return ExtensionLanguagesUpdateOutcome::rejected(registrations.len());
        };
        proxy.update_languages(languages_to_remove, grammars_to_remove, registrations)
    }
}

pub trait ExtensionLanguageServerProxy: Send + Sync + 'static {
    fn register_language_server(
        &self,
        extension: Arc<dyn Extension>,
        language_server_id: LanguageServerName,
        language: LanguageName,
    );

    fn remove_language_server(
        &self,
        language: &LanguageName,
        language_server_id: &LanguageServerName,
        cx: &mut App,
    ) -> Task<Result<()>>;

    fn update_language_server_status(
        &self,
        source: Option<EntityId>,
        language_server_id: LanguageServerName,
        status: BinaryStatus,
    );
}

impl ExtensionLanguageServerProxy for ExtensionHostProxy {
    fn register_language_server(
        &self,
        extension: Arc<dyn Extension>,
        language_server_id: LanguageServerName,
        language: LanguageName,
    ) {
        let Some(proxy) = self.language_server_proxy.read().clone() else {
            return;
        };

        proxy.register_language_server(extension, language_server_id, language)
    }

    fn remove_language_server(
        &self,
        language: &LanguageName,
        language_server_id: &LanguageServerName,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let Some(proxy) = self.language_server_proxy.read().clone() else {
            return Task::ready(Ok(()));
        };

        proxy.remove_language_server(language, language_server_id, cx)
    }

    fn update_language_server_status(
        &self,
        source: Option<EntityId>,
        language_server_id: LanguageServerName,
        status: BinaryStatus,
    ) {
        let Some(proxy) = self.language_server_proxy.read().clone() else {
            return;
        };

        proxy.update_language_server_status(source, language_server_id, status)
    }
}
