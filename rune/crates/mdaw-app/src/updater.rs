//! In-app software updates: check GitHub Releases for a newer SemVer version, download and
//! verify the macOS `.app` bundle archive, and atomically swap + relaunch on restart.
//!
//! - **Check**: `GET /repos/yemirhan/micro-daw/releases/latest` (non-draft, non-prerelease),
//!   compared with SemVer 2.0 precedence. Selects the matching macOS `.zip` asset (arch-matched,
//!   allowlisted GitHub URL, optional GitHub `digest: "sha256:..."`).
//! - **Download & stage**: streamed over `mdaw_packs::http` (TLS via `webpki-roots`), manual
//!   redirect following restricted to HTTPS on `github.com` / `*.githubusercontent.com`, bounded
//!   by [`MAX_UPDATE_BYTES`], cancellable within [`mdaw_packs::http::POLL`], with exact byte-size
//!   and SHA-256 verification.
//! - **Extract & verify (macOS)**: extracted with `/usr/bin/ditto -x -k`, validated against
//!   `Info.plist` (`CFBundleIdentifier`, `CFBundleExecutable`, version match), verified with
//!   `/usr/bin/codesign --verify --deep --strict`, and matched against the running bundle's
//!   `TeamIdentifier` when the running app is Developer ID signed.
//! - **Install & relaunch**: once the user confirms ("Restart to update", after any unsaved
//!   changes prompt and `App::shutdown`), a detached `/bin/sh` helper waits for this PID to exit
//!   (releasing `instance.lock`), swaps the `.app` bundle atomically (with rollback on error),
//!   cleans up staging/backup, and relaunches via `/usr/bin/open`.
//! - **Fallback**: outside a `.app` bundle (dev runs, non-macOS, or releases without a matching
//!   asset), "Open release page" opens the release in the browser.

use std::cmp::Ordering;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use mdaw_model::types::UpdateStatus;
use mdaw_packs::http::{Connector, HttpError, Interrupt, TlsConnector, get};
use sha2::{Digest, Sha256};
use url::Url;

/// `GET` of the latest published release.
pub const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/yemirhan/micro-daw/releases/latest";
/// Where "Open release page" goes when the API's `html_url` is not a page of this repo.
pub const RELEASES_PAGE: &str = "https://github.com/yemirhan/micro-daw/releases/latest";
/// Expected macOS bundle identifier (`build-mac-app.sh`).
pub const BUNDLE_ID: &str = "com.yemirhan.micro-daw";
/// Expected macOS bundle executable (`build-mac-app.sh`).
pub const BUNDLE_EXECUTABLE: &str = "micro-daw";
/// Expected macOS `.app` directory name inside the release zip.
pub const APP_BUNDLE_NAME: &str = "Micro DAW.app";
/// Upper bound on a release archive download (512 MiB).
pub const MAX_UPDATE_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum HTTP redirects followed during asset download.
pub const MAX_REDIRECTS: usize = 10;

/// What a fetch returned: the HTTP status and body, or a network error's text.
pub type FetchResult = Result<(u16, String), String>;
/// Fetches [`LATEST_RELEASE_API`] (a thread runs it; tests inject their own).
pub type Fetcher = Arc<dyn Fn() -> FetchResult + Send + Sync>;

/// A downloadable release asset matched for this platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
    /// Lower-case hex SHA-256 digest from GitHub Releases API (`digest: "sha256:..."`), if any.
    pub sha256: Option<String>,
}

/// Metadata for an available newer release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableRelease {
    pub version: String,
    pub page: String,
    pub asset: Option<ReleaseAsset>,
}

/// Finer-grained phase while `UpdateStatus::Downloading` is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadStage {
    Downloading,
    Verifying,
}

/// A verified, extracted update bundle ready to replace the running app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedUpdate {
    pub version: String,
    pub staged_app: PathBuf,
    pub staging_root: PathBuf,
}

/// Messages sent from the background download/verify thread to the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum DownloadEvent {
    Progress { percent: f64 },
    Verifying,
    Ready(StagedUpdate),
    Cancelled,
    Error(String),
}

/// Parameters for launching the post-exit bundle swap helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallRequest {
    pub pid: u32,
    pub target_bundle: PathBuf,
    pub staged_app: PathBuf,
    pub staging_root: PathBuf,
    pub log_path: PathBuf,
}

/// Background downloader + verifier hook (injectable in tests).
pub type Downloader = Arc<
    dyn Fn(
            AvailableRelease,
            PathBuf,
            PathBuf,
            Arc<AtomicBool>,
            Sender<DownloadEvent>,
            Option<rune::Waker>,
        ) + Send
        + Sync,
>;

/// Post-shutdown installer launcher hook (injectable in tests).
pub type Installer = Arc<dyn Fn(&InstallRequest) -> Result<(), String> + Send + Sync>;

/// A parsed SemVer 2.0 version (`MAJOR.MINOR.PATCH[-PRE][+BUILD]`; a leading `v` / `=` is
/// accepted, like `semver.parse` in loose mode for tags).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<String>,
}

/// A SemVer 2.0 identifier: non-empty, `[0-9A-Za-z-]` only.
fn valid_ident(i: &str) -> bool {
    !i.is_empty() && i.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

fn numeric(i: &str) -> bool {
    i.bytes().all(|c| c.is_ascii_digit())
}

impl Version {
    /// SemVer 2.0 (semver.org §2, §9, §10): three numbers without leading zeros; prerelease
    /// identifiers non-empty, `[0-9A-Za-z-]`, numeric ones without leading zeros; build
    /// metadata non-empty identifiers (ignored for precedence). A leading `v` / `=` is accepted
    /// (tags).
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let s = s
            .strip_prefix('v')
            .or_else(|| s.strip_prefix('='))
            .unwrap_or(s);
        let (s, build) = match s.split_once('+') {
            Some((v, b)) => (v, Some(b)),
            None => (s, None),
        };
        if let Some(b) = build
            && !b.split('.').all(valid_ident)
        {
            return None;
        }
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let mut parts = core.split('.');
        let num = |p: Option<&str>| -> Option<u64> {
            let p = p?;
            if p.is_empty() || !numeric(p) || (p.len() > 1 && p.starts_with('0')) {
                return None;
            }
            p.parse().ok()
        };
        let (major, minor, patch) = (num(parts.next())?, num(parts.next())?, num(parts.next())?);
        if parts.next().is_some() {
            return None;
        }
        let pre = match pre {
            None => Vec::new(),
            Some(p) => {
                let ids: Vec<String> = p.split('.').map(str::to_owned).collect();
                if ids
                    .iter()
                    .any(|i| !valid_ident(i) || (numeric(i) && i.len() > 1 && i.starts_with('0')))
                {
                    return None;
                }
                ids
            }
        };
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

/// Numeric identifiers of any length compare by value: by length first (no leading zeros),
/// then digit by digit.
fn cmp_numeric(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    /// SemVer 2.0 precedence (what `semver.compare` implements): the core numbers, then a
    /// version without a prerelease ranks above one with; prerelease identifiers compare
    /// numerically when both are numeric, numeric below alphanumeric, else ASCII; a longer
    /// list wins a tie of its prefix.
    fn cmp(&self, o: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(o.major, o.minor, o.patch))
            .then_with(|| match (self.pre.is_empty(), o.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(&o.pre) {
                        let c = match (numeric(a), numeric(b)) {
                            (true, true) => cmp_numeric(a, b),
                            (true, false) => Ordering::Less,
                            (false, true) => Ordering::Greater,
                            (false, false) => a.cmp(b),
                        };
                        if c != Ordering::Equal {
                            return c;
                        }
                    }
                    self.pre.len().cmp(&o.pre.len())
                }
            })
    }
}

