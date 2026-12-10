//! The hsd bundle the app pins (spec 2026-12-08 bundled hsd, R4). This
//! module is the table alone and does no IO; `hsd_bundle` downloads, checks
//! and installs what it names.
//!
//! A bundle is an archive of the official Node.js executable and hsd with its
//! native modules, built and released by the bundle repository
//! (`DimazzzZ/namehold-hsd`). The app knows each archive only by what this
//! table says: its URL, its size and its SHA-256. Nothing here is read from
//! the network, from settings or from the environment, so a download can
//! only ever be the file this version of the app was built to accept.

/// The bundle this version of the app runs and downloads.
pub(crate) const BUNDLE_ID: &str = "8.0.0-1";

/// Where the bundles are released. Every pinned URL starts with this.
pub(crate) const BUNDLE_RELEASES: &str =
    "https://github.com/DimazzzZ/namehold-hsd/releases/download/";

/// One archive of the pinned bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PinnedArchive {
    /// The Rust target the archive runs on.
    pub target: &'static str,
    /// The release asset, over https.
    pub url: &'static str,
    /// Its exact size in bytes.
    pub size: u64,
    /// Its SHA-256, lowercase hex.
    pub sha256: &'static str,
}

/// Every archive of [`BUNDLE_ID`], copied from its release's `SHA256SUMS`
/// and asset sizes.
pub(crate) const PINNED_ARCHIVES: &[PinnedArchive] = &[
    PinnedArchive {
        target: "aarch64-apple-darwin",
        url: "https://github.com/DimazzzZ/namehold-hsd/releases/download/hsd-bundle-8.0.0-1/namehold-hsd-8.0.0-1-darwin-arm64.tar.gz",
        size: 56_111_229,
        sha256: "7e0cc76718919815f9446e6e695d1bdd924c5fde3c85e2417d19e2aecb17f2bf",
    },
    PinnedArchive {
        target: "x86_64-apple-darwin",
        url: "https://github.com/DimazzzZ/namehold-hsd/releases/download/hsd-bundle-8.0.0-1/namehold-hsd-8.0.0-1-darwin-x64.tar.gz",
        size: 57_720_430,
        sha256: "e3949dfb8483ab5d7ae35a8b44a029d735d34f52785bd50232d0a2a993f29267",
    },
    PinnedArchive {
        target: "x86_64-unknown-linux-gnu",
        url: "https://github.com/DimazzzZ/namehold-hsd/releases/download/hsd-bundle-8.0.0-1/namehold-hsd-8.0.0-1-linux-x64.tar.gz",
        size: 61_891_594,
        sha256: "6988192cdf2236e5f0ece40d0a0f7426f314090c5614290b1773cef8f78ecb59",
    },
    PinnedArchive {
        target: "x86_64-pc-windows-msvc",
        url: "https://github.com/DimazzzZ/namehold-hsd/releases/download/hsd-bundle-8.0.0-1/namehold-hsd-8.0.0-1-win-x64.tar.gz",
        size: 50_919_773,
        sha256: "12537deb1c8714835c1ff574a5aaa4aad625ac70261301f043f539f5f62a636a",
    },
];

/// The Rust target this build of the app runs on, among those a bundle
/// exists for; `None` elsewhere (Windows or Linux on ARM, musl).
pub(crate) fn this_target() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("aarch64-apple-darwin")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("x86_64-apple-darwin")
    } else if cfg!(all(
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "gnu"
    )) {
        Some("x86_64-unknown-linux-gnu")
    } else if cfg!(all(
        target_os = "windows",
        target_arch = "x86_64",
        target_env = "msvc"
    )) {
        Some("x86_64-pc-windows-msvc")
    } else {
        None
    }
}

/// The pinned archive for `target`.
pub(crate) fn pinned_archive_for(target: &str) -> Option<&'static PinnedArchive> {
    PINNED_ARCHIVES.iter().find(|a| a.target == target)
}

/// The pinned archive for the system the app runs on, if there is one.
pub(crate) fn pinned_bundle() -> Option<&'static PinnedArchive> {
    this_target().and_then(pinned_archive_for)
}
