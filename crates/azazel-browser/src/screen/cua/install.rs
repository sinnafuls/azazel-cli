//! Installs the pinned Cua Driver into `<home>/cua-driver/<version>/` and checks it at every use.
//! Nothing here runs the driver.

use std::fs::{File, TryLockError};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::future::BoxFuture;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use super::pin::{self, BASE_URL, PUBLISHER, Pin, VERSION};

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
#[cfg(windows)]
const SIGNATURE_TIMEOUT: Duration = Duration::from_secs(60);
const CANCELLED: &str = "cancelled; nothing was installed";
/// Cua's licence and notices at tag `cua-driver-rs-v0.85.0`, installed beside the driver: its
/// release archives hold neither, and both ask to go with every copy. Change them with the pin.
const NOTICES: [(&str, &str); 2] = [
    ("LICENSE.md", include_str!("notices/LICENSE.md")),
    (
        "THIRD_PARTY_NOTICES.md",
        include_str!("notices/THIRD_PARTY_NOTICES.md"),
    ),
];
/// Held shared by every install under way, so that whoever gets it alone knows that the staging
/// directories there are left over.
const LOCK: &str = ".lock";
const STAGING: &str = ".staging-";
const LOCK_RETRY: Duration = Duration::from_millis(100);

/// Checks who signed a file; `Ok` only for [`PUBLISHER`].
type Publisher = fn(PathBuf) -> BoxFuture<'static, Result<(), String>>;

/// The driver under one directory. Its fields are private, so that only the tests of this module
/// can point it at another source or another publisher check: no setting and no variable can.
pub struct Install {
    root: PathBuf,
    pin: Option<&'static Pin>,
    base: String,
    publisher: Publisher,
    /// [`found`]; a test makes it see a file that cannot be read for a while.
    look: fn(&Pin, &Path) -> Found,
}

impl Install {
    /// `root` is [`azazel_core::Paths::cua_driver_dir`].
    pub fn new(root: PathBuf) -> Install {
        Install {
            root,
            pin: pin::pin(),
            base: BASE_URL.to_string(),
            publisher,
            look: found,
        }
    }

