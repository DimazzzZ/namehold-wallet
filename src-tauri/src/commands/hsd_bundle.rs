//! Getting and keeping the hsd bundle (spec 2026-12-08 bundled hsd, R5 to
//! R7, R10, R11).
//!
//! The only archive ever downloaded is the one [`hsd_bundle_pin`] names for
//! this system, and only after the user confirmed it in the secure window.
//! The file is streamed to a temporary file, cut off past the pinned size,
//! and compared with the pinned size and SHA-256 before one byte of it is
//! unpacked. Unpacking refuses any entry that is not a plain file or folder
//! inside the target, checks every file against the bundle's `manifest.json`
//! and only then renames the folder into place and records the manifest's
//! hash beside it. A folder without that record is not an installed bundle,
//! and an installed bundle is checked again before every start.
//!
//! Layout under the app's folder (`~/.namehold/hsd/`):
//!
//! ```text
//! <id>/              an installed bundle (node, node_modules, manifest.json)
//! <id>.verified      SHA-256 of <id>/manifest.json, written last
//! .download-*        an archive being downloaded
//! .unpack-*          a bundle being unpacked
//! ```

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Runtime};

use crate::error::AppError;

pub(crate) use crate::commands::hsd_bundle_pin::{pinned_bundle, PinnedArchive, BUNDLE_ID};

/// Bundle ids of earlier app versions that this version still runs when one
/// of them is installed and the current one is not (R11). Settings offer an
/// update over them; an installed id named neither here nor as
/// [`BUNDLE_ID`] is never run.
pub(crate) const ACCEPTED_EARLIER: &[&str] = &[];

/// The hosts a download may be redirected to: GitHub serves release assets
/// from its own storage hosts.
pub(crate) const DOWNLOAD_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// The event the download's progress is sent on (R7).
pub(crate) const PROGRESS_EVENT: &str = "hsd-bundle-progress";

/// What a failed check of the downloaded archive says (R6).
pub(crate) const NOT_THE_EXPECTED_FILE: &str =
    "the downloaded file is not the one this version of Namehold expects";

/// What a failed check of an installed bundle says (R10).
pub(crate) const CHANGED_ON_DISK: &str =
    "the downloaded hsd has changed on disk; download it again in Settings › Node";

/// The ids this version runs, the current one first.
pub(crate) fn accepted_ids() -> impl Iterator<Item = &'static str> {
    std::iter::once(BUNDLE_ID).chain(ACCEPTED_EARLIER.iter().copied())
}

/// The folder bundles live in: `~/.namehold/hsd`, beside the wallet database.
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn bundles_dir() -> Option<PathBuf> {
    let home = std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var("USERPROFILE").ok())?;
    Some(Path::new(&home).join(".namehold").join("hsd"))
}

fn record_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.verified"))
}

/// The installed bundle under `dir` this version runs: the first accepted id
/// whose folder has its manifest and its record (R6, R11). Nothing is
/// hashed here; [`verify_installed`] does that before a start.
pub(crate) fn installed_bundle_in(dir: &Path) -> Option<(&'static str, PathBuf)> {
    accepted_ids().find_map(|id| {
        let root = dir.join(id);
        (root.join("manifest.json").is_file() && record_path(dir, id).is_file())
            .then_some((id, root))
    })
}

/// [`installed_bundle_in`] the app's own bundles folder.
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn installed_bundle() -> Option<(&'static str, PathBuf)> {
    installed_bundle_in(&bundles_dir()?)
}

/// What the screens are told about the bundle installed under `dir`
/// (`node_status`'s `installed_bundle`, R11, R14): its id, and whether it is
/// the one this version pins. An earlier accepted id gets **Update hsd**.
pub(crate) fn installed_bundle_status(dir: &Path) -> Option<serde_json::Value> {
    installed_bundle_in(dir)
        .map(|(id, _)| serde_json::json!({ "id": id, "current": id == BUNDLE_ID }))
}

