// SPDX-License-Identifier: GPL-3.0-or-later
//! Local side of the workspace: which names may enter the bucket, which local
//! path a bucket entry maps to, and the checkout record that ties a checked-out
//! file to the version it started from.
//!
//! Rule: a path on this computer is computed once, at checkout, and stored in
//! the checkout record. Check-in, discard and the "modified" check use only
//! that stored path. A name or id from the manifest is never joined into a
//! path again, so a teammate who edits the manifest cannot point the app at
//! another file.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Longest file name the app writes locally, in bytes. Leaves room for a
/// " (999)" suffix and the 255-byte limit of common file systems.
const MAX_LOCAL_NAME_BYTES: usize = 200;

/// Upper limit for names that enter the bucket, in bytes.
pub const MAX_UPLOAD_NAME_BYTES: usize = 255;

/// Device names Windows refuses as file names, with any extension. Microsoft
/// also reserves COM and LPT with the superscript digits 1 to 3.
const WINDOWS_RESERVED: &[&str] = &[
    "CON",
    "PRN",
    "AUX",
    "NUL",
    "COM0",
    "COM1",
    "COM2",
    "COM3",
    "COM4",
    "COM5",
    "COM6",
    "COM7",
    "COM8",
    "COM9",
    "LPT0",
    "LPT1",
    "LPT2",
    "LPT3",
    "LPT4",
    "LPT5",
    "LPT6",
    "LPT7",
    "LPT8",
    "LPT9",
    "COM\u{b9}",
    "COM\u{b2}",
    "COM\u{b3}",
    "LPT\u{b9}",
    "LPT\u{b2}",
    "LPT\u{b3}",
];

/// Characters no file name may contain on any supported system.
fn always_forbidden(c: char) -> bool {
    c == '/' || c == '\\' || c == '\0' || c.is_control()
}

/// Characters Windows refuses in file names.
fn windows_forbidden(c: char) -> bool {
    matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end();
    WINDOWS_RESERVED
        .iter()
        .any(|r| r.eq_ignore_ascii_case(stem))
}

/// Check a name before it enters the bucket. The rules are the strictest of
/// macOS, Windows and Linux, so every teammate can check the file out.
pub fn validate_upload_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("The file name is empty.".to_string());
    }
    if name.len() > MAX_UPLOAD_NAME_BYTES {
        return Err(format!(
            "The file name is too long (max {} bytes).",
            MAX_UPLOAD_NAME_BYTES
        ));
    }
    if name
        .chars()
        .any(|c| always_forbidden(c) || windows_forbidden(c))
    {
        return Err(
            "The file name contains a character that Windows or macOS does not allow (\\ / : * ? \" < > |)."
                .to_string(),
        );
    }
    if name == "." || name == ".." {
        return Err("The file name is not valid.".to_string());
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err("The file name must not end with a dot or a space.".to_string());
    }
    if is_windows_reserved(name) {
        return Err(format!(
            "'{}' is a reserved name on Windows. Rename the file first.",
            name
        ));
    }
    Ok(())
}

/// Map any bucket name (file or folder) to a safe single path component on
/// this system. Names already in a bucket are never rejected here, because
/// there is no rename command: a name that is unsafe locally gets a safe
/// variant instead.
pub fn local_name(name: &str) -> String {
    let windows = cfg!(windows);
    let mut out: String = name
        .chars()
        .map(|c| {
            if always_forbidden(c) || (windows && windows_forbidden(c)) {
                '_'
            } else {
                c
            }
        })
        .collect();
    if windows {
        out = out.trim_end_matches(['.', ' ']).to_string();
    }
    if out.trim().is_empty() {
        out = "file".to_string();
    }
    if out == "." || out == ".." {
        out = out.replace('.', "_");
    }
    if windows && is_windows_reserved(&out) {
        out.insert(0, '_');
    }
    // Names starting with '.' are the app's own (`.checksums`, `.readonly`,
    // temp files). A bucket name never maps onto one.
    if out.starts_with('.') {
        out.insert(0, '_');
    }
    truncate_keep_extension(&out, MAX_LOCAL_NAME_BYTES)
}

