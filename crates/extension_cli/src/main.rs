use std::collections::BTreeSet;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ::fs::{Fs, RealFs, RemoveOptions};
use anyhow::{Context as _, Result, anyhow, bail};
use clap::Parser;
use extension::extension_builder::CompilationConcurrency;
use extension::extension_builder::{CompileExtensionOptions, ExtensionBuilder};
use extension::{ExtensionManifest, copy_extension_resources};
use futures::TryStreamExt as _;
use http_client::Url;
use language::LanguageConfig;
use language::QueryFile;
use reqwest_client::ReqwestClient;
use settings_content::SemanticTokenRules;
use task::TaskTemplates;
use tokio::process::Command;
use tree_sitter::{Language, Query, WasmStore};

#[derive(Parser, Debug)]
#[command(name = "zed-extension")]
struct Args {
    /// The path to the extension directory
    #[arg(long)]
    source_dir: PathBuf,
    /// The output directory to place the packaged extension.
    #[arg(long)]
    output_dir: PathBuf,
    /// The path to a directory where build dependencies are downloaded
    #[arg(long)]
    scratch_dir: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::init();

    let args = Args::parse();
    let fs = RealFs::new(None, gpui_platform::background_executor());
    let engine = wasmtime::Engine::default();
    let mut wasm_store = WasmStore::new(&engine)?;

    let extension_path = args
        .source_dir
        .canonicalize()
        .context("failed to canonicalize source_dir")?;

    fs.create_dir(&args.scratch_dir)
        .await
        .context("failed to create scratch dir")?;

    let scratch_dir = args
        .scratch_dir
        .canonicalize()
        .context("failed to canonicalize scratch_dir")?;
    let output_dir = if args.output_dir.is_relative() {
        env::current_dir()?.join(&args.output_dir)
    } else {
        args.output_dir
    };

    log::info!("loading extension manifest");
    let mut manifest = ExtensionManifest::load(fs.clone(), &extension_path).await?;

    log::info!("compiling extension");

