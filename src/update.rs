use std::{
    env,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, ensure};
use rustix::{fs::OFlags, process::geteuid};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::net;

const LATEST: &str = "https://api.github.com/repos/AlexAvilov/diurnal/releases/latest";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_BINARY: u64 = 64 * 1024 * 1024;
const UNMANAGED: &str = "Use your package manager or the release installer to update this copy";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
}

fn asset_name() -> Result<&'static str> {
    match (env::consts::OS, env::consts::ARCH) {
        ("macos", "aarch64") => Ok("diurnal-macos-arm64"),
        ("macos", "x86_64") => Ok("diurnal-macos-x86_64"),
        ("linux", "aarch64") => Ok("diurnal-linux-arm64"),
        ("linux", "x86_64") => Ok("diurnal-linux-x86_64"),
        _ => anyhow::bail!("No Diurnal release for this platform"),
    }
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Unmanaged,
    Restricted,
    Recent(Duration),
    Current,
    Installed(Version),
}

fn owned_file(path: &Path) -> Result<File> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = File::from(rustix::fs::open(path, flags, rustix::fs::Mode::empty())?);
    let info = file.metadata()?;
    ensure!(
        info.is_file()
            && info.nlink() == 1
            && info.uid() == geteuid().as_raw()
            && info.mode() & 0o6022 == 0,
        "Expected a regular, user-owned file without extra links or shared write access"
    );
    Ok(file)
}

// A concurrent child process can briefly inherit our open file description.
// Explicitly release the lock on every return, even if that copy is still open.
struct UpdateLock<'a>(&'a File);

impl Drop for UpdateLock<'_> {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn stage_file(path: &Path, data: &[u8], mode: u32) -> Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(data)?;
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    file.sync_all()?;
    Ok(())
}

// The shell installer and manual copies do not take our lock. Notice both
// renames and edits made in place while the release was downloading.
fn unchanged(path: &Path, before: &fs::Metadata) -> bool {
    fs::symlink_metadata(path).is_ok_and(|now| {
        before.dev() == now.dev()
            && before.ino() == now.ino()
            && before.len() == now.len()
            && before.ctime() == now.ctime()
            && before.ctime_nsec() == now.ctime_nsec()
            && before.mtime() == now.mtime()
            && before.mtime_nsec() == now.mtime_nsec()
    })
}

fn check_at(
    dest: &Path,
    manual: bool,
    fetch: impl Fn(&str, u64) -> Result<Vec<u8>>,
) -> Result<Outcome> {
    let bin = dest.parent().context(UNMANAGED)?;
    let receipt = bin.join(".diurnal-release");
    if !dest.ends_with("diurnal") {
        return Ok(Outcome::Unmanaged);
    }
    let directory = bin.metadata()?;
    if directory.uid() != geteuid().as_raw() {
        return Ok(Outcome::Unmanaged);
    }
    if directory.mode() & 0o022 != 0 {
        return Ok(Outcome::Restricted);
    }
    if !receipt.try_exists()? {
        return Ok(Outcome::Unmanaged);
    }
    // Lock the installed inode so two readers cannot race a replacement.
    let Ok(installed) = owned_file(dest) else {
        return Ok(Outcome::Unmanaged);
    };
    installed
        .try_lock()
        .context("Another update is in progress")?;
    let _lock = UpdateLock(&installed);
    let Ok(record) = owned_file(&receipt) else {
        return Ok(Outcome::Unmanaged);
    };
    let modified = record.metadata()?.modified()?;
    if !manual
        && let Ok(age) = modified.elapsed()
        && age < DAY
    {
        return Ok(Outcome::Recent(DAY - age));
    }

    let original = installed.metadata()?;
    let mut hash = Sha256::new();
    io::copy(&mut &installed, &mut hash)?;
    let digest = format!("{:x}", hash.finalize());
    let current = format!("diurnal {VERSION} {digest}");
    let mut contents = String::new();
    (&record).take(512).read_to_string(&mut contents)?;
    if !contents.lines().any(|line| line == current) {
        // An update in another window may already have replaced our file.
        for line in contents.lines() {
            if let Some((v, sum)) = line
                .strip_prefix("diurnal ")
                .and_then(|s| s.split_once(' '))
                && sum == digest
                && let Ok(newer) = Version::parse(v)
                && newer > Version::parse(VERSION)?
            {
                return Ok(Outcome::Installed(newer));
            }
        }
        return Ok(Outcome::Unmanaged);
    }
    // Share the daily check time across windows, including failed requests.
    record.set_modified(SystemTime::now())?;
    let checked = record.metadata()?;

    let release: Release = serde_json::from_slice(&fetch(LATEST, 1024 * 1024)?)?;
    let tag = release
        .tag_name
        .strip_prefix('v')
        .context("Invalid release tag")?;
    let version = Version::parse(tag)?;
    ensure!(
        !release.draft && !release.prerelease && version.pre.is_empty() && version.build.is_empty(),
        "Expected a stable Diurnal release"
    );
    if version <= Version::parse(VERSION)? {
        return Ok(Outcome::Current);
    }
    let name = asset_name()?;
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == name)
        .context("Missing Diurnal release binary")?;
    ensure!(
        (1..=MAX_BINARY).contains(&asset.size),
        "Invalid release size"
    );
    let expected = asset
        .digest
        .as_deref()
        .and_then(|s| s.strip_prefix("sha256:"))
        .context("Missing release SHA-256")?;
    let url = format!("https://github.com/AlexAvilov/diurnal/releases/download/v{version}/{name}");
    let bytes = fetch(&url, asset.size)?;
    ensure!(
        bytes.len() as u64 == asset.size && format!("{:x}", Sha256::digest(&bytes)) == expected,
        "Release checksum mismatch"
    );

    // Stage on the same filesystem. Close the writer before executing on Linux.
    let stage = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(bin)?;
    let next = stage.path().join("diurnal");
    stage_file(&next, &bytes, original.mode() & 0o755)?;
    let probe = Command::new(&next).arg("--version").output()?;
    ensure!(
        probe.status.success() && probe.stdout == format!("diurnal {version}\n").as_bytes(),
        "The downloaded Diurnal version cannot run on this system"
    );

    // Accept both hashes until the next update. Even an interruption between
    // the two renames leaves a receipt for the executable on disk.
    let next_record = stage.path().join("receipt");
    stage_file(
        &next_record,
        format!("{current}\ndiurnal {version} {expected}\n").as_bytes(),
        0o600,
    )?;
    ensure!(
        unchanged(&receipt, &checked) && unchanged(dest, &original),
        "The installation changed during the update"
    );
    fs::rename(next_record, receipt)?;
    fs::rename(next, dest)?;
    Ok(Outcome::Installed(version))
}

