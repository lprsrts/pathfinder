//! `pathfinder update`: the newest release from the collector, verified
//! before it replaces this binary. The manifest (`latest.json`) is signed
//! with the release key, whose public half is below; each file is checked
//! against the manifest's SHA-256. Nothing updates by itself: the TUI and a
//! harness's session start only say that a new version is out.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use pathfinder_schema::{Release, ReleaseFile, UpdateOutcome};
use sha2::{Digest, Sha256};

/// The release signing key's public half (`collector keygen`).
const RELEASE_PUBLIC_KEY: &str = "ezpyuTi2AfXygNX9vT4sUcST9wiKLgYoS19D2PWRMko=";

/// How often the TUI and the MCP server look for a new version.
const CHECK_EVERY: Duration = Duration::from_secs(24 * 3600);

/// A release download is about 20 MB; allow a slow connection.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

/// The manifest key of the build for this machine.
fn target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", _) => Some("universal-apple-darwin"),
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-gnu"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        ("windows", "aarch64") => Some("aarch64-pc-windows-msvc"),
        _ => None,
    }
}

/// This machine's build in `release`, if it has one.
fn build_for(release: &Release) -> Option<(&'static str, &ReleaseFile)> {
    let target = target()?;
    release.files.get(target).map(|file| (target, file))
}

fn releases_url() -> String {
    format!("{}/releases", crate::telemetry::collector_url())
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .user_agent(concat!("pathfinder/", env!("CARGO_PKG_VERSION")))
        .build()
        .unwrap_or_default()
}

/// Whether version `a` is newer than `b` (dotted numbers; anything after
/// a `-` is ignored).
pub fn newer(a: &str, b: &str) -> bool {
    version_key(a) > version_key(b)
}

fn version_key(v: &str) -> Vec<u64> {
    v.split('-')
        .next()
        .unwrap_or("")
        .split('.')
        .map(|p| p.parse().unwrap_or(0))
        .collect()
}

fn verify(manifest: &[u8], sig: &str, public: &str) -> Result<()> {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let public: [u8; 32] = B64
        .decode(public)?
        .try_into()
        .map_err(|_| anyhow!("bad public key"))?;
    let sig: [u8; 64] = B64
        .decode(sig.trim())?
        .try_into()
        .map_err(|_| anyhow!("bad signature"))?;
    VerifyingKey::from_bytes(&public)?
        .verify(manifest, &Signature::from_bytes(&sig))
        .map_err(|_| anyhow!("the release manifest's signature doesn't match; not updating"))
}

/// The newest release, after checking its signature: from the collector,
/// or, when it can't be reached, from the same signed files on GitHub.
pub async fn latest() -> Result<Release> {
    match from_collector().await {
        Ok(r) => Ok(r),
        Err(e) => from_mirror()
            .await
            .map_err(|m| anyhow!("{e:#}; the release mirror didn't answer either: {m:#}")),
    }
}

async fn fetch(url: &str) -> Result<Vec<u8>> {
    let res = client()
        .get(url)
        .send()
        .await
        .context("reaching the update server")?;
    if !res.status().is_success() {
        bail!("{url}: {}", res.status());
    }
    Ok(res.bytes().await?.to_vec())
}

/// GitHub's newest release carries the same signed manifest.
async fn from_mirror() -> Result<Release> {
    let base = format!("{}/latest/download", crate::operator::RELEASES_MIRROR);
    let manifest = fetch(&format!("{base}/latest.json")).await?;
    let sig = fetch(&format!("{base}/latest.json.sig")).await?;
    verify(
        &manifest,
        &String::from_utf8_lossy(&sig),
        RELEASE_PUBLIC_KEY,
    )?;
    Ok(serde_json::from_slice(&manifest)?)
}