    /// The release file for this platform; `None` where the driver is not used.
    pub fn pin(&self) -> Option<&'static Pin> {
        self.pin
    }

    /// As on a platform that has no driver.
    #[cfg(test)]
    pub(super) fn without_pin(root: PathBuf) -> Install {
        let mut install = Install::new(root);
        install.pin = None;
        install
    }

    /// The installed driver, hashed now against the compiled digest: `None` when it is not
    /// installed, an error when the file is not the pinned one or has other files beside it (a
    /// program loads libraries from its own directory). Ask before every start.
    pub async fn verified(&self) -> Result<Option<PathBuf>, String> {
        match self.found().await? {
            Found::Good(path) => Ok(Some(path)),
            Found::Missing => Ok(None),
            Found::Changed(why) | Found::Unreadable(why) => Err(why),
        }
    }

    /// [`Install::verified`] with the binary held open, so that it cannot be written, replaced
    /// or deleted (Windows) until the result is dropped. Start [`Held::path`] before that.
    pub(super) async fn hold(&self) -> Result<Option<Held>, String> {
        let Some(pin) = self.pin else {
            return Ok(None);
        };
        let path = self.root.join(VERSION).join(pin.binary);
        blocking(move || Held::take(pin, &path)).await
    }

    /// An install of another pin, for the tests of what uses one.
    #[cfg(test)]
    pub(super) fn of(root: PathBuf, pin: Pin, base: String) -> Install {
        let mut install = Install::new(root);
        install.base = base;
        install.pin = Some(Box::leak(Box::new(pin)));
        install
    }

    /// The installed driver, downloading it first when it is missing or changed. Safe when other
    /// sessions do the same; a failure or a cancel installs nothing.
    pub async fn install(&self, cancel: &CancellationToken) -> Result<PathBuf, String> {
        let pin = self
            .pin
            .ok_or("Cua Driver is not available on this platform yet")?;
        if let Ok(Some(path)) = self.verified().await {
            return Ok(path);
        }
        let staging = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(CANCELLED.to_string()),
            staging = Staging::new(self.root.clone()) => staging?,
        };
        let archive = staging.dir.path().join(pin.file);
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(CANCELLED.to_string()),
            downloaded = self.download(pin, &archive) => downloaded?,
        }
        // The staging directory goes into the task and back: a dropped call must not delete it
        // while the task still writes into it.
        let (staging, ready) = blocking(move || {
            let ready = prepare(pin, staging.dir.path(), &archive)?;
            Ok((staging, ready))
        })
        .await?;
        (self.publisher)(ready.join(pin.binary)).await?;
        if cancel.is_cancelled() {
            return Err(CANCELLED.to_string());
        }
        let path = self.put_in_place(&ready, staging.dir.path()).await?;
        self.remove_old_versions();
        Ok(path)
    }

    /// Deletes the driver, its files and anything an interrupted install left. A link or junction
    /// is deleted itself, never what it leads to.
    pub fn remove(&self) -> Result<(), String> {
        match std::fs::remove_dir_all(&self.root) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(format!(
                "cannot remove {}: {e}; close other azazel sessions and try again",
                self.root.display()
            )),
            _ => Ok(()),
        }
    }

    async fn found(&self) -> Result<Found, String> {
        let Some(pin) = self.pin else {
            return Ok(Found::Missing);
        };
        let (look, dir) = (self.look, self.root.join(VERSION));
        blocking(move || Ok(look(pin, &dir))).await
    }

    /// Writes the pinned archive to `into`, and fails unless it has the pinned digest.
    async fn download(&self, pin: &Pin, into: &Path) -> Result<(), String> {
        let url = format!("{}{}", self.base, pin.file);
        let failed = |e: &dyn std::fmt::Display| format!("could not download {url}: {e}");
        let client = azazel_ai::tls::client_builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(DOWNLOAD_TIMEOUT)
            .user_agent(concat!("azazel/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| failed(&e))?;
        let mut response = client.get(&url).send().await.map_err(|e| failed(&e))?;
        if !response.status().is_success() {
            return Err(failed(&format!("HTTP {}", response.status())));
        }
        let mut file = tokio::fs::File::create(into).await.map_err(|e| failed(&e))?;
        let (mut hash, mut size) = (Sha256::new(), 0u64);
        while let Some(chunk) = response.chunk().await.map_err(|e| failed(&e))? {
            size += chunk.len() as u64;
            if size > pin.size {
                return Err(failed(&"it is larger than the pinned file"));
            }
            hash.update(&chunk);
            file.write_all(&chunk).await.map_err(|e| failed(&e))?;
        }
        file.flush().await.map_err(|e| failed(&e))?;
        let actual = hex(&hash.finalize());
        if actual != pin.archive_sha256 {
            return Err(format!(
                "{url} does not match its pinned digest (expected {}, got {actual}); nothing was installed",
                pin.archive_sha256
            ));
        }
        Ok(())
    }

    /// Renames the checked directory to the version's. Another session may get there first, and
    /// its copy is used; a copy that fails the check is moved into `staging` and replaced. One that
    /// cannot be read is waited for, not moved: a virus scanner can hold a new file for a moment.
    async fn put_in_place(&self, ready: &Path, staging: &Path) -> Result<PathBuf, String> {
        let target = self.root.join(VERSION);
        let mut attempt = 0;
        while let Err(why) = std::fs::rename(ready, &target) {
            attempt += 1;
            match self.found().await? {
                Found::Good(path) => return Ok(path),
                Found::Changed(_) | Found::Missing => {
                    let _ = std::fs::rename(&target, staging.join(format!("replaced-{attempt}")));
                }
                Found::Unreadable(_) => {}
            }
            if attempt == 20 {
                return Err(format!(
                    "cannot put the driver in {}: {why}; close other azazel sessions and try again",
                    target.display()
                ));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.verified()
            .await?
            .ok_or_else(|| format!("the driver is gone from {}", target.display()))
    }

    /// One that is in use stays for the next install.
    fn remove_old_versions(&self) {
        for (name, path) in own_directories(&self.root) {
            let numbers = name.split('.').collect::<Vec<_>>();
            let version = numbers.len() == 3
                && numbers
                    .iter()
                    .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            if version && name != VERSION {
                let _ = std::fs::remove_dir_all(path);
            }
        }
    }
}

/// A checked driver that stays what it is while this lives.
pub(super) struct Held {
    /// With no link or junction in it.
    pub(super) path: PathBuf,
    pin: &'static Pin,
    _file: File,
}

impl Held {
    /// Opens the driver by a path with no link in it and checks what is behind that handle.
    /// While a file is open no directory above it can be renamed, and one that is not empty
    /// cannot be made a junction: the path stays the path of the file that was checked.
    fn take(pin: &'static Pin, installed: &Path) -> Result<Option<Held>, String> {
        let path = azazel_core::paths::canonical(installed);
        let file = match hold_open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot open the driver: {e}")),
        };
        if azazel_core::paths::canonical(&path) != path {
            return Err(format!("{} was moved while it was checked", path.display()));
        }
        let actual = digest_of(&file).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if actual != pin.binary_sha256 {
            return Err(changed(&path));
        }
        let held = Held {
            path,
            pin,
            _file: file,
        };
        held.alone()?;
        Ok(Some(held))
    }

    /// Fails when anything an install does not put there is beside the driver, which would load
    /// a library from its own directory. Ask again once it runs.
    pub(super) fn alone(&self) -> Result<(), String> {
        let dir = self.path.parent().unwrap_or(&self.path);
        match stray(self.pin, dir) {
            Ok(None) => Ok(()),
            Ok(Some(other)) => Err(changed(&other)),
            Err(e) => Err(format!("cannot read {}: {e}", dir.display())),
        }
    }
}

/// Opens a file for reading; on Windows others may then read it and nothing else.
pub(super) fn hold_open(path: &Path) -> std::io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 1);
    options.open(path)
}