fn check(dest: &Path, manual: bool) -> Result<Outcome> {
    if geteuid().is_root() {
        return Ok(Outcome::Unmanaged);
    }
    check_at(dest, manual, net::release_bytes)
}

pub fn command() -> Result<()> {
    let dest = env::current_exe()?;
    match check(&dest, true)? {
        Outcome::Unmanaged if geteuid().is_root() => anyhow::bail!(
            "Built-in updates are unavailable for root. Use your package manager or install as your regular user"
        ),
        Outcome::Unmanaged => anyhow::bail!("{UNMANAGED}"),
        Outcome::Restricted => anyhow::bail!(
            "Use an install directory where only you have write access. Check {}",
            dest.display()
        ),
        Outcome::Installed(version) => {
            println!("Installed Diurnal {version}. Restart any open readers.")
        }
        _ => println!("Diurnal {VERSION} is up to date."),
    }
    Ok(())
}

// Network and disk work stay off both the terminal and storage threads.
pub struct Updates {
    dest: Option<PathBuf>,
    next: Option<SystemTime>,
    job: Option<JoinHandle<Result<Outcome>>>,
    manual: bool,
    installed: bool,
}

impl Updates {
    pub fn new(auto: bool) -> Self {
        Self {
            // Linux adds " (deleted)" to the executable path after a rename.
            // Remember the launch path so F5 sees other windows' updates.
            dest: env::current_exe().ok(),
            next: auto.then(SystemTime::now),
            job: None,
            manual: false,
            installed: false,
        }
    }

