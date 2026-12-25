//! Builds extensions into the archives that are published on the server or shared as files.
//!
//! This is the command `flycode --build-extensions`. What it writes is described in
//! `server/README.md`.

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use collections::{BTreeSet, HashMap};
use extension::{
    ExtensionManifest, copy_extension_resources,
    extension_builder::{CompilationConcurrency, CompileExtensionOptions, ExtensionBuilder},
};
use fs::Fs;
use http_client::{HttpClient, Url};
use language::{LanguageConfig, LanguageIcon, QueryFile};
use regex::Regex;
use release_channel::ReleaseChannel;
use semver::Version;
use serde::Serialize;
use settings::SemanticTokenRules;
use sha2::{Digest as _, Sha256};
use std::{
    fs as std_fs,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};
use task::TaskTemplates;
use tree_sitter::{Language, Query, WasmStore};

use crate::{
    archive,
    catalog::Catalog,
    package::{Package, ProvidedLanguages, language_directories},
};

/// The oldest version of Fly Code that runs the extensions as they are built now. Raise it when
/// they start to use something that older versions cannot read.
const MIN_APP_VERSION: &str = "1.35.0";
/// Changes when the same sources lead to different files.
const BUILD_FORMAT: u32 = 1;

const EXTENSIONS_DIRECTORY: &str = "extensions";
/// An extension for the tests of the extension host, which is not for people.
const TEST_EXTENSION: &str = "test-extension";
const OUTPUT_DIRECTORY: &str = "target/extension-server";
const CACHE_DIRECTORY: &str = "target/extension-build";
/// The record of everything that was published.
const PUBLISHED_CATALOG: &str = "server/public/api/v1/extensions.json";
/// What a build leaves in the folder of an extension.
const BUILD_ARTIFACTS: [&str; 4] = ["grammars", "target", "extension.wasm", ".DS_Store"];

/// What the server has to know about a build, as its `extension.json`.
#[derive(Serialize)]
struct BuiltExtension<'a> {
    id: &'a str,
    name: &'a str,
    description: &'a str,
    version: &'a str,
    min_app_version: &'a str,
    languages: &'a [String],
    suffixes: &'a [String],
}

/// Builds the official extensions with the given ids, or all of them if there are none. A path
/// to a folder instead of an id builds the extension in it.
///
/// Extensions that have not changed since their last build are skipped, and so are published
/// ones unless they are named. The sources and results are found from `root`.
pub async fn build_extensions(
    selection: &[String],
    root: &Path,
    http_client: Arc<dyn HttpClient>,
    fs: Arc<dyn Fs>,
) -> Result<()> {
    let root = root.canonicalize()?;
    let directories = if selection.is_empty() {
        official_extensions(&root)?
    } else {
        selection
            .iter()
            .map(|selected| find_extension(&root, selected))
            .collect::<Result<Vec<_>>>()?
    };
    let published = published_versions(&root.join(PUBLISHED_CATALOG))?;
    let build = Build {
        builder: ExtensionBuilder::new(http_client, root.join(CACHE_DIRECTORY)),
        cache: root.join(CACHE_DIRECTORY),
        output: root.join(OUTPUT_DIRECTORY),
        published: if selection.is_empty() {
            published
        } else {
            HashMap::default()
        },
        fs,
    };

    let mut failed = Vec::new();
    for directory in directories {
        let name = directory
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        match build.run(&directory).await {
            Ok(outcome) => println!("{name}: {outcome}"),
            Err(error) => {
                eprintln!("{name}: {error:#}");
                failed.push(name);
            }
        }
    }
    ensure!(failed.is_empty(), "could not build {}", failed.join(", "));
    println!("The archives are in {}", build.output.display());
    Ok(())
}

fn official_extensions(root: &Path) -> Result<Vec<PathBuf>> {
    let directory = root.join(EXTENSIONS_DIRECTORY);
    let mut extensions = std_fs::read_dir(&directory)
        .with_context(|| {
            format!("{directory:?} was not found: run this in the Fly Code repository")
        })?
        .map(|entry| Ok(entry?.path()))
        .collect::<Result<Vec<_>>>()?;
    extensions.retain(|path| {
        path.join("extension.toml").is_file()
            && path.file_name().is_some_and(|name| name != TEST_EXTENSION)
    });
    extensions.sort();
    Ok(extensions)
}

fn find_extension(root: &Path, selected: &str) -> Result<PathBuf> {
    [
        root.join(EXTENSIONS_DIRECTORY).join(selected),
        root.join(selected),
    ]
    .into_iter()
    .find(|directory| directory.join("extension.toml").is_file())
    .with_context(|| format!("{selected} is neither an official extension nor a folder with one"))?
    .canonicalize()
    .map_err(Into::into)
}

