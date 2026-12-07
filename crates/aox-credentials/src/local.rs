//! The local credential store: an encrypted JSON document plus environment
//! and `.env` fallback layers.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use fs2::FileExt;
use serde::{Deserialize, Serialize};

use crate::{
    platform, validate_value, CredentialError, CredentialInfo, CredentialKey, CredentialProvider,
    CredentialRecord, CredentialRecordEntry, CredentialRecordInfo, CredentialRef, CredentialSource,
    RecordMutation, ResolvedCredential, SecretString,
};

const STORE_MAGIC: &[u8; 8] = b"AOXCRED1";
const STORE_VERSION: u32 = 1;
const STORE_FILE: &str = "credentials.bin";
const ENV_FILE: &str = ".env";

/// The local store file used when none is configured explicitly.
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("AOX_CREDENTIALS_FILE") {
        if !path.is_empty() {
            return Some(PathBuf::from(path));
        }
    }
    default_home().map(|home| home.join(".config").join("aox").join(STORE_FILE))
}

#[must_use]
pub fn default_home() -> Option<PathBuf> {
    for variable in ["USERPROFILE", "HOME"] {
        if let Some(home) = std::env::var_os(variable) {
            if !home.is_empty() {
                return Some(PathBuf::from(home));
            }
        }
    }
    None
}

/// A file-backed provider with fixed fallback layers.
///
/// Values are written through DPAPI on Windows and to an owner-only file on
/// other platforms. The file is re-read for every operation, so an external
/// edit is visible without a restart.
pub struct LocalCredentialStore {
    path: Option<PathBuf>,
    /// `None` reads the process environment live; an explicit map is a
    /// snapshot used by embedding code and tests.
    launch_env: Option<BTreeMap<String, String>>,
    project_env: RwLock<BTreeMap<String, String>>,
    user_env: BTreeMap<String, String>,
}

impl LocalCredentialStore {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let user_env = default_home()
            .map(|home| read_env_file(&home.join(".config").join("aox").join(ENV_FILE)))
            .unwrap_or_default();
        Self {
            path: Some(path.into()),
            launch_env: None,
            project_env: RwLock::new(BTreeMap::new()),
            user_env,
        }
    }

    /// Builds a store with explicit layers. The launch map stands in for the
    /// process environment snapshot.
    #[must_use]
    pub fn with_layers(
        path: impl Into<PathBuf>,
        launch_env: BTreeMap<String, String>,
        project_env: BTreeMap<String, String>,
        user_env: BTreeMap<String, String>,
    ) -> Self {
        Self {
            path: Some(path.into()),
            launch_env: Some(launch_env),
            project_env: RwLock::new(project_env),
            user_env,
        }
    }

    /// Builds the process default without requiring a writable file.
    #[must_use]
    pub fn default_local() -> Self {
        let user_env = default_home()
            .map(|home| read_env_file(&home.join(".config").join("aox").join(ENV_FILE)))
            .unwrap_or_default();
        Self {
            path: default_path(),
            launch_env: None,
            project_env: RwLock::new(BTreeMap::new()),
            user_env,
        }
    }

    /// Loads `<workspace>/.env` into the project fallback layer. Callers must
    /// enforce workspace trust before calling this.
    pub fn load_project_env(&mut self, workspace: &Path) {
        let values = read_env_file(&workspace.join(ENV_FILE));
        *self
            .project_env
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = values;
    }

    /// Clears any previously loaded workspace `.env` layer.
    pub fn clear_project_env(&mut self) {
        self.project_env
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn environment(&self, name: &str) -> Option<String> {
        match &self.launch_env {
            Some(snapshot) => snapshot.get(name).cloned(),
            None => std::env::var(name).ok(),
        }
    }

    fn read_document(&self) -> Result<Document, CredentialError> {
        let Some(path) = &self.path else {
            return Ok(Document::default());
        };
        match std::fs::symlink_metadata(path) {
            Ok(metadata) => {
                #[cfg(unix)]
                if metadata.file_type().is_symlink() {
                    return Err(CredentialError::Corrupt(
                        "the credential store must not be a symlink".to_string(),
                    ));
                }
                let _ = metadata;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Document::default());
            }
            Err(error) => return Err(CredentialError::Io(error.to_string())),
        }
        check_permissions(path)?;
        let data = std::fs::read(path).map_err(|error| CredentialError::Io(error.to_string()))?;
        if data.len() <= STORE_MAGIC.len() || &data[..STORE_MAGIC.len()] != STORE_MAGIC {
            return Err(CredentialError::Corrupt(
                "the file is not an AOX credential store".to_string(),
            ));
        }
        let plain = platform::unprotect(&data[STORE_MAGIC.len()..])?;
        let document: Document = serde_json::from_slice(&plain).map_err(|_| {
            CredentialError::Corrupt("the credential document is not valid JSON".to_string())
        })?;
        document.validate()?;
        Ok(document)
    }

    fn write_document(&self, document: &Document) -> Result<(), CredentialError> {
        let Some(path) = &self.path else {
            return Err(CredentialError::Unsupported);
        };
        let plain =
            serde_json::to_vec(document).map_err(|error| CredentialError::Io(error.to_string()))?;
        let protected = platform::protect(&plain)?;
        let mut framed = Vec::with_capacity(STORE_MAGIC.len() + protected.len());
        framed.extend_from_slice(STORE_MAGIC);
        framed.extend_from_slice(&protected);
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .map_err(|error| CredentialError::Io(error.to_string()))?;
        }
        let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
        write_private(&temporary, &framed)?;
        if let Err(error) = std::fs::rename(&temporary, path) {
            let _ = std::fs::remove_file(&temporary);
            return Err(CredentialError::Io(error.to_string()));
        }
        Ok(())
    }

    fn with_document<T>(
        &self,
        action: impl FnOnce(&mut Document) -> Result<T, CredentialError>,
    ) -> Result<T, CredentialError> {
        let Some(path) = &self.path else {
            return Err(CredentialError::Unsupported);
        };
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .map_err(|error| CredentialError::Io(error.to_string()))?;
        }
        let lock_path = path.with_extension("lock");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(|error| CredentialError::Lock(error.to_string()))?;
        lock.lock_exclusive()
            .map_err(|error| CredentialError::Lock(error.to_string()))?;
        let mut document = self.read_document()?;
        let result = action(&mut document)?;
        document.validate()?;
        self.write_document(&document)?;
        let _ = FileExt::unlock(&lock);
        Ok(result)
    }
}