    pub fn request(&mut self) -> &'static str {
        if self.installed {
            return "Updated · restart Diurnal";
        }
        self.manual = true;
        "Checking for Diurnal updates…"
    }

    pub fn poll(&mut self) -> Option<&'static str> {
        if let Some(job) = &self.job {
            if !job.is_finished() {
                return None;
            }
            let result = self.job.take().unwrap().join();
            match result {
                Ok(Ok(Outcome::Recent(delay))) => {
                    self.next = Some(SystemTime::now() + delay);
                    return None;
                }
                Ok(Ok(Outcome::Installed(_))) => {
                    self.installed = true;
                    self.manual = false;
                    self.next = None;
                    return Some("Updated · restart Diurnal");
                }
                _ if !self.manual => return None,
                _ => {}
            }
            self.manual = false;
            return Some(match result {
                Ok(Ok(Outcome::Current)) => "Diurnal is up to date",
                Ok(Ok(Outcome::Unmanaged)) => "Use your installer to update",
                Ok(Ok(Outcome::Restricted)) => "Check install folder access",
                _ => "Update failed · try diurnal update",
            });
        }
        let manual = self.manual;
        if manual || self.next.is_some_and(|t| SystemTime::now() >= t) {
            self.next = self.next.map(|_| SystemTime::now() + DAY);
            let dest = self.dest.clone();
            self.job = Some(thread::spawn(move || {
                check(dest.as_deref().context(UNMANAGED)?, manual)
            }));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::symlink;

    // On Linux, a parallel probe can briefly inherit another test's open
    // writer and cause ETXTBSY when that test executes its staged file.
    static PROBES: std::sync::Mutex<()> = std::sync::Mutex::new(());

    const NEXT: &[u8] = b"#!/bin/sh\n[ \"$1\" = --version ] && echo 'diurnal 99.10.0'\n";

    fn installation() -> Result<tempfile::TempDir> {
        let dir = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let dest = dir.path().join("diurnal");
        fs::write(&dest, b"original")?;
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))?;
        let receipt = dir.path().join(".diurnal-release");
        fs::write(
            &receipt,
            format!("diurnal {VERSION} {:x}\n", Sha256::digest(b"original")),
        )?;
        fs::set_permissions(&receipt, fs::Permissions::from_mode(0o600))?;
        Ok(dir)
    }

    fn release(bytes: &[u8]) -> serde_json::Value {
        json!({
            "tag_name": "v99.10.0", "prerelease": false, "draft": false,
            "assets": [{"name": asset_name().unwrap(), "size": bytes.len(),
                        "digest": format!("sha256:{:x}", Sha256::digest(bytes))}]
        })
    }

    #[test]
    fn automatic_checks_are_daily_and_manual_checks_bypass_the_timer() -> Result<()> {
        let dir = installation()?;
        let dest = dir.path().join("diurnal");
        let record = dir.path().join(".diurnal-release");
        let never = |_: &str, _: u64| panic!("unexpected network access");
        assert!(matches!(check_at(&dest, false, never)?, Outcome::Recent(_)));
        let current = |url: &str, _: u64| {
            assert_eq!(url, LATEST);
            let mut latest = release(NEXT);
            latest["tag_name"] = json!(format!("v{VERSION}"));
            Ok(latest.to_string().into_bytes())
        };
        assert_eq!(check_at(&dest, true, current)?, Outcome::Current);
        File::open(record)?.set_modified(SystemTime::UNIX_EPOCH)?;
        assert_eq!(check_at(&dest, false, current)?, Outcome::Current);
        assert!(matches!(check_at(&dest, false, never)?, Outcome::Recent(_)));

        let default: crate::config::Config = toml::from_str("images = false")?;
        assert!(default.auto_update);
        let disabled: crate::config::Config = toml::from_str("auto_update = false")?;
        let mut updates = Updates::new(disabled.auto_update);
        assert!(updates.poll().is_none() && updates.job.is_none());
        Ok(())
    }

    #[test]
    fn manual_check_reports_unmanaged_and_remembers_another_windows_update() -> Result<()> {
        let dir = installation()?;
        let dest = dir.path().join("diurnal");
        let mut updates = Updates::new(false);
        updates.dest = Some(dest.clone());
        let mut finish = |outcome| {
            updates.request();
            updates.job = Some(thread::spawn(move || Ok(outcome)));
            while !updates.job.as_ref().unwrap().is_finished() {
                thread::yield_now();
            }
            updates.poll()
        };
        assert_eq!(
            finish(Outcome::Unmanaged),
            Some("Use your installer to update")
        );
        assert_eq!(
            finish(Outcome::Restricted),
            Some("Check install folder access")
        );
        let restart = Some("Updated · restart Diurnal");
        assert_eq!(finish(Outcome::Installed(Version::new(1, 0, 0))), restart);
        assert_eq!(Some(updates.request()), restart);
        assert!(updates.poll().is_none() && updates.job.is_none());
        Ok(())
    }

    #[test]
    fn update_is_verified_and_replaced_without_changing_open_files() -> Result<()> {
        let _probe = PROBES.lock().unwrap();
        let dir = installation()?;
        let dest = dir.path().join("diurnal");
        let mut prior = File::open(&dest)?;
        let outcome = check_at(&dest, true, |url, size| {
            if url == LATEST {
                return Ok(release(NEXT).to_string().into_bytes());
            }
            assert!(url.ends_with(&format!("/releases/download/v99.10.0/{}", asset_name()?)));
            assert_eq!(size as usize, NEXT.len());
            Ok(NEXT.to_vec())
        })?;
        assert_eq!(outcome, Outcome::Installed(Version::new(99, 10, 0)));
        assert_eq!(io::read_to_string(&mut prior)?, "original");
        assert_eq!(fs::read(&dest)?, NEXT);
        let receipt = fs::read_to_string(dir.path().join(".diurnal-release"))?;
        assert!(receipt.contains(&format!("diurnal 99.10.0 {:x}", Sha256::digest(NEXT))));
        assert_eq!(
            check_at(&dest, true, |_, _| panic!("already updated"))?,
            outcome
        );
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn invalid_releases_and_download_failures_keep_the_working_copy() -> Result<()> {
        let _probe = PROBES.lock().unwrap();
        let dir = installation()?;
        let dest = dir.path().join("diurnal");
        for (field, value) in [
            ("draft", json!(true)),
            ("prerelease", json!(true)),
            ("tag_name", json!("v99.10.0-beta.1")),
            ("tag_name", json!("v99.10.0/path")),
            ("assets", json!([])),
            ("assets", json!([{"name":asset_name()?, "size":10}])),
            (
                "assets",
                json!([{"name":asset_name()?, "size":MAX_BINARY + 1}]),
            ),
        ] {
            let mut latest = release(NEXT);
            latest[field] = value;
            assert!(
                check_at(&dest, true, |url, _| {
                    assert_eq!(url, LATEST);
                    Ok(latest.to_string().into_bytes())
                })
                .is_err()
            );
        }
        let mut old = release(NEXT);
        old["tag_name"] = json!("v0.0.1");
        assert_eq!(
            check_at(&dest, true, |url, _| {
                assert_eq!(url, LATEST);
                Ok(old.to_string().into_bytes())
            })?,
            Outcome::Current
        );

        let wrong = b"#!/bin/sh\necho 'diurnal 0.1.0'\n";
        for (expected, downloaded) in [
            (NEXT, None),
            (NEXT, Some(vec![0; NEXT.len()])),
            (NEXT, Some(NEXT[..4].to_vec())),
            (wrong.as_slice(), Some(wrong.to_vec())),
        ] {
            assert!(
                check_at(&dest, true, |url, _| {
                    if url == LATEST {
                        return Ok(release(expected).to_string().into_bytes());
                    }
                    downloaded.clone().context("download failed")
                })
                .is_err()
            );
            assert_eq!(fs::read(&dest)?, b"original");
            assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        }
        Ok(())
    }

    #[test]
    fn a_local_edit_or_removed_receipt_cancels_a_download() -> Result<()> {
        let _probe = PROBES.lock().unwrap();
        for remove_receipt in [false, true] {
            let dir = installation()?;
            let dest = dir.path().join("diurnal");
            let receipt = dir.path().join(".diurnal-release");
            let result = check_at(&dest, true, |url, _| {
                if url == LATEST {
                    return Ok(release(NEXT).to_string().into_bytes());
                }
                if remove_receipt {
                    fs::remove_file(&receipt)?;
                } else {
                    fs::write(&dest, "local build")?;
                }
                Ok(NEXT.to_vec())
            });
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("installation changed")
            );
            assert_eq!(receipt.exists(), !remove_receipt);
            assert_eq!(
                fs::read_to_string(dest)?,
                if remove_receipt {
                    "original"
                } else {
                    "local build"
                }
            );
        }
        Ok(())
    }

    #[test]
    fn updates_respect_ownership_receipts_and_other_writers() -> Result<()> {
        let _probe = PROBES.lock().unwrap();
        let dir = installation()?;
        let dest = dir.path().join("diurnal");
        let receipt = dir.path().join(".diurnal-release");
        let never = |_: &str, _: u64| panic!("unexpected network access");
        let lock = File::open(&dest)?;
        lock.try_lock()?;
        assert!(check_at(&dest, true, never).is_err());
        lock.unlock()?;
        let result = check_at(&dest, true, |url, _| {
            if url == LATEST {
                return Ok(release(NEXT).to_string().into_bytes());
            }
            let other = dir.path().join("other");
            fs::write(&other, "local build")?;
            fs::rename(other, &dest)?;
            Ok(NEXT.to_vec())
        });
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("installation changed")
        );
        assert_eq!(fs::read(&dest)?, b"local build");
        assert_eq!(check_at(&dest, true, never)?, Outcome::Unmanaged);
        fs::remove_file(&receipt)?;
        assert_eq!(check_at(&dest, true, never)?, Outcome::Unmanaged);
        symlink(&dest, receipt)?;
        assert_eq!(check_at(&dest, true, never)?, Outcome::Unmanaged);
        Ok(())
    }
}