fn changed(what: &Path) -> String {
    format!(
        "{} is not the file azazel installed; `azazel screen install` replaces it",
        what.display()
    )
}

/// The first entry of `dir` that an install does not put there.
fn stray(pin: &Pin, dir: &Path) -> std::io::Result<Option<PathBuf>> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        // The type of the entry itself: a link is not a file here.
        let file = entry.file_type().is_ok_and(|kind| kind.is_file());
        if !file || (name != pin.binary && !NOTICES.iter().any(|(notice, _)| name == *notice)) {
            return Ok(Some(entry.path()));
        }
    }
    Ok(None)
}

/// What is in the version's directory.
enum Found {
    Good(PathBuf),
    Missing,
    /// Not what an install puts there.
    Changed(String),
    /// Could not be looked at, which may pass.
    Unreadable(String),
}

fn found(pin: &Pin, dir: &Path) -> Found {
    let binary = dir.join(pin.binary);
    let unreadable = |what: &Path, e: std::io::Error| match e.kind() {
        ErrorKind::NotFound => Found::Missing,
        _ => Found::Unreadable(format!("cannot read {}: {e}", what.display())),
    };
    match std::fs::symlink_metadata(dir) {
        // A file, a link or a junction.
        Ok(meta) if !meta.is_dir() => return Found::Changed(changed(dir)),
        Ok(_) => {}
        Err(e) => return unreadable(dir, e),
    }
    let actual = digest(&binary);
    // Listed after the digest, which takes a while: what was put there meanwhile is seen.
    match stray(pin, dir) {
        Ok(None) => {}
        Ok(Some(other)) => return Found::Changed(changed(&other)),
        Err(e) => return unreadable(dir, e),
    }
    match actual {
        Ok(actual) if actual == pin.binary_sha256 => Found::Good(binary),
        Ok(_) => Found::Changed(changed(&binary)),
        Err(e) => unreadable(&binary, e),
    }
}

/// The directories in `root`, when `root` itself and they are plain directories: nothing is to be
/// deleted through a link or a junction.
fn own_directories(root: &Path) -> Vec<(String, PathBuf)> {
    if !std::fs::symlink_metadata(root).is_ok_and(|meta| meta.is_dir()) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        // The type of the entry itself: a link or a junction is not a directory here.
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path()))
        .collect()
}

