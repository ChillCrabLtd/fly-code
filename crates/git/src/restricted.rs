//! Keeps the configuration of a repository that is not trusted from running programs.
//!
//! Git runs programs that the configuration of a repository names, even to show its status: the
//! filters of files, for example. Nothing switches all of them off at once, and the names of many
//! of these settings are chosen by the repository. So they are read first, and then each of them
//! is replaced for the one command that runs next.

use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    path::Path,
};
use util::command::{Command, new_std_command};

/// Settings with a fixed name. A command that is run with these ignores the ones of the
/// repository.
const SETTINGS: &[(&str, &str)] = &[
    ("core.hooksPath", "/dev/null"),
    ("core.sshCommand", "ssh"),
    ("core.askPass", ""),
    ("credential.helper", ""),
    ("diff.external", ""),
    ("diff.ignoreSubmodules", "dirty"),
    ("fetch.recurseSubmodules", "false"),
    ("gc.auto", "0"),
    ("lfs.standalonetransferagent", ""),
    ("maintenance.auto", "false"),
    ("protocol.ext.allow", "never"),
    ("protocol.file.allow", "never"),
    ("push.recurseSubmodules", "no"),
    ("submodule.recurse", "false"),
];

/// Commands that are asked about submodules, or never look at them. All others are told by name
/// which submodules to leave alone.
const COMMANDS_WITHOUT_SUBMODULES: &[&str] = &[
    "blame",
    "branch",
    "cat-file",
    "config",
    "diff",
    "for-each-ref",
    "log",
    "ls-files",
    "merge-base",
    "remote",
    "rev-list",
    "rev-parse",
    "show",
    "status",
    "symbolic-ref",
    "version",
];

/// Holds an empty value or another one that cannot be given on the command line.
const VALUE_VARIABLE: &str = "FLYCODE_GIT_SETTING_";

/// Adds a subcommand and everything that has to be set for it. `read_config` runs git in the
/// repository with the given arguments.
pub(crate) fn add_subcommand(
    command: &mut Command,
    subcommand: &OsStr,
    read_config: impl Fn(&[&str]) -> Option<Vec<u8>>,
) {
    for (key, value) in SETTINGS {
        command.args(["-c", &format!("{key}={value}")]);
    }
    command.env("GIT_NO_LAZY_FETCH", "1");
    command.env("GIT_PROXY_COMMAND", "");

    let local = read_config(&["config", "--list", "--show-scope", "--name-only", "-z"]);
    let mut settings = local_names(&local.unwrap_or_default())
        .filter_map(replacement)
        .collect::<BTreeSet<_>>();
    let is_about_submodules = !COMMANDS_WITHOUT_SUBMODULES
        .iter()
        .any(|command| subcommand == OsStr::new(command));
    if is_about_submodules {
        for source in [
            ["--file", ".gitmodules"],
            ["--blob", ":.gitmodules"],
            ["--blob", "HEAD:.gitmodules"],
        ] {
            let names = read_config(&[
                "config",
                source[0],
                source[1],
                "--list",
                "--name-only",
                "-z",
            ]);
            settings.extend(
                split(&names.unwrap_or_default())
                    .filter_map(|name| submodule_name(name))
                    .flat_map(submodule_settings),
            );
        }
    }
    let settings = settings.into_iter().flat_map(|(key, value)| {
        let submodule = submodule_name(&key).map(|name| submodule_settings(name).to_vec());
        submodule.unwrap_or_else(|| vec![(key, value)])
    });
    for (index, (key, value)) in settings.collect::<BTreeSet<_>>().into_iter().enumerate() {
        let variable = format!("{VALUE_VARIABLE}{index}");
        let mut setting = OsString::from("--config-env=");
        setting.push(os_string(key));
        setting.push(format!("={variable}"));
        command.arg(setting).env(variable, value);
    }

    command.arg(subcommand);
    if subcommand == OsStr::new("diff") {
        command.arg("--no-ext-diff");
    }
    if subcommand == OsStr::new("diff") || subcommand == OsStr::new("status") {
        command.arg("--ignore-submodules=dirty");
    }
}