/// What Remove says when a file of the bundle cannot be deleted because a
/// program still uses it: on Windows a running `node.exe` cannot be deleted
/// ("Access is denied"), as when an hsd was started from the download outside
/// Namehold.
pub(crate) const REMOVE_IN_USE: &str =
    "a program still uses the downloaded hsd (an hsd started from it outside Namehold?); close it and try again";

/// Why `path` could not be deleted: [`REMOVE_IN_USE`] when the system
/// refused it (a program uses it), the error itself otherwise.
fn in_use_or(e: &std::io::Error, path: &Path) -> String {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        format!("{REMOVE_IN_USE} ({}: {e})", path.display())
    } else {
        format!("cannot remove {}: {e}", path.display())
    }
}

/// What Remove says while the node may be running the bundle (R14).
pub(crate) const REMOVE_WHILE_RUNNING: &str =
    "stop the node first: a node Namehold started may be running the downloaded hsd";

/// R14: remove every bundle installed under `dir`, and anything a download
/// or an unpack left there. The records go first, so a folder that is only
/// half removed is never an installed bundle. Refused while `node_running`.
/// Only `dir` is touched: the chain data lives in the node's data directory.
pub(crate) fn remove_installed(dir: &Path, node_running: bool) -> Result<(), AppError> {
    if node_running {
        return Err(AppError::Other(REMOVE_WHILE_RUNNING.to_string()));
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries.flatten().collect::<Vec<_>>(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(AppError::Other(format!(
                "cannot read {}: {e}",
                dir.display()
            )))
        }
    };
    let (records, rest): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .partition(|e| e.path().extension().is_some_and(|x| x == "verified"));
    for entry in records.into_iter().chain(rest) {
        let path = entry.path();
        let removed = if entry.file_type().is_ok_and(|t| t.is_dir()) {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        removed.map_err(|e| AppError::Other(in_use_or(&e, &path)))?;
    }
    Ok(())
}

// --- Checking files ----------------------------------------------------------

fn sha256_of(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[derive(Deserialize)]
struct Manifest {
    bundle: String,
    files: BTreeMap<String, ManifestFile>,
}

#[derive(Deserialize)]
struct ManifestFile {
    size: u64,
    sha256: String,
}

/// Every regular file under `root` but `manifest.json`, by its path with `/`
/// separators. A link or any other kind of entry is refused.
fn files_under(root: &Path) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel_path = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let kind = std::fs::symlink_metadata(entry.path())
                .map_err(|e| format!("{rel_path}: {e}"))?
                .file_type();
            if kind.is_dir() {
                stack.push((entry.path(), rel_path));
            } else if kind.is_file() {
                if rel_path != "manifest.json" {
                    out.push(rel_path);
                }
            } else {
                return Err(format!("{rel_path} is not a plain file"));
            }
        }
    }
    Ok(out)
}

/// Check every file of the bundle at `root` against its `manifest.json`,
/// which must name bundle `id`: none missing, changed or added. Returns the
/// SHA-256 of the manifest itself.
pub(crate) fn check_tree(root: &Path, id: &str) -> Result<String, String> {
    let manifest_path = root.join("manifest.json");
    let raw = std::fs::read(&manifest_path).map_err(|e| format!("manifest.json: {e}"))?;
    let manifest: Manifest =
        serde_json::from_slice(&raw).map_err(|e| format!("manifest.json: {e}"))?;
    if manifest.bundle != id {
        return Err(format!(
            "manifest.json names bundle {}, not {id}",
            manifest.bundle
        ));
    }
    let mut present = files_under(root)?;
    present.sort();
    for rel in &present {
        let want = manifest
            .files
            .get(rel)
            .ok_or_else(|| format!("{rel} is not in the manifest"))?;
        let full = rel
            .split('/')
            .fold(root.to_path_buf(), |p, part| p.join(part));
        let size = std::fs::metadata(&full)
            .map_err(|e| format!("{rel}: {e}"))?
            .len();
        let hash = sha256_of(&full).map_err(|e| format!("{rel}: {e}"))?;
        if size != want.size || hash != want.sha256 {
            return Err(format!("{rel} differs from the manifest"));
        }
    }
    if present.len() != manifest.files.len() {
        let missing = manifest
            .files
            .keys()
            .find(|k| present.binary_search(k).is_err())
            .cloned()
            .unwrap_or_default();
        return Err(format!("{missing} is missing"));
    }
    Ok(hex::encode(Sha256::digest(&raw)))
}