impl fmt::Debug for LocalCredentialStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let project_keys = self
            .project_env
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        formatter
            .debug_struct("LocalCredentialStore")
            .field("path", &self.path)
            .field("launch_env", &self.launch_env.as_ref().map(BTreeMap::len))
            .field("project_env", &project_keys)
            .field("user_env", &self.user_env.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl CredentialProvider for LocalCredentialStore {
    fn resolve(
        &self,
        reference: &CredentialRef,
    ) -> Result<Option<ResolvedCredential>, CredentialError> {
        let document = self.read_document()?;
        let name = reference.as_str();
        if let Some(value) = document.refs.get(name) {
            return Ok(Some(ResolvedCredential {
                value: SecretString::new(value.clone()),
                source: CredentialSource::Stored,
            }));
        }
        for (source, value) in [
            (
                CredentialSource::Env,
                self.environment(name).filter(|value| !value.is_empty()),
            ),
            (
                CredentialSource::ProjectEnv,
                self.project_env
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(name)
                    .filter(|value| !value.is_empty())
                    .cloned(),
            ),
            (
                CredentialSource::UserEnv,
                self.user_env
                    .get(name)
                    .filter(|value| !value.is_empty())
                    .cloned(),
            ),
        ] {
            if let Some(value) = value {
                return Ok(Some(ResolvedCredential {
                    value: SecretString::new(value),
                    source,
                }));
            }
        }
        Ok(None)
    }

    fn describe(&self, reference: &CredentialRef) -> Result<CredentialInfo, CredentialError> {
        let Some(resolved) = self.resolve(reference)? else {
            return Ok(CredentialInfo {
                writable: self.path.is_some(),
                ..CredentialInfo::default()
            });
        };
        Ok(CredentialInfo {
            configured: true,
            source: Some(resolved.source),
            writable: self.path.is_some(),
            masked: (resolved.source == CredentialSource::Stored)
                .then(|| crate::mask_secret(resolved.value.expose())),
        })
    }

    fn set(&self, reference: &CredentialRef, value: &str) -> Result<(), CredentialError> {
        validate_value(value)?;
        self.with_document(|document| {
            document
                .refs
                .insert(reference.as_str().to_string(), value.to_string());
            Ok(())
        })
    }

    fn unset(&self, reference: &CredentialRef) -> Result<(), CredentialError> {
        self.with_document(|document| {
            document.refs.remove(reference.as_str());
            Ok(())
        })
    }

    fn read_record(
        &self,
        key: &CredentialKey,
    ) -> Result<Option<CredentialRecord>, CredentialError> {
        Ok(self
            .read_document()?
            .records
            .get(key.to_string().as_str())
            .cloned())
    }

    fn describe_record(
        &self,
        key: &CredentialKey,
    ) -> Result<CredentialRecordInfo, CredentialError> {
        let document = self.read_document()?;
        Ok(match document.records.get(key.to_string().as_str()) {
            Some(record) => CredentialRecordInfo {
                configured: true,
                kind: Some(record.kind),
                writable: self.path.is_some(),
            },
            None => CredentialRecordInfo {
                writable: self.path.is_some(),
                ..CredentialRecordInfo::default()
            },
        })
    }

    fn list_records(&self) -> Result<Vec<CredentialRecordEntry>, CredentialError> {
        self.read_document()?
            .records
            .iter()
            .map(|(key, record)| {
                Ok(CredentialRecordEntry {
                    key: CredentialKey::parse(key)?,
                    kind: record.kind,
                })
            })
            .collect()
    }

    fn modify_record(
        &self,
        key: &CredentialKey,
        mutate: &mut RecordMutation<'_>,
    ) -> Result<Option<CredentialRecord>, CredentialError> {
        self.with_document(|document| {
            let current = document.records.get(key.to_string().as_str()).cloned();
            let next = mutate(current.as_ref())?;
            match next {
                Some(record) => {
                    record.validate()?;
                    document.records.insert(key.to_string(), record.clone());
                    Ok(Some(record))
                }
                None => Ok(current),
            }
        })
    }

    fn delete_record(&self, key: &CredentialKey) -> Result<(), CredentialError> {
        self.with_document(|document| {
            document.records.remove(key.to_string().as_str());
            Ok(())
        })
    }

    fn refresh_project_env(&self, workspace: Option<&Path>) {
        let values = workspace
            .map(|dir| read_env_file(&dir.join(ENV_FILE)))
            .unwrap_or_default();
        *self
            .project_env
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = values;
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Document {
    #[serde(default = "document_version")]
    version: u32,
    #[serde(default)]
    refs: BTreeMap<String, String>,
    #[serde(default)]
    records: BTreeMap<String, CredentialRecord>,
    /// Unknown top-level keys are kept on disk and ignored.
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

fn document_version() -> u32 {
    STORE_VERSION
}

impl Default for Document {
    fn default() -> Self {
        Self {
            version: STORE_VERSION,
            refs: BTreeMap::new(),
            records: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

impl Document {
    fn validate(&self) -> Result<(), CredentialError> {
        if self.version != STORE_VERSION {
            return Err(CredentialError::Corrupt(format!(
                "unsupported credential store version {}",
                self.version
            )));
        }
        for (name, value) in &self.refs {
            CredentialRef::new(name.clone())?;
            validate_value(value)?;
        }
        for (key, record) in &self.records {
            CredentialKey::parse(key)?;
            record.validate()?;
        }
        Ok(())
    }
}

fn write_private(path: &Path, data: &[u8]) -> Result<(), CredentialError> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|error| CredentialError::Io(error.to_string()))?;
    std::io::Write::write_all(&mut file, data)
        .map_err(|error| CredentialError::Io(error.to_string()))?;
    file.sync_all()
        .map_err(|error| CredentialError::Io(error.to_string()))?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| CredentialError::Io(error.to_string()))?;
    }
    Ok(())
}

#[cfg(unix)]
fn check_permissions(path: &Path) -> Result<(), CredentialError> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path)
        .map_err(|error| CredentialError::Io(error.to_string()))?
        .permissions()
        .mode();
    if mode & 0o077 != 0 {
        return Err(CredentialError::Corrupt(
            "the credential store must be readable only by its owner (chmod 600)".to_string(),
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_permissions(_path: &Path) -> Result<(), CredentialError> {
    Ok(())
}

fn read_env_file(path: &Path) -> BTreeMap<String, String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let mut values = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let name = name.trim();
        if CredentialRef::new(name.to_string()).is_err() {
            continue;
        }
        values.insert(name.to_string(), parse_env_value(value.trim()));
    }
    values
}

fn parse_env_value(value: &str) -> String {
    if let Some(inner) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        return unescape_double_quoted(inner);
    }
    if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        return inner.to_string();
    }
    let end = value
        .find(" #")
        .or_else(|| value.find("\t#"))
        .unwrap_or(value.len());
    value[..end].trim_end().to_string()
}

fn unescape_double_quoted(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        match characters.next() {
            Some('n') => output.push('\n'),
            Some('t') => output.push('\t'),
            Some('r') => output.push('\r'),
            Some(other) => output.push(other),
            None => output.push('\\'),
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(name: &str) -> CredentialRef {
        CredentialRef::new(name).unwrap()
    }

    fn store_with_layers(path: PathBuf) -> LocalCredentialStore {
        LocalCredentialStore::with_layers(
            path,
            BTreeMap::from([("LAYERED".to_string(), "from-env".to_string())]),
            BTreeMap::from([("PROJECT_ONLY".to_string(), "from-project".to_string())]),
            BTreeMap::from([("HOME_ONLY".to_string(), "from-home".to_string())]),
        )
    }

    #[test]
    fn stored_values_win_then_environment_then_dotenv_files() {
        let temp = tempfile::tempdir().unwrap();
        let store = store_with_layers(temp.path().join("credentials.bin"));
        let layered = reference("LAYERED");
        assert_eq!(
            store.resolve(&layered).unwrap().unwrap().value.expose(),
            "from-env"
        );
        store.set(&layered, "from-store").unwrap();
        assert_eq!(
            store.resolve(&layered).unwrap().unwrap().source,
            CredentialSource::Stored
        );
        assert_eq!(
            store.resolve(&layered).unwrap().unwrap().value.expose(),
            "from-store"
        );
        store.unset(&layered).unwrap();
        assert_eq!(
            store.resolve(&layered).unwrap().unwrap().value.expose(),
            "from-env"
        );
        assert_eq!(
            store
                .resolve(&reference("PROJECT_ONLY"))
                .unwrap()
                .unwrap()
                .source,
            CredentialSource::ProjectEnv
        );
        assert_eq!(
            store
                .resolve(&reference("HOME_ONLY"))
                .unwrap()
                .unwrap()
                .source,
            CredentialSource::UserEnv
        );
        assert!(store.resolve(&reference("MISSING")).unwrap().is_none());
    }

    #[test]
    fn empty_fallback_values_are_absent() {
        let temp = tempfile::tempdir().unwrap();
        let store = LocalCredentialStore::with_layers(
            temp.path().join("credentials.bin"),
            BTreeMap::from([("EMPTY".to_string(), String::new())]),
            BTreeMap::new(),
            BTreeMap::new(),
        );
        assert!(store.resolve(&reference("EMPTY")).unwrap().is_none());
        assert!(!store.describe(&reference("EMPTY")).unwrap().configured);
    }

    #[test]
    fn the_store_persists_values_encrypted_and_reads_them_back() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("credentials.bin");
        let store = store_with_layers(path.clone());
        let reference = reference("SECRET");
        store.set(&reference, "sk-live-value-1234567890").unwrap();
        drop(store);
        let reopened = store_with_layers(path.clone());
        let resolved = reopened.resolve(&reference).unwrap().unwrap();
        assert_eq!(resolved.value.expose(), "sk-live-value-1234567890");
        let raw = std::fs::read(&path).unwrap();
        if cfg!(windows) {
            assert!(!raw
                .windows(b"sk-live-value".len())
                .any(|window| window == b"sk-live-value"));
        }
        assert!(raw.starts_with(STORE_MAGIC));
    }

    #[test]
    fn a_corrupt_store_fails_closed_without_overwriting_it() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("credentials.bin");
        std::fs::write(&path, b"not a credential store").unwrap();
        let store = store_with_layers(path.clone());
        assert!(matches!(
            store.resolve(&reference("SECRET")),
            Err(CredentialError::Corrupt(_))
        ));
        assert!(matches!(
            store.set(&reference("SECRET"), "new"),
            Err(CredentialError::Corrupt(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"not a credential store");
    }

    #[test]
    fn descriptions_expose_only_a_masked_preview() {
        let temp = tempfile::tempdir().unwrap();
        let store = store_with_layers(temp.path().join("credentials.bin"));
        let secret = reference("SECRET");
        store.set(&secret, "sk-abcdefghijklmnopqrstuvwxyz").unwrap();
        let info = store.describe(&secret).unwrap();
        assert!(info.configured);
        assert!(info.writable);
        assert_eq!(info.source, Some(CredentialSource::Stored));
        assert_eq!(info.masked.as_deref(), Some("sk-abcde...wxyz"));
        assert_eq!(store.describe(&reference("LAYERED")).unwrap().masked, None);
        assert!(store.describe(&reference("MISSING")).unwrap().writable);
    }

    #[test]
    fn records_round_trip_and_are_listed_without_values() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("credentials.bin");
        let key = CredentialKey::parse("mcp-oauth/server").unwrap();
        let record = CredentialRecord::grant(serde_json::json!({
            "access_token": "access-secret",
            "refresh_token": "refresh-secret"
        }));
        {
            let store = store_with_layers(path.clone());
            store
                .modify_record(&key, &mut |_| Ok(Some(record.clone())))
                .unwrap();
            let saved = store.read_record(&key).unwrap().unwrap();
            assert_eq!(saved, record);
            let listed = store.list_records().unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].key, key);
            assert_eq!(listed[0].kind, crate::RecordKind::Grant);
            assert!(!format!("{listed:?}").contains("secret"));
        }
        let reopened = store_with_layers(path);
        assert_eq!(reopened.read_record(&key).unwrap(), Some(record));
        reopened.delete_record(&key).unwrap();
        assert!(reopened.read_record(&key).unwrap().is_none());
    }

    #[test]
    fn environment_files_parse_quotes_comments_and_exports() {
        let value = parse_env_value("plain");
        assert_eq!(value, "plain");
        assert_eq!(parse_env_value("\"a b\\n\""), "a b\n");
        assert_eq!(parse_env_value("'a b'"), "a b");
        assert_eq!(parse_env_value("plain # comment"), "plain");
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(".env");
        std::fs::write(
            &path,
            "# comment\nexport TOKEN=one\nQUOTED=\"two words\"\nEMPTY=\n",
        )
        .unwrap();
        let values = read_env_file(&path);
        assert_eq!(values.get("TOKEN").map(String::as_str), Some("one"));
        assert_eq!(values.get("QUOTED").map(String::as_str), Some("two words"));
        assert_eq!(values.get("EMPTY").map(String::as_str), Some(""));
    }

    #[test]
    fn an_invalid_stored_record_is_rejected_without_writing() {
        let temp = tempfile::tempdir().unwrap();
        let store = store_with_layers(temp.path().join("credentials.bin"));
        let key = CredentialKey::parse("owner/id").unwrap();
        assert!(store
            .modify_record(&key, &mut |_| {
                Ok(Some(CredentialRecord {
                    kind: crate::RecordKind::Grant,
                    payload: None,
                    env: BTreeMap::new(),
                }))
            })
            .is_err());
        assert!(store.read_record(&key).unwrap().is_none());
    }

    #[test]
    fn new_and_default_local_do_not_load_untrusted_project_dotenv() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("repo");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(
            workspace.join(".env"),
            "AOX_TEST_UNTRUSTED_ENV=secret-from-repo\n",
        )
        .unwrap();

        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(&workspace).unwrap();
        let mut store = LocalCredentialStore::new(temp.path().join("credentials.bin"));
        let default_store = LocalCredentialStore::default_local();
        std::env::set_current_dir(previous).unwrap();

        let key = reference("AOX_TEST_UNTRUSTED_ENV");
        assert!(store.resolve(&key).unwrap().is_none());
        assert!(default_store.resolve(&key).unwrap().is_none());

        store.load_project_env(&workspace);
        let resolved = store.resolve(&key).unwrap().unwrap();
        assert_eq!(resolved.source, CredentialSource::ProjectEnv);
        assert_eq!(resolved.value.expose(), "secret-from-repo");

        store.clear_project_env();
        assert!(store.resolve(&key).unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn unix_checks_permissions_before_reading_corrupt_or_valid_file() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("credentials.bin");
        // Write non-AOXCRED1 bytes and wide permissions; permission check must run first.
        std::fs::write(&path, b"not-aox-magic").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let store = LocalCredentialStore::new(&path);
        let err = store.resolve(&reference("SECRET")).unwrap_err();
        assert!(
            matches!(&err, CredentialError::Corrupt(msg) if msg.contains("chmod 600")),
            "expected chmod 600 error before magic check, got: {err:?}"
        );
    }
}