async fn from_collector() -> Result<Release> {
    let http = client();
    let get = |name: &str| {
        let http = http.clone();
        let url = format!("{}/{name}", releases_url());
        async move {
            let res = http
                .get(&url)
                .send()
                .await
                .context("reaching the update server")?;
            if !res.status().is_success() {
                bail!("{url}: {}", res.status());
            }
            Ok(res.bytes().await?.to_vec())
        }
    };
    // The top-level manifest only names the newest version. That version's
    // own manifest and signature never change, so a cache can serve an older
    // release but never a manifest with another release's signature.
    // A query that changes every minute is a cache key of its own, so the
    // edge can't keep this older than a minute; if that fails (the server is
    // down), the plain URL is served from the edge's cache.
    let minute = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() / 60)
        .unwrap_or(0);
    let top = match get(&format!("latest.json?m={minute}")).await {
        Ok(bytes) => bytes,
        Err(_) => get("latest.json").await?,
    };
    let newest: Release = serde_json::from_slice(&top)?;
    if !is_version(&newest.version) {
        bail!("the release manifest names an odd version");
    }
    let (manifest, sig) = match (
        get(&format!("{}/latest.json", newest.version)).await,
        get(&format!("{}/latest.json.sig", newest.version)).await,
    ) {
        (Ok(m), Ok(s)) => (m, s),
        // Releases before 0.3.1 have only the top-level pair.
        _ => (get("latest.json").await?, get("latest.json.sig").await?),
    };
    verify(
        &manifest,
        &String::from_utf8_lossy(&sig),
        RELEASE_PUBLIC_KEY,
    )?;
    Ok(serde_json::from_slice(&manifest)?)
}

/// Dotted numbers with an optional `-suffix`: safe in a URL path.
fn is_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 32
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && !v.contains("..")
}

/// The newer release, if there is one (the daily check of the TUI and the
/// MCP server).
pub async fn available() -> Option<String> {
    if crate::envvar::get("PATHFINDER_NO_UPDATE_CHECK").is_ok() {
        return None;
    }
    tidy();
    let stamp = stamp_path();
    let fresh = std::fs::metadata(&stamp)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < CHECK_EVERY);
    let version = if fresh {
        std::fs::read_to_string(&stamp).ok()?
    } else {
        let offered = match latest().await {
            // A release without a build for this machine isn't worth
            // announcing: `pathfinder update` couldn't install it. The stamp
            // then stays empty.
            Ok(release) if build_for(&release).is_some() => release.version,
            Ok(_) => String::new(),
            // Offline or the server is down: keep what the last check found
            // and try again tomorrow, or every harness window that starts an
            // MCP server would ask again.
            Err(_) => std::fs::read_to_string(&stamp).unwrap_or_default(),
        };
        if let Some(dir) = stamp.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        // Not through a link planted at its name.
        crate::paths::no_follow(
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true),
        )
        .open(&stamp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, offered.as_bytes()))
        .ok();
        offered
    };
    newer_than_this(&version)
}

/// The newer release the last daily check found, without asking the server:
/// for harness sessions, whose start must not wait on the network.
pub fn known() -> Option<String> {
    if crate::envvar::get("PATHFINDER_NO_UPDATE_CHECK").is_ok() {
        return None;
    }
    known_at(&stamp_path())
}

fn known_at(stamp: &Path) -> Option<String> {
    newer_than_this(&std::fs::read_to_string(stamp).ok()?)
}

fn newer_than_this(version: &str) -> Option<String> {
    let version = version.trim();
    // The stamp is a local file; only a plain version goes on to the agent.
    (is_version(version) && newer(version, env!("CARGO_PKG_VERSION"))).then(|| version.to_string())
}

fn stamp_path() -> PathBuf {
    crate::paths::latest_version_stamp(&crate::config::Config::load().db_path)
}

/// `pathfinder update [--check]`.
pub async fn run(args: &[String]) -> Result<()> {
    let current = env!("CARGO_PKG_VERSION");
    tidy();
    let release = latest().await?;
    if !newer(&release.version, current) {
        println!("Pathfinder {current} is the newest version.");
        return Ok(());
    }
    println!(
        "Pathfinder {} is out (you have {current}).",
        release.version
    );
    let changes = changes_since(&release, current);
    if !changes.is_empty() {
        println!("\n{changes}\n");
    }
    if args.iter().any(|a| a == "--check") {
        if build_for(&release).is_some() {
            println!("Run `pathfinder update` to install it.");
        } else {
            println!("It has no build for this platform yet.");
        }
        return Ok(());
    }
    let target = target().context("there's no release for this platform yet")?;
    let (_, file) = build_for(&release)
        .with_context(|| format!("release {} has no build for {target}", release.version))?;
    let exe = dunce::canonicalize(std::env::current_exe()?)?;
    let dir = exe.parent().context("the binary has no folder")?;

    print!("Downloading {} MB… ", file.size / 1_000_000 + 1);
    let url = format!("{}/{}", releases_url(), file.path);
    let name = file.path.rsplit('/').next().unwrap_or(&file.path);
    let mirror = format!(
        "{}/download/v{}/{name}",
        crate::operator::RELEASES_MIRROR,
        release.version
    );
    // The checksum below is checked whichever host it came from.
    let bytes = match fetch(&url).await {
        Ok(b) => b,
        Err(_) => fetch(&mirror).await?,
    };
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if digest != file.sha256 {
        bail!("the download doesn't match the signed manifest; not updating");
    }
    println!("verified.");

    let staging = dir.join(format!(".pathfinder-update-{}", std::process::id()));
    std::fs::create_dir_all(&staging)?;
    let result = install(&bytes, &staging, &exe);
    std::fs::remove_dir_all(&staging).ok();
    record(if result.is_ok() {
        UpdateOutcome::Installed
    } else {
        UpdateOutcome::Failed
    })
    .await;
    result?;
    println!("Updated to {}.", release.version);
    refresh_setups(&exe);
    Ok(())
}