    let user_agent = format!(
        "Fly Code Extension CLI/{} ({}; {})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let http_client = Arc::new(ReqwestClient::user_agent(&user_agent)?);

    let builder = ExtensionBuilder::new(http_client, scratch_dir);
    builder
        .compile_extension(
            &extension_path,
            &mut manifest,
            CompileExtensionOptions {
                release: true,
                max_concurrency: CompilationConcurrency::Unbounded,
            },
            fs.clone(),
        )
        .await
        .context("failed to compile extension")?;

    validate_extension_manifest(&manifest)?;
    anyhow::ensure!(
        manifest.provides_language_support(),
        "extension does not provide a language, a grammar or a language server"
    );
    let extension_provides = manifest.provides();

    let grammars = test_grammars(&manifest, &extension_path, &mut wasm_store)?;
    test_languages(&manifest, &extension_path, &grammars)?;

    log::info!("preparing archive directory");
    let archive_dir = output_dir.join("archive");
    fs.remove_dir(
        &archive_dir,
        RemoveOptions {
            recursive: true,
            ignore_if_not_exists: true,
        },
    )
    .await
    .ok();
    log::info!("copying extension resources");
    copy_extension_resources(&manifest, &extension_path, &archive_dir, fs.clone())
        .await
        .context("failed to copy extension resources")?;
    validate_archive_paths(fs.as_ref(), &archive_dir).await?;

    log::info!("creating archive.tar.gz");
    let tar_output = Command::new("tar")
        .current_dir(&output_dir)
        .args(["-czvf", "archive.tar.gz", "-C", "archive", "."])
        .output()
        .await
        .context("failed to run tar")?;
    if !tar_output.status.success() {
        bail!(
            "failed to create archive.tar.gz: {}",
            String::from_utf8_lossy(&tar_output.stderr)
        );
    }

    let manifest_json = serde_json::to_string(&extension::registry::ExtensionApiManifest {
        name: manifest.name,
        version: manifest.version,
        description: manifest.description,
        authors: manifest.authors,
        schema_version: Some(manifest.schema_version.0),
        repository: manifest
            .repository
            .context("missing repository in extension manifest")?,
        wasm_api_version: manifest.lib.version.map(|version| version.to_string()),
        provides: extension_provides,
    })?;
    fs.remove_dir(
        &archive_dir,
        RemoveOptions {
            recursive: true,
            ignore_if_not_exists: false,
        },
    )
    .await?;
    fs.write(&output_dir.join("manifest.json"), manifest_json.as_bytes())
        .await?;

    log::info!("extension packaged successfully");
    Ok(())
}

async fn validate_archive_paths(fs: &dyn Fs, archive_dir: &Path) -> Result<()> {
    let mut directories = vec![archive_dir.to_path_buf()];
    while let Some(directory) = directories.pop() {
        let mut entries = fs.read_dir(&directory).await?;
        while let Some(path) = entries.try_next().await? {
            let relative_path = path.strip_prefix(archive_dir)?;
            anyhow::ensure!(
                !relative_path.to_string_lossy().contains(['\r', '\n']),
                "extension paths must not contain newlines or carriage returns: {relative_path:?}"
            );
            let metadata = fs
                .metadata(&path)
                .await?
                .with_context(|| format!("missing archive entry: {relative_path:?}"))?;
            if metadata.is_dir && !metadata.is_symlink {
                directories.push(path);
            }
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
enum ExtensionManifestValidationError {
    #[error("extension ID must not contain newlines, carriage returns, or NUL")]
    InvalidId,
    #[error("extension manifest must specify a name")]
    MissingName,
    #[error("extension manifest must specify a description")]
    MissingDescription,
    #[error("extension manifest description must be more expressive than the name")]
    DescriptionNotLongerThanName,
    #[error("extension manifest must specify at least one author")]
    MissingAuthors,
    #[error("extension manifest must specify a repository")]
    MissingRepository,
    #[error("extension manifest repository is not a valid URL: {0}")]
    InvalidRepository(String),
    #[error(
        "language server `{language_server}` lists `{language}` in `opt_in_languages`, \
        but `{language}` is not listed in its `languages`"
    )]
    OptInLanguageNotInLanguages {
        language_server: String,
        language: String,
    },
}

fn validate_extension_manifest(
    manifest: &ExtensionManifest,
) -> Result<(), ExtensionManifestValidationError> {
    if manifest.id.contains(['\n', '\r', '\0']) {
        return Err(ExtensionManifestValidationError::InvalidId);
    }

    if manifest.name.trim().is_empty() {
        return Err(ExtensionManifestValidationError::MissingName);
    }

    let description_is_empty = manifest
        .description
        .as_ref()
        .is_none_or(|description| description.trim().is_empty());
    if description_is_empty {
        return Err(ExtensionManifestValidationError::MissingDescription);
    }

    let description_is_longer_than_name =
        manifest.description.as_ref().is_some_and(|description| {
            description.trim().chars().count() > manifest.name.trim().chars().count()
        });
    if !description_is_longer_than_name {
        return Err(ExtensionManifestValidationError::DescriptionNotLongerThanName);
    }

    if manifest
        .authors
        .iter()
        .all(|author| author.trim().is_empty())
    {
        return Err(ExtensionManifestValidationError::MissingAuthors);
    }

    let repository = manifest
        .repository
        .as_ref()
        .map(|repository| repository.trim())
        .filter(|repository| !repository.is_empty())
        .ok_or(ExtensionManifestValidationError::MissingRepository)?;

    let repository_url = repository
        .parse::<Url>()
        .map_err(|_| ExtensionManifestValidationError::InvalidRepository(repository.to_string()))?;

    if repository_url.host_str().is_none() {
        return Err(ExtensionManifestValidationError::InvalidRepository(
            repository.to_string(),
        ));
    };

    for (language_server, entry) in &manifest.language_servers {
        let languages = entry.languages().into_iter().collect::<BTreeSet<_>>();
        if let Some(language) = entry.opt_in_languages().difference(&languages).next() {
            return Err(
                ExtensionManifestValidationError::OptInLanguageNotInLanguages {
                    language_server: language_server.to_string(),
                    language: language.to_string(),
                },
            );
        }
    }

    Ok(())
}

fn test_grammars(
    manifest: &ExtensionManifest,
    extension_path: &Path,
    wasm_store: &mut WasmStore,
) -> Result<HashMap<String, Language>> {
    let mut grammars = HashMap::default();
    let grammars_dir = extension_path.join("grammars");

    for grammar_name in manifest.grammars.keys() {
        let mut grammar_path = grammars_dir.join(grammar_name.as_ref());
        grammar_path.set_extension("wasm");

        let wasm = fs::read(&grammar_path)?;
        let language = wasm_store.load_language(grammar_name, &wasm)?;
        log::info!("loaded grammar {grammar_name}");
        grammars.insert(grammar_name.to_string(), language);
    }

    Ok(grammars)
}

fn test_languages(
    manifest: &ExtensionManifest,
    extension_path: &Path,
    grammars: &HashMap<String, Language>,
) -> Result<()> {
    for relative_language_dir in &manifest.languages {
        let language_dir = extension_path.join(relative_language_dir);
        let config_path = language_dir.join(LanguageConfig::FILE_NAME);
        let config = LanguageConfig::load(&config_path)?;
        let icon_path = config
            .icon
            .as_ref()
            .map(|icon| language_dir.join(&icon.path));
        if let Some(icon_path) = &icon_path {
            anyhow::ensure!(
                icon_path.is_file(),
                "icon of language {} not found: {}",
                config.name,
                icon_path.display()
            );
        }
        let grammar = if let Some(name) = &config.grammar {
            Some(
                grammars
                    .get(name.as_ref())
                    .with_context(|| format!("grammar not found: '{name}'"))?,
            )
        } else {
            None
        };

        let query_entries = fs::read_dir(&language_dir)?;
        for entry in query_entries {
            let entry = entry?;
            let file_path = entry.path();

            let Some(file_name) = file_path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };

            match file_name {
                LanguageConfig::FILE_NAME => {}
                SemanticTokenRules::FILE_NAME => {
                    let _token_rules = SemanticTokenRules::load(&file_path)?;
                }
                TaskTemplates::FILE_NAME => {
                    let task_file_content = std::fs::read(&file_path).with_context(|| {
                        anyhow!(
                            "Failed to read tasks file at {path}",
                            path = file_path.display()
                        )
                    })?;
                    let _task_templates =
                        serde_json_lenient::from_slice::<TaskTemplates>(&task_file_content)
                            .with_context(|| {
                                anyhow!(
                                    "Failed to parse tasks file at {path}",
                                    path = file_path.display()
                                )
                            })?;
                }
                _ => {
                    if let Ok(_query) = file_name.parse::<QueryFile>() {
                        let grammar = grammar.with_context(|| {
                            format! {
                                "language {} provides query {} but no grammar",
                                config.name,
                                file_path.display()
                            }
                        })?;

                        let query_source = fs::read_to_string(&file_path)?;
                        let _query = Query::new(grammar, &query_source)?;
                    } else if file_name.ends_with(".scm") {
                        bail!(
                            "query {file_name} is not supported by Fly Code and should be removed"
                        )
                    } else if icon_path.as_ref() != Some(&file_path) {
                        bail!(
                            "'{file_name}' is not a supported file in a language directory and should be removed"
                        )
                    }
                }
            }
        }

        log::info!("loaded language {}", config.name);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use extension::SchemaVersion;

    use super::*;

    #[cfg(unix)]
    #[gpui::test]
    async fn test_rejects_newlines_in_packaged_paths(executor: gpui::BackgroundExecutor) {
        let fs = ::fs::FakeFs::new(executor);
        let archive = Path::new("/archive");
        let nested = archive.join("languages/example");
        fs.create_dir(&nested).await.unwrap();
        fs.insert_file(nested.join("valid file.scm"), Vec::new())
            .await;
        validate_archive_paths(fs.as_ref(), archive).await.unwrap();

        for name in ["bad\nfile.scm", "bad\rfile.scm", "bad\r\nfile.scm"] {
            let path = nested.join(name);
            fs.insert_file(&path, Vec::new()).await;
            let error = validate_archive_paths(fs.as_ref(), archive)
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "extension paths must not contain newlines or carriage returns: {:?}",
                    path.strip_prefix(archive).unwrap()
                )
            );
            fs.remove_file(&path, RemoveOptions::default())
                .await
                .unwrap();
        }
    }