/// The versions of each extension that people may have installed.
fn published_versions(catalog: &Path) -> Result<HashMap<String, Vec<Version>>> {
    if !catalog.is_file() {
        return Ok(HashMap::default());
    }
    let catalog =
        Catalog::parse(&std_fs::read(catalog)?).with_context(|| format!("reading {catalog:?}"))?;
    Ok(catalog
        .extensions
        .into_iter()
        .map(|extension| {
            let versions = extension.versions.into_iter().map(|entry| entry.version);
            (extension.id.to_string(), versions.collect())
        })
        .collect())
}

struct Build {
    builder: ExtensionBuilder,
    cache: PathBuf,
    output: PathBuf,
    published: HashMap<String, Vec<Version>>,
    fs: Arc<dyn Fs>,
}

impl Build {
    async fn run(&self, directory: &Path) -> Result<String> {
        let Package {
            mut manifest,
            languages,
        } = Package::load(directory, self.fs.clone()).await?;
        validate_manifest(&manifest)?;
        validate_crate_version(directory, &manifest)?;

        let output = self.output.join(manifest.id.as_ref());
        let stamp_path = self.cache.join("stamps").join(manifest.id.as_ref());
        let sources = hash_sources(directory)?;
        let previous = std_fs::read(output.join("archive.tar.gz"))
            .ok()
            .map(|archive| stamp(&sources, &archive));
        if previous.is_some() && previous == std_fs::read_to_string(&stamp_path).ok() {
            return Ok(format!("{} is up to date", manifest.version));
        }
        let is_published = self
            .published
            .get(manifest.id.as_ref())
            .is_some_and(|versions| {
                versions
                    .iter()
                    .any(|version| version.to_string() == *manifest.version)
            });
        if previous.is_none() && is_published {
            return Ok(format!("{} is already published", manifest.version));
        }

        eprintln!("{}: building {}", manifest.id, manifest.version);
        let options = CompileExtensionOptions {
            release: true,
            max_concurrency: CompilationConcurrency::Unbounded,
        };
        self.builder
            .compile_extension(directory, &mut manifest, options, self.fs.clone())
            .await?;
        let grammars = load_grammars(&manifest, directory)?;
        for language_directory in language_directories(directory)? {
            validate_language(&language_directory, &grammars)?;
        }

        let staging = self.cache.join("staging").join(manifest.id.as_ref());
        remove_directory(&staging)?;
        std_fs::create_dir_all(&staging)?;
        copy_extension_resources(&manifest, directory, &staging, self.fs.clone()).await?;
        Package::load_built(&staging, self.fs.clone(), ReleaseChannel::Stable).await?;
        let archive = archive::pack(&staging).await?;
        remove_directory(&staging)?;
        ensure!(
            archive.len() as u64 <= archive::MAX_ARCHIVE_BYTES,
            "the archive has {} bytes, which is too large",
            archive.len()
        );

        remove_directory(&output)?;
        std_fs::create_dir_all(&output)?;
        std_fs::write(
            output.join("extension.json"),
            describe(&manifest, &languages)?,
        )?;
        if let Some(icon) = icon(directory)? {
            std_fs::write(output.join("icon.svg"), icon)?;
        }
        std_fs::write(output.join("archive.tar.gz"), &archive)?;
        std_fs::create_dir_all(self.cache.join("stamps"))?;
        std_fs::write(stamp_path, stamp(&sources, &archive))?;
        Ok(format!(
            "built {}, {} KB",
            manifest.version,
            archive.len().div_ceil(1000)
        ))
    }
}

fn remove_directory(directory: &Path) -> Result<()> {
    match std_fs::remove_dir_all(directory) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).with_context(|| format!("removing {directory:?}"))
        }
        _ => Ok(()),
    }
}

fn stamp(sources: &str, archive: &[u8]) -> String {
    format!("{sources} {:x}\n", Sha256::digest(archive))
}