/// Runs git to read a configuration, which does not run any program that it names.
#[allow(clippy::disallowed_methods)]
pub(crate) fn read_config(
    git_binary_path: &Path,
    working_directory: &Path,
    arguments: &[&str],
) -> Option<Vec<u8>> {
    let output = new_std_command(git_binary_path)
        .current_dir(working_directory)
        .args(["-c", "core.fsmonitor=false", "--no-pager"])
        .args(arguments)
        .env("GIT_NO_LAZY_FETCH", "1")
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

fn split(names: &[u8]) -> impl Iterator<Item = &[u8]> {
    names
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
}

/// The names of the settings of the repository itself. Those of the user and of the computer are
/// not among them.
fn local_names(scopes_and_names: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut parts = split(scopes_and_names);
    std::iter::from_fn(move || Some((parts.next()?, parts.next()?)))
        .filter(|(scope, _)| matches!(*scope, b"local" | b"worktree"))
        .map(|(_, name)| name)
}

/// Splits `section.any.thing.key` into its three parts. Git prints the first and the last one in
/// lowercase.
fn parts(name: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let first = name.iter().position(|byte| *byte == b'.')?;
    let last = name.iter().rposition(|byte| *byte == b'.')?;
    let middle = name.get(first + 1..last).unwrap_or_default();
    Some((&name[..first], middle, &name[last + 1..]))
}

/// What to use instead of a setting that names a program, or `None` if it is harmless.
fn replacement(name: &[u8]) -> Option<(Vec<u8>, &'static str)> {
    let (section, middle, key) = parts(name)?;
    let value = match (section, key) {
        (b"filter", b"clean" | b"smudge" | b"process") => "",
        (b"filter", b"required") => "false",
        (b"diff", b"textconv") => "cat",
        (b"diff", b"command") if !middle.is_empty() => "true",
        (b"merge", b"driver") => "git merge-file --marker-size=%L %A %O %B",
        (b"hook", _) => {
            let name = [b"hook.", middle, b".enabled"].concat();
            return (!middle.is_empty()).then_some((name, "false"));
        }
        (b"alias", _) => "",
        (b"trailer", b"command" | b"cmd") => "",
        (b"gpg", b"program") => match middle {
            b"ssh" => "ssh-keygen",
            b"x509" => "gpgsm",
            _ => "gpg",
        },
        (b"gpg", b"defaultkeycommand") => "",
        (b"core", b"editor") | (b"sequence", b"editor") => ":",
        (b"core", b"alternaterefscommand") => "true",
        (b"interactive", b"difffilter") => "cat",
        (b"lfs", b"clean" | b"smudge") => "cat",
        (b"lfs", b"path" | b"standalonetransferagent") => "",
        (b"submodule", _) if !middle.is_empty() => "",
        _ => return None,
    };
    Some((name.to_vec(), value))
}

fn submodule_name(setting: &[u8]) -> Option<&[u8]> {
    let (section, name, _) = parts(setting)?;
    (section == b"submodule" && !name.is_empty()).then_some(name)
}

/// Git runs in a submodule with the configuration of that one, so it must not look at its files.
fn submodule_settings(name: &[u8]) -> [(Vec<u8>, &'static str); 3] {
    let setting = |key: &[u8]| [b"submodule.", name, b".", key].concat();
    [
        (setting(b"ignore"), "dirty"),
        (setting(b"update"), "none"),
        (setting(b"fetchrecursesubmodules"), "false"),
    ]
}

#[cfg(unix)]
fn os_string(bytes: Vec<u8>) -> OsString {
    std::os::unix::ffi::OsStringExt::from_vec(bytes)
}

#[cfg(not(unix))]
fn os_string(bytes: Vec<u8>) -> OsString {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replaced(name: &str) -> Option<&'static str> {
        Some(replacement(name.as_bytes())?.1)
    }

    #[test]
    fn test_only_settings_of_the_repository_are_replaced() {
        let list = b"global\0filter.lfs.clean\0local\0filter.a.b=c.clean\0worktree\0alias.lfs\0";
        let names = local_names(list).collect::<Vec<_>>();
        assert_eq!(names, [&b"filter.a.b=c.clean"[..], b"alias.lfs"]);
        assert_eq!(parts(names[0]).unwrap().1, b"a.b=c");
    }

    #[test]
    fn test_settings_that_name_programs_are_replaced() {
        assert_eq!(replaced("filter.x.clean"), Some(""));
        assert_eq!(replaced("filter.x.required"), Some("false"));
        assert_eq!(replaced("diff.x.textconv"), Some("cat"));
        assert_eq!(replaced("gpg.program"), Some("gpg"));
        assert_eq!(replaced("gpg.ssh.program"), Some("ssh-keygen"));
        assert_eq!(
            replacement(b"hook.x.command"),
            Some((b"hook.x.enabled".to_vec(), "false"))
        );
        for harmless in ["user.name", "diff.algorithm", "remote.origin.url", "filter"] {
            assert_eq!(replaced(harmless), None, "{harmless}");
        }
        assert_eq!(
            submodule_name(b"submodule.a/b.c.ignore"),
            Some(&b"a/b.c"[..])
        );
        assert_eq!(submodule_name(b"submodule.recurse"), None);
    }
}
