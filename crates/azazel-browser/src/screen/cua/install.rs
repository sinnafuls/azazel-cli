//! Installs the pinned Cua Driver into `<home>/cua-driver/<version>/` and checks it at every use.
//! Nothing here runs the driver.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use azazel_core::archive::unpack;
use futures::future::BoxFuture;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use super::pin::{self, BASE_URL, PUBLISHER, Pin, VERSION};

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
#[cfg(windows)]
const SIGNATURE_TIMEOUT: Duration = Duration::from_secs(60);
const CANCELLED: &str = "cancelled; nothing was installed";

/// Checks who signed a file; `Ok` only for [`PUBLISHER`].
type Publisher = fn(PathBuf) -> BoxFuture<'static, Result<(), String>>;

/// The driver under one directory. Its fields are private, so that only the tests of this module
/// can point it at another source or another publisher check: no setting and no variable can.
pub struct Install {
    root: PathBuf,
    pin: Option<&'static Pin>,
    base: String,
    publisher: Publisher,
}

impl Install {
    /// `root` is [`azazel_core::Paths::cua_driver_dir`].
    pub fn new(root: PathBuf) -> Install {
        Install {
            root,
            pin: pin::pin(),
            base: BASE_URL.to_string(),
            publisher,
        }
    }

    /// The release file for this platform; `None` where the driver is not used.
    pub fn pin(&self) -> Option<&'static Pin> {
        self.pin
    }

    /// The installed driver, hashed now against the compiled digest: `None` when it is not
    /// installed, an error when the file is not the pinned one. Ask before every start.
    pub async fn verified(&self) -> Result<Option<PathBuf>, String> {
        let Some(pin) = self.pin else {
            return Ok(None);
        };
        let path = self.root.join(VERSION).join(pin.binary);
        blocking(move || match digest(&path) {
            Ok(actual) if actual == pin.binary_sha256 => Ok(Some(path)),
            Ok(_) => Err(format!(
                "{} is not the file azazel installed; `azazel screen install` replaces it",
                path.display()
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        })
        .await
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
        std::fs::create_dir_all(&self.root)
            .map_err(|e| format!("cannot create {}: {e}", self.root.display()))?;
        // Removed when dropped, whatever happens below.
        let staging = tempfile::Builder::new()
            .prefix(".staging-")
            .tempdir_in(&self.root)
            .map_err(|e| format!("cannot write to {}: {e}", self.root.display()))?;
        let archive = staging.path().join(pin.file);
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(CANCELLED.to_string()),
            downloaded = self.download(pin, &archive) => downloaded?,
        }
        // The directory goes into the task and back: a dropped call must not delete it while
        // `tar` still writes into it.
        let (staging, ready) = blocking(move || {
            let ready = prepare(pin, staging.path(), &archive)?;
            Ok((staging, ready))
        })
        .await?;
        (self.publisher)(ready.join(pin.binary)).await?;
        if cancel.is_cancelled() {
            return Err(CANCELLED.to_string());
        }
        let path = self.put_in_place(&ready, staging.path()).await?;
        self.remove_old_versions();
        Ok(path)
    }

    /// Deletes the driver, its files and anything an interrupted install left.
    pub fn remove(&self) -> Result<(), String> {
        match std::fs::remove_dir_all(&self.root) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!(
                "cannot remove {}: {e}; close other azazel sessions and try again",
                self.root.display()
            )),
            _ => Ok(()),
        }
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
    /// its copy is used; a copy that fails the check is moved into `staging` and replaced.
    async fn put_in_place(&self, ready: &Path, staging: &Path) -> Result<PathBuf, String> {
        let target = self.root.join(VERSION);
        let mut attempt = 0;
        while let Err(why) = std::fs::rename(ready, &target) {
            if let Ok(Some(path)) = self.verified().await {
                return Ok(path);
            }
            attempt += 1;
            // More than once: a virus scanner can hold a new file for a moment.
            if attempt == 20 {
                return Err(format!(
                    "cannot put the driver in {}: {why}; close other azazel sessions and try again",
                    target.display()
                ));
            }
            let _ = std::fs::rename(&target, staging.join(format!("replaced-{attempt}")));
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.verified()
            .await?
            .ok_or_else(|| format!("the driver is gone from {}", target.display()))
    }

    /// One that is in use stays for the next install.
    fn remove_old_versions(&self) {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(|c: char| c.is_ascii_digit()) && name != VERSION {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

/// Unpacks the archive and collects what is installed in a directory of its own: the driver, once
/// it has the pinned digest, and any licence and notices beside it.
fn prepare(pin: &Pin, staging: &Path, archive: &Path) -> Result<PathBuf, String> {
    let (unpacked, ready) = (staging.join("unpacked"), staging.join("ready"));
    for dir in [&unpacked, &ready] {
        std::fs::create_dir(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    unpack(archive, &unpacked)?;
    let actual = digest(&unpacked.join(pin.binary))
        .map_err(|e| format!("cannot read {} from the archive: {e}", pin.binary))?;
    if actual != pin.binary_sha256 {
        return Err(format!(
            "{} does not match its pinned digest (expected {}, got {actual}); nothing was installed",
            pin.binary, pin.binary_sha256
        ));
    }
    let entries = std::fs::read_dir(&unpacked).map_err(|e| e.to_string())?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let upper = name.to_string_lossy().to_ascii_uppercase();
        let notice = ["LICENSE", "LICENCE", "NOTICE", "THIRD"]
            .iter()
            .any(|start| upper.starts_with(start));
        if notice || name == pin.binary {
            std::fs::rename(entry.path(), ready.join(&name))
                .map_err(|e| format!("cannot move {}: {e}", entry.path().display()))?;
        }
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

fn digest(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let (mut hash, mut buffer) = (Sha256::new(), vec![0; 64 * 1024]);
    loop {
        let read = file.read(&mut buffer)?;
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
    Err(format!(
        "{} is not signed by {signer} (status `{status}`, signer `{name}`) {}; nothing was installed",
        file.display(),
        String::from_utf8_lossy(&output.stderr).trim()
    ))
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

    /// A release archive for this platform, made with the system `tar`.
    fn archive() -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let files = [BINARY, "LICENSE", "extra.dll"];
        for name in files {
            std::fs::write(dir.path().join(name), CONTENT).unwrap();
        }
        let out = dir.path().join(if cfg!(windows) { "a.zip" } else { "a.tar.gz" });
        let program = if cfg!(windows) {
            PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                .join("System32")
                .join("tar.exe")
        } else {
            PathBuf::from("tar")
        };
        let flags = if cfg!(windows) { "-acf" } else { "-czf" };
        let made = std::process::Command::new(program)
            .arg(flags)
            .arg(&out)
            .arg("-C")
            .arg(dir.path())
            .args(files)
            .status()
            .unwrap();
        assert!(made.success());
        std::fs::read(out).unwrap()
    }

    fn sha(bytes: &[u8]) -> &'static str {
        hex(&Sha256::digest(bytes)).leak()
    }

    /// A server with the archive, and an install of it under `root` whose pin `change` may spoil.
    async fn served(root: &Path, delay: Duration, change: impl FnOnce(&mut Pin)) -> (MockServer, Install) {
        let bytes = archive();
        let mut pin = Pin {
            file: if cfg!(windows) { "a.zip" } else { "a.tar.gz" },
            size: bytes.len() as u64,
            archive_sha256: sha(&bytes),
            binary: BINARY,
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
        // The driver and its licence only; no staging directory and no older version.
        assert_eq!(entries(&root), [VERSION]);
        assert_eq!(entries(&root.join(VERSION)), ["LICENSE", BINARY]);
        // A second install downloads nothing.
        install.install(&CancellationToken::new()).await.unwrap();
        assert_eq!(server.received_requests().await.unwrap().len(), 1);

        std::fs::write(&installed, b"changed").unwrap();
        let refused = install.verified().await.unwrap_err();
        assert!(refused.contains("is not the file azazel installed"), "{refused}");
        // Installing again replaces it.
        install.install(&CancellationToken::new()).await.unwrap();
        assert_eq!(std::fs::read(&installed).unwrap(), CONTENT);
        assert_eq!(entries(&root), [VERSION]);

        install.remove().unwrap();
        assert!(!root.exists());
        install.remove().unwrap();
    }

    #[tokio::test]
    async fn a_failed_check_installs_nothing_and_leaves_nothing() {
        type Spoil = fn(&mut Pin);
        let cases: [(&str, Spoil, Publisher); 4] = [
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
            ("wrong publisher", |_| {}, refuse),
        ];
        for (why, spoil, publisher) in cases {
            let home = tempfile::tempdir().unwrap();
            let (_server, mut install) = served(home.path(), Duration::ZERO, spoil).await;
            install.publisher = publisher;
            let refused = install.install(&CancellationToken::new()).await.unwrap_err();
            assert!(refused.contains(why), "{why}: {refused}");
            assert_eq!(entries(home.path()), [""; 0], "{why}");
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
        assert_eq!(entries(home.path()), [""; 0]);
    }

    #[tokio::test]
    async fn two_installs_at_once_both_get_the_driver() {
        let home = tempfile::tempdir().unwrap();
        let (_server, install) = served(home.path(), Duration::ZERO, |_| {}).await;
        let cancel = CancellationToken::new();
        let (first, second) = tokio::join!(install.install(&cancel), install.install(&cancel));
        assert_eq!(first.unwrap(), second.unwrap());
        assert_eq!(entries(home.path()), [VERSION]);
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