/// The directory one install works in. It is removed when dropped, before the lock is let go.
struct Staging {
    dir: tempfile::TempDir,
    _lock: File,
}

impl Staging {
    /// Also clears what killed installs left, when no install is under way. The lock is asked
    /// for rather than waited on, so that dropping the call ends the wait.
    async fn new(root: PathBuf) -> Result<Staging, String> {
        let failed = {
            let root = root.clone();
            move |e: std::io::Error| format!("cannot write to {}: {e}", root.display())
        };
        let (lock, root) = blocking(move || clear_left_overs(&root).map(|lock| (lock, root))).await?;
        loop {
            match lock.try_lock_shared() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) => tokio::time::sleep(LOCK_RETRY).await,
                Err(TryLockError::Error(e)) => return Err(failed(e)),
            }
        }
        let dir = tempfile::Builder::new()
            .prefix(STAGING)
            .tempdir_in(&root)
            .map_err(failed)?;
        Ok(Staging { dir, _lock: lock })
    }
}

/// Makes the driver's directory and returns its lock file, not locked.
fn clear_left_overs(root: &Path) -> Result<File, String> {
    let failed = |e: std::io::Error| format!("cannot write to {}: {e}", root.display());
    std::fs::create_dir_all(root).map_err(failed)?;
    // Through a link, an install would replace a directory of the same name at its target.
    if !std::fs::symlink_metadata(root).map_err(failed)?.is_dir() {
        return Err(format!(
            "{} is a link; `azazel screen remove` deletes the link",
            root.display()
        ));
    }
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(LOCK))
        .map_err(failed)?;
    if lock.try_lock().is_ok() {
        for (name, path) in own_directories(root) {
            if name.starts_with(STAGING) {
                let _ = std::fs::remove_dir_all(path);
            }
        }
        lock.unlock().map_err(failed)?;
    }
    Ok(lock)
}

