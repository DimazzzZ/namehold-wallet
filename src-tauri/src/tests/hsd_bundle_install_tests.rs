//! Downloading, checking and installing the hsd bundle (spec 2026-12-08
//! bundled hsd, R5, R6, R7, R10, R11, R14). Every test builds its own small
//! bundle archive with a real manifest and serves it from a local server.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serial_test::serial;
use sha2::{Digest, Sha256};
use tauri::test::{mock_builder, mock_context, noop_assets};

use crate::commands::hsd_bundle::{
    check_tree, confirm_rows, download_client, download_to, install_bundled_hsd_in, install_pinned,
    installed_bundle_in, installed_bundle_status, remove_installed, unpack_checked, verify_archive,
    verify_installed, PinnedArchive, BUNDLE_ID, CHANGED_ON_DISK, NOT_THE_EXPECTED_FILE,
    REMOVE_IN_USE, REMOVE_WHILE_RUNNING,
};
use crate::commands::secure_prompt::{clear_test_answers, push_test_answer, SecurePromptResult};
use crate::error::AppError;

const LOCAL: &[&str] = &["127.0.0.1"];

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "namehold-bundle-install-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn hex_sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// The files of a small bundle of `id`, `manifest.json` included.
fn bundle_files(id: &str) -> Vec<(String, Vec<u8>)> {
    let mut files = vec![
        ("node".to_string(), b"#!/bin/sh\necho node\n".to_vec()),
        (
            "node_modules/hsd/bin/hsd".to_string(),
            b"#!/usr/bin/env node\n".to_vec(),
        ),
        ("LICENSE.node".to_string(), b"MIT\n".to_vec()),
    ];
    let listed: serde_json::Map<String, serde_json::Value> = files
        .iter()
        .map(|(p, data)| {
            (
                p.clone(),
                serde_json::json!({ "size": data.len(), "sha256": hex_sha(data) }),
            )
        })
        .collect();
    let manifest = serde_json::json!({ "bundle": id, "target": "test", "files": listed });
    files.push((
        "manifest.json".to_string(),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    ));
    files
}

fn header_for(path: &[u8], size: u64, kind: tar::EntryType) -> tar::Header {
    let mut h = tar::Header::new_gnu();
    let name = &mut h.as_gnu_mut().unwrap().name;
    name[..path.len()].copy_from_slice(path);
    h.set_size(size);
    h.set_mode(0o755);
    h.set_entry_type(kind);
    h.set_cksum();
    h
}

/// A `.tar.gz` of `files`, entries named verbatim (no checks of the
/// builder, so a test can put in what an attacker would).
fn targz(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut b = tar::Builder::new(gz);
    for (path, data) in files {
        let h = header_for(path.as_bytes(), data.len() as u64, tar::EntryType::Regular);
        b.append(&h, data.as_slice()).unwrap();
    }
    b.into_inner().unwrap().finish().unwrap()
}

