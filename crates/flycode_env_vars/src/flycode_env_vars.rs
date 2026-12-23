pub use env_var::{EnvVar, bool_env_var, env_var};
use std::sync::LazyLock;

/// Whether Fly Code is running in stateless mode.
/// When true, Fly Code will use in-memory databases instead of persistent storage.
pub static FLYCODE_STATELESS: LazyLock<bool> = bool_env_var!("FLYCODE_STATELESS");