/// True when `path` is a checkout location inside `ws`: `ws/<name>` or
/// `ws/<folder>/<name>`, plain components only, not under one of the app's
/// own dot folders, and not a symlink. Every path read from a checkout
/// record passes this check before the app reads or deletes it.
pub fn is_checkout_path(ws: &Path, path: &Path) -> bool {
    use std::path::Component;
    let Ok(rest) = path.strip_prefix(ws) else {
        return false;
    };
    let mut depth = 0;
    for c in rest.components() {
        match c {
            Component::Normal(part) => {
                if depth == 0 && part.to_string_lossy().starts_with('.') {
                    return false;
                }
                depth += 1;
            }
            _ => return false,
        }
    }
    if !(1..=2).contains(&depth) {
        return false;
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) => !meta.file_type().is_symlink(),
        Err(_) => true, // not there (yet): nothing to follow
    }
}

/// Shorten a name to at most `max` bytes on a char boundary, keeping a short
/// extension.
fn truncate_keep_extension(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 16 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let mut cut = max.saturating_sub(ext.len());
    while cut > 0 && !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{}", &stem[..cut.min(stem.len())], ext)
}

/// File ids are hex (content-addressed and random ids) with dashes allowed
/// for older UUID forms. Anything else could act as a path or key fragment.
pub fn check_file_id(id: &str) -> Result<(), String> {
    let ok = (8..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    if ok {
        Ok(())
    } else {
        Err("The workspace holds an entry with an invalid id; it is skipped.".to_string())
    }
}

/// `dir/name`, or `dir/name (2).ext`, `dir/name (3).ext`, … — the first path
/// that does not exist. Never returns a path that exists, so a checkout or a
/// backup cannot overwrite a file it did not create.
pub fn pick_free_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() && first.symlink_metadata().is_err() {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 2..1000 {
        let candidate = dir.join(format!("{} ({}){}", stem, n, ext));
        if candidate.symlink_metadata().is_err() {
            return candidate;
        }
    }
    dir.join(format!(
        "{} ({}){}",
        stem,
        uuid::Uuid::new_v4().simple(),
        ext
    ))
}

/// The workspace folder a user typed: a leading `~` is the home folder, and
/// the result must be absolute. A relative path would resolve against the
/// app's current folder (`/` for an app started from Finder), and checkouts,
/// checkout records and the rollback mark would land in the wrong place.
pub fn resolve_workspace_dir(text: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    let text = text.trim();
    let home_or_err = || {
        home.map(Path::to_path_buf)
            .ok_or_else(|| "Kerveros cannot find your home folder.".to_string())
    };
    let path = if text == "~" {
        home_or_err()?
    } else if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        home_or_err()?.join(rest)
    } else {
        PathBuf::from(text)
    };
    if !path.is_absolute() {
        return Err(
            "The workspace folder must be a full path. Use Browse to choose one.".to_string(),
        );
    }
    Ok(path)
}

/// A path the app may show in the file manager (`reveal_file`): an existing
/// file inside the workspace. The UI reveals only checkouts and read-only
/// copies (`.readonly/`), which are both there. Links are followed before
/// the check, so a link cannot point the file manager elsewhere.
pub fn check_reveal_path(ws: &Path, path: &Path) -> Result<PathBuf, String> {
    let refuse = || "Kerveros shows only files in its workspace folder.".to_string();
    if !path.is_absolute() {
        return Err(refuse());
    }
    let ws = std::fs::canonicalize(ws).map_err(|_| refuse())?;
    let real = std::fs::canonicalize(path).map_err(|_| refuse())?;
    if real == ws || !real.starts_with(&ws) || !real.is_file() {
        return Err(refuse());
    }
    Ok(real)
}

