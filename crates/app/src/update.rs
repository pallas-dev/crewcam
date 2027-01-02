//! Updates from GitHub Releases.
//!
//! At start crewcam asks GitHub for the latest release. If it is newer than
//! this build, the user is offered the update: the setup file is downloaded,
//! checked against its published SHA-256, and run silently with `/RELAUNCH`
//! (see packaging\crewcam.iss), which closes crewcam, installs over it and
//! starts the new version. Copies not installed by Setup (the zip) get the
//! release page instead.

use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Duration;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

const LATEST: &str = "https://api.github.com/repos/pallas-dev/crewcam/releases/latest";
/// The running version.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// Setup files are well under this; anything bigger is not ours.
const MAX_SETUP: u64 = 256 * 1024 * 1024;

/// A newer release than this build.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    /// e.g. "0.1.2".
    pub version: String,
    /// The release page, for the notes and for copies not installed by Setup.
    pub page: String,
    setup: String,
    checksum: String,
}

fn agent(timeout: Duration) -> Agent {
    Agent::config_builder()
        .timeout_global(Some(timeout))
        .user_agent(concat!("crewcam/", env!("CARGO_PKG_VERSION")))
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                // Windows' own certificates; the default ones miss some sites.
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}

/// The latest release if it is newer than this build (`None` if not).
pub fn newer() -> Result<Option<Release>, String> {
    let body = agent(Duration::from_secs(10))
        .get(LATEST)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    Ok(parse_latest(&v).filter(|r| is_newer(&r.version, CURRENT)))
}

/// Reads GitHub's "latest release" answer.
fn parse_latest(v: &serde_json::Value) -> Option<Release> {
    let version = v["tag_name"].as_str()?.trim_start_matches('v').to_string();
    let setup_name = format!("crewcam-{version}-windows-x64-setup.exe");
    let url = |name: &str| {
        v["assets"].as_array()?.iter().find_map(|a| {
            (a["name"].as_str()? == name).then(|| a["browser_download_url"].as_str())?
        })
    };
    Some(Release {
        setup: url(&setup_name)?.to_string(),
        checksum: url(&format!("{setup_name}.sha256"))?.to_string(),
        page: v["html_url"].as_str()?.to_string(),
        version,
    })
}

/// `a` is a later version than `b` ("0.1.10" > "0.1.9"). Pre-release
/// suffixes are ignored.
fn is_newer(a: &str, b: &str) -> bool {
    let parts = |s: &str| -> Vec<u64> {
        s.split(['-', '+'])
            .next()
            .unwrap_or_default()
            .split('.')
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parts(a), parts(b));
    let n = a.len().max(b.len());
    let at = |v: &[u64], i: usize| v.get(i).copied().unwrap_or(0);
    (0..n)
        .map(|i| at(&a, i).cmp(&at(&b, i)))
        .find(|o| o.is_ne())
        .is_some_and(|o| o.is_gt())
}

/// Whether this copy was installed by Setup (and so can update itself).
pub fn installed() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join("unins000.exe")))
        .is_some_and(|u| u.is_file())
}

/// Downloads the release's setup file, checks it against the published
/// SHA-256 and starts it. The caller then quits; Setup closes anything left,
/// installs and starts the new version.
pub fn install(release: &Release) -> Result<(), String> {
    let setup = download(release)?;
    std::process::Command::new(&setup)
        .args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/RELAUNCH"])
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Saves the verified setup file of `release` under %TEMP%.
fn download(release: &Release) -> Result<PathBuf, String> {
    let agent = agent(Duration::from_secs(300));
    let expected = agent
        .get(&release.checksum)
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let expected = expected
        .split_whitespace()
        .next()
        .ok_or("체크섬 파일이 비어 있어요")?
        .to_ascii_lowercase();
    let bytes = agent
        .get(&release.setup)
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .with_config()
        .limit(MAX_SETUP)
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    if hex_sha256(&bytes) != expected {
        return Err("받은 파일이 손상됐어요. 다시 시도해 주세요".into());
    }
    let dir = std::env::temp_dir().join("crewcam-update");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path: PathBuf = dir.join(format!("crewcam-{}-setup.exe", release.version));
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions_by_number() {
        assert!(is_newer("0.1.1", "0.1.0"));
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.1.1"));
        assert!(!is_newer("0.1.1-beta", "0.1.1"));
    }

    #[test]
    fn reads_the_setup_and_checksum_of_the_latest_release() {
        let v = serde_json::json!({
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/pallas-dev/crewcam/releases/tag/v0.2.0",
            "assets": [
                {"name": "crewcam-0.2.0-windows-x64.zip", "browser_download_url": "z"},
                {"name": "crewcam-0.2.0-windows-x64-setup.exe", "browser_download_url": "s"},
                {"name": "crewcam-0.2.0-windows-x64-setup.exe.sha256", "browser_download_url": "c"}
            ]
        });
        let r = parse_latest(&v).unwrap();
        assert_eq!(
            (r.version.as_str(), r.setup.as_str(), r.checksum.as_str()),
            ("0.2.0", "s", "c")
        );
        // Without a setup file there is nothing to install.
        let mut v = v;
        v["assets"].as_array_mut().unwrap().remove(1);
        assert_eq!(parse_latest(&v), None);
    }

    /// Fetches the real latest release and its setup file (network):
    /// `cargo test -p crewcam -- --ignored`.
    #[test]
    #[ignore]
    fn downloads_and_verifies_the_latest_setup() {
        let body = agent(Duration::from_secs(10))
            .get(LATEST)
            .call()
            .unwrap()
            .body_mut()
            .read_to_string()
            .unwrap();
        let release = parse_latest(&serde_json::from_str(&body).unwrap()).unwrap();
        let path = download(&release).unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 1_000_000);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn hashes_like_sha256sum() {
        assert_eq!(
            hex_sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
