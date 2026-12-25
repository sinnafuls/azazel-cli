//! The one release of Cua Driver this azazel takes. The digests and sizes were taken from the
//! release archives when pinning; each holds the driver at its top level, and no licence or notices
//! file. The Windows binaries were signed by [`PUBLISHER`].
//!
//! Before a macOS or Linux pin is switched on: there a killed azazel leaves its driver running,
//! as only Windows ends it with the job.

pub const VERSION: &str = "0.85.0";
/// Where the archives of [`VERSION`] are.
pub const BASE_URL: &str = "https://github.com/trycua/cua/releases/download/cua-driver-rs-v0.85.0/";
/// The name the Windows binaries are signed with.
pub const PUBLISHER: &str = "Cua AI, Inc.";

/// The release file for one platform.
#[derive(Debug, Clone, Copy)]
pub struct Pin {
    pub file: &'static str,
    /// The archive's size in bytes.
    pub size: u64,
    pub archive_sha256: &'static str,
    /// The driver inside the archive.
    pub binary: &'static str,
    pub binary_size: u64,
    pub binary_sha256: &'static str,
}

pub const WINDOWS_X64: Pin = Pin {
    file: "cua-driver-rs-0.85.0-windows-x86_64-binary.zip",
    size: 33_109_880,
    archive_sha256: "6451f99e8b09de726c38bde5b7bf9def1e25d785f370dcdaad3c1452a96bd051",
    binary: "cua-driver.exe",
    binary_size: 34_453_840,
    binary_sha256: "e84fedbda19b9a1db4fbbecf1efcefe5196d60ead2578bfcdd9bdb78881fcade",
};

pub const WINDOWS_ARM64: Pin = Pin {
    file: "cua-driver-rs-0.85.0-windows-arm64-binary.zip",
    size: 30_893_675,
    archive_sha256: "691e535f2b7ad021df9d8e6cc01f955b8f225cabe2786957bd496658197b5689",
    binary: "cua-driver.exe",
    binary_size: 29_624_656,
    binary_sha256: "a909817f92b06984d6f77d42f53a88f42857d528b02f9862732af390e39563f8",
};

/// Not switched on yet: see [`pin`]. Before it is, and the Linux ones: there a driver outlives an
/// azazel that is killed, as nothing like a Windows job ends it.
pub const MACOS: Pin = Pin {
    file: "cua-driver-rs-0.85.0-darwin-universal-binary.tar.gz",
    size: 45_969_372,
    archive_sha256: "24fc322ddaf3c195206c008cd1a5366e892be426beba7c09bed685345f1c0671",
    binary: "cua-driver",
    binary_size: 56_402_416,
    binary_sha256: "8d10be7bad4b642519c8d62634386a4ab750ae4b24b4ff654769821d6222d61b",
};

/// Not switched on yet: see [`pin`].
pub const LINUX_X64: Pin = Pin {
    file: "cua-driver-rs-0.85.0-linux-x86_64-binary.tar.gz",
    size: 31_444_864,
    archive_sha256: "7fd27976b23f5986e9471a4536b68afa52cce120eb6eb179e5bfd31e5526e1ac",
    binary: "cua-driver",
    binary_size: 38_957_856,
    binary_sha256: "1bbfee5292dcc81459952412f726ffcddb95bd9a3c824fcb8aae66bc690633ec",
};

/// Not switched on yet: see [`pin`].
pub const LINUX_ARM64: Pin = Pin {
    file: "cua-driver-rs-0.85.0-linux-arm64-binary.tar.gz",
    size: 29_486_677,
    archive_sha256: "ce1f75dcdefedd750b2e4a6d391ae672b32dd9827d36062140ed05841019f609",
    binary: "cua-driver",
    binary_size: 34_373_088,
    binary_sha256: "5008952438bc3fdb1961787be8a088fc1c8293b2c63f82960d704fbe39455481",
};

/// The release file for the machine this runs on. Windows only so far.
pub fn pin() -> Option<&'static Pin> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some(&WINDOWS_X64),
        ("windows", "aarch64") => Some(&WINDOWS_ARM64),
        _ => None,
    }
}
