//! The pinned hsd bundle and which hsd the app runs (spec 2026-12-08 bundled
//! hsd, R4 and R8).

use crate::commands::hsd_bundle_pin::{
    pinned_archive_for, pinned_bundle, this_target, BUNDLE_ID, BUNDLE_RELEASES, PINNED_ARCHIVES,
};
use crate::commands::node::{rank_hsd, HsdSource};
use crate::error::AppError;

// --- R4: the pin -------------------------------------------------------------

/// Every pinned archive is a release asset of the bundle repository, of the
/// pinned bundle's own tag, over https, with a full lowercase SHA-256 and a
/// plausible size; and the table has exactly one archive per target the spec
/// names.
#[test]
fn every_pin_is_an_https_asset_of_the_bundle_repository_with_a_full_hash() {
    assert!(BUNDLE_RELEASES.starts_with("https://github.com/DimazzzZ/namehold-hsd/"));
    let tag_dir = format!("{BUNDLE_RELEASES}hsd-bundle-{BUNDLE_ID}/");
    let mut targets: Vec<&str> = PINNED_ARCHIVES.iter().map(|a| a.target).collect();
    targets.sort_unstable();
    assert_eq!(
        targets,
        vec![
            "aarch64-apple-darwin",
            "x86_64-apple-darwin",
            "x86_64-pc-windows-msvc",
            "x86_64-unknown-linux-gnu",
        ]
    );
    for a in PINNED_ARCHIVES {
        let file = a
            .url
            .strip_prefix(&tag_dir)
            .unwrap_or_else(|| panic!("{} is not an asset of hsd-bundle-{BUNDLE_ID}", a.url));
        assert!(
            file.starts_with(&format!("namehold-hsd-{BUNDLE_ID}-")) && file.ends_with(".tar.gz"),
            "{file}"
        );
        assert!(!file.contains('/') && !file.contains(".."), "{file}");
        assert_eq!(a.sha256.len(), 64, "{}", a.target);
        assert!(
            a.sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "{}",
            a.sha256
        );
        assert!(
            (10_000_000..200_000_000).contains(&a.size),
            "{} is {} bytes",
            a.target,
            a.size
        );
    }
}

/// Nothing outside the code chooses what is downloaded: no setting key names
/// a bundle or its address, and the pin module reads no setting, environment
/// variable or network answer.
#[test]
fn no_setting_names_a_bundle_url() {
    for key in crate::security::RENDERER_SETTING_KEYS
        .iter()
        .chain(crate::security::PROTECTED_SETTING_KEYS)
        .chain(crate::security::SENSITIVE_SETTING_KEYS)
    {
        assert!(
            !key.contains("bundle") && !key.contains("download"),
            "setting {key} could name what is downloaded"
        );
    }
    let source = include_str!("../commands/hsd_bundle_pin.rs");
    for reader in [
        "env::var",
        "get_settings",
        "get_setting",
        "reqwest",
        "State<",
    ] {
        assert!(!source.contains(reader), "hsd_bundle_pin.rs uses {reader}");
    }
}

/// The app finds the archive for the system it was built for, and no other.
#[test]
fn the_pin_for_this_system_is_the_archive_of_its_target() {
    match this_target() {
        Some(target) => {
            let pin = pinned_bundle().expect("a pinned archive for a supported target");
            assert_eq!(pin.target, target);
        }
        None => assert_eq!(pinned_bundle(), None),
    }
    assert_eq!(pinned_archive_for("aarch64-unknown-linux-gnu"), None);
}

// --- R8: which hsd runs --------------------------------------------------------

fn checked(path: &str) -> Result<String, AppError> {
    Ok(format!("checked:{path}"))
}

fn refused(path: &str) -> Result<String, AppError> {
    Err(AppError::InvalidInput(format!("refused {path}")))
}

#[test]
fn a_configured_path_outranks_the_bundle() {
    let (path, source) = rank_hsd(
        Some(" /opt/hsd/bin/hsd "),
        Some("/home/u/.namehold/hsd/8.0.0-1/node_modules/hsd/bin/hsd".to_string()),
        checked,
        || Some("/usr/local/bin/hsd".to_string()),
    )
    .unwrap();
    assert_eq!(path, "checked:/opt/hsd/bin/hsd");
    assert_eq!(source, HsdSource::Configured);

    // A configured path that fails its check is refused, never swapped for
    // the bundle or a system hsd.
    let err = rank_hsd(
        Some("hsd"),
        Some("/bundle/hsd".to_string()),
        refused,
        || Some("/usr/local/bin/hsd".to_string()),
    )
    .unwrap_err();
    assert!(err.to_string().contains("refused hsd"), "{err}");
}

#[test]
fn the_bundle_outranks_a_system_hsd() {
    let bundle = "/home/u/.namehold/hsd/8.0.0-1/node_modules/hsd/bin/hsd".to_string();
    let (path, source) = rank_hsd(None, Some(bundle.clone()), checked, || {
        panic!("a system hsd is not looked for while the bundle is there")
    })
    .unwrap();
    assert_eq!((path, source), (bundle, HsdSource::Bundled));

    let (path, source) = rank_hsd(None, None, checked, || {
        Some("/usr/local/bin/hsd".to_string())
    })
    .unwrap();
    assert_eq!(
        (path.as_str(), source),
        ("/usr/local/bin/hsd", HsdSource::System)
    );

    let (path, source) = rank_hsd(None, None, checked, || None).unwrap();
    assert_eq!((path.as_str(), source), ("hsd", HsdSource::None));
}

#[test]
fn hsd_sources_have_the_names_node_status_sends() {
    let names: Vec<&str> = [
        HsdSource::Configured,
        HsdSource::Bundled,
        HsdSource::System,
        HsdSource::None,
    ]
    .iter()
    .map(|s| s.as_str())
    .collect();
    assert_eq!(names, vec!["configured", "bundled", "system", "none"]);
}