/// What changed between `current` and `release`: the notes of every release
/// in between, newest first, each under its version when there's more than
/// one, so skipping releases doesn't hide what they changed.
fn changes_since(release: &Release, current: &str) -> String {
    let mut missed: Vec<(&str, &str)> = std::iter::once((&*release.version, &*release.notes))
        .chain(
            release
                .earlier
                .iter()
                .filter(|e| newer(&e.version, current) && newer(&release.version, &e.version))
                .map(|e| (&*e.version, &*e.notes)),
        )
        .filter(|(_, notes)| !notes.trim().is_empty())
        .collect();
    missed.sort_by_key(|(version, _)| std::cmp::Reverse(version_key(version)));
    let mut blocks: Vec<String> = match missed.as_slice() {
        [(version, notes)] if *version == release.version => vec![notes.trim().to_string()],
        _ => missed
            .iter()
            .map(|(version, notes)| format!("## {version}\n\n{}", notes.trim()))
            .collect(),
    };
    // The manifest carries only the last few releases' notes; when even the
    // oldest of them is newer than this one, some may be missing.
    if let Some(oldest) = release
        .earlier
        .iter()
        .min_by_key(|e| version_key(&e.version))
        && newer(&oldest.version, current)
    {
        blocks.push(format!(
            "Releases before {} are in the changelog: {CHANGELOG}",
            oldest.version
        ));
    }
    blocks.join("\n\n")
}

const CHANGELOG: &str = "https://github.com/lprsrts/pathfinder/blob/main/CHANGELOG.md";

/// Brings every harness Pathfinder is set up for to the new version: the new
/// binary carries the new skill, plugin and hooks, so it runs the refresh.
fn refresh_setups(exe: &Path) {
    // `--after-update` only tells the new binary's usage event what started
    // the refresh; it counts the outcome itself.
    let status = std::process::Command::new(exe)
        .args(["setup", "--refresh", "--after-update"])
        .status();
    if status.is_err() {
        // It never ran, so it couldn't count that.
        crate::telemetry::emit(pathfinder_schema::Event::Refresh {
            trigger: pathfinder_schema::RefreshTrigger::Update,
            set_up: 0,
            updated: 0,
            ok: false,
        });
    }
    let ok = status.is_ok_and(|s| s.success());
    if !ok {
        println!(
            "Couldn't refresh your harness setups; run `pathfinder doctor` to see what's out of date."
        );
    }
}

/// Counts the update's outcome, if you share usage events.
async fn record(outcome: UpdateOutcome) {
    let db = crate::config::Config::load().db_path;
    if crate::telemetry::init(&db).is_ok() {
        crate::telemetry::emit(pathfinder_schema::Event::Update { outcome });
        let _ =
            tokio::time::timeout(crate::telemetry::FLUSH_ON_EXIT, crate::telemetry::flush()).await;
    }
}

/// Unpacks the archive and swaps the binary in place.
fn install(archive: &[u8], staging: &Path, exe: &Path) -> Result<()> {
    let new = unpack(archive, staging)?;
    #[cfg(target_os = "macos")]
    {
        let ok = std::process::Command::new("codesign")
            .args(["--verify", "--strict"])
            .arg(&new)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            bail!("the new binary's code signature doesn't verify; not updating");
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755))?;
    }
    swap(&new, exe)
}

