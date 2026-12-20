//! Auto-update core for AppImage installs.
//!
//! An AppImage has no package manager behind it. This module is the smallest
//! piece that closes the update loop without a daemon and without executing
//! anything downloaded:
//!
//! * it asks our own release page for `SHA256SUMS`
//!   (`releases/latest/download/SHA256SUMS`), a permanent URL with no API and
//!   no rate limit;
//! * it learns the latest version, asset name and checksum from that file;
//! * it downloads the x86_64 AppImage with `curl`, verifies the SHA-256 and
//!   the AppImage magic, stages it next to the installed image, and atomically
//!   renames it over the old file;
//! * the running process keeps the old inode and the new image takes effect at
//!   the next start — the module never restarts the app and never runs the
//!   downloaded file.
//!
//! Only AppImage installs can self-replace (`$APPIMAGE` is set). A binary
//! launched from a tarball, `cargo run`, or a read-only directory is reported
//! as not replaceable by [`Installed::detect`] / [`Installed::writable`].

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How often the staging file is measured while a download runs. `curl`
/// writes the bytes; we watch the file they land in for progress and
/// cancellation.
const POLL: Duration = Duration::from_millis(200);

/// Repository this updater is allowed to talk to, as `owner/name`.
const REPO_SLUG: &str = "trousev/send-to-claude";

/// Name of the checksums asset published next to each AppImage.
pub const SUMS_ASSET: &str = "SHA256SUMS";

/// Release asset naming convention shared with `scripts/build-appimage.sh`.
const ASSET_PREFIX: &str = "send-to-claude-";
const ASSET_SUFFIX: &str = ".AppImage";

/// Architecture whose image this build can become. Releases are x86_64-only.
const ARCH: &str = "x86_64";

// --- versions ---------------------------------------------------------------------------------

/// A release version: `X.Y.Z` (currently `1.0.<commit count>`).
///
/// Ordered numerically: `1.0.9 < 1.0.10`, where a string comparison would say
/// the opposite and offer an update in the wrong direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    /// Parses exactly three numeric components `X.Y.Z`. Whitespace and a
    /// leading `v` are tolerated; pre-release suffixes, dates, branch names
    /// and two-part versions are rejected rather than guessed at.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let text = text.strip_prefix('v').unwrap_or(text);
        let mut parts = text.split('.');

        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    /// The version of the running build, from `SEND_TO_CLAUDE_VERSION`
    /// embedded by `build.rs`. `None` if that string is not a valid version
    /// (nothing can be compared safely in that case).
    pub fn current() -> Option<Self> {
        Self::parse(env!("SEND_TO_CLAUDE_VERSION"))
    }

    /// The release tag for this version (`v1.0.<N>`).
    pub fn tag(self) -> String {
        format!("v{self}")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl std::str::FromStr for Version {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text).ok_or_else(|| format!("не версия вида X.Y.Z: {text:?}"))
    }
}

/// What the running build is compared with the latest release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Up to date, or ahead of the release line (e.g. a local build between
    /// releases). A downgrade is never offered.
    Current,
    /// A later release exists.
    Behind(Version),
    /// The running build does not know its own version, so nothing can be
    /// compared.
    Unversioned,
}

/// Compare the current version with the latest release. Never suggests a
/// downgrade: equal or newer is [`Standing::Current`].
pub fn standing(current: Option<Version>, latest: Version) -> Standing {
    match current {
        None => Standing::Unversioned,
        Some(current) if current < latest => Standing::Behind(latest),
        Some(_) => Standing::Current,
    }
}

/// User-selected update policy (serialized as `off`, `notify` or `auto`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpdatePolicy {
    /// Never check for updates.
    Off,
    /// Check and notify about a newer release; the user installs from the UI.
    Notify,
    /// Check, download, verify and install automatically (next launch uses
    /// the new image).
    #[default]
    Auto,
}

impl UpdatePolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Notify => "notify",
            Self::Auto => "auto",
        }
    }

    /// Parse a config value; unknown values fall back to `auto`.
    pub fn parse(text: &str) -> Self {
        match text.trim().to_ascii_lowercase().as_str() {
            "off" => Self::Off,
            "notify" => Self::Notify,
            "auto" => Self::Auto,
            _ => Self::Auto,
        }
    }
}

impl fmt::Display for UpdatePolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// --- release source ---------------------------------------------------------------------------

/// The checksums file of the latest release. `latest/download/<asset>` is a
/// permanent URL that follows the newest published release.
pub fn sums_url() -> String {
    format!("https://github.com/{REPO_SLUG}/releases/latest/download/{SUMS_ASSET}")
}

