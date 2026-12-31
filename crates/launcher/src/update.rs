//! Finds newer releases on GitHub and installs them over the running copy.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

pub const RELEASES_PAGE: &str = "https://github.com/Metwas/sa-coop/releases/latest";
/// Written by the release workflow, in the format of GitHub's API. The API itself
/// allows only 60 requests an hour per internet connection, shared by everyone on it.
const LATEST: &str = "https://github.com/Metwas/sa-coop/releases/latest/download/latest.json";
const MAX_SIZE: u64 = 200 * 1024 * 1024;

/// What a release is made of. The launcher is last: if an update is cut short, the
/// old launcher is still there to offer it again.
const FILES: [&str; 4] = [crate::launch::DLL_NAME, crate::launch::INJECTOR_NAME, "sa-coop-server", LAUNCHER];
const LAUNCHER: &str = "sa-coop";

static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Call first thing in `main`: once a file is replaced, Linux no longer gives its real path.
pub fn init() {
    let _ = DIR.set(std::env::current_exe().ok().and_then(|exe| install_dir(&exe)));
}

/// The folder with all of our files, as `build.sh` lays it out. `None` for development builds.
fn install_dir(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let whole = exe.file_name()? == LAUNCHER && FILES.iter().all(|f| dir.join(f).is_file());
    whole.then(|| dir.to_path_buf())
}

fn dir() -> Option<&'static Path> {
    DIR.get()?.as_deref()
}

pub fn can_install() -> bool {
    // (the files in a release are Linux ones, for 64-bit PCs)
    cfg!(all(target_os = "linux", target_arch = "x86_64")) && dir().is_some()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub version: String,
    files: Vec<File>,
}

#[derive(Clone, Debug, PartialEq)]
struct File {
    name: &'static str,
    url: String,
    sha256: String,
}

#[derive(serde::Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(serde::Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    digest: String,
}

fn latest_url() -> String {
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("SA_COOP_UPDATE_URL") {
        return url; // for trying updates out against a local server
    }
    LATEST.into()
}

fn get(url: &str, timeout: Duration, limit: u64) -> Result<Vec<u8>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(timeout)).build().into();
    let mut res = agent.get(url).header("User-Agent", "sa-coop-updater").call().map_err(|e| match e {
        ureq::Error::StatusCode(404) => "no published release found".to_string(),
        ureq::Error::StatusCode(403 | 429) => "GitHub is limiting requests, try again later".to_string(),
        e => e.to_string(),
    })?;
    res.body_mut().with_config().limit(limit).read_to_vec().map_err(|e| e.to_string())
}

/// The latest release if it is newer than this build. Blocks.
pub fn check() -> Result<Option<Update>, String> {
    let body = get(&latest_url(), Duration::from_secs(20), 1024 * 1024)?;
    parse_release(&body, env!("CARGO_PKG_VERSION"))
}

fn parse_release(body: &[u8], current: &str) -> Result<Option<Update>, String> {
    let r: Release = serde_json::from_slice(body).map_err(|_| "unexpected reply from GitHub")?;
    let version = r.tag_name.trim_start_matches('v').to_owned();
    if parse_version(&version).ok_or("unrecognised release version")? <= parse_version(current).unwrap_or_default() {
        return Ok(None);
    }
    let files = FILES.iter().map(|&name| {
        let a = r.assets.iter().find(|a| a.name == name).ok_or_else(|| format!("release {version} has no {name}"))?;
        let sha256 = a.digest.strip_prefix("sha256:").ok_or("release has no checksum")?.to_owned();
        Ok(File { name, url: a.browser_download_url.clone(), sha256 })
    });
    let files = files.collect::<Result<_, String>>()?;
    Ok(Some(Update { version, files }))
}

fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let mut parts = v.split('.').map(|p| p.parse().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

/// Downloads, verifies and installs `update`. Returns the launcher to restart. Blocks.
pub fn install(update: &Update) -> Result<PathBuf, String> {
    let dir = dir().ok_or("this copy can't update itself")?;
    let mut files = vec![];
    for f in &update.files {
        let data = get(&f.url, Duration::from_secs(600), MAX_SIZE).map_err(|e| format!("{}: {e}", f.name))?;
        if hex(&Sha256::digest(&data)) != f.sha256 {
            return Err(format!("the download of {} is damaged (checksum mismatch)", f.name));
        }
        files.push((f.name, data));
    }
    replace_files(dir, &files)?;
    Ok(dir.join(LAUNCHER))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// All of them or none: a launcher and an in-game client of different versions don't work together.
fn replace_files(dir: &Path, files: &[(&str, Vec<u8>)]) -> Result<(), String> {
    let new = |name: &str| dir.join(format!(".{name}.new"));
    let old = |name: &str| dir.join(format!(".{name}.old"));
    let mut swapped = vec![];
    let result = (|| {
        for (name, data) in files {
            std::fs::write(new(name), data)?;
            #[cfg(unix)]
            std::fs::set_permissions(new(name), std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        }
        for (name, _) in files {
            std::fs::rename(dir.join(name), old(name))?;
            swapped.push(*name);
            std::fs::rename(new(name), dir.join(name))?;
        }
        Ok::<_, std::io::Error>(())
    })();
    if result.is_err() {
        for name in swapped {
            let _ = std::fs::rename(old(name), dir.join(name));
        }
    }
    for (name, _) in files {
        let _ = std::fs::remove_file(new(name));
        let _ = std::fs::remove_file(old(name));
    }
    result.map_err(|e| format!("couldn't write to {}: {e}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, names: &[&str]) -> Vec<u8> {
        let assets: Vec<_> = names
            .iter()
            .map(|n| serde_json::json!({"name": n, "browser_download_url": format!("https://x/{n}"), "digest": "sha256:ab"}))
            .collect();
        serde_json::json!({"tag_name": tag, "assets": assets}).to_string().into_bytes()
    }

    #[test]
    fn versions() {
        assert!(parse_version("0.10.0") > parse_version("0.9.9"));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3-beta"), None);
        assert!(parse_version(env!("CARGO_PKG_VERSION")).is_some());
    }

    #[test]
    fn releases() {
        let v = release("v1.1.0", &FILES);
        let update = parse_release(&v, "1.0.0").unwrap().unwrap();
        assert_eq!((update.version.as_str(), update.files.len()), ("1.1.0", FILES.len()));
        assert_eq!(update.files[3].url, "https://x/sa-coop");
        assert_eq!(parse_release(&v, "1.1.0"), Ok(None));
        assert!(parse_release(&release("v1.1.0", &FILES[1..]), "1.0.0").is_err(), "a file is missing");
        assert!(parse_release(b"<html>", "1.0.0").is_err());
    }

    #[test]
    fn replaces_all_files_or_none() {
        let dir = std::env::temp_dir().join(format!("sa-coop-update-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let read = |n: &str| std::fs::read_to_string(dir.join(n)).unwrap();
        for n in ["a", "b"] {
            std::fs::write(dir.join(n), "old").unwrap();
        }
        // "c" isn't there to be replaced, so the ones before it go back
        let files = |names: &[&'static str]| names.iter().map(|n| (*n, b"new".to_vec())).collect::<Vec<_>>();
        assert!(replace_files(&dir, &files(&["a", "b", "c"])).is_err());
        assert_eq!((read("a"), read("b")), ("old".into(), "old".into()));
        replace_files(&dir, &files(&["a", "b"])).unwrap();
        assert_eq!((read("a"), read("b")), ("new".into(), "new".into()));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "nothing left behind");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