    fn valid_manifest() -> ExtensionManifest {
        ExtensionManifest {
            id: "test".into(),
            name: "Test Extension".to_string(),
            version: "1.0.0".into(),
            schema_version: SchemaVersion::ZERO,
            description: Some("A test extension".to_string()),
            repository: Some("https://github.com/octocat/hello-world".to_string()),
            authors: vec!["Fly Code".to_string()],
            lib: Default::default(),
            languages: Vec::new(),
            grammars: BTreeMap::default(),
            language_servers: BTreeMap::default(),
            capabilities: Vec::new(),
        }
    }

    #[test]
    fn test_validate_manifest_rejects_invalid_id() {
        for id in ["bad\nid", "bad\rid", "bad\0id"] {
            let mut manifest = valid_manifest();
            manifest.id = id.into();
            assert_eq!(
                validate_extension_manifest(&manifest),
                Err(ExtensionManifestValidationError::InvalidId)
            );
        }
    }

    #[test]
    fn test_validate_manifest_valid() {
        assert!(validate_extension_manifest(&valid_manifest()).is_ok());
    }

    #[test]
    fn test_validate_manifest_missing_name() {
        let manifest = ExtensionManifest {
            name: "   ".to_string(),
            ..valid_manifest()
        };
        assert_eq!(
            validate_extension_manifest(&manifest),
            Err(ExtensionManifestValidationError::MissingName),
        );
    }