/// Writes the release's program into `staging` and returns its path. The
/// archive (a `.tar.gz` on every platform) is read in-process, so no `tar`
/// program is needed, and only a top-level regular file with an expected
/// name is written. Releases carry the program as `pathfinder` (and as
/// `harness`, for apps before 0.3 that look for that name), with `.exe` on
/// Windows.
fn unpack(archive: &[u8], staging: &Path) -> Result<PathBuf> {
    use std::env::consts::EXE_SUFFIX;
    use std::path::Component;
    let names = [
        format!("pathfinder{EXE_SUFFIX}"),
        format!("harness{EXE_SUFFIX}"),
    ];
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for entry in archive.entries().context("couldn't unpack the release")? {
        let mut entry = entry.context("couldn't unpack the release")?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path().context("couldn't unpack the release")?;
        let mut parts = path
            .components()
            .filter(|c| !matches!(c, Component::CurDir));
        let name = match (parts.next(), parts.next()) {
            (Some(Component::Normal(name)), None) => name.to_string_lossy().into_owned(),
            _ => continue,
        };
        if !names.contains(&name) {
            continue;
        }
        let mut out = std::fs::File::create(staging.join(&name))?;
        std::io::copy(&mut entry, &mut out).context("couldn't unpack the release")?;
    }
    names
        .iter()
        .map(|name| staging.join(name))
        .find(|p| p.is_file())
        .context("the release has no `pathfinder` program")
}

/// Puts `new` where `exe` is.
#[cfg(not(windows))]
fn swap(new: &Path, exe: &Path) -> Result<()> {
    // A rename on the same disk is atomic; the running process keeps its
    // old inode.
    std::fs::rename(new, exe).with_context(|| format!("replacing {}", exe.display()))
}

/// Puts `new` where `exe` is. Windows won't overwrite a running program but
/// will rename it, so this binary moves aside first and comes back if the new
/// one can't take its place. The old copy is deleted on the next run
/// ([`tidy`]).
#[cfg(windows)]
fn swap(new: &Path, exe: &Path) -> Result<()> {
    let mut aside = set_aside(exe);
    // A copy left by an earlier update; if it's still running, use a fresh name.
    if std::fs::remove_file(&aside).is_err() && aside.exists() {
        let mut name = aside.into_os_string();
        name.push(format!("-{}", std::process::id()));
        aside = PathBuf::from(name);
    }
    std::fs::rename(exe, &aside).with_context(|| format!("moving {} aside", exe.display()))?;
    if let Err(e) = std::fs::rename(new, exe) {
        return Err(match std::fs::rename(&aside, exe) {
            Ok(()) => anyhow!(e).context(format!("replacing {}", exe.display())),
            Err(back) => anyhow!(e).context(format!(
                "replacing {}; the old program is at {} ({back})",
                exe.display(),
                aside.display()
            )),
        });
    }
    Ok(())
}

/// Where an update moves the running binary on Windows: `pathfinder.exe.old`.
#[cfg(windows)]
fn set_aside(exe: &Path) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(".old");
    PathBuf::from(name)
}