/// Make an existing folder of the app private to the user (0700 on Unix).
/// Versions up to 1.2.0 created `~/.kerveros` with the default 0755, and it
/// is also the workspace of configs from then.
pub fn make_dir_private(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// The local folder for a bucket folder inside `ws`. When a file already
/// takes that name (a root file "Reports" next to a folder "Reports", or
/// "reports" on a case-insensitive disk), the folder goes to
/// "Reports (folder)", then "Reports (folder 2)" and so on: the first
/// candidate that is a folder or free. The same state always gives the same
/// answer, so every file of the folder lands in one place.
pub fn folder_dir(ws: &Path, folder: &str) -> PathBuf {
    let name = local_name(folder);
    let usable = |p: &Path| p.is_dir() || std::fs::symlink_metadata(p).is_err();
    let first = ws.join(&name);
    if usable(&first) {
        return first;
    }
    (1..)
        .map(|n| {
            let tag = if n == 1 {
                " (folder)".to_string()
            } else {
                format!(" (folder {n})")
            };
            ws.join(format!("{name}{tag}"))
        })
        .find(|p| usable(p))
        .expect("an unbounded range always finds a free name")
}

/// Create `dir` (and missing parents). Folders the app creates are private
/// to the user (0700 on Unix); an existing folder keeps its permissions.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut cur = Some(dir);
    while let Some(p) = cur {
        if p.exists() {
            break;
        }
        missing.push(p.to_path_buf());
        cur = p.parent();
    }
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in missing {
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700));
        }
    }
    #[cfg(not(unix))]
    let _ = missing;
    Ok(())
}

/// Atomic write: a short temp name in the same folder, fsync, then rename.
/// The file is created private (0600 on Unix) before any data is written.
/// The temp name is short on purpose: a long target name plus a long suffix
/// exceeded the 255-byte name limit.
pub async fn atomic_write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let parent = path.parent().unwrap_or(Path::new("."));
    let tmp = parent.join(format!(".kv-{}.tmp", uuid::Uuid::new_v4().simple()));
    let result = async {
        let mut opts = tokio::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let mut f = opts.open(&tmp).await?;
        f.write_all(data).await?;
        f.sync_all().await?;
        drop(f);
        tokio::fs::rename(&tmp, path).await
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    result
}

/// Read a local file, refusing anything larger than `max` before it is read
/// into memory. The running count guards a file that grows during the read.
pub async fn read_capped(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(path).await?;
    let meta = file.metadata().await?;
    if meta.is_dir() {
        return Err(std::io::Error::other(format!(
            "'{}' is a folder, not a file",
            path.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default()
        )));
    }
    let len = meta.len();
    if len > max {
        return Err(too_large(max));
    }
    let mut out = Vec::with_capacity(len as usize);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        if out.len() as u64 + n as u64 > max {
            return Err(too_large(max));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

/// Marker error inside the `io::Error` that `read_capped` returns for a file
/// over the limit.
#[derive(Debug)]
pub struct TooLarge(pub u64);

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "File exceeds maximum size of {} MB",
            self.0 / (1024 * 1024)
        )
    }
}

impl std::error::Error for TooLarge {}

fn too_large(max: u64) -> std::io::Error {
    std::io::Error::other(TooLarge(max))
}

pub fn is_too_large(e: &std::io::Error) -> bool {
    e.get_ref().is_some_and(|inner| inner.is::<TooLarge>())
}

/// What this computer knows about one checked-out file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CheckoutRecord {
    pub file_id: String,
    /// The exact local file the app wrote at checkout.
    pub local_path: PathBuf,
    /// Checksum of the version the local copy started from.
    pub base_checksum: String,
    #[serde(default)]
    pub base_version: u32,
    /// Comes from a 1.x `.sha256` record, whose path was rebuilt from the
    /// manifest name (pinned at connect, see `SyncEngine::pin_legacy_records`).
    /// That name may have changed before the pin, so a changed file at this
    /// path is never deleted (Discard keeps it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy: bool,
}

/// The highest manifest revision this computer has seen per workspace key
/// (F1): `<state_dir>/.manifest-revision.json`, a map from a key id
/// (derived from the master key, so a recreated workspace starts over) to the
/// revision.
pub struct RevisionMarks {
    path: PathBuf,
}