/// Human-readable byte size for the Settings status line (e.g. `"20.7 MB"`).
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Validates an initial release asset download URL from GitHub Releases API.
pub fn is_allowed_release_asset_url(raw: &str) -> bool {
    let Ok(u) = Url::parse(raw) else {
        return false;
    };
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() {
        return false;
    }
    raw.starts_with("https://github.com/yemirhan/micro-daw/releases/download/")
        || raw.starts_with("https://api.github.com/repos/yemirhan/micro-daw/releases/assets/")
}

/// Validates every redirect hop while downloading a release asset.
pub fn is_allowed_download_hop(raw: &str) -> bool {
    let Ok(u) = Url::parse(raw) else {
        return false;
    };
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() {
        return false;
    }
    let Some(host) = u.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    host == "github.com"
        || host == "api.github.com"
        || (host.ends_with(".githubusercontent.com") && host.len() > ".githubusercontent.com".len())
}

fn parse_sha256_digest(raw: &str) -> Option<String> {
    let hex = raw.trim().strip_prefix("sha256:")?;
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

/// Picks the release asset matching `(os, arch)` from GitHub's `assets` array.
pub fn select_asset_for(
    assets: &[serde_json::Value],
    os: &str,
    arch: &str,
) -> Option<ReleaseAsset> {
    let suffixes: &[&str] = match (os, arch) {
        ("macos", "aarch64") => &["-mac-arm64.zip", "-mac-universal.zip"],
        ("macos", "x86_64") => &["-mac-x64.zip", "-mac-x86_64.zip", "-mac-universal.zip"],
        _ => return None,
    };
    for suffix in suffixes {
        for a in assets {
            let Some(name) = a.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            if !name.to_ascii_lowercase().ends_with(suffix) {
                continue;
            }
            let Some(url) = a.get("browser_download_url").and_then(|v| v.as_str()) else {
                continue;
            };
            if !is_allowed_release_asset_url(url) {
                continue;
            }
            let size = a.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            if size == 0 || size > MAX_UPDATE_BYTES {
                continue;
            }
            let sha256 = a
                .get("digest")
                .and_then(|v| v.as_str())
                .and_then(parse_sha256_digest);
            return Some(ReleaseAsset {
                name: name.to_owned(),
                download_url: url.to_owned(),
                size,
                sha256,
            });
        }
    }
    None
}

/// The check's outcome: the status, and the release metadata when an update is available.
pub fn evaluate(current: &str, fetched: FetchResult) -> (UpdateStatus, Option<AvailableRelease>) {
    evaluate_for(
        current,
        fetched,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

/// [`evaluate`] with explicit `(os, arch)` for deterministic testing.
pub fn evaluate_for(
    current: &str,
    fetched: FetchResult,
    os: &str,
    arch: &str,
) -> (UpdateStatus, Option<AvailableRelease>) {
    let err = |m: String| (UpdateStatus::Error { message: m }, None);
    let (status, body) = match fetched {
        Ok(r) => r,
        Err(e) => return err(format!("Check failed: {e}")),
    };
    if status == 404 {
        // electron-updater's GitHub provider: no release to read.
        return err("No published versions on GitHub".into());
    }
    if !(200..300).contains(&status) {
        return err(format!("Check failed: HTTP {status}"));
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) else {
        return err("Check failed: unreadable release information".into());
    };
    let tag = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .unwrap_or_default();
    let Some(latest) = Version::parse(tag) else {
        return err(format!("Check failed: invalid version \"{tag}\""));
    };
    let Some(cur) = Version::parse(current) else {
        return err(format!("Check failed: invalid app version \"{current}\""));
    };
    if latest > cur {
        let page = v
            .get("html_url")
            .and_then(|u| u.as_str())
            .filter(|u| u.starts_with("https://github.com/yemirhan/micro-daw/releases/"))
            .unwrap_or(RELEASES_PAGE)
            .to_owned();
        let version = tag.trim_start_matches(['v', '=']).to_owned();
        let asset = v
            .get("assets")
            .and_then(|a| a.as_array())
            .and_then(|arr| select_asset_for(arr, os, arch));
        (
            UpdateStatus::Available {
                version: version.clone(),
            },
            Some(AvailableRelease {
                version,
                page,
                asset,
            }),
        )
    } else {
        (UpdateStatus::NotAvailable, None)
    }
}

/// Extracts `<Foo>.app` from an executable path `<Foo>.app/Contents/MacOS/<bin>`.
pub fn bundle_from_exe(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    if macos.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return None;
    }
    let bundle = contents.parent()?;
    let ext = bundle.extension().and_then(|e| e.to_str())?;
    if !ext.eq_ignore_ascii_case("app") {
        return None;
    }
    Some(bundle.to_path_buf())
}

/// The running macOS `.app` bundle, or `None` outside a bundle (dev builds, non-macOS).
pub fn running_app_bundle() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let canonical = fs::canonicalize(&exe).unwrap_or(exe);
    let bundle = bundle_from_exe(&canonical)?;
    bundle.is_dir().then_some(bundle)
}

/// True when macOS Gatekeeper launched the app from a read-only App Translocation mount.
pub fn is_app_translocated(bundle: &Path) -> bool {
    bundle
        .components()
        .any(|c| c.as_os_str() == "AppTranslocation")
}

/// Verifies `bundle` can be replaced in place (not translocated, parent directory writable).
pub fn check_install_target(bundle: &Path) -> Result<(), String> {
    if is_app_translocated(bundle) {
        return Err(
            "Move Micro DAW.app to /Applications before installing updates automatically.".into(),
        );
    }
    if !bundle.is_dir() || !bundle.join("Contents").join("MacOS").is_dir() {
        return Err("Current app bundle is not a valid macOS application.".into());
    }
    let Some(parent) = bundle.parent() else {
        return Err("Cannot determine where Micro DAW.app is installed.".into());
    };
    let probe = parent.join(format!(".micro-daw-update-probe-{}", uuid::Uuid::new_v4()));
    match OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::ReadOnlyFilesystem => Err(
            "Micro DAW is running from a read-only volume. Move it to /Applications to update."
                .into(),
        ),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(format!(
            "No write permission for {}. Move Micro DAW.app to a writable folder or install manually.",
            parent.display()
        )),
        Err(e) => Err(format!("Cannot update at {}: {e}", parent.display())),
    }
}