    #[test]
    fn test_validate_manifest_missing_description() {
        let manifest = ExtensionManifest {
            description: None,
            ..valid_manifest()
        };
        assert_eq!(
            validate_extension_manifest(&manifest),
            Err(ExtensionManifestValidationError::MissingDescription),
        );
    }

    #[test]
    fn test_validate_manifest_empty_description() {
        let manifest = ExtensionManifest {
            description: Some("  ".to_string()),
            ..valid_manifest()
        };
        assert_eq!(
            validate_extension_manifest(&manifest),
            Err(ExtensionManifestValidationError::MissingDescription),
        );
    }

    #[test]
    fn test_validate_manifest_description_equal_to_name() {
        let manifest = ExtensionManifest {
            description: Some("Test Extension".to_string()),
            ..valid_manifest()
        };
        assert_eq!(
            validate_extension_manifest(&manifest),
            Err(ExtensionManifestValidationError::DescriptionNotLongerThanName),
        );
    }

    #[test]
    fn test_validate_manifest_description_shorter_than_name() {
        let manifest = ExtensionManifest {
            description: Some("Test".to_string()),
            ..valid_manifest()
        };
        assert_eq!(
            validate_extension_manifest(&manifest),
            Err(ExtensionManifestValidationError::DescriptionNotLongerThanName),
        );
    }

    #[test]
    fn test_validate_manifest_missing_authors() {
        let manifest = ExtensionManifest {
            authors: Vec::new(),
            ..valid_manifest()
        };
        assert_eq!(
            validate_extension_manifest(&manifest),
            Err(ExtensionManifestValidationError::MissingAuthors),
        );
    }

    #[test]
    fn test_validate_manifest_blank_authors() {
        let manifest = ExtensionManifest {
            authors: vec!["   ".to_string()],
            ..valid_manifest()
        };
        assert_eq!(
            validate_extension_manifest(&manifest),
            Err(ExtensionManifestValidationError::MissingAuthors),
        );
    }

    #[test]
    fn test_validate_manifest_missing_repository() {
        let manifest = ExtensionManifest {
            repository: None,
            ..valid_manifest()
        };
        assert_eq!(
            validate_extension_manifest(&manifest),
            Err(ExtensionManifestValidationError::MissingRepository),
        );
    }

    #[test]
    fn test_validate_manifest_invalid_repository() {
        let manifest = ExtensionManifest {
            repository: Some("not-a-valid-url".to_string()),
            ..valid_manifest()
        };
        assert_eq!(
            validate_extension_manifest(&manifest),
            Err(ExtensionManifestValidationError::InvalidRepository(
                "not-a-valid-url".to_string()
            )),
        );
    }

    #[test]
    fn test_validate_manifest_repository_without_host() {
        let manifest = ExtensionManifest {
            repository: Some("file:///some/local/path".to_string()),
            ..valid_manifest()
        };
        assert_eq!(
            validate_extension_manifest(&manifest),
            Err(ExtensionManifestValidationError::InvalidRepository(
                "file:///some/local/path".to_string()
            )),
        );
    }

    #[test]
    fn test_validate_manifest_opt_in_languages() {
        let manifest_with_language_server = |language_server: &str| -> ExtensionManifest {
            let language_server = toml::from_str(language_server).unwrap();
            ExtensionManifest {
                language_servers: BTreeMap::from_iter([("my-server".into(), language_server)]),
                ..valid_manifest()
            }
        };

        let manifest = manifest_with_language_server(
            r#"
            languages = ["Julia", "Markdown"]
            opt_in_languages = ["Julia"]
            "#,
        );
        assert_eq!(validate_extension_manifest(&manifest), Ok(()));

        let manifest = manifest_with_language_server(
            r#"
            languages = ["Markdown"]
            opt_in_languages = ["Julia"]
            "#,
        );
        assert_eq!(
            validate_extension_manifest(&manifest),
            Err(
                ExtensionManifestValidationError::OptInLanguageNotInLanguages {
                    language_server: "my-server".to_string(),
                    language: "Julia".to_string(),
                }
            ),
        );
    }
}