fn pin_for(archive: &[u8], url: &str) -> PinnedArchive {
    PinnedArchive {
        target: "test",
        url: Box::leak(url.to_string().into_boxed_str()),
        size: archive.len() as u64,
        sha256: Box::leak(hex_sha(archive).into_boxed_str()),
    }
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|it| {
            it.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

fn confirmed(yes: bool) -> SecurePromptResult {
    SecurePromptResult {
        value: None,
        confirmed: yes,
    }
}

// --- R5: the confirmation ----------------------------------------------------

#[test]
fn the_confirmation_names_the_size_the_address_and_the_hash() {
    let pin = crate::commands::hsd_bundle_pin::PINNED_ARCHIVES[0];
    let details = confirm_rows(&pin);
    let text = details.to_string();
    assert!(text.contains("hsd 8.0.0 for this computer"), "{text}");
    assert!(text.contains(&pin.size.to_string()), "{text}");
    assert!(text.contains(pin.url), "{text}");
    assert!(text.contains(pin.sha256), "{text}");
    assert!(text.contains("runs this program as your node"), "{text}");
}

#[tokio::test]
#[serial(hsd_bundle_install)]
async fn a_declined_confirmation_downloads_nothing() {
    let archive = targz(&bundle_files(BUNDLE_ID));
    let mut server = mockito::Server::new_async().await;
    let served = server
        .mock("GET", "/bundle.tar.gz")
        .with_body(&archive)
        .expect(0)
        .create_async()
        .await;
    let url = format!("{}/bundle.tar.gz", server.url());
    let pin = pin_for(&archive, &url);
    let dir = TempDir::new("declined");
    let app = mock_builder().build(mock_context(noop_assets())).unwrap();

    push_test_answer(confirmed(false));
    let err = install_bundled_hsd_in(app.handle(), &pin, &url, &dir.0, LOCAL)
        .await
        .unwrap_err();
    clear_test_answers();

    assert!(matches!(err, AppError::UserRejected), "{err}");
    served.assert_async().await;
    assert!(names_in(&dir.0).is_empty(), "{:?}", names_in(&dir.0));
}

#[tokio::test]
#[serial(hsd_bundle_install)]
async fn a_confirmed_download_is_checked_unpacked_and_installed() {
    let archive = targz(&bundle_files(BUNDLE_ID));
    let mut server = mockito::Server::new_async().await;
    let served = server
        .mock("GET", "/bundle.tar.gz")
        .with_body(&archive)
        .expect(1)
        .create_async()
        .await;
    let url = format!("{}/bundle.tar.gz", server.url());
    let pin = pin_for(&archive, &url);
    let dir = TempDir::new("confirmed");
    let app = mock_builder().build(mock_context(noop_assets())).unwrap();

    push_test_answer(confirmed(true));
    let done = install_bundled_hsd_in(app.handle(), &pin, &url, &dir.0, LOCAL)
        .await
        .unwrap();
    clear_test_answers();

    served.assert_async().await;
    assert_eq!(done["id"], BUNDLE_ID);
    assert_eq!(done["downloaded"], true);
    let (id, root) = installed_bundle_in(&dir.0).expect("installed");
    assert_eq!(id, BUNDLE_ID);
    assert!(root.join("node_modules/hsd/bin/hsd").is_file());
    verify_installed(&dir.0, BUNDLE_ID).unwrap();
    // Nothing temporary is left beside it.
    assert_eq!(
        names_in(&dir.0),
        vec![BUNDLE_ID.to_string(), format!("{BUNDLE_ID}.verified")]
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [dir.0.clone(), root.clone(), root.join("node_modules")] {
            let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", p.display());
        }
    }

    // A second call with the bundle in place asks and downloads nothing.
    let again = install_bundled_hsd_in(app.handle(), &pin, &url, &dir.0, LOCAL)
        .await
        .unwrap();
    assert_eq!(again["downloaded"], false);
    served.assert_async().await;
}

// --- R6: download, check, unpack ----------------------------------------------

#[tokio::test]
async fn an_archive_with_another_hash_is_deleted_and_nothing_is_unpacked() {
    let archive = targz(&bundle_files(BUNDLE_ID));
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/bundle.tar.gz")
        .with_body(&archive)
        .create_async()
        .await;
    let url = format!("{}/bundle.tar.gz", server.url());
    let mut pin = pin_for(&archive, &url);
    pin.sha256 = "00".repeat(32).leak();
    let dir = TempDir::new("hash");

    let client = download_client(LOCAL).unwrap();
    let err = install_pinned(
        &client,
        &pin,
        &url,
        &dir.0,
        BUNDLE_ID,
        &AtomicBool::new(false),
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains(NOT_THE_EXPECTED_FILE), "{err}");
    assert!(names_in(&dir.0).is_empty(), "{:?}", names_in(&dir.0));

    // verify_archive alone deletes the file it refuses.
    let file = dir.0.join("a.tar.gz");
    std::fs::write(&file, &archive).unwrap();
    assert!(verify_archive(&file, &pin).is_err());
    assert!(!file.exists());
}

#[tokio::test]
async fn an_archive_past_the_pinned_size_is_cut_off() {
    let archive = targz(&bundle_files(BUNDLE_ID));
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/bundle.tar.gz")
        .with_body(&archive)
        .create_async()
        .await;
    let url = format!("{}/bundle.tar.gz", server.url());
    let dest = TempDir::new("size");
    let file = dest.0.join("part.tar.gz");
    let client = download_client(LOCAL).unwrap();
    let max = archive.len() as u64 / 2;
    let mut seen = 0;
    let err = download_to(&client, &url, max, &file, &AtomicBool::new(false), |n| {
        seen = n
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("larger than"), "{err}");
    assert!(seen <= max, "{seen} bytes were kept");
    assert!(!file.exists());
}

#[tokio::test]
async fn a_redirect_off_github_is_refused() {
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/bundle.tar.gz")
        .with_status(302)
        .with_header("location", "https://downloads.example/bundle.tar.gz")
        .create_async()
        .await;
    let url = format!("{}/bundle.tar.gz", server.url());
    let dest = TempDir::new("redirect");
    let file = dest.0.join("part.tar.gz");
    let client = download_client(LOCAL).unwrap();
    let err = download_to(&client, &url, 1_000, &file, &AtomicBool::new(false), |_| {})
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not GitHub"), "{err}");
    assert!(!file.exists());
}

#[test]
fn an_entry_that_leaves_the_folder_is_refused() {
    // Short enough for a plain tar header's 100-byte name.
    let evil_abs = PathBuf::from(format!("/tmp/namehold-evil-{}", std::process::id()));
    let cases: Vec<(String, Vec<u8>)> = vec![
        ("../evil".to_string(), b"x".to_vec()),
        ("node_modules/../../evil".to_string(), b"x".to_vec()),
        (evil_abs.to_string_lossy().into_owned(), b"x".to_vec()),
    ];
    for bad in cases {
        let mut files = bundle_files(BUNDLE_ID);
        files.push(bad.clone());
        let dir = TempDir::new("leave");
        let archive = dir.0.join("a.tar.gz");
        std::fs::write(&archive, targz(&files)).unwrap();
        let bundles = dir.0.join("bundles");
        let err = unpack_checked(&archive, &bundles, BUNDLE_ID).unwrap_err();
        assert!(
            err.to_string().contains("leaves the bundle folder"),
            "{}: {err}",
            bad.0
        );
        assert!(installed_bundle_in(&bundles).is_none());
        assert_eq!(names_in(&bundles), Vec::<String>::new(), "{}", bad.0);
        assert!(!dir.0.join("evil").exists() && !evil_abs.exists());
    }

    // A link is refused too, wherever it points.
    let dir = TempDir::new("link");
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut b = tar::Builder::new(gz);
    for (path, data) in bundle_files(BUNDLE_ID) {
        let h = header_for(path.as_bytes(), data.len() as u64, tar::EntryType::Regular);
        b.append(&h, data.as_slice()).unwrap();
    }
    let mut h = header_for(b"node_modules/link", 0, tar::EntryType::Symlink);
    h.set_link_name("/etc").unwrap();
    h.set_cksum();
    b.append(&h, std::io::empty()).unwrap();
    let archive = dir.0.join("a.tar.gz");
    std::fs::write(&archive, b.into_inner().unwrap().finish().unwrap()).unwrap();
    let bundles = dir.0.join("bundles");
    let err = unpack_checked(&archive, &bundles, BUNDLE_ID).unwrap_err();
    assert!(err.to_string().contains("not a file or folder"), "{err}");
    assert!(names_in(&bundles).is_empty());
}

#[test]
fn an_archive_whose_files_do_not_match_its_manifest_is_not_installed() {
    let mut files = bundle_files(BUNDLE_ID);
    files[0].1 = b"#!/bin/sh\necho changed\n".to_vec();
    let dir = TempDir::new("manifest");
    let archive = dir.0.join("a.tar.gz");
    std::fs::write(&archive, targz(&files)).unwrap();
    let bundles = dir.0.join("bundles");
    let err = unpack_checked(&archive, &bundles, BUNDLE_ID).unwrap_err();
    assert!(
        err.to_string().contains("differs from the manifest"),
        "{err}"
    );
    assert!(names_in(&bundles).is_empty());

    // A manifest of another bundle id is refused as well.
    let archive2 = dir.0.join("b.tar.gz");
    std::fs::write(&archive2, targz(&bundle_files("9.9.9-1"))).unwrap();
    let err = unpack_checked(&archive2, &bundles, BUNDLE_ID).unwrap_err();
    assert!(err.to_string().contains("names bundle 9.9.9-1"), "{err}");
}

#[test]
fn a_half_unpacked_folder_is_not_an_installed_bundle() {
    let dir = TempDir::new("half");
    // A folder in place, its manifest there, but no record: not installed.
    let root = dir.0.join(BUNDLE_ID);
    for (path, data) in bundle_files(BUNDLE_ID) {
        let p = root.join(&path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, data).unwrap();
    }
    std::fs::create_dir_all(dir.0.join(format!(".unpack-{BUNDLE_ID}-1"))).unwrap();
    assert!(installed_bundle_in(&dir.0).is_none());
    // The same folder with its record is.
    let hash = check_tree(&root, BUNDLE_ID).unwrap();
    std::fs::write(dir.0.join(format!("{BUNDLE_ID}.verified")), hash).unwrap();
    assert_eq!(
        installed_bundle_in(&dir.0).map(|(id, _)| id),
        Some(BUNDLE_ID)
    );
}

// --- R7: cancel ----------------------------------------------------------------

#[tokio::test]
async fn cancel_removes_the_partial_file() {
    let archive = targz(&bundle_files(BUNDLE_ID));
    let mut server = mockito::Server::new_async().await;
    server
        .mock("GET", "/bundle.tar.gz")
        .with_body(&archive)
        .create_async()
        .await;
    let url = format!("{}/bundle.tar.gz", server.url());
    let dest = TempDir::new("cancel");
    let file = dest.0.join("part.tar.gz");
    let client = download_client(LOCAL).unwrap();
    let err = download_to(
        &client,
        &url,
        1 << 30,
        &file,
        &AtomicBool::new(true),
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(err, AppError::UserRejected), "{err}");
    assert!(!file.exists());
}

// --- R10, R11: what runs ----------------------------------------------------------

fn installed(tag: &str) -> TempDir {
    let dir = TempDir::new(tag);
    let archive = dir.0.join("a.tar.gz");
    std::fs::write(&archive, targz(&bundle_files(BUNDLE_ID))).unwrap();
    unpack_checked(&archive, &dir.0, BUNDLE_ID).unwrap();
    std::fs::remove_file(&archive).unwrap();
    dir
}

#[test]
fn a_bundle_with_a_changed_file_is_not_started() {
    let dir = installed("changed");
    verify_installed(&dir.0, BUNDLE_ID).unwrap();
    let script = dir.0.join(BUNDLE_ID).join("node_modules/hsd/bin/hsd");

    std::fs::write(&script, b"#!/usr/bin/env node\nrequire('evil')\n").unwrap();
    let err = verify_installed(&dir.0, BUNDLE_ID).unwrap_err();
    assert_eq!(
        err.to_string(),
        AppError::Other(CHANGED_ON_DISK.into()).to_string()
    );

    let dir = installed("added");
    std::fs::write(dir.0.join(BUNDLE_ID).join("node_modules/extra.js"), b"x").unwrap();
    assert!(verify_installed(&dir.0, BUNDLE_ID).is_err());

    let dir = installed("removed");
    std::fs::remove_file(dir.0.join(BUNDLE_ID).join("LICENSE.node")).unwrap();
    assert!(verify_installed(&dir.0, BUNDLE_ID).is_err());

    // A manifest rewritten to match changed files differs from the record.
    let dir = installed("manifest");
    let root = dir.0.join(BUNDLE_ID);
    std::fs::write(root.join("LICENSE.node"), b"changed\n").unwrap();
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("manifest.json")).unwrap()).unwrap();
    manifest["files"]["LICENSE.node"] =
        serde_json::json!({ "size": 8, "sha256": hex_sha(b"changed\n") });
    std::fs::write(root.join("manifest.json"), manifest.to_string()).unwrap();
    assert!(check_tree(&root, BUNDLE_ID).is_ok());
    assert!(verify_installed(&dir.0, BUNDLE_ID).is_err());
}

#[test]
fn an_installed_bundle_the_table_does_not_name_is_not_run() {
    let dir = TempDir::new("unnamed");
    let old = "7.0.0-1";
    let archive = dir.0.join("a.tar.gz");
    std::fs::write(&archive, targz(&bundle_files(old))).unwrap();
    unpack_checked(&archive, &dir.0, old).unwrap();
    assert!(dir.0.join(old).join("manifest.json").is_file());
    assert!(!crate::commands::hsd_bundle::ACCEPTED_EARLIER.contains(&old));
    assert!(installed_bundle_in(&dir.0).is_none());
}

// --- R14: what Settings shows, and Remove -------------------------------------

#[test]
fn the_installed_bundle_is_named_with_whether_it_is_the_pinned_one() {
    let empty = TempDir::new("status-none");
    assert!(installed_bundle_status(&empty.0).is_none());
    let dir = installed("status");
    assert_eq!(
        installed_bundle_status(&dir.0).unwrap(),
        serde_json::json!({ "id": BUNDLE_ID, "current": true })
    );
}

#[test]
fn remove_is_refused_while_the_bundled_node_runs() {
    let dir = installed("remove-running");
    let err = remove_installed(&dir.0, true).unwrap_err();
    assert_eq!(
        err.to_string(),
        AppError::Other(REMOVE_WHILE_RUNNING.into()).to_string()
    );
    // Nothing was touched: the bundle is still installed and intact.
    assert_eq!(
        installed_bundle_in(&dir.0).map(|(id, _)| id),
        Some(BUNDLE_ID)
    );
    verify_installed(&dir.0, BUNDLE_ID).unwrap();
}

#[test]
fn remove_takes_the_bundle_and_leftovers_and_nothing_beside_its_folder() {
    let parent = TempDir::new("remove");
    let dir = parent.0.join("hsd");
    let chain = parent.0.join("chain");
    std::fs::create_dir_all(&chain).unwrap();
    std::fs::write(chain.join("blocks.ldb"), b"chain").unwrap();
    let archive = parent.0.join("a.tar.gz");
    std::fs::write(&archive, targz(&bundle_files(BUNDLE_ID))).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    unpack_checked(&archive, &dir, BUNDLE_ID).unwrap();
    std::fs::write(dir.join(".download-x.tar.gz"), b"part").unwrap();
    std::fs::create_dir_all(dir.join(".unpack-x")).unwrap();

    remove_installed(&dir, false).unwrap();

    assert!(installed_bundle_in(&dir).is_none());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    assert_eq!(std::fs::read(chain.join("blocks.ldb")).unwrap(), b"chain");
    // Removing again, or with no folder at all, is not an error.
    remove_installed(&dir, false).unwrap();
    remove_installed(&parent.0.join("missing"), false).unwrap();
}

/// Windows refuses to delete a program that runs ("Access is denied", os
/// error 5), as when an hsd was started from the download outside Namehold.
/// A folder the app may not delete gives the same kind of error on unix.
#[cfg(unix)]
#[test]
fn a_bundle_file_in_use_says_what_holds_it_and_the_bundle_is_no_longer_run() {
    use std::os::unix::fs::PermissionsExt;
    let dir = installed("remove-in-use");
    let locked = dir.0.join(BUNDLE_ID).join("node_modules");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();

    let err = remove_installed(&dir.0, false).unwrap_err().to_string();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();

    assert!(err.contains(REMOVE_IN_USE), "{err}");
    // The record went first: what is left is never run as a bundle.
    assert!(installed_bundle_in(&dir.0).is_none());
}

/// The same on a new download over an old one a program still uses: the
/// install says what holds it, and leaves no unpacked copy behind.
#[cfg(unix)]
#[test]
fn a_download_over_a_bundle_in_use_says_what_holds_it_and_leaves_nothing_behind() {
    use std::os::unix::fs::PermissionsExt;
    let dir = installed("replace-in-use");
    let locked = dir.0.join(BUNDLE_ID).join("node_modules");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
    let archive = dir.0.join("again.tar.gz");
    std::fs::write(&archive, targz(&bundle_files(BUNDLE_ID))).unwrap();

    let err = unpack_checked(&archive, &dir.0, BUNDLE_ID)
        .unwrap_err()
        .to_string();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();

    assert!(err.contains(REMOVE_IN_USE), "{err}");
    let leftovers: Vec<_> = std::fs::read_dir(&dir.0)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".unpack-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

/// What `require('unbound')` from inside a bundle laid out under
/// `outside/home/.namehold/hsd/<id>` gives, run by a real Node.js: hsd's
/// bns asks for it at every node start and falls back when it throws.
fn unbound_seen_by_the_bundle(outside: &Path) -> String {
    let dir = outside.join("home").join(".namehold").join("hsd");
    let resolver = dir
        .join(BUNDLE_ID)
        .join("node_modules")
        .join("bns")
        .join("lib")
        .join("resolver");
    std::fs::create_dir_all(&resolver).unwrap();
    let probe = resolver.join("ub.js");
    std::fs::write(
        &probe,
        "try { console.log(require('unbound')); } catch (e) { console.log('fell back'); }\n",
    )
    .unwrap();
    let out = std::process::Command::new("node")
        .arg(&probe)
        .env_remove("NODE_PATH")
        .output()
        .expect("this test needs Node.js on PATH");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Node looks for a module the bundle left out in every parent folder up to
/// the drive root, and on Windows any local user may create
/// `C:\node_modules`. A module planted in a parent folder outside the app's
/// own must not load once the start has written its stubs.
#[test]
fn a_left_out_module_planted_above_the_app_folder_never_loads() {
    let outside = TempDir::new("lookup");
    let planted = outside.0.join("node_modules").join("unbound");
    std::fs::create_dir_all(&planted).unwrap();
    std::fs::write(planted.join("index.js"), "module.exports = 'planted';\n").unwrap();
    // The fixture reaches the planted module before the stubs exist.
    assert_eq!(unbound_seen_by_the_bundle(&outside.0), "planted");

    let dir = outside.0.join("home").join(".namehold").join("hsd");
    crate::commands::hsd_bundle::stop_module_lookup_at(&dir).unwrap();
    assert_eq!(unbound_seen_by_the_bundle(&outside.0), "fell back");
    // Written again at the next start, over whatever is there.
    crate::commands::hsd_bundle::stop_module_lookup_at(&dir).unwrap();
    assert_eq!(unbound_seen_by_the_bundle(&outside.0), "fell back");
}