/// Removes leftover `staging-*` directories from `<updates_dir>`.
pub fn cleanup_stale_staging(updates_dir: &Path) {
    let Ok(entries) = fs::read_dir(updates_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with("staging-") {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// The whole check (DNS, connect, TLS, headers, body) ends within this.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// No byte for this long (after the request went out) ends the check.
pub const CHECK_IDLE: Duration = Duration::from_secs(15);
/// Per-hop connect timeout for update downloads.
pub const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// No byte for this long ends the update download.
pub const DOWNLOAD_IDLE: Duration = Duration::from_secs(30);
/// Total time allowed for an update download.
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);

const USER_AGENT: &str = concat!("micro-daw/", env!("CARGO_PKG_VERSION"));

/// The real fetch: TLS through the pack store's connector (webpki roots). Every wait inside
/// it polls a check at least every `POLL` (mdaw-packs `http.rs`), which ends the fetch after
/// [`CHECK_TIMEOUT`] in all or [`CHECK_IDLE`] without data.
pub fn github_fetcher() -> Fetcher {
    Arc::new(|| {
        let url = Url::parse(LATEST_RELEASE_API).map_err(|e| e.to_string())?;
        let start = Instant::now();
        let progress = std::cell::Cell::new(start);
        let check = || {
            let now = Instant::now();
            if now.duration_since(start) >= CHECK_TIMEOUT {
                Err(Interrupt::Aborted)
            } else if now.duration_since(progress.get()) >= CHECK_IDLE {
                Err(Interrupt::TimedOut)
            } else {
                Ok(())
            }
        };
        let timed_out = |e: HttpError| -> String {
            if start.elapsed() >= CHECK_IDLE.min(CHECK_TIMEOUT) {
                "timed out".into()
            } else {
                format!("{e:?}")
            }
        };
        let mut res = get(
            &TlsConnector::new(),
            &url,
            USER_AGENT,
            Duration::from_secs(10),
            &check,
        )
        .map_err(timed_out)?;
        let mut body = Vec::new();
        let mut buf = [0u8; 16 * 1024];
        loop {
            let n = res.read(&mut buf, &check).map_err(timed_out)?;
            if n == 0 {
                break;
            }
            progress.set(Instant::now());
            body.extend_from_slice(&buf[..n]);
            if body.len() > 4 * 1024 * 1024 {
                return Err("response too large".into());
            }
        }
        Ok((res.status, String::from_utf8_lossy(&body).into_owned()))
    })
}

/// Downloads a release archive with manual HTTPS allowlisted redirect following, verifying
/// size and optional SHA-256 while streaming to `dest`.
pub fn download_archive(
    connector: &dyn Connector,
    asset: &ReleaseAsset,
    dest: &Path,
    cancel: &AtomicBool,
    allow_any_host_for_test: bool,
    mut on_progress: impl FnMut(f64),
) -> Result<(u64, String), DownloadError> {
    let start = Instant::now();
    let last_byte = std::cell::Cell::new(start);
    let check = || -> Result<(), Interrupt> {
        if cancel.load(AtomicOrdering::Relaxed) {
            return Err(Interrupt::Aborted);
        }
        let now = Instant::now();
        if now.duration_since(start) >= DOWNLOAD_TIMEOUT {
            return Err(Interrupt::TimedOut);
        }
        if now.duration_since(last_byte.get()) >= DOWNLOAD_IDLE {
            return Err(Interrupt::TimedOut);
        }
        Ok(())
    };
    let map_http = |e: HttpError| -> DownloadError {
        if cancel.load(AtomicOrdering::Relaxed) {
            return DownloadError::Cancelled;
        }
        match e {
            HttpError::Interrupted(Interrupt::Aborted) => DownloadError::Cancelled,
            HttpError::Interrupted(Interrupt::TimedOut) => {
                DownloadError::Failed("Download timed out".into())
            }
            HttpError::Network(m) => DownloadError::Failed(format!("Download failed: {m}")),
        }
    };

    let mut current = asset.download_url.clone();
    let mut response = None;
    for hop in 0..=MAX_REDIRECTS {
        if !allow_any_host_for_test {
            let allowed = if hop == 0 {
                is_allowed_release_asset_url(&current)
            } else {
                is_allowed_download_hop(&current)
            };
            if !allowed {
                return Err(DownloadError::Failed(
                    "Download blocked: untrusted redirect host".into(),
                ));
            }
        }
        let parsed = Url::parse(&current)
            .map_err(|e| DownloadError::Failed(format!("Invalid download URL: {e}")))?;
        last_byte.set(Instant::now());
        let res = get(
            connector,
            &parsed,
            USER_AGENT,
            DOWNLOAD_CONNECT_TIMEOUT,
            &check,
        )
        .map_err(map_http)?;
        if (300..400).contains(&res.status) {
            let Some(loc) = res.header("location").map(str::to_owned) else {
                return Err(DownloadError::Failed(format!(
                    "Download failed: redirect without location (HTTP {})",
                    res.status
                )));
            };
            drop(res);
            current = parsed
                .join(&loc)
                .map_err(|e| DownloadError::Failed(format!("Invalid redirect URL: {e}")))?
                .to_string();
            continue;
        }
        if !(200..300).contains(&res.status) {
            return Err(DownloadError::Failed(format!(
                "Download failed: HTTP {}",
                res.status
            )));
        }
        response = Some(res);
        break;
    }
    let mut res = response
        .ok_or_else(|| DownloadError::Failed("Download failed: too many redirects".into()))?;

    let header_len = res
        .header("content-length")
        .and_then(|v| v.parse::<u64>().ok());
    if let Some(cl) = header_len
        && cl > MAX_UPDATE_BYTES
    {
        return Err(DownloadError::Failed(
            "Download failed: archive exceeds size limit".into(),
        ));
    }
    let expected_total = header_len
        .filter(|&n| n > 0)
        .or_else(|| (asset.size > 0).then_some(asset.size));

    let mut file = File::create(dest)
        .map_err(|e| DownloadError::Failed(format!("Could not create download file: {e}")))?;
    let mut hasher = Sha256::new();
    let mut received: u64 = 0;
    let mut buf = [0u8; 32 * 1024];
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut last_pct: f64 = -1.0;

    loop {
        let n = res.read(&mut buf, &check).map_err(map_http)?;
        if n == 0 {
            break;
        }
        last_byte.set(Instant::now());
        received = received.saturating_add(n as u64);
        if received > MAX_UPDATE_BYTES {
            return Err(DownloadError::Failed(
                "Download failed: archive exceeds size limit".into(),
            ));
        }
        file.write_all(&buf[..n])
            .map_err(|e| DownloadError::Failed(format!("Could not write update file: {e}")))?;
        hasher.update(&buf[..n]);

        if let Some(total) = expected_total {
            let pct = ((received as f64 / total as f64) * 100.0).clamp(0.0, 99.0);
            if (pct - last_pct).abs() >= 1.0 || last_emit.elapsed() >= Duration::from_millis(80) {
                last_pct = pct;
                last_emit = Instant::now();
                on_progress(pct);
            }
        }
    }

    file.sync_all()
        .map_err(|e| DownloadError::Failed(format!("Could not flush update file: {e}")))?;
    drop(file);

    if asset.size > 0 && received != asset.size {
        return Err(DownloadError::Failed(format!(
            "Update verification failed: expected {} bytes, got {received}",
            asset.size
        )));
    }
    let actual_sha256 = hex_lower(&hasher.finalize());
    if let Some(expected) = &asset.sha256
        && &actual_sha256 != expected
    {
        return Err(DownloadError::Failed(
            "Update verification failed: checksum mismatch".into(),
        ));
    }
    Ok((received, actual_sha256))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadError {
    Cancelled,
    Failed(String),
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// Parses `TeamIdentifier=<id>` from `codesign -dvv` stderr output. Returns `None` for ad-hoc
/// or Apple platform signatures (`TeamIdentifier=not set`).
pub fn parse_team_identifier(codesign_stderr: &str) -> Option<String> {
    for line in codesign_stderr.lines() {
        if let Some(rest) = line.trim().strip_prefix("TeamIdentifier=") {
            let id = rest.trim();
            if !id.is_empty() && id != "not set" {
                return Some(id.to_owned());
            }
            return None;
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn codesign_team_id(bundle: &Path) -> Result<Option<String>, String> {
    let out = Command::new("/usr/bin/codesign")
        .args(["-dvv"])
        .arg(bundle)
        .output()
        .map_err(|e| format!("Could not run codesign: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "Code signature inspection failed: {}",
            stderr.trim()
        ));
    }
    Ok(parse_team_identifier(&String::from_utf8_lossy(&out.stderr)))
}

/// Extracts `zip_path` into `extracted_dir` and verifies the macOS `.app` bundle's structure,
/// `Info.plist`, code signature, and (when Developer ID signed) matching `TeamIdentifier`.
#[cfg(target_os = "macos")]
pub fn extract_and_verify_mac_bundle(
    zip_path: &Path,
    extracted_dir: &Path,
    expected_version: &str,
    running_bundle: &Path,
) -> Result<PathBuf, String> {
    fs::create_dir_all(extracted_dir)
        .map_err(|e| format!("Could not create extract folder: {e}"))?;
    let ditto = Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(zip_path)
        .arg(extracted_dir)
        .output()
        .map_err(|e| format!("Could not run ditto: {e}"))?;
    if !ditto.status.success() {
        let err = String::from_utf8_lossy(&ditto.stderr);
        return Err(format!("Could not extract update archive: {}", err.trim()));
    }

    let app_path = extracted_dir.join(APP_BUNDLE_NAME);
    let meta = fs::symlink_metadata(&app_path)
        .map_err(|_| format!("Update archive does not contain {APP_BUNDLE_NAME}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("Update archive contains an invalid app bundle".into());
    }

    let exe_path = app_path
        .join("Contents")
        .join("MacOS")
        .join(BUNDLE_EXECUTABLE);
    let exe_meta = fs::symlink_metadata(&exe_path)
        .map_err(|_| "Update bundle is missing its executable".to_owned())?;
    if exe_meta.file_type().is_symlink() || !exe_meta.is_file() {
        return Err("Update bundle executable is invalid".into());
    }

    let plist_path = app_path.join("Contents").join("Info.plist");
    let plutil = Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-"])
        .arg(&plist_path)
        .output()
        .map_err(|e| format!("Could not inspect Info.plist: {e}"))?;
    if !plutil.status.success() {
        return Err("Update bundle has an unreadable Info.plist".into());
    }
    let plist: serde_json::Value = serde_json::from_slice(&plutil.stdout)
        .map_err(|_| "Update bundle Info.plist is malformed".to_owned())?;
    if plist.get("CFBundleIdentifier").and_then(|v| v.as_str()) != Some(BUNDLE_ID) {
        return Err("Update bundle identifier does not match Micro DAW".into());
    }
    if plist.get("CFBundleExecutable").and_then(|v| v.as_str()) != Some(BUNDLE_EXECUTABLE) {
        return Err("Update bundle executable name does not match Micro DAW".into());
    }
    let bundle_ver_raw = plist
        .get("CFBundleShortVersionString")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let Some(bundle_ver) = Version::parse(bundle_ver_raw) else {
        return Err(format!(
            "Update bundle has an invalid version \"{bundle_ver_raw}\""
        ));
    };
    if let Some(expected) = Version::parse(expected_version)
        && bundle_ver != expected
    {
        return Err(format!(
            "Update bundle version ({bundle_ver_raw}) does not match release ({expected_version})"
        ));
    }

    // Clear quarantine xattr if present (best-effort).
    let _ = Command::new("/usr/bin/xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(&app_path)
        .output();

    // Verify strict code signature.
    let verify = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&app_path)
        .output()
        .map_err(|e| format!("Could not run codesign: {e}"))?;
    if !verify.status.success() {
        let err = String::from_utf8_lossy(&verify.stderr);
        return Err(format!(
            "Update code signature verification failed: {}",
            err.trim()
        ));
    }

    // When the running app is Developer ID signed, require the update to have the same Team ID.
    if let Ok(Some(expected_team)) = codesign_team_id(running_bundle) {
        let staged_team = codesign_team_id(&app_path)?;
        if staged_team.as_deref() != Some(expected_team.as_str()) {
            return Err("Update signature team does not match the installed app".into());
        }
    }

    Ok(app_path)
}

#[cfg(not(target_os = "macos"))]
pub fn extract_and_verify_mac_bundle(
    _zip_path: &Path,
    _extracted_dir: &Path,
    _expected_version: &str,
    _running_bundle: &Path,
) -> Result<PathBuf, String> {
    Err("In-app updates are currently supported on macOS only.".into())
}

/// Real background downloader + verifier for GitHub releases.
pub fn github_downloader() -> Downloader {
    Arc::new(|release, target_bundle, updates_dir, cancel, tx, waker| {
        let wake = || {
            if let Some(w) = &waker {
                w();
            }
        };
        let send = |ev: DownloadEvent| {
            let _ = tx.send(ev);
            wake();
        };
        if let Err(e) = check_install_target(&target_bundle) {
            send(DownloadEvent::Error(e));
            return;
        }
        let Some(asset) = release.asset.clone() else {
            send(DownloadEvent::Error(
                "No downloadable update asset for this platform".into(),
            ));
            return;
        };
        cleanup_stale_staging(&updates_dir);
        let staging_root = updates_dir.join(format!(
            "staging-{}-{}",
            release.version,
            uuid::Uuid::new_v4()
        ));
        if let Err(e) = fs::create_dir_all(&staging_root) {
            send(DownloadEvent::Error(format!(
                "Could not create update folder: {e}"
            )));
            return;
        }
        let zip_path = staging_root.join("update.zip");
        let connector = TlsConnector::new();
        let dl = download_archive(&connector, &asset, &zip_path, &cancel, false, |percent| {
            let _ = tx.send(DownloadEvent::Progress { percent });
            wake();
        });
        match dl {
            Ok(_) => {}
            Err(DownloadError::Cancelled) => {
                let _ = fs::remove_dir_all(&staging_root);
                send(DownloadEvent::Cancelled);
                return;
            }
            Err(DownloadError::Failed(msg)) => {
                let _ = fs::remove_dir_all(&staging_root);
                send(DownloadEvent::Error(msg));
                return;
            }
        }
        if cancel.load(AtomicOrdering::Relaxed) {
            let _ = fs::remove_dir_all(&staging_root);
            send(DownloadEvent::Cancelled);
            return;
        }
        send(DownloadEvent::Verifying);
        let extracted = staging_root.join("extracted");
        match extract_and_verify_mac_bundle(&zip_path, &extracted, &release.version, &target_bundle)
        {
            Ok(staged_app) => {
                let _ = fs::remove_file(&zip_path);
                if cancel.load(AtomicOrdering::Relaxed) {
                    let _ = fs::remove_dir_all(&staging_root);
                    send(DownloadEvent::Cancelled);
                    return;
                }
                send(DownloadEvent::Ready(StagedUpdate {
                    version: release.version,
                    staged_app,
                    staging_root,
                }));
            }
            Err(msg) => {
                let _ = fs::remove_dir_all(&staging_root);
                send(DownloadEvent::Error(msg));
            }
        }
    })
}

/// Detached macOS helper script: waits for `$1` (PID) to exit, atomically swaps `$3` (staged
/// `.app`) over `$2` (target `.app`) with rollback on failure, deletes `$4` (staging root),
/// clears quarantine, and relaunches when `$5 == "1"`.
pub const SWAP_SCRIPT: &str = r#"
set -eu

PID="$1"
TARGET="$2"
STAGED="$3"
STAGING_ROOT="$4"
RELAUNCH="${5:-1}"

i=0
while kill -0 "$PID" 2>/dev/null; do
  case "$(/bin/ps -o stat= -p "$PID" 2>/dev/null || true)" in
    ""|Z*) break ;;
  esac
  i=$((i + 1))
  if [ "$i" -ge 300 ]; then
    echo "updater: timed out waiting for pid $PID to exit" >&2
    exit 1
  fi
  sleep 0.1
done

sleep 0.2

PARENT="$(dirname "$TARGET")"
BASE="$(basename "$TARGET")"
TMP_NEW="$PARENT/.$BASE.update-new.$$"
BACKUP="$PARENT/.$BASE.update-backup.$$"

rm -rf "$TMP_NEW" "$BACKUP"

if ! mv "$STAGED" "$TMP_NEW" 2>/dev/null; then
  rm -rf "$TMP_NEW"
  /usr/bin/ditto "$STAGED" "$TMP_NEW"
fi

if [ ! -d "$TMP_NEW/Contents/MacOS" ]; then
  echo "updater: staged bundle invalid at $TMP_NEW" >&2
  rm -rf "$TMP_NEW"
  exit 1
fi

if [ -e "$TARGET" ]; then
  if ! mv "$TARGET" "$BACKUP"; then
    echo "updater: failed to back up existing bundle" >&2
    rm -rf "$TMP_NEW"
    exit 1
  fi
fi

if ! mv "$TMP_NEW" "$TARGET"; then
  echo "updater: failed to move new bundle into place; rolling back" >&2
  if [ -e "$BACKUP" ]; then
    mv "$BACKUP" "$TARGET" || true
  fi
  rm -rf "$TMP_NEW"
  exit 1
fi

rm -rf "$BACKUP" "$STAGING_ROOT" || true
/usr/bin/xattr -dr com.apple.quarantine "$TARGET" 2>/dev/null || true
/usr/bin/touch "$TARGET" 2>/dev/null || true

if [ "$RELAUNCH" = "1" ]; then
  /usr/bin/open "$TARGET"
fi
"#;

/// Spawns the detached swap-and-relaunch helper (macOS only).
#[cfg(target_os = "macos")]
pub fn spawn_install_helper(req: &InstallRequest) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    if let Some(parent) = req.log_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let log = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&req.log_path)
        .ok();
    let stdout = log
        .as_ref()
        .and_then(|f| f.try_clone().ok())
        .map(Stdio::from)
        .unwrap_or_else(Stdio::null);
    let stderr = log.map(Stdio::from).unwrap_or_else(Stdio::null);
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", SWAP_SCRIPT, "micro-daw-updater"])
        .arg(req.pid.to_string())
        .arg(&req.target_bundle)
        .arg(&req.staged_app)
        .arg(&req.staging_root)
        .arg("1")
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .process_group(0);
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not launch update installer: {e}"))
}

#[cfg(not(target_os = "macos"))]
pub fn spawn_install_helper(_req: &InstallRequest) -> Result<(), String> {
    Err("In-app updates are currently supported on macOS only.".into())
}

/// The real installer hook.
pub fn mac_installer() -> Installer {
    Arc::new(spawn_install_helper)
}

/// The UI's own bound on a check (the fetch thread's deadlines plus a margin): past it the
/// check fails as "timed out" even if the thread is stuck somewhere no deadline reaches (an OS
/// DNS lookup), and "Check now" works again.
pub const UI_DEADLINE: Duration = Duration::from_secs(35);

/// `useAutoUpdater`'s state.
pub struct Updater {
    pub status: UpdateStatus,
    /// Finer stage while `status` is `UpdateStatus::Downloading`.
    pub stage: Option<DownloadStage>,
    /// The release page of an available update.
    pub page: Option<String>,
    /// Full release metadata (kept across download errors so the user can retry or open GitHub).
    pub release: Option<AvailableRelease>,
    /// Verified update bundle ready to install on restart.
    pub staged: Option<StagedUpdate>,
    /// `autoCheckUpdates` ran its start-up check.
    pub checked_on_start: bool,
    /// User dismissed the bottom-right update toast for the current available/ready state.
    pub dismissed_note: bool,
    /// Installed `.app` bundle path when running inside a macOS bundle.
    pub target_bundle: Option<PathBuf>,
    /// Directory where staging archives and `updater.log` are kept (`<data_dir>/updates`).
    pub updates_dir: Option<PathBuf>,
    fetcher: Option<Fetcher>,
    downloader: Option<Downloader>,
    installer: Option<Installer>,
    waker: Option<rune::Waker>,
    rx: Option<Receiver<FetchResult>>,
    dl_rx: Option<Receiver<DownloadEvent>>,
    dl_cancel: Option<Arc<AtomicBool>>,
    /// When the running check is given up ([`UI_DEADLINE`] after it started).
    deadline: Option<Instant>,
    /// Runs the fetch inline (headless tests: no thread timing).
    pub sync: bool,
}

impl Default for Updater {
    fn default() -> Self {
        Self {
            status: UpdateStatus::Idle,
            stage: None,
            page: None,
            release: None,
            staged: None,
            checked_on_start: false,
            dismissed_note: false,
            target_bundle: None,
            updates_dir: None,
            fetcher: None,
            downloader: None,
            installer: None,
            waker: None,
            rx: None,
            dl_rx: None,
            dl_cancel: None,
            deadline: None,
            sync: false,
        }
    }
}

impl Updater {
    pub fn with_fetcher(fetcher: Fetcher, sync: bool) -> Self {
        Self {
            fetcher: Some(fetcher),
            sync,
            ..Self::default()
        }
    }

    /// Window-app configuration: GitHub checker, downloader, macOS installer, running bundle
    /// detection, and stale staging cleanup. Disabled no-op on iOS.
    pub fn for_window(data_dir: &Path) -> Self {
        #[cfg(target_os = "ios")]
        {
            let _ = data_dir;
            Self::default()
        }
        #[cfg(not(target_os = "ios"))]
        {
            let updates_dir = data_dir.join("updates");
            cleanup_stale_staging(&updates_dir);
            Self {
                fetcher: Some(github_fetcher()),
                downloader: Some(github_downloader()),
                installer: Some(mac_installer()),
                target_bundle: running_app_bundle(),
                updates_dir: Some(updates_dir),
                ..Self::default()
            }
        }
    }

    /// Configures injectable downloader/installer + bundle/staging paths (for tests).
    pub fn with_self_update(
        mut self,
        target_bundle: PathBuf,
        updates_dir: PathBuf,
        downloader: Downloader,
        installer: Installer,
    ) -> Self {
        self.target_bundle = Some(target_bundle);
        self.updates_dir = Some(updates_dir);
        self.downloader = Some(downloader);
        self.installer = Some(installer);
        self
    }

    pub fn set_waker(&mut self, waker: rune::Waker) {
        self.waker = Some(waker);
    }

    pub fn checking(&self) -> bool {
        self.status == UpdateStatus::Checking
    }

    pub fn downloading(&self) -> bool {
        matches!(self.status, UpdateStatus::Downloading { .. })
    }

    pub fn busy(&self) -> bool {
        self.checking() || self.downloading()
    }

    /// True when the available release has a matching asset and we have a `.app` bundle target
    /// + downloader + installer configured.
    pub fn can_self_update(&self) -> bool {
        self.target_bundle.is_some()
            && self.updates_dir.is_some()
            && self.downloader.is_some()
            && self.installer.is_some()
            && self.release.as_ref().is_some_and(|r| r.asset.is_some())
    }

    /// Asset byte size of the currently available release, if known.
    pub fn asset_size(&self) -> Option<u64> {
        self.release.as_ref()?.asset.as_ref().map(|a| a.size)
    }

    /// `checkForUpdates()`: `checking`, then the answer. Without a fetcher (headless snapshots,
    /// iOS, and tests that inject none) nothing happens.
    pub fn check(&mut self) {
        if cfg!(target_os = "ios") {
            return;
        }
        let Some(f) = self.fetcher.clone() else {
            return;
        };
        if self.busy() {
            return;
        }
        self.status = UpdateStatus::Checking;
        self.stage = None;
        self.page = None;
        self.release = None;
        if let Some(old) = self.staged.take() {
            let _ = fs::remove_dir_all(&old.staging_root);
        }
        if self.sync {
            self.apply(f());
            return;
        }
        let (tx, rx) = channel();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let _ = tx.send(f());
            if let Some(w) = waker {
                w();
            }
        });
        self.rx = Some(rx);
        self.deadline = Some(Instant::now() + UI_DEADLINE);
    }

    /// Begins downloading and verifying the available update in the background.
    pub fn start_download(&mut self) {
        if self.busy() || self.staged.is_some() {
            return;
        }
        let (Some(release), Some(target), Some(updates_dir), Some(downloader)) = (
            self.release.clone(),
            self.target_bundle.clone(),
            self.updates_dir.clone(),
            self.downloader.clone(),
        ) else {
            return;
        };
        if release.asset.is_none() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        self.status = UpdateStatus::Downloading { percent: 0.0 };
        self.stage = Some(DownloadStage::Downloading);
        self.dl_cancel = Some(cancel.clone());
        self.dl_rx = Some(rx);
        self.dismissed_note = false;
        let waker = self.waker.clone();
        if self.sync {
            downloader(release, target, updates_dir, cancel, tx, waker);
            self.poll_download();
            return;
        }
        std::thread::Builder::new()
            .name("mdaw-updater-dl".into())
            .spawn(move || {
                downloader(release, target, updates_dir, cancel, tx, waker);
            })
            .ok();
    }

    /// Signals an in-flight download to stop; transitions back to `Available` once stopped.
    pub fn cancel_download(&mut self) {
        if let Some(cancel) = &self.dl_cancel {
            cancel.store(true, AtomicOrdering::Relaxed);
        }
        // Immediately restore `Available` in the UI; the worker thread cleans up its staging
        // directory and its late messages are dropped when `dl_rx` is cleared.
        self.dl_rx = None;
        self.dl_cancel = None;
        self.stage = None;
        if let Some(rel) = &self.release {
            self.status = UpdateStatus::Available {
                version: rel.version.clone(),
            };
        } else {
            self.status = UpdateStatus::Idle;
        }
    }

    /// Validates that a staged update is present and target is writable before shutting down.
    pub fn prepare_install(&mut self) -> Result<InstallRequest, String> {
        let Some(staged) = &self.staged else {
            return Err("No downloaded update is ready to install.".into());
        };
        let Some(target_bundle) = &self.target_bundle else {
            return Err("Cannot determine where Micro DAW.app is installed.".into());
        };
        let Some(updates_dir) = &self.updates_dir else {
            return Err("Update directory is not configured.".into());
        };
        if !staged.staged_app.is_dir() {
            self.staged = None;
            return Err("The staged update is no longer on disk. Download it again.".into());
        }
        check_install_target(target_bundle)?;
        Ok(InstallRequest {
            pid: std::process::id(),
            target_bundle: target_bundle.clone(),
            staged_app: staged.staged_app.clone(),
            staging_root: staged.staging_root.clone(),
            log_path: updates_dir.join("updater.log"),
        })
    }

    /// Launches the detached installer helper for a previously validated [`InstallRequest`].
    pub fn run_install(&self, req: &InstallRequest) -> Result<(), String> {
        let Some(installer) = &self.installer else {
            return Err("In-app installer is not configured.".into());
        };
        installer(req)
    }

    /// A finished fetch, check timeout, or download progress/completion. True when status changed.
    pub fn poll(&mut self, now: Instant) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(r) => {
                    self.rx = None;
                    self.deadline = None;
                    self.apply(r);
                    changed = true;
                }
                Err(TryRecvError::Empty) => {
                    if self.deadline.is_some_and(|d| now >= d) {
                        // The thread finishes (or not) on its own; its answer is dropped.
                        self.rx = None;
                        self.deadline = None;
                        self.apply(Err("timed out".into()));
                        changed = true;
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.rx = None;
                    self.deadline = None;
                    self.apply(Err("Check failed".into()));
                    changed = true;
                }
            }
        }
        changed |= self.poll_download();
        changed
    }

    fn poll_download(&mut self) -> bool {
        let Some(rx) = self.dl_rx.take() else {
            return false;
        };
        let mut changed = false;
        let mut keep = true;
        loop {
            match rx.try_recv() {
                Ok(DownloadEvent::Progress { percent }) => {
                    self.status = UpdateStatus::Downloading { percent };
                    self.stage = Some(DownloadStage::Downloading);
                    changed = true;
                }
                Ok(DownloadEvent::Verifying) => {
                    self.status = UpdateStatus::Downloading { percent: 100.0 };
                    self.stage = Some(DownloadStage::Verifying);
                    changed = true;
                }
                Ok(DownloadEvent::Ready(staged)) => {
                    let version = staged.version.clone();
                    self.staged = Some(staged);
                    self.status = UpdateStatus::Downloaded { version };
                    self.stage = None;
                    self.dl_cancel = None;
                    self.dismissed_note = false;
                    changed = true;
                    keep = false;
                    break;
                }
                Ok(DownloadEvent::Cancelled) => {
                    self.stage = None;
                    self.dl_cancel = None;
                    if let Some(rel) = &self.release {
                        self.status = UpdateStatus::Available {
                            version: rel.version.clone(),
                        };
                    } else {
                        self.status = UpdateStatus::Idle;
                    }
                    changed = true;
                    keep = false;
                    break;
                }
                Ok(DownloadEvent::Error(message)) => {
                    self.stage = None;
                    self.dl_cancel = None;
                    self.status = UpdateStatus::Error { message };
                    changed = true;
                    keep = false;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.stage = None;
                    self.dl_cancel = None;
                    self.status = UpdateStatus::Error {
                        message: "Update download stopped unexpectedly".into(),
                    };
                    changed = true;
                    keep = false;
                    break;
                }
            }
        }
        if keep {
            self.dl_rx = Some(rx);
        }
        changed
    }

    fn apply(&mut self, r: FetchResult) {
        let (status, release) = evaluate(env!("CARGO_PKG_VERSION"), r);
        self.page = release.as_ref().map(|rel| rel.page.clone());
        if matches!(status, UpdateStatus::Available { .. }) {
            self.dismissed_note = false;
        }
        self.status = status;
        self.release = release;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap_or_else(|| panic!("{s}"))
    }

    #[test]
    fn semver_precedence_matches_the_spec_order() {
        let order = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1",
            "1.1.0",
            "2.0.0",
        ];
        for w in order.windows(2) {
            assert!(v(w[0]) < v(w[1]), "{} < {}", w[0], w[1]);
        }
        assert_eq!(v("v1.4.0"), v("1.4.0"));
        assert_eq!(v("1.4.0+build.7"), v("1.4.0"));
        for bad in [
            "1.4",
            "01.4.0",
            "1.4.0.1",
            "1.4.0-",
            "x",
            "1.4.0-a..b",
            "1.4.0-01",
            "1.4.0-rc.007",
            "1.4.0+",
            "1.4.0+a..b",
            "1.4.0+a_b",
            "1.4.0-é",
            "+1.4.0",
        ] {
            assert!(Version::parse(bad).is_none(), "{bad}");
        }
        for ok in [
            "1.4.0-0",
            "1.4.0-0a",
            "1.4.0-x-y.1",
            "1.4.0+001",
            "1.4.0-rc.1+exp.sha.5114f85",
        ] {
            assert!(Version::parse(ok).is_some(), "{ok}");
        }
        assert!(v("1.0.0-99999999999999999999") < v("1.0.0-100000000000000000000"));
        assert!(v("1.0.0-18446744073709551616") > v("1.0.0-18446744073709551615"));
        assert!(v("1.0.0-9") < v("1.0.0-10"));
        assert!(
            v("1.0.0-99999999999999999999") < v("1.0.0-a"),
            "numeric below alpha"
        );
    }

    #[test]
    fn a_stuck_check_times_out_and_can_run_again() {
        let mut u = Updater::with_fetcher(
            Arc::new(|| {
                std::thread::sleep(Duration::from_secs(3600));
                Ok((200, String::new()))
            }),
            false,
        );
        u.check();
        let t0 = Instant::now();
        assert!(!u.poll(t0));
        assert_eq!(u.status, UpdateStatus::Checking);
        assert!(u.poll(t0 + UI_DEADLINE));
        assert_eq!(
            u.status,
            UpdateStatus::Error {
                message: "Check failed: timed out".into()
            }
        );
        u.fetcher = Some(Arc::new(|| Ok((200, r#"{"tag_name":"v99.0.0"}"#.into()))));
        u.sync = true;
        u.check();
        assert!(matches!(u.status, UpdateStatus::Available { .. }));
    }

    #[test]
    fn evaluate_reports_like_electron_updater_and_selects_matching_asset() {
        let rel = |tag: &str| {
            Ok((
                200,
                format!(
                    r#"{{"tag_name":"{tag}","html_url":"https://github.com/yemirhan/micro-daw/releases/tag/{tag}","assets":[{{"name":"Micro-DAW-1.5.0-mac-arm64.zip","size":20743003,"digest":"sha256:50cc99529ce4d229d3f0ea4164089ddb71bc6bb2dbb7a7ddb7946d9ce4749ceb","browser_download_url":"https://github.com/yemirhan/micro-daw/releases/download/{tag}/Micro-DAW-1.5.0-mac-arm64.zip"}}]}}"#
                ),
            ))
        };
        let (s, info) = evaluate_for("1.4.0", rel("v1.5.0"), "macos", "aarch64");
        assert_eq!(
            s,
            UpdateStatus::Available {
                version: "1.5.0".into()
            }
        );
        let info = info.expect("release");
        assert_eq!(
            info.page,
            "https://github.com/yemirhan/micro-daw/releases/tag/v1.5.0"
        );
        let asset = info.asset.expect("arm64 asset");
        assert_eq!(asset.name, "Micro-DAW-1.5.0-mac-arm64.zip");
        assert_eq!(asset.size, 20743003);
        assert_eq!(
            asset.sha256.as_deref(),
            Some("50cc99529ce4d229d3f0ea4164089ddb71bc6bb2dbb7a7ddb7946d9ce4749ceb")
        );

        // Non-matching arch/OS returns release with asset = None (falls back to release page).
        let (_, win_info) = evaluate_for("1.4.0", rel("v1.5.0"), "windows", "x86_64");
        assert!(win_info.unwrap().asset.is_none());
        let (_, x64_info) = evaluate_for("1.4.0", rel("v1.5.0"), "macos", "x86_64");
        assert!(x64_info.unwrap().asset.is_none());

        assert_eq!(
            evaluate("1.4.0", rel("v1.4.0")).0,
            UpdateStatus::NotAvailable
        );
        assert_eq!(
            evaluate("1.4.0", rel("1.3.9")).0,
            UpdateStatus::NotAvailable
        );
        assert!(matches!(
            evaluate("1.4.0", rel("1.4.1-beta.1")).0,
            UpdateStatus::Available { .. }
        ));
        assert_eq!(
            evaluate("1.4.0", rel("1.4.0-rc.1")).0,
            UpdateStatus::NotAvailable
        );
        // Foreign page and foreign download URL are rejected.
        let (_, info) = evaluate_for(
            "1.0.0",
            Ok((
                200,
                r#"{"tag_name":"2.0.0","html_url":"https://evil.example/x","assets":[{"name":"Micro-DAW-2.0.0-mac-arm64.zip","size":100,"browser_download_url":"https://evil.example/bad.zip"}]}"#.into(),
            )),
            "macos",
            "aarch64",
        );
        let info = info.unwrap();
        assert_eq!(info.page, RELEASES_PAGE);
        assert!(info.asset.is_none());

        let msg = |r| match evaluate("1.4.0", r).0 {
            UpdateStatus::Error { message } => message,
            o => panic!("{o:?}"),
        };
        assert_eq!(
            msg(Ok((404, "{}".into()))),
            "No published versions on GitHub"
        );
        assert_eq!(msg(Ok((503, String::new()))), "Check failed: HTTP 503");
        assert_eq!(msg(Err("offline".into())), "Check failed: offline");
        assert_eq!(
            msg(Ok((200, r#"{"tag_name":"latest"}"#.into()))),
            "Check failed: invalid version \"latest\""
        );
    }

    #[test]
    fn url_allowlist_permits_github_release_hosts_and_blocks_others() {
        assert!(is_allowed_release_asset_url(
            "https://github.com/yemirhan/micro-daw/releases/download/v2.3.0/Micro-DAW-2.3.0-mac-arm64.zip"
        ));
        assert!(!is_allowed_release_asset_url(
            "http://github.com/yemirhan/micro-daw/releases/download/v2.3.0/a.zip"
        ));
        assert!(!is_allowed_release_asset_url(
            "https://github.com/other/repo/releases/download/v2.3.0/a.zip"
        ));
        assert!(is_allowed_download_hop(
            "https://release-assets.githubusercontent.com/github-production-release-asset/123"
        ));
        assert!(is_allowed_download_hop(
            "https://objects.githubusercontent.com/something"
        ));
        assert!(!is_allowed_download_hop(
            "http://release-assets.githubusercontent.com/downgrade"
        ));
        assert!(!is_allowed_download_hop(
            "https://evil.githubusercontent.com.attacker.com/x"
        ));
        assert!(!is_allowed_download_hop("https://githubusercontent.com/x"));
        assert!(!is_allowed_download_hop("https://user:pass@github.com/x"));
    }

    #[test]
    fn bundle_path_detection_and_translocation_checks() {
        assert_eq!(
            bundle_from_exe(Path::new(
                "/Applications/Micro DAW.app/Contents/MacOS/micro-daw"
            )),
            Some(PathBuf::from("/Applications/Micro DAW.app"))
        );
        assert_eq!(
            bundle_from_exe(Path::new(
                "/Users/dev/micro-daw/rune/target/release/micro-daw"
            )),
            None
        );
        assert!(is_app_translocated(Path::new(
            "/private/var/folders/xx/yy/T/AppTranslocation/1234/d/Micro DAW.app"
        )));
        assert!(!is_app_translocated(Path::new(
            "/Applications/Micro DAW.app"
        )));
    }

    #[test]
    fn codesign_team_identifier_parsing() {
        let dev_id = "Executable=/Applications/Micro DAW.app/Contents/MacOS/micro-daw\nAuthority=Developer ID Application: Test (AB12CD34EF)\nTeamIdentifier=AB12CD34EF\n";
        assert_eq!(parse_team_identifier(dev_id).as_deref(), Some("AB12CD34EF"));
        let adhoc = "Executable=/tmp/a\nTeamIdentifier=not set\n";
        assert_eq!(parse_team_identifier(adhoc), None);
    }

    #[test]
    fn the_check_runs_on_a_thread_and_polls_in() {
        let mut u = Updater::with_fetcher(
            Arc::new(|| Ok((200, r#"{"tag_name":"v99.0.0"}"#.into()))),
            false,
        );
        u.check();
        assert_eq!(u.status, UpdateStatus::Checking);
        let t = Instant::now();
        while !u.poll(Instant::now()) {
            assert!(t.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            u.status,
            UpdateStatus::Available {
                version: "99.0.0".into()
            }
        );
        assert_eq!(u.page.as_deref(), Some(RELEASES_PAGE));
    }

    struct PlainConnector;
    impl Connector for PlainConnector {
        fn connect(
            &self,
            url: &Url,
            timeout: Duration,
            check: mdaw_packs::http::Check,
        ) -> Result<Box<dyn mdaw_packs::http::Conn>, HttpError> {
            let port = url.port_or_known_default().unwrap_or(80);
            let addrs = mdaw_packs::http::resolve(&url.host().unwrap(), port, check)?;
            let stream = mdaw_packs::http::tcp_connect(&addrs, timeout, check)?;
            Ok(Box::new(stream))
        }
    }

    #[test]
    fn download_archive_follows_redirect_verifies_sha256_and_detects_mismatch() {
        let payload = vec![b'M'; 64 * 1024];
        let good_sha = hex_lower(&Sha256::digest(&payload));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body_clone = payload.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut req = [0u8; 1024];
                let n = stream.read(&mut req).unwrap_or(0);
                let head = String::from_utf8_lossy(&req[..n]);
                if head.starts_with("GET /redirect ") {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{addr}/file\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body_clone.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(&body_clone);
                }
            }
        });

        let tmp = std::env::temp_dir().join(format!("mdaw-upd-dl-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let dest = tmp.join("update.zip");
        let cancel = AtomicBool::new(false);

        // Good SHA-256 + redirect succeeds and emits progress.
        let asset = ReleaseAsset {
            name: "Micro-DAW-9.0.0-mac-arm64.zip".into(),
            download_url: format!("http://{addr}/redirect"),
            size: payload.len() as u64,
            sha256: Some(good_sha.clone()),
        };
        let mut saw_progress = false;
        let (n, sha) = download_archive(&PlainConnector, &asset, &dest, &cancel, true, |_| {
            saw_progress = true;
        })
        .expect("download ok");
        assert_eq!(n, payload.len() as u64);
        assert_eq!(sha, good_sha);
        assert!(saw_progress);
        assert_eq!(fs::read(&dest).unwrap(), payload);

        // Wrong SHA-256 fails verification.
        let bad_asset = ReleaseAsset {
            sha256: Some("0".repeat(64)),
            ..asset
        };
        let err = download_archive(&PlainConnector, &bad_asset, &dest, &cancel, true, |_| {})
            .unwrap_err();
        assert_eq!(
            err,
            DownloadError::Failed("Update verification failed: checksum mismatch".into())
        );

        let _ = server.join();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_swap_script_waits_for_pid_swaps_bundle_and_cleans_up() {
        let root = std::env::temp_dir().join(format!("mdaw-swap-{}", uuid::Uuid::new_v4()));
        let target = root.join("Micro DAW.app");
        let staging_root = root.join("staging-2.3.0");
        let staged = staging_root.join("extracted").join("Micro DAW.app");
        fs::create_dir_all(target.join("Contents/MacOS")).unwrap();
        fs::write(target.join("Contents/MacOS/micro-daw"), "old-version").unwrap();
        fs::create_dir_all(staged.join("Contents/MacOS")).unwrap();
        fs::write(staged.join("Contents/MacOS/micro-daw"), "new-version").unwrap();

        // Spawn a short-lived dummy process so the script exercises its PID wait loop.
        let mut dummy = Command::new("/bin/sleep").arg("0.2").spawn().unwrap();
        let pid = dummy.id();
        let reaper = std::thread::spawn(move || {
            let _ = dummy.wait();
        });

        let status = Command::new("/bin/sh")
            .args(["-c", SWAP_SCRIPT, "micro-daw-updater"])
            .arg(pid.to_string())
            .arg(&target)
            .arg(&staged)
            .arg(&staging_root)
            .arg("0") // no relaunch in test
            .status()
            .unwrap();
        let _ = reaper.join();

        assert!(status.success(), "swap script should succeed");
        assert_eq!(
            fs::read_to_string(target.join("Contents/MacOS/micro-daw")).unwrap(),
            "new-version"
        );
        assert!(!staging_root.exists(), "staging root should be removed");
        // No leftover backup or temp folders alongside target.
        let names: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["Micro DAW.app"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn extract_and_verify_mac_bundle_checks_plist_and_signature() {
        let root = std::env::temp_dir().join(format!("mdaw-ver-{}", uuid::Uuid::new_v4()));
        let fake_app = root.join("src").join(APP_BUNDLE_NAME);
        let running_app = root.join("running").join(APP_BUNDLE_NAME);
        for (app, ver) in [(&fake_app, "9.0.0"), (&running_app, "2.3.0")] {
            fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
            // Copy a real tiny Mach-O binary (`/usr/bin/true`) so `codesign --verify --strict`
            // accepts an ad-hoc signature on it.
            fs::copy(
                "/usr/bin/true",
                app.join("Contents/MacOS").join(BUNDLE_EXECUTABLE),
            )
            .unwrap();
            let plist = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
  <key>CFBundleExecutable</key><string>{BUNDLE_EXECUTABLE}</string>
  <key>CFBundleShortVersionString</key><string>{ver}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>"#
            );
            fs::write(app.join("Contents/Info.plist"), plist).unwrap();
            assert!(
                Command::new("/usr/bin/codesign")
                    .args(["--force", "--sign", "-"])
                    .arg(app)
                    .status()
                    .unwrap()
                    .success()
            );
        }

        let zip_path = root.join("update.zip");
        assert!(
            Command::new("/usr/bin/ditto")
                .args(["-c", "-k", "--keepParent"])
                .arg(&fake_app)
                .arg(&zip_path)
                .status()
                .unwrap()
                .success()
        );

        let extracted = root.join("extracted");
        let ok = extract_and_verify_mac_bundle(&zip_path, &extracted, "9.0.0", &running_app)
            .expect("valid ad-hoc bundle passes");
        assert_eq!(ok, extracted.join(APP_BUNDLE_NAME));

        // Wrong version is rejected.
        let extracted2 = root.join("extracted2");
        let err = extract_and_verify_mac_bundle(&zip_path, &extracted2, "9.1.0", &running_app)
            .unwrap_err();
        assert!(err.contains("does not match release"), "{err}");

        let _ = fs::remove_dir_all(&root);
    }
}