/// R10: the installed bundle `id` under `dir` is the one that was checked
/// when it was installed: its manifest has the recorded hash and every file
/// matches the manifest. Run before each start of a bundled hsd.
pub(crate) fn verify_installed(dir: &Path, id: &str) -> Result<(), AppError> {
    let recorded = std::fs::read_to_string(record_path(dir, id))
        .map_err(|_| AppError::Other(CHANGED_ON_DISK.to_string()))?;
    match check_tree(&dir.join(id), id) {
        Ok(hash) if hash == recorded.trim() => Ok(()),
        _ => Err(AppError::Other(CHANGED_ON_DISK.to_string())),
    }
}

/// Optional modules hsd asks for that the bundle leaves out on purpose
/// (spec R1: `unbound`, through bns, which falls back when it is missing).
pub(crate) const LEFT_OUT_MODULES: &[&str] = &["unbound"];

/// Node.js looks for a module it cannot find in the `node_modules` of every
/// parent folder, up to the drive root. On Windows any local user may create
/// `C:\node_modules`, so another account could put an `unbound` there and
/// hsd would run it as this user, with the node's API key in its
/// environment. A stub of each left-out module in `dir` (the bundles folder,
/// the first parent outside the checked bundle) ends the search inside the
/// app's own folder. The stub throws, as the missing module's `require`
/// did, so hsd falls back exactly as before. Written before every start.
pub(crate) fn stop_module_lookup_at(dir: &Path) -> Result<(), AppError> {
    for name in LEFT_OUT_MODULES {
        let module = dir.join("node_modules").join(name);
        crate::commands::node::create_owner_only_dir(&module)
            .map_err(|e| AppError::Other(format!("cannot create {}: {e}", module.display())))?;
        let files = [
            (
                "package.json",
                format!("{{\"name\":\"{name}\",\"version\":\"0.0.0\",\"main\":\"index.js\"}}\n"),
            ),
            (
                "index.js",
                format!("throw new Error('{name} is not part of the Namehold hsd bundle');\n"),
            ),
        ];
        for (file, text) in files {
            let path = module.join(file);
            std::fs::write(&path, text)
                .map_err(|e| AppError::Other(format!("cannot write {}: {e}", path.display())))?;
        }
    }
    Ok(())
}

// --- Downloading -------------------------------------------------------------

/// A client that follows redirects only over https to [`DOWNLOAD_HOSTS`]
/// (`hosts` in tests), at most five of them.
pub(crate) fn download_client(hosts: &'static [&'static str]) -> Result<reqwest::Client, AppError> {
    crate::http::client_builder()
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            let host = attempt.url().host_str().unwrap_or("?").to_string();
            let allowed = attempt.url().scheme() == "https" && hosts.contains(&host.as_str());
            if attempt.previous().len() >= 5 {
                attempt.error("too many redirects")
            } else if allowed {
                attempt.follow()
            } else {
                attempt.error(format!(
                    "the download was sent to {host}, which is not GitHub"
                ))
            }
        }))
        .build()
        .map_err(|e| AppError::Other(format!("cannot build the download client: {e}")))
}