/// URL of a release asset under our `v<version>` tag convention.
pub fn asset_url(version: Version, asset_name: &str) -> String {
    format!(
        "https://github.com/{REPO_SLUG}/releases/download/{}/{asset_name}",
        version.tag()
    )
}

/// File name of the release AppImage for `version`.
pub fn asset_name(version: Version) -> String {
    format!("{ASSET_PREFIX}{version}-{ARCH}{ASSET_SUFFIX}")
}

/// What the release page says the latest installable image is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestRelease {
    pub version: Version,
    pub asset_name: String,
    pub sha256: String,
    pub url: String,
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parse a `SHA256SUMS` body (`sha256sum` format: `<64hex>  <name>` or
/// `<64hex> *<name>`, CRLF tolerated) and pick our x86_64 AppImage line.
pub fn parse_sums(body: &str) -> Result<LatestRelease, String> {
    let want_suffix = format!("-{ARCH}{ASSET_SUFFIX}");
    for line in body.lines() {
        let mut fields = line.split_whitespace();
        let (Some(hash), Some(name)) = (fields.next(), fields.next()) else {
            continue;
        };
        // Binary-mode checksum files prefix the name with `*`.
        let name = name.trim_start_matches('*');
        let Some(middle) = name
            .strip_prefix(ASSET_PREFIX)
            .and_then(|rest| rest.strip_suffix(&want_suffix))
        else {
            continue;
        };
        if !is_sha256(hash) {
            continue;
        }
        let Some(version) = Version::parse(middle) else {
            continue;
        };
        return Ok(LatestRelease {
            version,
            asset_name: name.to_string(),
            sha256: hash.to_ascii_lowercase(),
            url: asset_url(version, name),
        });
    }
    Err(format!(
        "в {SUMS_ASSET} нет строки вида {ASSET_PREFIX}X.Y.Z{want_suffix} с корректным SHA-256"
    ))
}

/// Ask our release page for the latest version, asset and checksum using
/// `curl_cmd`. `curl_cmd` is a seam for tests (a fake script) and is normally
/// `Path::new("curl")`.
pub fn check_latest(curl_cmd: &Path) -> Result<LatestRelease, String> {
    let output = output_retry(Command::new(curl_cmd).args(sums_args(&sums_url())))
        .map_err(|error| format!("curl недоступен: {error}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        let mut msg = format!(
            "curl завершился с кодом {}",
            output.status.code().unwrap_or(-1)
        );
        if !stderr.is_empty() {
            msg.push_str(": ");
            msg.push_str(stderr);
        }
        return Err(msg);
    }
    let body = String::from_utf8_lossy(&output.stdout);
    parse_sums(&body)
}

// --- installed image --------------------------------------------------------------------------

/// A running AppImage, with the path that must be replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    path: PathBuf,
}

impl Installed {
    /// The image this process was started from, from `$APPIMAGE`.
    ///
    /// The AppImage runtime exports the image path. `None` means this is not
    /// an AppImage (or the path does not exist), so it cannot self-replace.
    pub fn detect() -> Option<Self> {
        let path = std::env::var_os("APPIMAGE")?;
        if path.is_empty() {
            return None;
        }
        Self::from_path(PathBuf::from(path))
    }

    /// An existing image at `path`, resolved through symlinks.
    ///
    /// A symlink on `PATH` pointing at the real image is plausible; replacing
    /// the symlink would leave the image untouched.
    pub fn from_path(path: impl Into<PathBuf>) -> Option<Self> {
        let path = fs::canonicalize(path.into()).ok()?;
        path.is_file().then_some(Self { path })
    }