/// Reads the driver, and nothing else, out of the archive into a directory of its own, checks its
/// digest and puts the notices beside it. The pins of the platforms that are switched on are zips.
fn prepare(pin: &Pin, staging: &Path, archive: &Path) -> Result<PathBuf, String> {
    let ready = staging.join("ready");
    std::fs::create_dir(&ready).map_err(|e| format!("cannot create {}: {e}", ready.display()))?;
    let failed = |e: &dyn std::fmt::Display| format!("cannot unpack {}: {e}", pin.binary);
    let archive = File::open(archive).map_err(|e| failed(&e))?;
    let mut archive = zip::ZipArchive::new(archive).map_err(|e| failed(&e))?;
    let entry = archive.by_name(pin.binary).map_err(|e| failed(&e))?;
    let binary = ready.join(pin.binary);
    let mut file = File::create_new(&binary).map_err(|e| failed(&e))?;
    let size = std::io::copy(&mut entry.take(pin.binary_size + 1), &mut file).map_err(|e| failed(&e))?;
    drop(file);
    if size > pin.binary_size {
        return Err(failed(&"it is larger than the pinned file"));
    }
    let actual = digest(&binary).map_err(|e| failed(&e))?;
    if actual != pin.binary_sha256 {
        return Err(format!(
            "{} does not match its pinned digest (expected {}, got {actual}); nothing was installed",
            pin.binary, pin.binary_sha256
        ));
    }
    for (name, text) in NOTICES {
        std::fs::write(ready.join(name), text).map_err(|e| format!("cannot write {name}: {e}"))?;
    }
    Ok(ready)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

pub(super) fn digest(path: &Path) -> std::io::Result<String> {
    digest_of(File::open(path)?)
}

/// The SHA-256 of everything `from` reads, in hex.
pub(super) fn digest_of(mut from: impl Read) -> std::io::Result<String> {
    let (mut hash, mut buffer) = (Sha256::new(), vec![0; 64 * 1024]);
    loop {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            return Ok(hex(&hash.finalize()));
        }
        hash.update(&buffer[..read]);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn publisher(file: PathBuf) -> BoxFuture<'static, Result<(), String>> {
    Box::pin(signed_by(file, PUBLISHER))
}

/// Asks Windows whether `file` carries a valid Authenticode signature of `signer`. PowerShell and
/// its modules are taken from the system directory, not from the environment.
#[cfg(windows)]
async fn signed_by(file: PathBuf, signer: &'static str) -> Result<(), String> {
    const SCRIPT: &str = "$ErrorActionPreference = 'Stop'; \
        $s = Get-AuthenticodeSignature -LiteralPath $env:AZAZEL_SIGNED_FILE; \
        [string]$s.Status; \
        if ($s.SignerCertificate) { $s.SignerCertificate.GetNameInfo('SimpleName', $false) }";
    let system = winsafe::GetSystemDirectory()
        .map_err(|e| format!("cannot find the Windows system directory: {e}"))?;
    let home = Path::new(&system).join("WindowsPowerShell").join("v1.0");
    let command = azazel_core::process::helper_command(home.join("powershell.exe"), |command| {
        command
            .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
            // A PowerShell 7 parent leaves its own module path, which breaks this one's.
            .env("PSModulePath", home.join("Modules"))
            .env("AZAZEL_SIGNED_FILE", &file)
            .stdin(std::process::Stdio::null());
    });
    let output = tokio::time::timeout(SIGNATURE_TIMEOUT, azazel_core::process::helper_output(command))
        .await
        .map_err(|_| "checking the signature took too long; nothing was installed".to_string())?
        .map_err(|e| format!("could not run PowerShell to check the signature: {e}"))?;
    let printed = String::from_utf8_lossy(&output.stdout);
    let mut lines = printed.lines().map(str::trim);
    let (status, name) = (lines.next().unwrap_or_default(), lines.next().unwrap_or_default());
    if output.status.success() && status == "Valid" && name == signer {
        return Ok(());
    }
    let mut why = format!(
        "{} is not signed by {signer} (status `{status}`, signer `{name}`)",
        file.display()
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        why.push_str(": ");
        why.push_str(stderr.trim());
    }
    Err(why + "; nothing was installed")
}

/// No platform but Windows has a [`pin::pin`] yet.
#[cfg(not(windows))]
async fn signed_by(_file: PathBuf, signer: &'static str) -> Result<(), String> {
    Err(format!(
        "cannot check that {signer} signed the driver on this platform"
    ))
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::atomic::{AtomicU32, Ordering};

    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    const BINARY: &str = "cua-driver-test";
    const CONTENT: &[u8] = b"not a real driver";

    fn accept(_: PathBuf) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn refuse(_: PathBuf) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Err("wrong publisher".to_string()) })
    }

    /// A release archive: the driver, and a file azazel does not take.
    fn archive() -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for name in [BINARY, "extra.dll"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(CONTENT).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn sha(bytes: &[u8]) -> &'static str {
        hex(&Sha256::digest(bytes)).leak()
    }

    /// A server with the archive, and an install of it under `root` whose pin `change` may spoil.
    async fn served(root: &Path, delay: Duration, change: impl FnOnce(&mut Pin)) -> (MockServer, Install) {
        let bytes = archive();
        let mut pin = Pin {
            file: "a.zip",
            size: bytes.len() as u64,
            archive_sha256: sha(&bytes),
            binary: BINARY,
            binary_size: CONTENT.len() as u64,
            binary_sha256: sha(CONTENT),
        };
        change(&mut pin);
        let server = MockServer::start().await;
        Mock::given(path(format!("/{}", pin.file)))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes).set_delay(delay))
            .mount(&server)
            .await;
        let install = Install {
            root: root.to_path_buf(),
            pin: Some(Box::leak(Box::new(pin))),
            base: format!("{}/", server.uri()),
            publisher: accept,
            look: found,
        };
        (server, install)
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    #[tokio::test]
    async fn a_good_archive_is_installed_checked_at_each_use_and_removed() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("cua-driver");
        std::fs::create_dir_all(root.join("0.1.0")).unwrap();
        let (server, install) = served(&root, Duration::ZERO, |_| {}).await;
        assert_eq!(install.verified().await, Ok(None));

        let installed = install.install(&CancellationToken::new()).await.unwrap();
        assert_eq!(installed, root.join(VERSION).join(BINARY));
        assert_eq!(install.verified().await, Ok(Some(installed.clone())));
        // The driver and the notices only; no staging directory and no older version.
        assert_eq!(entries(&root), [LOCK, VERSION]);
        assert_eq!(
            entries(&root.join(VERSION)),
            ["LICENSE.md", "THIRD_PARTY_NOTICES.md", BINARY]
        );
        // A second install downloads nothing.
        install.install(&CancellationToken::new()).await.unwrap();
        assert_eq!(server.received_requests().await.unwrap().len(), 1);

        std::fs::write(&installed, b"changed").unwrap();
        let refused = install.verified().await.unwrap_err();
        assert!(refused.contains("is not the file azazel installed"), "{refused}");
        // Installing again replaces it.
        install.install(&CancellationToken::new()).await.unwrap();
        assert_eq!(std::fs::read(&installed).unwrap(), CONTENT);
        assert_eq!(entries(&root), [LOCK, VERSION]);

        // So does a library planted beside a driver that is still the pinned one.
        let planted = root.join(VERSION).join("version.dll");
        std::fs::write(&planted, b"planted").unwrap();
        let refused = install.verified().await.unwrap_err();
        assert!(refused.contains("version.dll"), "{refused}");
        install.install(&CancellationToken::new()).await.unwrap();
        assert!(!planted.exists());
        assert_eq!(entries(&root), [LOCK, VERSION]);

        install.remove().unwrap();
        assert!(!root.exists());
        install.remove().unwrap();
    }

    #[tokio::test]
    async fn a_failed_check_installs_nothing_and_leaves_nothing() {
        type Spoil = fn(&mut Pin);
        let cases: [(&str, Spoil, Publisher); 5] = [
            (
                "does not match its pinned digest",
                |p| p.archive_sha256 = sha(b"other"),
                accept,
            ),
            (
                "does not match its pinned digest",
                |p| p.binary_sha256 = sha(b"other"),
                accept,
            ),
            ("larger than the pinned file", |p| p.size = 1, accept),
            ("larger than the pinned file", |p| p.binary_size = 1, accept),
            ("wrong publisher", |_| {}, refuse),
        ];
        for (why, spoil, publisher) in cases {
            let home = tempfile::tempdir().unwrap();
            let (_server, mut install) = served(home.path(), Duration::ZERO, spoil).await;
            install.publisher = publisher;
            let refused = install.install(&CancellationToken::new()).await.unwrap_err();
            assert!(refused.contains(why), "{why}: {refused}");
            assert_eq!(entries(home.path()), [LOCK], "{why}");
        }
    }

    #[tokio::test]
    async fn a_cancelled_download_leaves_nothing() {
        let home = tempfile::tempdir().unwrap();
        let (server, install) = served(home.path(), Duration::from_secs(60), |_| {}).await;
        let cancel = CancellationToken::new();
        let asked = async {
            while server.received_requests().await.unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
            cancel.cancel();
        };
        let (result, ()) = tokio::join!(install.install(&cancel), asked);
        assert_eq!(result, Err(CANCELLED.to_string()));
        assert_eq!(entries(home.path()), [LOCK]);
    }

    #[tokio::test]
    async fn two_installs_at_once_both_get_the_driver() {
        let home = tempfile::tempdir().unwrap();
        let (_server, install) = served(home.path(), Duration::ZERO, |_| {}).await;
        let cancel = CancellationToken::new();
        let (first, second) = tokio::join!(install.install(&cancel), install.install(&cancel));
        assert_eq!(first.unwrap(), second.unwrap());
        assert_eq!(entries(home.path()), [LOCK, VERSION]);
    }

    #[tokio::test]
    async fn what_a_killed_install_left_is_cleared_but_not_while_one_is_under_way() {
        let home = tempfile::tempdir().unwrap();
        let (_server, install) = served(home.path(), Duration::ZERO, |_| {}).await;
        let left = home.path().join(".staging-killed");
        std::fs::create_dir(&left).unwrap();
        let live = Staging::new(home.path().to_path_buf()).await.unwrap();
        assert!(!left.exists());

        std::fs::create_dir(&left).unwrap();
        install.install(&CancellationToken::new()).await.unwrap();
        assert!(left.exists() && live.dir.path().exists());

        let live_path = live.dir.path().to_path_buf();
        drop(live);
        std::fs::write(home.path().join(VERSION).join(BINARY), b"changed").unwrap();
        install.install(&CancellationToken::new()).await.unwrap();
        assert!(!left.exists() && !live_path.exists());
    }

    /// A directory link: a junction on Windows, which needs no privilege.
    fn link(at: &Path, to: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, at).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .args([at, to])
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    #[tokio::test]
    async fn nothing_is_deleted_through_a_link_or_by_a_name_that_is_no_version() {
        let home = tempfile::tempdir().unwrap();
        let documents = home.path().join("documents");
        for dir in ["0.1.0", VERSION, "2024 taxes", ".staging-notes"] {
            std::fs::create_dir_all(documents.join(dir)).unwrap();
            std::fs::write(documents.join(dir).join("kept"), b"kept").unwrap();
        }
        let kept = entries(&documents);

        // The driver's directory is itself a link to them: nothing is installed through it, as
        // that would replace their directory of the version's name.
        let root = home.path().join("cua-driver");
        link(&root, &documents);
        let (_server, install) = served(&root, Duration::ZERO, |_| {}).await;
        let refused = install.install(&CancellationToken::new()).await.unwrap_err();
        assert!(refused.contains("azazel screen remove"), "{refused}");
        assert_eq!(entries(&documents), kept);
        for dir in &kept {
            assert!(documents.join(dir).join("kept").exists(), "{dir}");
        }
        install.remove().unwrap();
        assert!(!root.exists());
        assert!(documents.join("0.1.0").join("kept").exists());

        // Links inside it, and a directory of another name.
        std::fs::create_dir_all(root.join("2024 taxes")).unwrap();
        link(&root.join("0.1.0"), &documents);
        install.install(&CancellationToken::new()).await.unwrap();
        assert_eq!(entries(&root), [LOCK, "0.1.0", VERSION, "2024 taxes"]);
        install.remove().unwrap();
        assert!(documents.join("0.1.0").join("kept").exists());
    }

    #[tokio::test]
    async fn only_plain_files_pass_under_the_names_an_install_uses() {
        let home = tempfile::tempdir().unwrap();
        let (_server, install) = served(home.path(), Duration::ZERO, |_| {}).await;
        let cancel = CancellationToken::new();
        let installed = install.install(&cancel).await.unwrap();

        let license = installed.with_file_name("LICENSE.md");
        std::fs::remove_file(&license).unwrap();
        std::fs::create_dir(&license).unwrap();
        let refused = install.verified().await.unwrap_err();
        assert!(refused.contains("LICENSE.md"), "{refused}");
        install.install(&cancel).await.unwrap();
        assert!(license.is_file());

        // A link to a genuine copy: the program would look for libraries beside the link.
        let copy = home.path().join("copy");
        std::fs::rename(&installed, &copy).unwrap();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&copy, &installed);
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&copy, &installed);
        // Windows allows it only with developer mode or as an administrator.
        if linked.is_ok() {
            assert!(install.verified().await.is_err());
        }
    }

    /// Another session's copy that cannot be read for a moment is waited for, not replaced.
    #[tokio::test]
    async fn a_copy_that_cannot_be_read_for_a_moment_is_waited_for() {
        static LOOKS: AtomicU32 = AtomicU32::new(0);
        fn held_at_first(pin: &Pin, dir: &Path) -> Found {
            if LOOKS.fetch_add(1, Ordering::SeqCst) < 3 {
                return Found::Unreadable("held by another program".to_string());
            }
            found(pin, dir)
        }
        let home = tempfile::tempdir().unwrap();
        let (_server, mut install) = served(home.path(), Duration::ZERO, |_| {}).await;
        let installed = install.install(&CancellationToken::new()).await.unwrap();
        let staging = Staging::new(home.path().to_path_buf()).await.unwrap();
        let ready = staging.dir.path().join("ready");
        std::fs::create_dir(&ready).unwrap();
        std::fs::write(ready.join(BINARY), CONTENT).unwrap();

        install.look = held_at_first;
        let result = install.put_in_place(&ready, staging.dir.path()).await;
        assert_eq!(result, Ok(installed));
        assert_eq!(LOOKS.load(Ordering::SeqCst), 4);
        // Ours was not needed, and theirs was not moved.
        assert!(ready.exists());
        assert_eq!(entries(staging.dir.path()), ["ready"]);
    }

    /// Windows denies the writing and deleting; elsewhere the hold is only the check.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_held_driver_cannot_be_written_or_replaced() {
        let home = tempfile::tempdir().unwrap();
        let (_server, install) = served(home.path(), Duration::ZERO, |_| {}).await;
        let installed = install.install(&CancellationToken::new()).await.unwrap();
        let held = install.hold().await.unwrap().unwrap();
        assert!(std::fs::write(&installed, b"changed").is_err());
        assert!(std::fs::remove_file(&installed).is_err());
        assert!(std::fs::rename(&installed, installed.with_extension("moved")).is_err());
        // Nor can the directory it is in be swapped for another.
        let dir = installed.parent().unwrap();
        assert!(std::fs::rename(dir, home.path().join("moved")).is_err());
        drop(held);
        std::fs::write(&installed, b"changed").unwrap();
        assert!(install.hold().await.is_err());
    }

    #[tokio::test]
    async fn what_is_started_has_no_link_in_its_path_and_nothing_beside_it() {
        let home = tempfile::tempdir().unwrap();
        let real = home.path().join("real");
        let (_server, install) = served(&real, Duration::ZERO, |_| {}).await;
        install.install(&CancellationToken::new()).await.unwrap();
        let through = home.path().join("cua-driver");
        link(&through, &real);
        let (_other, linked) = served(&through, Duration::ZERO, |_| {}).await;

        let held = linked.hold().await.unwrap().unwrap();
        let expected = azazel_core::paths::canonical(&real).join(VERSION).join(BINARY);
        assert_eq!(held.path, expected);
        held.alone().unwrap();
        std::fs::write(held.path.with_file_name("version.dll"), b"planted").unwrap();
        assert!(held.alone().unwrap_err().contains("version.dll"));
    }

    #[tokio::test]
    async fn a_cancel_ends_the_wait_for_the_lock() {
        let home = tempfile::tempdir().unwrap();
        let (_server, install) = served(home.path(), Duration::ZERO, |_| {}).await;
        // Another process that was stopped while it cleared left-overs.
        let held = File::create(home.path().join(LOCK)).unwrap();
        held.lock().unwrap();
        let cancel = CancellationToken::new();
        // The paused clock moves only when everything waits, so when this wakes the lock has
        // been asked for several times.
        tokio::time::pause();
        let (result, ()) = tokio::join!(install.install(&cancel), async {
            tokio::time::sleep(LOCK_RETRY * 5).await;
            cancel.cancel();
        });
        assert_eq!(result, Err(CANCELLED.to_string()));
        assert_eq!(entries(home.path()), [LOCK]);
    }

    /// The real check, on files Windows itself ships.
    #[cfg(windows)]
    #[tokio::test]
    async fn the_signature_check_wants_a_valid_signature_of_that_name() {
        let system = PathBuf::from(winsafe::GetSystemDirectory().unwrap());
        let signed = system
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        assert_eq!(signed_by(signed.clone(), "Microsoft Windows").await, Ok(()));
        let other = publisher(signed).await.unwrap_err();
        assert!(other.contains("signer `Microsoft Windows`"), "{other}");
        let dir = tempfile::tempdir().unwrap();
        let unsigned = dir.path().join("unsigned.exe");
        std::fs::write(&unsigned, CONTENT).unwrap();
        assert!(publisher(unsigned).await.is_err());
    }
}
