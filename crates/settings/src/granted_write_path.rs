use std::path::PathBuf;

/// A sandbox writable-path grant, paired with the canonical target it was
/// resolved to when it was approved.
///
/// Persisting the resolved canonical path (rather than re-resolving the
/// requested path by string at enforcement time) closes a symlink TOCTOU hole:
/// the path that is actually enforced is the one that was vetted at approval
/// time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantedWritePath {
    /// The path exactly as the user/model requested it (untrusted; display/provenance).
    pub requested: PathBuf,
    /// The canonical, symlink-resolved target established when the grant was
    /// approved. `None` for a hand-authored bare-string settings entry,
    /// which is resolved fresh at enforcement time.
    pub resolved: Option<PathBuf>,
}

impl GrantedWritePath {
    /// A grant whose canonical target was resolved when it was approved.
    pub fn resolved(requested: PathBuf, resolved: PathBuf) -> Self {
        Self {
            requested,
            resolved: Some(resolved),
        }
    }
}

impl serde::Serialize for GrantedWritePath {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.resolved {
            None => self.requested.serialize(serializer),
            Some(resolved) => {
                use serde::ser::SerializeStruct as _;
                let mut state = serializer.serialize_struct("GrantedWritePath", 2)?;
                state.serialize_field("requested", &self.requested)?;
                state.serialize_field("resolved", resolved)?;
                state.end()
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for GrantedWritePath {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        struct Object {
            requested: PathBuf,
            #[serde(default)]
            resolved: Option<PathBuf>,
        }

        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum StringOrObject {
            String(PathBuf),
            Object(Object),
        }

        Ok(match StringOrObject::deserialize(deserializer)? {
            StringOrObject::String(requested) => Self {
                requested,
                resolved: None,
            },
            StringOrObject::Object(Object {
                requested,
                resolved,
            }) => Self {
                requested,
                resolved,
            },
        })
    }
}