/// Identifies everything in the repository that a build depends on.
fn hash_sources(directory: &Path) -> Result<String> {
    fn visit(directory: &Path, root: &Path, hasher: &mut Sha256) -> Result<()> {
        let mut entries = std_fs::read_dir(directory)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let is_artifact = directory == root
                && BUILD_ARTIFACTS
                    .iter()
                    .any(|name| entry.file_name() == *name);
            if is_artifact {
                continue;
            }
            if path.is_dir() {
                visit(&path, root, hasher)?;
            } else {
                let content = std_fs::read(&path).with_context(|| format!("reading {path:?}"))?;
                hasher.update(path.strip_prefix(root)?.to_string_lossy().as_bytes());
                hasher.update(Sha256::digest(&content));
            }
        }
        Ok(())
    }
    let mut hasher = Sha256::new();
    hasher.update(format!("{BUILD_FORMAT} {MIN_APP_VERSION}\n"));
    visit(directory, directory, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn describe(manifest: &ExtensionManifest, languages: &ProvidedLanguages) -> Result<String> {
    let mut description = serde_json::to_string_pretty(&BuiltExtension {
        id: &manifest.id,
        name: manifest.name.trim(),
        description: manifest.description.as_deref().unwrap_or_default().trim(),
        version: &manifest.version,
        min_app_version: MIN_APP_VERSION,
        languages: &languages.names,
        suffixes: &languages.suffixes,
    })?;
    description.push('\n');
    Ok(description)
}

/// The icon of the first language that has one, in a color that can be read on light and dark
/// backgrounds.
fn icon(directory: &Path) -> Result<Option<String>> {
    static PAINT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?-u:\b)(fill|stroke)="[^"]*""#).expect("the expression is valid")
    });
    for language_directory in language_directories(directory)? {
        let config = LanguageConfig::load(language_directory.join(LanguageConfig::FILE_NAME))?;
        let Some(LanguageIcon { path, color }) = config.icon else {
            continue;
        };
        let svg = std_fs::read_to_string(language_directory.join(path))?;
        let Some(color) = color else {
            return Ok(Some(svg));
        };
        let painted = PAINT.replace_all(&svg, |captures: &regex::Captures| {
            if captures[0].ends_with("\"none\"") {
                captures[0].to_string()
            } else {
                format!("{}=\"{}\"", &captures[1], color.light)
            }
        });
        return Ok(Some(painted.into_owned()));
    }
    Ok(None)
}

fn validate_manifest(manifest: &ExtensionManifest) -> Result<()> {
    static OFFICIAL_ID: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("^[a-z0-9]+(?:-[a-z0-9]+)*$").expect("the expression is valid")
    });
    let is_blank = |text: &str| text.trim().is_empty();
    ensure!(
        OFFICIAL_ID.is_match(&manifest.id),
        "the id has to be lowercase words joined by single hyphens"
    );
    ensure!(!is_blank(&manifest.name), "the manifest has no name");
    ensure!(
        !is_blank(manifest.description.as_deref().unwrap_or_default()),
        "the manifest has no description"
    );
    ensure!(
        !manifest.authors.iter().all(|author| is_blank(author)),
        "the manifest has no authors"
    );
    let repository = manifest.repository.as_deref().unwrap_or_default();
    ensure!(
        repository
            .parse::<Url>()
            .is_ok_and(|url| url.host_str().is_some()),
        "the manifest has no valid repository"
    );
    let version = Version::parse(&manifest.version).context("the version is not valid")?;
    ensure!(
        version.pre.is_empty() && version.build.is_empty(),
        "the version has to be three numbers, such as 1.2.0"
    );

    for (language_server, entry) in &manifest.language_servers {
        let languages = entry.languages().into_iter().collect::<BTreeSet<_>>();
        if let Some(language) = entry.opt_in_languages().difference(&languages).next() {
            bail!(
                "the language server {language_server} has {language} in `opt_in_languages`, \
                 but not in `languages`"
            );
        }
    }
    Ok(())
}

/// Two different versions would leave open which one is meant.
fn validate_crate_version(directory: &Path, manifest: &ExtensionManifest) -> Result<()> {
    let path = directory.join("Cargo.toml");
    if !path.is_file() {
        return Ok(());
    }
    let cargo_toml = toml::from_str::<toml::Table>(&std_fs::read_to_string(&path)?)
        .context("reading Cargo.toml")?;
    let version = cargo_toml
        .get("package")
        .and_then(|package| package.get("version")?.as_str());
    ensure!(
        version == Some(manifest.version.as_ref()),
        "Cargo.toml has the version {}, but extension.toml has {}",
        version.unwrap_or("of its workspace"),
        manifest.version
    );
    Ok(())
}

fn load_grammars(
    manifest: &ExtensionManifest,
    directory: &Path,
) -> Result<HashMap<String, Language>> {
    let engine = wasmtime::Engine::default();
    let mut store = WasmStore::new(&engine)?;
    manifest
        .grammars
        .keys()
        .map(|name| {
            let wasm = std_fs::read(directory.join(format!("grammars/{name}.wasm")))?;
            let language = store
                .load_language(name, &wasm)
                .with_context(|| format!("loading the grammar {name}"))?;
            Ok((name.to_string(), language))
        })
        .collect()
}

