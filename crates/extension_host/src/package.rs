//! Reads the folder of an extension and checks that this version of Fly Code can use it.

use anyhow::{Context as _, Result, bail, ensure};
use collections::BTreeSet;
use extension::{ExtensionLibraryKind, ExtensionManifest, SchemaVersion};
use fs::Fs;
use language::LanguageConfig;
use release_channel::ReleaseChannel;
use std::{
    fs as std_fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::wasm_host::wit::is_supported_wasm_api_version;

const MAX_ID_LENGTH: usize = 64;

/// What an extension adds, as it is shown to people.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProvidedLanguages {
    /// The names of the languages, without the ones that people never choose.
    pub names: Vec<String>,
    /// The file suffixes of these languages, without a leading dot.
    pub suffixes: Vec<String>,
    /// Whether they offer tasks, which run commands when somebody starts them.
    pub has_tasks: bool,
}

/// An extension in a folder, built or not.
pub struct Package {
    pub manifest: ExtensionManifest,
    pub languages: ProvidedLanguages,
}

/// Returns whether the id can be used as the name of a folder. Everything that belongs to an
/// extension is stored under its id, and removed with it.
pub fn is_valid_extension_id(id: &str) -> bool {
    id.len() <= MAX_ID_LENGTH
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// Returns whether an extension that is not installed yet may have the id. Most disks do not
/// tell `CSS` from `css`, so only one of them can be allowed.
fn is_valid_new_extension_id(id: &str) -> bool {
    is_valid_extension_id(id) && !id.contains(|c: char| c.is_ascii_uppercase())
}

impl Package {
    /// Reads an extension that may still have to be built.
    pub async fn load(directory: &Path, fs: Arc<dyn Fs>) -> Result<Self> {
        let mut has_manifest = false;
        for name in ["extension.toml", "extension.json"] {
            has_manifest |= fs.is_file(&directory.join(name)).await;
        }
        ensure!(
            has_manifest,
            "This is not an extension: it has no extension.toml."
        );
        let mut manifest = ExtensionManifest::load(fs.clone(), directory)
            .await
            .map_err(|error| {
                let message = error.to_string();
                let problem = message.lines().last().unwrap_or_default().to_string();
                error.context(format!("The manifest is not valid: {problem}"))
            })?;
        ensure!(
            is_valid_new_extension_id(&manifest.id),
            "The id {:?} of the extension is not valid. It can only have lowercase letters, \
             digits, hyphens and underscores.",
            manifest.id
        );
        ensure!(
            manifest.schema_version <= SchemaVersion::CURRENT,
            "{} needs a newer version of Fly Code.",
            manifest.name
        );
        for grammar_name in manifest.grammars.keys() {
            ensure!(
                is_valid_grammar_name(grammar_name),
                "The name of the grammar {grammar_name:?} is not valid."
            );
        }
        manifest.populate_defaults(directory, fs.clone()).await?;
        manifest.ensure_language_support(directory, fs).await?;
        let languages = read_languages(directory)?;
        Ok(Self {
            manifest,
            languages,
        })
    }

    /// Reads an extension that has to be complete, as in an archive.
    pub async fn load_built(
        directory: &Path,
        fs: Arc<dyn Fs>,
        release_channel: ReleaseChannel,
    ) -> Result<Self> {
        let package = Self::load(directory, fs).await?;
        let manifest = &package.manifest;
        let wasm_path = directory.join("extension.wasm");
        let has_program = wasm_path.is_file();
        let grammars_are_built = manifest
            .grammars
            .keys()
            .all(|name| directory.join(format!("grammars/{name}.wasm")).is_file());
        let needs_program = manifest.lib.kind == Some(ExtensionLibraryKind::Rust)
            || !manifest.language_servers.is_empty();
        if !grammars_are_built || (needs_program && !has_program) {
            bail!(
                "{} is not built yet. Unpack it and add the folder, so that Fly Code can build it.",
                manifest.name
            );
        }
        if has_program {
            let wasm = std_fs::read(&wasm_path).context("reading extension.wasm")?;
            let version = extension::parse_wasm_extension_version(&manifest.id, &wasm)
                .with_context(|| format!("The program of {} is damaged.", manifest.name))?;
            ensure!(
                is_supported_wasm_api_version(release_channel, version),
                "{} needs a newer version of Fly Code.",
                manifest.name
            );
        }
        Ok(package)
    }
}

/// The name is used for a file and for a function of the grammar.
fn is_valid_grammar_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// The folders of the languages, sorted by name.
pub(crate) fn language_directories(directory: &Path) -> Result<Vec<PathBuf>> {
    let languages = directory.join("languages");
    if !languages.is_dir() {
        return Ok(Vec::new());
    }
    let mut directories = std_fs::read_dir(languages)?
        .map(|entry| Ok(entry?.path()))
        .collect::<Result<Vec<_>>>()?;
    directories.retain(|path| path.is_dir());
    directories.sort();
    Ok(directories)
}

fn read_languages(directory: &Path) -> Result<ProvidedLanguages> {
    let mut names = Vec::new();
    let mut suffixes = BTreeSet::default();
    let mut has_tasks = false;
    for language_directory in language_directories(directory)? {
        let config = LanguageConfig::load(language_directory.join(LanguageConfig::FILE_NAME))
            .with_context(|| {
                let name = language_directory.file_name().unwrap_or_default();
                format!("The language in the folder {name:?} is not valid.")
            })?;
        has_tasks |= language_directory.join("tasks.json").is_file();
        if config.hidden {
            continue;
        }
        names.push(config.name.to_string());
        suffixes.extend(
            config
                .matcher
                .path_suffixes
                .iter()
                .map(|suffix| suffix.trim_start_matches('.').to_string())
                .filter(|suffix| !suffix.is_empty()),
        );
    }
    Ok(ProvidedLanguages {
        names,
        suffixes: suffixes.into_iter().collect(),
        has_tasks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs::RealFs;

    #[test]
    fn test_ids_that_are_no_folder_names_are_refused() {
        for id in ["swift", "c-cpp", "test_1", "HTML"] {
            assert!(is_valid_extension_id(id), "{id}");
        }
        let too_long = "a".repeat(MAX_ID_LENGTH + 1);
        for id in [
            "", ".", "..", "../swift", "/swift", "a/b", "a\\b", "a.b", "-a", "a\0", "a b", "ä",
            &too_long,
        ] {
            assert!(!is_valid_extension_id(id), "{id:?}");
        }
        assert!(is_valid_new_extension_id("css"));
        assert!(!is_valid_new_extension_id("CSS"));
    }

    #[gpui::test]
    async fn test_loading_checks_the_extension(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let fs: Arc<dyn Fs> = Arc::new(RealFs::new(None, cx.executor()));
        let load = async |manifest: &str| {
            let directory = tempfile::tempdir().unwrap();
            let language = directory.path().join("languages/test");
            std_fs::create_dir_all(&language).unwrap();
            std_fs::write(
                language.join("config.toml"),
                "name = \"Test\"\npath_suffixes = [\"tst\", \".test\"]",
            )
            .unwrap();
            std_fs::write(directory.path().join("extension.toml"), manifest).unwrap();
            let package = Package::load(directory.path(), fs.clone()).await;
            let built =
                Package::load_built(directory.path(), fs.clone(), ReleaseChannel::Stable).await;
            (package, built.map(|_| ()))
        };

        let manifest = "id = \"test\"\nname = \"Test\"\nversion = \"1.0.0\"\nschema_version = 1\n";
        let (package, built) = load(manifest).await;
        assert_eq!(
            package.unwrap().languages,
            ProvidedLanguages {
                names: vec!["Test".into()],
                suffixes: vec!["test".into(), "tst".into()],
                has_tasks: false,
            }
        );
        built.unwrap();

        let error = |manifest: String| {
            let load = &load;
            async move {
                let (package, built) = load(&manifest).await;
                format!("{:#}", package.map(|_| ()).and(built).unwrap_err())
            }
        };
        let traversal = manifest.replace("\"test\"", "\"../../test\"");
        assert!(error(traversal).await.contains("is not valid"));
        let newer = manifest.replace("schema_version = 1", "schema_version = 1000");
        assert!(error(newer).await.contains("newer version"));
        let grammar = |name: &str| {
            format!("{manifest}[grammars.\"{name}\"]\nrepository = \"\"\ncommit = \"\"\n")
        };
        assert!(error(grammar("../x")).await.contains("is not valid"));
        assert!(error(grammar("test")).await.contains("not built yet"));
    }
}