    /// Alias of [`Installed::from_path`].
    pub fn at(path: impl Into<PathBuf>) -> Option<Self> {
        Self::from_path(path)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Where the new image is staged: `<image>.update`, in the same directory
    /// so the final rename stays atomic.
    pub fn staging_path(&self) -> PathBuf {
        with_suffix(&self.path, ".update")
    }

    /// Where the old image is kept as a hard link for one start:
    /// `<image>.old`.
    pub fn backup_path(&self) -> PathBuf {
        with_suffix(&self.path, ".old")
    }

    /// Check before downloading that the installed file and its directory can
    /// be written. Fails clearly for `/opt`, root-owned installs, read-only
    /// media, etc.
    pub fn writable(&self) -> Result<(), String> {
        ensure_writable(&self.path)
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// `<image>.update`.
pub fn staged_path(image_path: &Path) -> PathBuf {
    with_suffix(image_path, ".update")
}

/// `<image>.old`.
pub fn backup_path(image_path: &Path) -> PathBuf {
    with_suffix(image_path, ".old")
}

fn ensure_writable(image_path: &Path) -> Result<(), String> {
    fs::OpenOptions::new()
        .write(true)
        .open(image_path)
        .map_err(|error| {
            format!(
                "не могу записать установленный образ {}: {error}",
                image_path.display()
            )
        })?;

    let staged = staged_path(image_path);
    let existed = staged.exists();
    match fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&staged)
    {
        Ok(file) => {
            drop(file);
            if !existed {
                let _ = fs::remove_file(&staged);
            }
            Ok(())
        }
        Err(error) => {
            if !existed {
                let _ = fs::remove_file(&staged);
            }
            Err(format!(
                "не могу записать новый образ рядом с установленным ({}): {error}",
                staged.display()
            ))
        }
    }
}

// --- hashing ----------------------------------------------------------------------------------

/// Streaming SHA-256 (FIPS 180-4), implemented in pure Rust so no new crate
/// is needed.
pub struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffered: usize,
    length: u64,
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buffer: [0u8; 64],
            buffered: 0,
            length: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.length = self.length.wrapping_add(data.len() as u64);
        if self.buffered > 0 {
            let take = (64 - self.buffered).min(data.len());
            self.buffer[self.buffered..self.buffered + take].copy_from_slice(&data[..take]);
            self.buffered += take;
            data = &data[take..];
            if self.buffered == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffered = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffered = data.len();
        }
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.length.wrapping_mul(8);
        self.update(&[0x80]);
        let pad_zeros = if self.buffered <= 56 {
            56 - self.buffered
        } else {
            120 - self.buffered
        };
        self.update(&vec![0u8; pad_zeros]);
        // `length` was updated by the padding; the real message length is in
        // `bit_len`.
        self.buffer[self.buffered..self.buffered + 8].copy_from_slice(&bit_len.to_be_bytes());
        self.buffered += 8;
        let block = self.buffer;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

/// Lowercase hex encoding of bytes.
pub fn hex(bytes: &[u8]) -> String {
    use fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize()
}

/// Lowercase hex SHA-256 of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    hex(&sha256(data))
}

/// Lowercase hex SHA-256 of a file, streamed in 64 KiB chunks.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path)
        .map_err(|error| format!("не удалось открыть {}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("не удалось прочитать {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

// --- AppImage verification --------------------------------------------------------------------

/// A type-2 AppImage is an ELF with `AI\x02` at offset 8.
pub fn looks_like_appimage(head: &[u8]) -> bool {
    head.len() >= 11 && head.starts_with(b"\x7fELF") && &head[8..11] == b"AI\x02"
}

fn read_head(path: &Path, count: usize) -> Result<Vec<u8>, String> {
    let mut file = fs::File::open(path)
        .map_err(|error| format!("не удалось открыть {}: {error}", path.display()))?;
    let mut head = vec![0u8; count];
    let read = file
        .read(&mut head)
        .map_err(|error| format!("не удалось прочитать {}: {error}", path.display()))?;
    head.truncate(read);
    Ok(head)
}

fn describe_head(head: &[u8]) -> String {
    let text = String::from_utf8_lossy(head);
    let printable: String = text
        .chars()
        .take(16)
        .map(|c| if c.is_ascii_graphic() { c } else { '.' })
        .collect();
    format!("первые байты: {printable:?}")
}

fn verify_file(path: &Path, latest: &LatestRelease) -> Result<(), String> {
    let got = sha256_file(path)?;
    if !got.eq_ignore_ascii_case(&latest.sha256) {
        return Err(format!(
            "контрольная сумма (SHA-256) не совпала: ожидалась {}, получена {got}",
            latest.sha256
        ));
    }
    let head = read_head(path, 12)?;
    if !looks_like_appimage(&head) {
        return Err(format!(
            "скачанное не похоже на AppImage type 2: {}",
            describe_head(&head)
        ));
    }
    Ok(())
}

// --- download / install -----------------------------------------------------------------------

/// Retry spawning on `ETXTBSY` (26): a transient race when parallel threads
/// write a test stand-in script while another thread forks. Harmless in
/// production and removes flakiness from tests using fake `curl` scripts.
fn spawn_retry(cmd: &mut Command) -> std::io::Result<std::process::Child> {
    for attempt in 0..50 {
        match cmd.spawn() {
            Err(error) if error.raw_os_error() == Some(26) && attempt < 49 => {
                std::thread::sleep(Duration::from_millis(10));
            }
            other => return other,
        }
    }
    unreachable!()
}

fn output_retry(cmd: &mut Command) -> std::io::Result<std::process::Output> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = spawn_retry(cmd)?;
    child.wait_with_output()
}

fn base_args() -> Vec<OsString> {
    ["-f", "-s", "-S", "-L", "--proto", "=https", "--tlsv1.2"]
        .map(OsString::from)
        .to_vec()
}

fn sums_args(url: &str) -> Vec<OsString> {
    let mut args = base_args();
    args.extend(
        ["--connect-timeout", "15", "--max-time", "30"]
            .map(OsString::from)
            .to_vec(),
    );
    args.push(OsString::from(url));
    args
}

fn head_args(url: &str) -> Vec<OsString> {
    let mut args = base_args();
    args.push(OsString::from("-I"));
    args.extend(
        ["--connect-timeout", "15", "--max-time", "30"]
            .map(OsString::from)
            .to_vec(),
    );
    args.push(OsString::from(url));
    args
}

fn download_args(url: &str, dest: &Path) -> Vec<OsString> {
    let mut args = base_args();
    args.extend(
        [
            "--connect-timeout",
            "15",
            "--max-time",
            "120",
            "--speed-limit",
            "1024",
            "--speed-time",
            "30",
            "--retry",
            "3",
            "--retry-delay",
            "2",
            "--retry-connrefused",
        ]
        .map(OsString::from)
        .to_vec(),
    );
    args.push(OsString::from("-o"));
    args.push(dest.as_os_str().to_os_string());
    args.push(OsString::from(url));
    args
}

fn head_size(curl_cmd: &Path, url: &str) -> Option<u64> {
    let output = output_retry(Command::new(curl_cmd).args(head_args(url))).ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("content-length") {
                value.trim().parse().ok()
            } else {
                None
            }
        })
        .next_back()
}

fn download(
    curl_cmd: &Path,
    url: &str,
    dest: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64),
) -> Result<(), String> {
    let mut cmd = Command::new(curl_cmd);
    cmd.args(download_args(url, dest))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = spawn_retry(&mut cmd).map_err(|error| {
        let _ = fs::remove_file(dest);
        format!("curl недоступен: {error}")
    })?;

    let mut seen = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(dest);
            return Err("загрузка отменена".to_string());
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    if let Ok(meta) = fs::metadata(dest) {
                        if meta.len() != seen {
                            progress(meta.len());
                        }
                    }
                    return Ok(());
                }
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    let _ = pipe.read_to_string(&mut stderr);
                }
                let _ = fs::remove_file(dest);
                let stderr = stderr.trim();
                let mut msg = format!("curl завершился с кодом {}", status.code().unwrap_or(-1));
                if !stderr.is_empty() {
                    msg.push_str(": ");
                    msg.push_str(stderr);
                }
                return Err(msg);
            }
            Ok(None) => {
                if let Ok(meta) = fs::metadata(dest) {
                    if meta.len() != seen {
                        seen = meta.len();
                        progress(seen);
                    }
                }
                std::thread::sleep(POLL);
            }
            Err(error) => {
                let _ = fs::remove_file(dest);
                return Err(format!("ошибка ожидания curl: {error}"));
            }
        }
    }
}