/// Stream `url` into `dest`, calling `progress` with the bytes received so
/// far. Stops with an error past `max_size` bytes (R6), and when `cancel`
/// is set (R7); either way, and on any other error, `dest` is removed.
pub(crate) async fn download_to(
    client: &reqwest::Client,
    url: &str,
    max_size: u64,
    dest: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64),
) -> Result<(), AppError> {
    let result = async {
        let mut response = client.get(url).send().await.map_err(|e| {
            AppError::Other(format!("download failed: {}", crate::http::describe(&e)))
        })?;
        if !response.status().is_success() {
            return Err(AppError::Other(format!(
                "download failed: the server answered {}",
                response.status()
            )));
        }
        let mut file = std::fs::File::create(dest)
            .map_err(|e| AppError::Other(format!("cannot write the download: {e}")))?;
        let mut received: u64 = 0;
        while let Some(chunk) = response.chunk().await.map_err(|e| {
            AppError::Other(format!("download failed: {}", crate::http::describe(&e)))
        })? {
            if cancel.load(Ordering::SeqCst) {
                return Err(AppError::UserRejected);
            }
            received += chunk.len() as u64;
            if received > max_size {
                return Err(AppError::Other(format!(
                    "{NOT_THE_EXPECTED_FILE}: it is larger than {max_size} bytes"
                )));
            }
            file.write_all(&chunk)
                .map_err(|e| AppError::Other(format!("cannot write the download: {e}")))?;
            progress(received);
        }
        file.sync_all()
            .map_err(|e| AppError::Other(format!("cannot write the download: {e}")))?;
        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

/// R6: the downloaded `archive` has the pinned size and SHA-256. A file that
/// has not is deleted.
pub(crate) fn verify_archive(archive: &Path, pin: &PinnedArchive) -> Result<(), AppError> {
    let ok = std::fs::metadata(archive).is_ok_and(|m| m.len() == pin.size)
        && sha256_of(archive).is_ok_and(|h| h == pin.sha256);
    if ok {
        Ok(())
    } else {
        let _ = std::fs::remove_file(archive);
        Err(AppError::Other(NOT_THE_EXPECTED_FILE.to_string()))
    }
}

// --- Unpacking ---------------------------------------------------------------

/// The path inside the target of a tar entry, or why it is refused: only
/// relative paths of plain components.
fn entry_path(path: &Path) -> Result<PathBuf, String> {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::Normal(p) => out.push(p),
            std::path::Component::CurDir => {}
            _ => return Err(format!("{} leaves the bundle folder", path.display())),
        }
    }
    Ok(out)
}

#[cfg(unix)]
fn owner_only(path: &Path, dir: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path)?.permissions().mode();
    // A folder, or a file its owner may run, keeps that; nothing for others.
    let new = if dir || mode & 0o100 != 0 {
        0o700
    } else {
        0o600
    };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(new))
}

#[cfg(not(unix))]
fn owner_only(_path: &Path, _dir: bool) -> std::io::Result<()> {
    Ok(())
}

