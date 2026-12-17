//! Saved connections, stored as JSON in the user's config directory
//! (`~/Library/Application Support/rongo` on macOS, `%APPDATA%\rongo` on Windows).
//!
//! Passwords in connection strings are kept out of the file by default: the
//! saved URI has its password removed unless the user opts in to saving it.

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedConnection {
    pub name: String,
    pub uri: String,
    #[serde(default)]
    pub favorite: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Store {
    #[serde(default)]
    pub connections: Vec<SavedConnection>,
}

fn path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("rongo").join("connections.json"))
}

impl Store {
    pub fn load() -> Self {
        path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let path = path().context("no config directory on this system")?;
        std::fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Insert or update by name, most recent first.
    pub fn upsert(&mut self, conn: SavedConnection) {
        let favorite = self.connections.iter().find(|c| c.name == conn.name).is_some_and(|c| c.favorite);
        self.connections.retain(|c| c.name != conn.name);
        self.connections.insert(0, SavedConnection { favorite: favorite || conn.favorite, ..conn });
    }

    pub fn remove(&mut self, name: &str) {
        self.connections.retain(|c| c.name != name);
    }
}

/// A readable default name: the first host of the URI.
pub fn default_name(uri: &str) -> String {
    let rest = uri.split_once("://").map(|(_, r)| r).unwrap_or(uri);
    let rest = rest.rsplit_once('@').map(|(_, r)| r).unwrap_or(rest);
    let host = rest.split(['/', '?', ',']).next().unwrap_or("");
    if host.is_empty() { "New connection".into() } else { host.to_string() }
}

/// The URI with the password removed: `mongodb://user:secret@h` → `mongodb://user@h`.
pub fn strip_password(uri: &str) -> String {
    let Some((scheme, rest)) = uri.split_once("://") else { return uri.to_string() };
    let (authority_end, _) = rest.char_indices().find(|(_, c)| *c == '/' || *c == '?').unwrap_or((rest.len(), ' '));
    let authority = &rest[..authority_end];
    match authority.rsplit_once('@') {
        Some((userinfo, hosts)) => {
            let user = userinfo.split_once(':').map(|(u, _)| u).unwrap_or(userinfo);
            format!("{scheme}://{user}@{hosts}{}", &rest[authority_end..])
        }
        None => uri.to_string(),
    }
}

/// Whether the URI carries a password.
pub fn has_password(uri: &str) -> bool {
    strip_password(uri) != uri
}

/// For display: the password replaced with `****`.
pub fn redact(uri: &str) -> String {
    let stripped = strip_password(uri);
    if stripped == uri {
        return stripped;
    }
    stripped.replacen('@', ":****@", 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_stripped_and_redacted() {
        let uri = "mongodb://rwuser:p%40ss@10.0.0.1:8635,10.0.0.2:8635/admin?authSource=admin&ssl=true";
        assert_eq!(strip_password(uri), "mongodb://rwuser@10.0.0.1:8635,10.0.0.2:8635/admin?authSource=admin&ssl=true");
        assert_eq!(redact(uri), "mongodb://rwuser:****@10.0.0.1:8635,10.0.0.2:8635/admin?authSource=admin&ssl=true");
        assert!(has_password(uri));
        assert!(!has_password("mongodb://localhost:27017"));
        assert_eq!(strip_password("mongodb+srv://u@x.example.net"), "mongodb+srv://u@x.example.net");
    }

    #[test]
    fn default_names() {
        assert_eq!(default_name("mongodb://u:p@80.158.60.163:8635/?ssl=true"), "80.158.60.163:8635");
        assert_eq!(default_name("mongodb://localhost"), "localhost");
    }

    #[test]
    fn upsert_moves_to_front_and_keeps_favorite() {
        let mut s = Store::default();
        s.upsert(SavedConnection { name: "a".into(), uri: "1".into(), favorite: true });
        s.upsert(SavedConnection { name: "b".into(), uri: "2".into(), favorite: false });
        s.upsert(SavedConnection { name: "a".into(), uri: "3".into(), favorite: false });
        assert_eq!(s.connections[0], SavedConnection { name: "a".into(), uri: "3".into(), favorite: true });
        assert_eq!(s.connections.len(), 2);
    }
}