/// Checks that Fly Code knows every file of a language and that each of them can be used.
fn validate_language(directory: &Path, grammars: &HashMap<String, Language>) -> Result<()> {
    let config = LanguageConfig::load(directory.join(LanguageConfig::FILE_NAME))?;
    let icon = config.icon.as_ref().map(|icon| directory.join(&icon.path));
    if let Some(icon) = &icon {
        ensure!(icon.is_file(), "the icon {icon:?} is missing");
    }
    let grammar = config
        .grammar
        .as_ref()
        .map(|name| {
            grammars
                .get(name.as_ref())
                .with_context(|| format!("{} uses the unknown grammar {name}", config.name))
        })
        .transpose()?;

    for entry in std_fs::read_dir(directory)? {
        let path = entry?.path();
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| anyhow!("{path:?} has an unusable name"))?;
        match file_name {
            LanguageConfig::FILE_NAME | ".DS_Store" => {}
            SemanticTokenRules::FILE_NAME => {
                SemanticTokenRules::load(&path)?;
            }
            TaskTemplates::FILE_NAME => {
                serde_json_lenient::from_slice::<TaskTemplates>(&std_fs::read(&path)?)
                    .with_context(|| format!("reading {path:?}"))?;
            }
            _ if file_name.parse::<QueryFile>().is_ok() => {
                let grammar = grammar.with_context(|| {
                    format!("{} has the query {file_name}, but no grammar", config.name)
                })?;
                Query::new(grammar, &std_fs::read_to_string(&path)?)
                    .with_context(|| format!("compiling {path:?}"))?;
            }
            _ if icon.as_ref() == Some(&path) => {}
            _ => bail!("Fly Code does not use {path:?}"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use extension::SchemaVersion;

    fn valid_manifest() -> ExtensionManifest {
        ExtensionManifest {
            id: "test".into(),
            name: "Test".to_string(),
            version: "1.0.0".into(),
            schema_version: SchemaVersion::CURRENT,
            description: Some("A test extension".to_string()),
            repository: Some("https://example.com/test".to_string()),
            authors: vec!["Fly Code".to_string()],
            lib: Default::default(),
            languages: Vec::new(),
            grammars: Default::default(),
            language_servers: Default::default(),
            capabilities: Vec::new(),
        }
    }

    #[test]
    fn test_validate_manifest() {
        validate_manifest(&valid_manifest()).unwrap();

        let changes: [(&str, fn(&mut ExtensionManifest)); 9] = [
            ("the id", |manifest| manifest.id = "Test_1".into()),
            ("no name", |manifest| manifest.name = "  ".into()),
            ("no description", |manifest| manifest.description = None),
            ("no description", |manifest| {
                manifest.description = Some(" ".into())
            }),
            ("no authors", |manifest| manifest.authors.clear()),
            ("no authors", |manifest| manifest.authors = vec![" ".into()]),
            ("no valid repository", |manifest| {
                manifest.repository = Some("file:///test".into())
            }),
            ("the version", |manifest| manifest.version = "1.0".into()),
            ("the version", |manifest| {
                manifest.version = "1.0.0-beta".into()
            }),
        ];
        for (expected, change) in changes {
            let mut manifest = valid_manifest();
            change(&mut manifest);
            let error = validate_manifest(&manifest).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn test_opt_in_languages_have_to_be_languages_of_the_server() {
        let manifest = |languages: &str| ExtensionManifest {
            language_servers: [(
                "server".into(),
                toml::from_str(&format!(
                    "languages = [{languages}]\nopt_in_languages = [\"Julia\"]"
                ))
                .unwrap(),
            )]
            .into_iter()
            .collect(),
            ..valid_manifest()
        };
        validate_manifest(&manifest(r#""Julia", "Markdown""#)).unwrap();
        validate_manifest(&manifest(r#""Markdown""#)).unwrap_err();
    }

    #[test]
    fn test_hash_of_sources_ignores_build_artifacts() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        std_fs::write(path.join("extension.toml"), "a").unwrap();
        let hash = hash_sources(path).unwrap();
        std_fs::create_dir(path.join("grammars")).unwrap();
        std_fs::write(path.join("grammars/a.wasm"), "a").unwrap();
        std_fs::write(path.join("extension.wasm"), "a").unwrap();
        assert_eq!(hash_sources(path).unwrap(), hash);
        std_fs::write(path.join("extension.toml"), "b").unwrap();
        assert_ne!(hash_sources(path).unwrap(), hash);
    }
}