/// R6: unpack the checked `archive` of bundle `id` into `dir`. Entries go
/// into a temporary folder; an absolute path, a `..` component, a link or any
/// entry other than a file or folder refuses the whole archive. Every file is
/// then checked against the bundle's manifest, the folder renamed to
/// `dir/<id>` and the manifest's hash recorded last. Returns the bundle's
/// folder.
pub(crate) fn unpack_checked(archive: &Path, dir: &Path, id: &str) -> Result<PathBuf, AppError> {
    let fail = |why: String| AppError::Other(format!("the hsd bundle cannot be installed: {why}"));
    std::fs::create_dir_all(dir).map_err(|e| fail(e.to_string()))?;
    owner_only(dir, true).map_err(|e| fail(e.to_string()))?;
    let tmp = dir.join(format!(".unpack-{id}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir(&tmp).map_err(|e| fail(e.to_string()))?;

    let unpacked = (|| -> Result<String, String> {
        let file = std::fs::File::open(archive).map_err(|e| e.to_string())?;
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
        for entry in tar.entries().map_err(|e| e.to_string())? {
            let mut entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path().map_err(|e| e.to_string())?.into_owned();
            let rel = entry_path(&path)?;
            if rel.as_os_str().is_empty() {
                continue;
            }
            let target = tmp.join(&rel);
            match entry.header().entry_type() {
                tar::EntryType::Directory => {
                    std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
                }
                tar::EntryType::Regular => {
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    let mut out = std::fs::File::create(&target).map_err(|e| e.to_string())?;
                    std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let mode = entry.header().mode().unwrap_or(0o644) & 0o700;
                        std::fs::set_permissions(
                            &target,
                            std::fs::Permissions::from_mode(mode | 0o600),
                        )
                        .map_err(|e| e.to_string())?;
                    }
                }
                other => {
                    return Err(format!(
                        "{} is a {other:?} entry, not a file or folder",
                        path.display()
                    ))
                }
            }
        }
        let hash = check_tree(&tmp, id)?;
        set_owner_only_tree(&tmp).map_err(|e| e.to_string())?;
        Ok(hash)
    })();

    let hash = match unpacked {
        Ok(hash) => hash,
        Err(why) => {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(fail(why));
        }
    };
    let root = dir.join(id);
    let record = record_path(dir, id);
    let _ = std::fs::remove_file(&record);
    // Replacing the old folder can fail while a program still uses it (on
    // Windows a running node.exe cannot be deleted): say so, and keep no
    // unpacked copy behind.
    let replaced = (|| {
        if root.exists() {
            std::fs::remove_dir_all(&root)?;
        }
        std::fs::rename(&tmp, &root)
    })();
    if let Err(e) = replaced {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(fail(in_use_or(&e, &root)));
    }
    std::fs::write(&record, &hash).map_err(|e| fail(e.to_string()))?;
    owner_only(&record, false).map_err(|e| fail(e.to_string()))?;
    Ok(root)
}

fn set_owner_only_tree(root: &Path) -> std::io::Result<()> {
    owner_only(root, true)?;
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            set_owner_only_tree(&entry.path())?;
        }
    }
    Ok(())
}

// --- The command -------------------------------------------------------------

/// The download in progress, so Cancel can stop it and a second one is
/// refused.
static INSTALLING: AtomicBool = AtomicBool::new(false);
static CANCEL: AtomicBool = AtomicBool::new(false);

/// The secure window's rows for downloading `pin` (R5).
pub(crate) fn confirm_rows(pin: &PinnedArchive) -> serde_json::Value {
    let hsd_version = BUNDLE_ID.split('-').next().unwrap_or(BUNDLE_ID);
    serde_json::json!({
        "rows": [
            { "label": "Download", "value": format!("hsd {hsd_version} for this computer") },
            { "label": "Size", "value": format!("{:.1} MB ({} bytes)", pin.size as f64 / 1_000_000.0, pin.size) },
            { "label": "From", "value": pin.url },
            { "label": "SHA-256", "value": pin.sha256 },
            { "label": "Then", "value": "Namehold runs this program as your node. It checks the file against this hash before it unpacks it." },
        ],
        "confirmLabel": "Download hsd",
    })
}

/// R7: tell the window how far the download is.
fn install_progress<R: Runtime>(app: &AppHandle<R>, received: u64, total: u64) {
    use tauri::Emitter;
    let _ = app.emit(
        PROGRESS_EVENT,
        serde_json::json!({ "received": received, "total": total }),
    );
}