/// Download `latest` next to the installed image, verify checksum and
/// AppImage magic, set executable permissions and fsync the staged file.
///
/// Uses the system `curl` from `PATH`. For a testable seam see
/// [`download_and_verify_with_curl`].
pub fn download_and_verify(
    latest: &LatestRelease,
    image_path: &Path,
    cancel: &AtomicBool,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, String> {
    download_and_verify_with_curl(Path::new("curl"), latest, image_path, cancel, progress)
}

/// Same as [`download_and_verify`] with an explicit `curl` program/script.
///
/// If a verified `<image>.update` already exists it is reused without a
/// network request. `progress` receives bytes written and the total size when
/// the server announced one (`None` otherwise).
pub fn download_and_verify_with_curl(
    curl_cmd: &Path,
    latest: &LatestRelease,
    image_path: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, String> {
    ensure_writable(image_path)?;
    let staged = staged_path(image_path);

    if staged.is_file() {
        if let Ok(meta) = fs::metadata(&staged) {
            if meta.len() > 0 && verify_file(&staged, latest).is_ok() {
                progress(meta.len(), Some(meta.len()));
                return Ok(staged);
            }
        }
    }

    let total = head_size(curl_cmd, &latest.url);
    progress(0, total);
    download(curl_cmd, &latest.url, &staged, cancel, |received| {
        progress(received, total)
    })?;

    if let Err(error) = verify_file(&staged, latest) {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }

    if let Err(error) = make_executable(&staged, image_path) {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }
    if let Err(error) = fsync_file(&staged) {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }
    fsync_parent(&staged);
    Ok(staged)
}

fn make_executable(staged: &Path, like: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(like)
        .map(|meta| meta.permissions().mode())
        .unwrap_or(0o755);
    fs::set_permissions(staged, fs::Permissions::from_mode(mode))
        .map_err(|error| format!("не удалось выставить права {}: {error}", staged.display()))
}

fn fsync_file(path: &Path) -> Result<(), String> {
    let file = fs::File::open(path)
        .map_err(|error| format!("не удалось открыть {}: {error}", path.display()))?;
    file.sync_all()
        .map_err(|error| format!("не удалось синхронизировать {}: {error}", path.display()))
}

fn fsync_parent(path: &Path) {
    if let Some(dir) = path.parent() {
        if let Ok(handle) = fs::File::open(dir) {
            let _ = handle.sync_all();
        }
    }
}

/// Replace the installed image with the verified staged file.
///
/// Makes a best-effort hard link `<image>.old` first, then atomically renames
/// the staged file over the image. A running process keeps using the old
/// inode; the new image takes effect at the next launch. If the rename fails,
/// the current image is untouched and the backup link is removed.
pub fn install(image_path: &Path, staged_path: &Path) -> Result<(), String> {
    let backup = backup_path(image_path);
    let _ = fs::remove_file(&backup);
    let backup_made = fs::hard_link(image_path, &backup).is_ok();

    if let Err(error) = fs::rename(staged_path, image_path) {
        if backup_made {
            let _ = fs::remove_file(&backup);
        }
        return Err(format!(
            "не удалось заменить {} на {}: {error}",
            image_path.display(),
            staged_path.display()
        ));
    }
    fsync_parent(image_path);
    Ok(())
}

/// Remove `<image>.old` once a new image has started successfully.
///
/// Refuses to remove the backup when the installed image is missing — then
/// the backup is the last copy and must survive.
pub fn discard_backup(image_path: &Path) {
    let backup = backup_path(image_path);
    if image_path.is_file() && backup.is_file() {
        let _ = fs::remove_file(backup);
    }
}

/// Startup cleanup: discard the previous backup when the current image exists
/// and remove a zero-size leftover `.update` probe from an interrupted check.
/// A non-empty `.update` is kept so a verified download can be reused.
pub fn cleanup_stale(image_path: &Path) {
    discard_backup(image_path);
    let staged = staged_path(image_path);
    if image_path.is_file() && staged.is_file() {
        if let Ok(meta) = fs::metadata(&staged) {
            if meta.len() == 0 {
                let _ = fs::remove_file(&staged);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicBool;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "stc-update-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn image_bytes(payload: &[u8]) -> Vec<u8> {
        let mut bytes = b"\x7fELF\x02\x01\x01\x00AI\x02".to_vec();
        bytes.extend_from_slice(&[0u8; 32]);
        bytes.extend_from_slice(payload);
        bytes
    }

    fn install_image(dir: &Path, name: &str, bytes: &[u8]) -> Installed {
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        Installed::from_path(&path).unwrap()
    }

    fn sums_for(bytes: &[u8], version: Version) -> String {
        format!(
            "{}  send-to-claude-{version}-x86_64.AppImage\n",
            sha256_hex(bytes)
        )
    }

    /// A stand-in `curl` handling sums fetch, HEAD and `-o` download.
    fn stand_in(dir: &Path, sums: &str, image: &[u8]) -> PathBuf {
        fs::write(dir.join("sums"), sums).unwrap();
        fs::write(dir.join("image"), image).unwrap();
        let script = dir.join("curl");
        fs::write(
            &script,
            r#"#!/bin/sh
here="$(dirname "$0")"
out=""
head=0
while [ $# -gt 0 ]; do
    case "$1" in
        -I) head=1 ;;
        -o) shift; out="$1" ;;
    esac
    shift
done
if [ "$head" = 1 ]; then
    printf 'HTTP/2 200\r\ncontent-length: %s\r\n\r\n' "$(wc -c < "$here/image" | tr -d ' ')"
    exit 0
fi
if [ -n "$out" ]; then
    if [ -f "$here/fail" ]; then
        echo "simulated failure" >&2
        exit 7
    fi
    cp "$here/image" "$out"
    exit 0
fi
cat "$here/sums"
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    // --- versions -----------------------------------------------------------------------------

    #[test]
    fn version_parse_accepts_three_numeric_parts_and_rejects_suffixes() {
        assert_eq!(
            Version::parse("1.0.13"),
            Some(Version {
                major: 1,
                minor: 0,
                patch: 13
            })
        );
        assert_eq!(
            Version::parse("  v1.2.3 "),
            Some(Version {
                major: 1,
                minor: 2,
                patch: 3
            })
        );
        for bad in [
            "",
            "1.0",
            "1",
            "1.0.2.3",
            "1.0.13-rc1",
            "1.0.13+meta",
            "1.0.x",
            "latest",
            "1.0.-1",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad:?} must not parse");
        }
    }

    #[test]
    fn version_orders_numerically_and_standing_never_downgrades() {
        let older = Version::parse("1.0.9").unwrap();
        let newer = Version::parse("1.0.10").unwrap();
        assert!(older < newer);
        assert_eq!(older, older);
        assert!(newer > older);
        assert!(Version::parse("1.1.0").unwrap() > newer);

        assert_eq!(standing(None, newer), Standing::Unversioned);
        assert_eq!(standing(Some(older), newer), Standing::Behind(newer));
        assert_eq!(standing(Some(newer), newer), Standing::Current);
        assert_eq!(standing(Version::parse("1.0.99"), newer), Standing::Current);
        assert_eq!(
            Version::current(),
            Version::parse(env!("SEND_TO_CLAUDE_VERSION"))
        );
    }

    #[test]
    fn update_policy_parses_known_values_and_defaults_to_auto() {
        assert_eq!(UpdatePolicy::default(), UpdatePolicy::Auto);
        assert_eq!(UpdatePolicy::parse("off"), UpdatePolicy::Off);
        assert_eq!(UpdatePolicy::parse(" Notify "), UpdatePolicy::Notify);
        assert_eq!(UpdatePolicy::parse("auto"), UpdatePolicy::Auto);
        assert_eq!(UpdatePolicy::parse("garbage"), UpdatePolicy::Auto);
        assert_eq!(UpdatePolicy::Off.as_str(), "off");
        assert_eq!(UpdatePolicy::Notify.to_string(), "notify");
        assert_eq!(UpdatePolicy::Auto.to_string(), "auto");
    }

    // --- SHA-256 ------------------------------------------------------------------------------

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            sha256_hex(&vec![b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn sha256_streaming_matches_one_shot_across_chunk_sizes() {
        let data: Vec<u8> = (0..1000).map(|i| (i % 251) as u8).collect();
        let expected = sha256_hex(&data);
        for chunk in [1usize, 7, 63, 64, 65, 128, 999] {
            let mut hasher = Sha256::new();
            for part in data.chunks(chunk) {
                hasher.update(part);
            }
            assert_eq!(hex(&hasher.finalize()), expected, "chunk={chunk}");
        }
    }

    #[test]
    fn sha256_file_hashes_like_known_abc_vector() {
        let dir = temp_dir("hash");
        let path = dir.join("abc");
        fs::write(&path, b"abc").unwrap();
        assert_eq!(
            sha256_file(&path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    // --- release parsing / URLs ---------------------------------------------------------------

    #[test]
    fn release_urls_use_https_and_our_repository() {
        assert_eq!(
            sums_url(),
            "https://github.com/trousev/send-to-claude/releases/latest/download/SHA256SUMS"
        );
        let version = Version::parse("1.0.20").unwrap();
        assert_eq!(version.tag(), "v1.0.20");
        assert_eq!(
            asset_url(version, &asset_name(version)),
            "https://github.com/trousev/send-to-claude/releases/download/v1.0.20/send-to-claude-1.0.20-x86_64.AppImage"
        );
    }

    #[test]
    fn parses_our_asset_with_binary_marker_crlf_and_other_lines() {
        let version = Version::parse("1.0.14").unwrap();
        let body = format!(
            "not-a-hash  send-to-claude-1.0.99-x86_64.AppImage\r\n\
             {}  send-to-claude-1.0.14-riscv64.AppImage\r\n\
             {} *send-to-claude-1.0.14-x86_64.AppImage\r\n",
            "a".repeat(64),
            "A".repeat(64)
        );
        let release = parse_sums(&body).unwrap();
        assert_eq!(release.version, version);
        assert_eq!(release.asset_name, "send-to-claude-1.0.14-x86_64.AppImage");
        assert_eq!(release.sha256, "a".repeat(64));
        assert_eq!(
            release.url,
            "https://github.com/trousev/send-to-claude/releases/download/v1.0.14/send-to-claude-1.0.14-x86_64.AppImage"
        );
    }

    #[test]
    fn rejects_sums_without_our_asset_or_with_invalid_hash_or_version() {
        let body = format!(
            "{}  send-to-claude-1.0.14-x86_64.zip\n{}  send-to-claude-latest-x86_64.AppImage\n{}  send-to-claude-1.0.14-x86_64.AppImage\n",
            "a".repeat(64),
            "b".repeat(64),
            "short"
        );
        let error = parse_sums(&body).unwrap_err();
        assert!(error.contains("SHA256SUMS"), "{error}");
        assert!(parse_sums("").is_err());
    }

    #[test]
    fn looks_like_appimage_requires_elf_and_type_two_marker() {
        assert!(looks_like_appimage(&image_bytes(b"")));
        assert!(!looks_like_appimage(b"\x7fELF\x02\x01\x01\x00AI\x01"));
        assert!(!looks_like_appimage(b"\x7fELF"));
        assert!(!looks_like_appimage(b"<!DOCTYPE html>"));
        assert!(!looks_like_appimage(b""));
        // The actually built AppImage (if present locally) must satisfy it.
        let current = Path::new("dist/send-to-claude-1.0.12-x86_64.AppImage");
        if current.is_file() {
            let head = read_head(current, 12).unwrap();
            assert!(looks_like_appimage(&head));
        }
    }

    // --- installed detection / paths ----------------------------------------------------------

    #[test]
    fn installed_resolves_symlinks_and_paths_are_next_to_image() {
        let dir = temp_dir("paths");
        let real = install_image(&dir, "real.AppImage", &image_bytes(b""));
        let link = dir.join("on-path.AppImage");
        std::os::unix::fs::symlink(real.path(), &link).unwrap();

        let installed = Installed::from_path(&link).unwrap();
        assert_eq!(installed.path(), real.path());
        assert_eq!(installed.staging_path(), dir.join("real.AppImage.update"));
        assert_eq!(installed.backup_path(), dir.join("real.AppImage.old"));
        assert_eq!(staged_path(real.path()), installed.staging_path());
        assert_eq!(backup_path(real.path()), installed.backup_path());
        assert!(Installed::from_path(dir.join("missing")).is_none());
    }

    #[test]
    fn readonly_directory_is_reported_before_download() {
        let dir = temp_dir("readonly");
        let installed = install_image(&dir, "app.AppImage", &image_bytes(b""));
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
        let error = installed.writable().unwrap_err();
        assert!(error.contains("не могу записать"), "{error}");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    // --- check_latest / download / verify / install -------------------------------------------

    #[test]
    fn check_latest_reads_sums_from_fake_curl_and_reports_failures() {
        let dir = temp_dir("check");
        let bytes = image_bytes(b"payload");
        let version = Version::parse("1.0.20").unwrap();
        let curl = stand_in(&dir, &sums_for(&bytes, version), &bytes);
        let latest = check_latest(&curl).unwrap();
        assert_eq!(latest.version, version);
        assert_eq!(latest.sha256, sha256_hex(&bytes));
        assert_eq!(latest.asset_name, asset_name(version));

        fs::write(dir.join("fail"), b"1").unwrap();
        // The fake script fails only when -o is present; make a failing check script.
        let failing = dir.join("curl-fail");
        fs::write(
            &failing,
            "#!/bin/sh\necho 'connection timed out' >&2\nexit 28\n",
        )
        .unwrap();
        fs::set_permissions(&failing, fs::Permissions::from_mode(0o755)).unwrap();
        let error = check_latest(&failing).unwrap_err();
        assert!(
            error.contains("28") && error.contains("connection timed out"),
            "{error}"
        );

        let missing = dir.join("no-such-curl");
        assert!(check_latest(&missing).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_verifies_stages_and_sets_executable_permissions() {
        let dir = temp_dir("download");
        let bytes = image_bytes(b"new image payload");
        let version = Version::parse("1.0.20").unwrap();
        let curl = stand_in(&dir, &sums_for(&bytes, version), &bytes);
        let installed = install_image(&dir, "app.AppImage", &image_bytes(b"old"));
        fs::set_permissions(installed.path(), fs::Permissions::from_mode(0o750)).unwrap();

        let latest = check_latest(&curl).unwrap();
        let mut progress = Vec::new();
        let staged = download_and_verify_with_curl(
            &curl,
            &latest,
            installed.path(),
            &AtomicBool::new(false),
            |got, total| progress.push((got, total)),
        )
        .unwrap();

        assert_eq!(staged, installed.staging_path());
        assert_eq!(fs::read(&staged).unwrap(), bytes);
        assert_eq!(
            fs::metadata(&staged).unwrap().permissions().mode() & 0o777,
            0o750
        );
        assert_eq!(progress.first(), Some(&(0, Some(bytes.len() as u64))));
        assert_eq!(progress.last().unwrap().0, bytes.len() as u64);
        // Staged, not installed: the old image is still untouched.
        assert_eq!(fs::read(installed.path()).unwrap(), image_bytes(b"old"));

        // The verified staged file is reused without curl at all.
        let reused = download_and_verify_with_curl(
            &dir.join("missing-curl"),
            &latest,
            installed.path(),
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(reused, staged);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn checksum_mismatch_and_bad_magic_delete_staged_file() {
        let dir = temp_dir("verify-fail");
        let good = image_bytes(b"good");
        let version = Version::parse("1.0.20").unwrap();

        // Server serves different bytes than the checksum describes.
        let curl = stand_in(&dir, &sums_for(&good, version), &image_bytes(b"tampered"));
        let installed = install_image(&dir, "app.AppImage", &image_bytes(b"old"));
        let latest = check_latest(&curl).unwrap();
        let error = download_and_verify_with_curl(
            &curl,
            &latest,
            installed.path(),
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap_err();
        assert!(error.contains("SHA-256"), "{error}");
        assert!(!installed.staging_path().exists());
        assert_eq!(fs::read(installed.path()).unwrap(), image_bytes(b"old"));

        // Correct checksum of a non-AppImage document.
        let page = b"<!DOCTYPE html><html>captive portal</html>".to_vec();
        let curl2 = stand_in(&dir, &sums_for(&page, version), &page);
        let latest2 = check_latest(&curl2).unwrap();
        let error = download_and_verify_with_curl(
            &curl2,
            &latest2,
            installed.path(),
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap_err();
        assert!(error.contains("AppImage"), "{error}");
        assert!(!installed.staging_path().exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_can_be_cancelled_and_curl_failure_is_clean() {
        let dir = temp_dir("cancel");
        let bytes = image_bytes(b"new");
        let version = Version::parse("1.0.20").unwrap();
        let curl = stand_in(&dir, &sums_for(&bytes, version), &bytes);
        let installed = install_image(&dir, "app.AppImage", &image_bytes(b"old"));
        let latest = check_latest(&curl).unwrap();

        let cancel = AtomicBool::new(true);
        let error =
            download_and_verify_with_curl(&curl, &latest, installed.path(), &cancel, |_, _| {})
                .unwrap_err();
        assert!(error.contains("отменена"), "{error}");
        assert!(!installed.staging_path().exists());

        // Fake curl fails during download with stderr.
        fs::write(dir.join("fail"), b"1").unwrap();
        let error = download_and_verify_with_curl(
            &curl,
            &latest,
            installed.path(),
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap_err();
        assert!(
            error.contains("7") && error.contains("simulated failure"),
            "{error}"
        );
        assert!(!installed.staging_path().exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_replaces_atomically_keeps_backup_and_cleanup_rules() {
        let dir = temp_dir("install");
        let old = image_bytes(b"old");
        let new = image_bytes(b"new");
        let installed = install_image(&dir, "app.AppImage", &old);
        let staged = installed.staging_path();
        fs::write(&staged, &new).unwrap();

        install(installed.path(), &staged).unwrap();
        assert_eq!(fs::read(installed.path()).unwrap(), new);
        assert_eq!(fs::read(installed.backup_path()).unwrap(), old);
        assert!(!staged.exists());

        cleanup_stale(installed.path());
        assert!(!installed.backup_path().exists());

        // cleanup_stale also removes a zero-size leftover probe, keeps non-empty.
        fs::write(installed.staging_path(), b"").unwrap();
        cleanup_stale(installed.path());
        assert!(!installed.staging_path().exists());
        fs::write(installed.staging_path(), b"partial").unwrap();
        cleanup_stale(installed.path());
        assert!(installed.staging_path().exists());
        fs::remove_file(installed.staging_path()).unwrap();

        // A failed install leaves the current image and removes the backup link.
        let missing_staged = dir.join("missing.update");
        assert!(install(installed.path(), &missing_staged).is_err());
        assert_eq!(fs::read(installed.path()).unwrap(), new);
        assert!(!installed.backup_path().exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_is_not_discarded_when_installed_image_is_gone() {
        let dir = temp_dir("keep-backup");
        let installed = install_image(&dir, "app.AppImage", &image_bytes(b"old"));
        fs::write(installed.backup_path(), b"old").unwrap();
        fs::remove_file(installed.path()).unwrap();
        discard_backup(installed.path());
        assert!(installed.backup_path().exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn curl_invocations_are_https_restricted_and_have_required_timeouts() {
        let url = sums_url();
        let check = sums_args(&url);
        let check: Vec<String> = check
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(check.last().unwrap(), &url);
        assert!(check.contains(&"--proto".to_string()));
        assert!(check.contains(&"=https".to_string()));
        assert!(check.contains(&"--tlsv1.2".to_string()));
        assert!(check.windows(2).any(|p| p == ["--connect-timeout", "15"]));
        assert!(check.windows(2).any(|p| p == ["--max-time", "30"]));

        let dest = PathBuf::from("/tmp/x.update");
        let download: Vec<String> = download_args(&url, &dest)
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(download.windows(2).any(|p| p == ["--max-time", "120"]));
        assert!(download.windows(2).any(|p| p == ["--speed-limit", "1024"]));
        assert!(download.windows(2).any(|p| p == ["--speed-time", "30"]));
        assert!(download.windows(2).any(|p| p == ["-o", "/tmp/x.update"]));
        assert!(download.contains(&"--retry-connrefused".to_string()));
    }
}