impl RevisionMarks {
    /// `state_dir` is `SyncConfig::state_dir` (`~/.kerveros`). That is also
    /// the workspace of a 1.2.0 config, so the name starts with '.': no
    /// checkout or 1.x record ever maps onto it (`local_name`,
    /// `is_checkout_path`).
    pub fn new(state_dir: &Path) -> Self {
        Self {
            path: state_dir.join(".manifest-revision.json"),
        }
    }

    async fn read(&self) -> std::collections::BTreeMap<String, u64> {
        match tokio::fs::read(&self.path).await {
            // Written only with atomic_write, so a parse error means outside
            // damage: say so, then trust what the bucket shows next.
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                eprintln!(
                    "[kerveros] {} is damaged ({e}); rollback checks start over",
                    self.path.display()
                );
                Default::default()
            }),
            Err(_) => Default::default(),
        }
    }

    async fn write(&self, marks: &std::collections::BTreeMap<String, u64>) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            create_private_dir(dir)?;
        }
        let json = serde_json::to_vec_pretty(marks).map_err(std::io::Error::other)?;
        atomic_write(&self.path, &json).await
    }

    pub async fn get(&self, key: &str) -> u64 {
        self.read().await.get(key).copied().unwrap_or(0)
    }

    /// Raise the mark to `revision`; a lower value leaves it as it is.
    pub async fn raise(&self, key: &str, revision: u64) -> std::io::Result<()> {
        let mut marks = self.read().await;
        if marks.get(key).copied().unwrap_or(0) >= revision {
            return Ok(());
        }
        marks.insert(key.to_string(), revision);
        self.write(&marks).await
    }
}

/// Checkout records live in `<workspace>/.checksums/`. Version 2.0 writes
/// `<id>.json`; earlier versions wrote only the checksum to `<id>.sha256` and
/// kept the file at `<workspace>/<name>`.
pub struct RecordStore {
    dir: PathBuf,
}

impl RecordStore {
    pub fn new(workspace: &Path) -> Self {
        Self {
            dir: workspace.join(".checksums"),
        }
    }

    fn json_path(&self, file_id: &str) -> PathBuf {
        self.dir.join(format!("{}.json", file_id))
    }

    fn legacy_path(&self, file_id: &str) -> PathBuf {
        self.dir.join(format!("{}.sha256", file_id))
    }

    /// Load the record for `file_id`. A legacy record needs the current
    /// manifest name to rebuild the old flat path; it is used only when that
    /// name was a plain single component, as the old version required.
    pub async fn load(
        &self,
        file_id: &str,
        legacy_name: Option<&str>,
        workspace: &Path,
    ) -> Option<CheckoutRecord> {
        check_file_id(file_id).ok()?;
        if let Ok(text) = tokio::fs::read_to_string(self.json_path(file_id)).await {
            if let Ok(rec) = serde_json::from_str::<CheckoutRecord>(&text) {
                if rec.file_id == file_id && is_checkout_path(workspace, &rec.local_path) {
                    return Some(rec);
                }
            }
            return None;
        }
        let checksum = tokio::fs::read_to_string(self.legacy_path(file_id))
            .await
            .ok()?;
        let name = legacy_name?;
        // 1.x checked files out to `<workspace>/<name>`, and its default
        // workspace also held `config.json`. A name a teammate changed later
        // must never point at the app's own files.
        let plain = !name.is_empty()
            && !name.starts_with('.')
            && !name.eq_ignore_ascii_case("config.json")
            && !name.chars().any(always_forbidden)
            && !(cfg!(windows) && (name.contains(':') || is_windows_reserved(name)));
        let local_path = workspace.join(name);
        if !plain || !is_checkout_path(workspace, &local_path) {
            return None;
        }
        let rec = CheckoutRecord {
            file_id: file_id.to_string(),
            local_path,
            base_checksum: checksum.trim().to_string(),
            base_version: 0,
            legacy: true,
        };
        // Pin the path on first use, so a later rename in the manifest cannot
        // move this record to another local file.
        let _ = self.save(&rec).await;
        Some(rec)
    }

