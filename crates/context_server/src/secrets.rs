//! Finds the parts of a server's configuration that can be secrets, so that they are neither
//! shown nor logged.

use util::redact::should_redact;

const MASK: &str = "•••";
/// A shorter value is more likely part of an ordinary word than a secret.
const MIN_LENGTH: usize = 4;

/// Whether a variable, an option or a header with this name usually holds a secret.
pub fn is_secret_name(name: &str) -> bool {
    let name = name
        .trim_start_matches('-')
        .replace('-', "_")
        .to_ascii_uppercase();
    should_redact(&name) || matches!(name.as_str(), "AUTHORIZATION" | "COOKIE" | "AUTH")
}

/// Hides the values of options such as `--api-key`.
pub fn redact_args(args: &[String]) -> Vec<String> {
    let mut follows_secret_option = false;
    args.iter()
        .map(|arg| {
            let is_value = std::mem::take(&mut follows_secret_option) && !arg.starts_with('-');
            if is_value {
                return MASK.to_string();
            }
            match arg.split_once('=') {
                Some((name, _)) if is_secret_name(name) => format!("{name}={MASK}"),
                Some(_) => arg.clone(),
                None => {
                    follows_secret_option = arg.starts_with('-') && is_secret_name(arg);
                    arg.clone()
                }
            }
        })
        .collect()
}

/// The values that [`redact_args`] hides.
pub fn secret_args(args: &[String]) -> impl Iterator<Item = &str> {
    args.iter()
        .zip(redact_args(args))
        .filter(|(arg, redacted)| *arg != redacted)
        .map(|(arg, redacted)| {
            let prefix = redacted.strip_suffix(MASK).unwrap_or_default().to_string();
            arg.strip_prefix(prefix.as_str()).unwrap_or(arg)
        })
}

/// Hides every occurrence of the secrets in a text.
pub fn redact<'a>(text: &str, secrets: impl IntoIterator<Item = &'a str>) -> String {
    secrets
        .into_iter()
        .filter(|secret| secret.len() >= MIN_LENGTH)
        .fold(text.to_string(), |text, secret| text.replace(secret, MASK))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_the_values_of_secret_options() {
        let args = [
            "-y",
            "server",
            "--api-key",
            "abcd",
            "--token=efgh",
            "--port=80",
        ]
        .map(String::from);
        assert_eq!(
            redact_args(&args),
            [
                "-y",
                "server",
                "--api-key",
                "•••",
                "--token=•••",
                "--port=80"
            ]
        );
        assert_eq!(secret_args(&args).collect::<Vec<_>>(), ["abcd", "efgh"]);
        assert_eq!(redact("bad key abcd", secret_args(&args)), "bad key •••");
        assert!(is_secret_name("X-Api-Key"));
        assert!(!is_secret_name("PATH"));
    }
}