/// The whole install of `pin` into `dir` after the user confirmed it:
/// download, check, unpack. Each step's failure leaves no partial file and
/// no partial bundle behind.
pub(crate) async fn install_pinned(
    client: &reqwest::Client,
    pin: &PinnedArchive,
    url: &str,
    dir: &Path,
    id: &str,
    cancel: &AtomicBool,
    progress: impl FnMut(u64),
) -> Result<PathBuf, AppError> {
    std::fs::create_dir_all(dir)
        .map_err(|e| AppError::Other(format!("cannot create {}: {e}", dir.display())))?;
    owner_only(dir, true).map_err(|e| AppError::Other(e.to_string()))?;
    let archive = dir.join(format!(".download-{id}-{}.tar.gz", std::process::id()));
    download_to(client, url, pin.size, &archive, cancel, progress).await?;
    verify_archive(&archive, pin)?;
    let root = unpack_checked(&archive, dir, id);
    let _ = std::fs::remove_file(&archive);
    root
}

/// Download, check and install the pinned hsd bundle for this system, after
/// the user confirmed it in the secure window (R5 to R7). Returns the
/// bundle's id and folder. An installed bundle that still passes its check
/// is kept as it is.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn install_bundled_hsd<R: Runtime>(
    app: AppHandle<R>,
) -> Result<serde_json::Value, AppError> {
    let pin = pinned_bundle().ok_or_else(|| {
        AppError::Other("Namehold has no hsd download for this system; install hsd yourself".into())
    })?;
    let dir = bundles_dir().ok_or_else(|| AppError::Other("no home folder".into()))?;
    install_bundled_hsd_in(&app, pin, pin.url, &dir, DOWNLOAD_HOSTS).await
}

/// [`install_bundled_hsd`] with the archive, its address, the folder and the
/// allowed redirect hosts given.
pub(crate) async fn install_bundled_hsd_in<R: Runtime>(
    app: &AppHandle<R>,
    pin: &PinnedArchive,
    url: &str,
    dir: &Path,
    hosts: &'static [&'static str],
) -> Result<serde_json::Value, AppError> {
    if installed_bundle_in(dir).is_some_and(|(id, _)| id == BUNDLE_ID)
        && verify_installed(dir, BUNDLE_ID).is_ok()
    {
        return Ok(
            serde_json::json!({ "id": BUNDLE_ID, "path": dir.join(BUNDLE_ID), "downloaded": false }),
        );
    }
    if INSTALLING.swap(true, Ordering::SeqCst) {
        return Err(AppError::Other("hsd is already being downloaded".into()));
    }
    let result = async {
        crate::commands::secure_confirm::confirm_rows(
            app,
            "Download hsd",
            "Namehold downloads hsd, the Handshake node program, from the address below and checks it before it runs it.",
            confirm_rows(pin),
        )
        .await?;
        CANCEL.store(false, Ordering::SeqCst);
        let client = download_client(hosts)?;
        let total = pin.size;
        install_progress(app, 0, total);
        let root = install_pinned(&client, pin, url, dir, BUNDLE_ID, &CANCEL, |received| {
            install_progress(app, received, total)
        })
        .await?;
        Ok(serde_json::json!({ "id": BUNDLE_ID, "path": root, "downloaded": true }))
    }
    .await;
    INSTALLING.store(false, Ordering::SeqCst);
    result
}

/// Remove the downloaded hsd (R14), refused while a node Namehold started
/// runs on any network: that node may be running it. The chain data is
/// never touched.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn remove_bundled_hsd(state: tauri::State<'_, crate::AppState>) -> Result<(), AppError> {
    if INSTALLING.load(Ordering::SeqCst) {
        return Err(AppError::Other(
            "hsd is being downloaded; cancel it first".into(),
        ));
    }
    let running = crate::noncustodial::network::Network::ALL
        .iter()
        .any(|n| crate::commands::local_node::own_node(&state, *n).is_some());
    let dir = bundles_dir().ok_or_else(|| AppError::Other("no home folder".into()))?;
    remove_installed(&dir, running)
}

/// Stop the download in progress (R7); its partial file is removed.
#[tauri::command]
pub fn cancel_bundled_hsd_download() {
    CANCEL.store(true, Ordering::SeqCst);
}