    pub async fn save(&self, rec: &CheckoutRecord) -> std::io::Result<()> {
        create_private_dir(&self.dir)?;
        let json = serde_json::to_vec_pretty(rec).map_err(std::io::Error::other)?;
        atomic_write(&self.json_path(&rec.file_id), &json).await?;
        let _ = tokio::fs::remove_file(self.legacy_path(&rec.file_id)).await;
        Ok(())
    }

    pub async fn remove(&self, file_id: &str) {
        if check_file_id(file_id).is_err() {
            return;
        }
        let _ = tokio::fs::remove_file(self.json_path(file_id)).await;
        let _ = tokio::fs::remove_file(self.legacy_path(file_id)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // POSIX paths: "/home/maria" is not absolute on Windows.
    #[cfg(unix)]
    #[test]
    fn s6_a_typed_workspace_folder_is_absolute() {
        let home = Path::new("/home/maria");
        let ok = |t: &str| resolve_workspace_dir(t, Some(home)).unwrap();
        assert_eq!(ok("~"), PathBuf::from("/home/maria"));
        assert_eq!(
            ok(" ~/Kerveros-clinic "),
            PathBuf::from("/home/maria/Kerveros-clinic")
        );
        assert_eq!(
            ok("/Volumes/USB/vault"),
            PathBuf::from("/Volumes/USB/vault")
        );
        for bad in ["Kerveros", "./x", "~maria/x", "../x"] {
            assert!(resolve_workspace_dir(bad, Some(home)).is_err(), "{bad}");
        }
        assert!(resolve_workspace_dir("~/x", None).is_err());
    }

    #[test]
    fn s7_only_existing_files_in_the_workspace_are_revealed() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("Kerveros");
        std::fs::create_dir_all(ws.join(".readonly").join("0123456789ab")).unwrap();
        let checkout = ws.join("doc.txt");
        let copy = ws.join(".readonly").join("0123456789ab").join("copy.pdf");
        let outside = root.path().join("outside.txt");
        for f in [&checkout, &copy, &outside] {
            std::fs::write(f, b"x").unwrap();
        }
        assert!(check_reveal_path(&ws, &checkout).is_ok());
        assert!(check_reveal_path(&ws, &copy).is_ok());
        for bad in [
            outside.clone(),
            ws.join("..").join("outside.txt"),
            ws.join("missing.txt"),
            ws.clone(),
            PathBuf::from("https://evil.example/x/y"),
            PathBuf::from("doc.txt"),
        ] {
            assert!(check_reveal_path(&ws, &bad).is_err(), "{}", bad.display());
        }
        #[cfg(unix)]
        {
            let link = ws.join("link.txt");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(
                check_reveal_path(&ws, &link).is_err(),
                "a link out of the workspace"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn s4_the_app_folder_becomes_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(".kerveros");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        make_dir_private(&dir).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn checkout_paths_stay_inside_the_workspace() {
        let ws = Path::new("/w/Kerveros");
        assert!(is_checkout_path(ws, &ws.join("doc.txt")));
        assert!(is_checkout_path(ws, &ws.join("Clinic").join("doc.txt")));
        for bad in [
            PathBuf::from("/w/other/doc.txt"),
            ws.join("..").join("x"),
            ws.join("a").join("..").join("..").join("x"),
            ws.join(".checksums").join("abc.json"),
            ws.join(".readonly").join("id").join("x"),
            ws.join("a").join("b").join("c"),
            ws.to_path_buf(),
        ] {
            assert!(!is_checkout_path(ws, &bad), "{}", bad.display());
        }
    }

    #[test]
    fn upload_names_follow_the_strictest_system() {
        assert!(validate_upload_name("report.pdf").is_ok());
        assert!(validate_upload_name("..notes.txt").is_ok());
        assert!(validate_upload_name("Σεπτέμβριος.docx").is_ok());
        for bad in [
            "", " ", ".", "..", "a/b", "a\\b", "a:b", "x?.txt", "end.", "end ", "CON", "con.txt",
            "LPT1.doc",
        ] {
            assert!(
                validate_upload_name(bad).is_err(),
                "{bad:?} must be refused"
            );
        }
        assert!(validate_upload_name(&"a".repeat(256)).is_err());
    }

    #[test]
    fn local_names_are_single_safe_components() {
        assert_eq!(local_name("../id_ed25519"), "_.._id_ed25519");
        assert_eq!(local_name("/etc/passwd"), "_etc_passwd");
        assert_eq!(local_name(".."), "__");
        assert_eq!(local_name(""), "file");
        assert_eq!(local_name("..notes.txt"), "_..notes.txt");
        assert_eq!(local_name(".checksums"), "_.checksums");
        assert_eq!(local_name(".env"), "_.env");
        let long = format!("{}.pdf", "λ".repeat(200));
        let short = local_name(&long);
        assert!(short.len() <= MAX_LOCAL_NAME_BYTES);
        assert!(short.ends_with(".pdf"));
    }

    #[test]
    fn file_ids_must_be_hex() {
        assert!(check_file_id("0123456789ab").is_ok());
        assert!(check_file_id("550e8400-e29b-41d4-a716-446655440000").is_ok());
        for bad in ["../../outside", "abc", "0123456789ab/..", "C:x1234567", ""] {
            assert!(check_file_id(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn free_path_never_returns_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"x").unwrap();
        std::fs::write(dir.path().join("a (2).txt"), b"x").unwrap();
        assert_eq!(
            pick_free_path(dir.path(), "a.txt"),
            dir.path().join("a (3).txt")
        );
        assert_eq!(pick_free_path(dir.path(), "b"), dir.path().join("b"));
    }

    #[tokio::test]
    async fn atomic_write_handles_a_name_at_the_length_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n".repeat(250));
        atomic_write(&path, b"data").await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"data");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[tokio::test]
    async fn legacy_record_maps_to_the_old_flat_path_only_for_plain_names() {
        let ws = tempfile::tempdir().unwrap();
        let store = RecordStore::new(ws.path());
        create_private_dir(&ws.path().join(".checksums")).unwrap();
        std::fs::write(ws.path().join(".checksums/0123456789ab.sha256"), "abc").unwrap();
        let rec = store
            .load("0123456789ab", Some("doc.txt"), ws.path())
            .await
            .unwrap();
        assert_eq!(rec.local_path, ws.path().join("doc.txt"));
        assert_eq!(rec.base_checksum, "abc");
        // The first load pins the path: a later name no longer moves it.
        let again = store
            .load("0123456789ab", Some("notes.txt"), ws.path())
            .await
            .unwrap();
        assert_eq!(again.local_path, ws.path().join("doc.txt"));
        assert!(again.legacy);
        assert!(!ws.path().join(".checksums/0123456789ab.sha256").exists());

        std::fs::write(ws.path().join(".checksums/0123456789ac.sha256"), "abc").unwrap();
        for bad in ["../x", ".hidden", "config.json", "a/b"] {
            assert!(store
                .load("0123456789ac", Some(bad), ws.path())
                .await
                .is_none());
        }
    }

    // A 1.2.0 config's workspace is `~/.kerveros`, which is also the state
    // folder: the marks file must never be a checkout location, or a bucket
    // file (or a 1.x record) of the same name would be overwritten by it.
    #[tokio::test]
    async fn revision_marks_never_share_a_path_with_a_checkout() {
        let ws = tempfile::tempdir().unwrap();
        let marks = RevisionMarks::new(ws.path());
        assert!(!is_checkout_path(ws.path(), &marks.path));
        let name = marks.path.file_name().unwrap().to_string_lossy();
        assert_ne!(ws.path().join(local_name(&name)), marks.path);
        let store = RecordStore::new(ws.path());
        std::fs::create_dir_all(ws.path().join(".checksums")).unwrap();
        std::fs::write(ws.path().join(".checksums/0123456789ad.sha256"), "abc").unwrap();
        assert!(store
            .load("0123456789ad", Some(&name), ws.path())
            .await
            .is_none());
    }
}