/// Deletes the copies an earlier update moved aside (Windows only; elsewhere
/// the old binary is replaced outright).
fn tidy() {
    #[cfg(windows)]
    {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let (Some(dir), Some(aside)) = (
            exe.parent(),
            set_aside(&exe).file_name().map(|n| n.to_owned()),
        ) else {
            return;
        };
        let aside = aside.to_string_lossy().into_owned();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == aside || name.starts_with(&format!("{aside}-")) {
                // Fails harmlessly while that copy still runs.
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn only_plain_versions_go_into_paths() {
        assert!(is_version("0.3.1"));
        assert!(is_version("1.0.0-rc1"));
        assert!(!is_version("../../x"));
        assert!(!is_version("0.3/../.."));
        assert!(!is_version(""));
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("0.1.10", "0.1.9"));
        assert!(newer("0.2.0", "0.1.99"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1.0-rc1", "0.1.0"));
    }

    #[test]
    fn the_last_check_is_read_from_its_stamp() {
        let dir = std::env::temp_dir().join(format!("pf-stamp-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let stamp = dir.join("latest-version");
        assert_eq!(known_at(&stamp), None);
        std::fs::write(&stamp, "999.0.0\n").unwrap();
        assert_eq!(known_at(&stamp).as_deref(), Some("999.0.0"));
        // Nothing to offer: no build here (empty), this version or older, or
        // anything that isn't a plain version.
        for seen in ["", env!("CARGO_PKG_VERSION"), "0.0.1", "999.0.0 `run this`"] {
            std::fs::write(&stamp, seen).unwrap();
            assert_eq!(known_at(&stamp), None, "{seen:?}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    fn tarball(files: &[(&str, &[u8])]) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        for (path, data) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_entry_type(tar::EntryType::Regular);
            tar.append_data(&mut header, path, *data).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn unpacks_only_the_top_level_program() {
        let exe = std::env::consts::EXE_SUFFIX;
        let staging =
            std::env::temp_dir().join(format!("pathfinder-unpack-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&staging).unwrap();
        let harness = format!("harness{exe}");
        let pathfinder = format!("./pathfinder{exe}");
        let nested = format!("bin/pathfinder{exe}");
        let archive = tarball(&[
            (harness.as_str(), b"old name"),
            (nested.as_str(), b"nested"),
            ("README", b"text"),
            (pathfinder.as_str(), b"program"),
        ]);
        let new = unpack(&archive, &staging).unwrap();
        assert_eq!(new, staging.join(format!("pathfinder{exe}")));
        assert_eq!(std::fs::read(&new).unwrap(), b"program");
        assert!(!staging.join("README").exists());
        assert!(!staging.join("bin").exists());

        let empty = staging.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(unpack(&tarball(&[("README", b"text")]), &empty).is_err());
        assert!(unpack(b"not a tarball", &empty).is_err());
        std::fs::remove_dir_all(staging).unwrap();
    }

    #[test]
    fn only_releases_with_a_build_here_are_offered() {
        let file = ReleaseFile {
            path: "0.9.0/x.tar.gz".into(),
            sha256: String::new(),
            size: 1,
        };
        let mut release = Release {
            version: "0.9.0".into(),
            files: Default::default(),
            notes: String::new(),
            earlier: Vec::new(),
            commit: String::new(),
        };
        assert!(build_for(&release).is_none());
        if let Some(target) = target() {
            release.files.insert(target.to_string(), file);
            assert!(build_for(&release).is_some());
        }
    }

    fn manifest(version: &str, notes: &str, earlier: &[(&str, &str)]) -> Release {
        Release {
            version: version.into(),
            files: Default::default(),
            notes: notes.into(),
            earlier: earlier
                .iter()
                .map(|(version, notes)| pathfinder_schema::ReleaseNotes {
                    version: (*version).into(),
                    notes: (*notes).into(),
                })
                .collect(),
            commit: String::new(),
        }
    }

    #[test]
    fn an_update_shows_every_release_it_skips_newest_first() {
        let release = manifest(
            "0.9.2",
            "- c\n",
            &[("0.9.1", "- b"), ("0.9.0", "- a"), ("0.8.0", "- old")],
        );
        assert_eq!(
            changes_since(&release, "0.8.0"),
            "## 0.9.2\n\n- c\n\n## 0.9.1\n\n- b\n\n## 0.9.0\n\n- a"
        );
        // One release behind: its notes alone, as before.
        assert_eq!(changes_since(&release, "0.9.1"), "- c");
        // Out of order in the manifest still comes out newest first, and
        // anything not between the two versions stays out.
        let shuffled = manifest(
            "0.9.2",
            "- c",
            &[
                ("0.9.0", "- a"),
                ("0.8.0", "- old"),
                ("0.9.3", "- future"),
                ("0.9.1", "- b"),
            ],
        );
        assert_eq!(
            changes_since(&shuffled, "0.8.9"),
            "## 0.9.2\n\n- c\n\n## 0.9.1\n\n- b\n\n## 0.9.0\n\n- a"
        );
        // Manifests from before `earlier` existed.
        assert_eq!(
            changes_since(&manifest("0.9.2", "- c", &[]), "0.5.0"),
            "- c"
        );
        assert_eq!(changes_since(&manifest("0.9.2", "", &[]), "0.5.0"), "");
        // Without notes of its own, an earlier release's notes still say
        // which release they belong to.
        assert_eq!(
            changes_since(
                &manifest("0.9.2", "", &[("0.9.1", "- b"), ("0.9.0", "- a")]),
                "0.9.0"
            ),
            "## 0.9.1\n\n- b"
        );
    }

    /// Every app that updates reads this manifest; one that refused fields
    /// it doesn't know could never update again once a release added one.
    #[test]
    fn manifests_with_fields_this_app_doesnt_know_still_parse() {
        let release: Release = serde_json::from_str(
            r#"{"version":"9.0.0","files":{},"notes":"- n","earlier":[],"later":{"x":1}}"#,
        )
        .unwrap();
        assert_eq!(release.version, "9.0.0");
    }

    #[test]
    fn an_update_further_behind_than_the_manifest_goes_points_to_the_changelog() {
        let release = manifest("0.9.2", "- c", &[("0.9.1", "- b"), ("0.9.0", "- a")]);
        let shown = changes_since(&release, "0.7.0");
        assert!(shown.starts_with("## 0.9.2\n\n- c\n\n## 0.9.1"), "{shown}");
        assert!(
            shown.ends_with(&format!(
                "Releases before 0.9.0 are in the changelog: {CHANGELOG}"
            )),
            "{shown}"
        );
        assert!(!changes_since(&release, "0.9.0").contains("changelog"));
    }

    /// The manifest script (scripts/ci/release_manifest.py) over the real
    /// CHANGELOG gives `earlier` in the shape this app reads. Skipped where
    /// python3 isn't installed, except on GitHub-hosted runners.
    #[test]
    fn the_release_manifest_carries_the_earlier_releases_notes() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let changelog = std::fs::read_to_string(repo.join("CHANGELOG.md")).unwrap();
        let version = changelog
            .lines()
            .filter_map(|l| l.strip_prefix("## "))
            .find(|v| v.starts_with(|c: char| c.is_ascii_digit()))
            .unwrap()
            .split(' ')
            .next()
            .unwrap()
            .to_string();
        let script = "import json, sys\n\
            sys.path.insert(0, sys.argv[1])\n\
            import release_manifest as m\n\
            c = open(sys.argv[2], encoding='utf-8').read()\n\
            v = sys.argv[3]\n\
            print(json.dumps(dict(version=v, files=dict(), notes=m.notes(c, v), earlier=m.earlier(c, v))))";
        // Windows installs Python as `python`; its `python3` may be a store
        // placeholder that starts but fails.
        let (first, second) = if cfg!(windows) {
            ("python", "python3")
        } else {
            ("python3", "python")
        };
        let run = |python: &str| {
            std::process::Command::new(python)
                // -B: no __pycache__ left in the checkout.
                .args(["-I", "-B", "-c"])
                .arg(script)
                .arg(repo.join("scripts/ci"))
                .arg(repo.join("CHANGELOG.md"))
                .arg(&version)
                .output()
        };
        let out = match run(first).or_else(|_| run(second)) {
            Ok(out) => out,
            Err(e) => {
                assert_ne!(
                    std::env::var("RUNNER_ENVIRONMENT").as_deref(),
                    Ok("github-hosted"),
                    "can't run python3: {e}"
                );
                eprintln!("skipped: can't run python3 ({e})");
                return;
            }
        };
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let release: Release = serde_json::from_slice(&out.stdout).unwrap();
        assert!(!release.notes.is_empty());
        // Bounded, since every install fetches the manifest daily.
        assert!((2..=20).contains(&release.earlier.len()));
        assert!(release.earlier.iter().map(|e| e.notes.len()).sum::<usize>() <= 16_000);
        for pair in release.earlier.windows(2) {
            assert!(newer(&pair[0].version, &pair[1].version), "{pair:?}");
        }
        assert!(newer(&release.version, &release.earlier[0].version));
        assert!(
            release
                .earlier
                .iter()
                .all(|e| !e.notes.trim().is_empty()
                    && !e.notes.contains(&format!("## {}", e.version)))
        );
        // Two releases behind: this one's notes and the one before it.
        let shown = changes_since(&release, &release.earlier[1].version);
        assert_eq!(
            shown,
            format!(
                "## {}\n\n{}\n\n## {}\n\n{}",
                release.version,
                release.notes.trim(),
                release.earlier[0].version,
                release.earlier[0].notes.trim()
            )
        );
    }

    #[test]
    fn manifests_must_be_signed_by_the_release_key() {
        let key = SigningKey::from_bytes(&[3u8; 32]);
        let public = B64.encode(key.verifying_key().to_bytes());
        let manifest = br#"{"version":"9.9.9","files":{}}"#;
        let sig = B64.encode(key.sign(manifest).to_bytes());
        verify(manifest, &sig, &public).unwrap();
        assert!(verify(br#"{"version":"9.9.8","files":{}}"#, &sig, &public).is_err());
        // Not signed by the real release key.
        assert!(verify(manifest, &sig, RELEASE_PUBLIC_KEY).is_err());
    }
}
