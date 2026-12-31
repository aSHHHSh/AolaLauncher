//! Optional retention for launcher-generated files from completed runs only.
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime};

const DONE: &str = ".xingqi-finished-v1";
const FILES: [&str; 3] = ["stages.log", "ruffle.log", "start.swf"];

pub fn finish() {
    let Some(days) = std::env::var("AOLA_RUN_RETENTION_DAYS")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&n| n > 0)
    else {
        return;
    };
    let (Some(local), Some(stage)) = (
        std::env::var_os("LOCALAPPDATA"),
        std::env::var_os("AOLA_LOGIN_STAGE_LOG"),
    ) else {
        return;
    };
    let app = Path::new(&local).join("AolaLauncherDev");
    let runs = app.join("Runs");
    let Some(current) = Path::new(&stage).parent() else { return };
    if current.parent() != Some(&runs) || !run_name(current) || !plain(&app, true)
        || !plain(&runs, true) || !plain(current, true)
    {
        return;
    }
    // Never mark a run until its player has exited the event loop successfully.
    if fs::File::create_new(current.join(DONE)).is_err() {
        return;
    }
    let age = Duration::from_secs(u64::from(days) * 86_400);
    if let Ok(entries) = fs::read_dir(&runs) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path != current {
                let _ = prune(&path, SystemTime::now(), age);
            }
        }
    }
}

fn run_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else { return false };
    let name = name.strip_prefix("offline-").unwrap_or(name);
    let Some((epoch, pid)) = name.split_once('-') else { return false };
    epoch.len() == 13 && epoch.bytes().all(|b| b.is_ascii_digit()) && pid.parse::<u32>().is_ok()
}

fn plain(path: &Path, directory: bool) -> bool {
    let Ok(meta) = path.symlink_metadata() else { return false };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false; // Includes junctions and other reparse points.
        }
    }
    if directory { meta.is_dir() } else { meta.is_file() }
}

fn prune(run: &Path, now: SystemTime, age: Duration) -> io::Result<()> {
    let marker = run.join(DONE);
    if !run_name(run) || !plain(run, true) || !plain(&marker, false) {
        return Ok(());
    }
    let meta = marker.symlink_metadata()?;
    if meta.len() != 0 || now.duration_since(meta.modified()?).unwrap_or_default() < age {
        return Ok(());
    }
    // Reject the whole directory if a profile, replay, user file or link is present.
    let mut files = Vec::new();
    for entry in fs::read_dir(run)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == DONE {
            continue;
        }
        if !name.to_str().is_some_and(|s| FILES.contains(&s)) || !plain(&entry.path(), false) {
            return Ok(());
        }
        files.push(entry.path());
    }
    for path in files {
        fs::remove_file(path)?;
    }
    fs::remove_file(marker)?;
    fs::remove_dir(run)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_only_completed_old_runs_with_known_files() -> io::Result<()> {
        let temp = std::env::temp_dir().join(format!("xingqi-retention-{}", std::process::id()));
        fs::create_dir(&temp)?;
        let run = temp.join("offline-1700000000000-42");
        fs::create_dir(&run)?;
        let log = run.join("ruffle.log");
        fs::write(&log, b"test")?;
        let age = Duration::from_secs(86400);
        let future = SystemTime::now() + age * 2;
        prune(&run, future, age)?;
        assert!(log.is_file());
        fs::File::create_new(run.join(DONE))?;
        prune(&run, SystemTime::now(), age)?;
        assert!(log.is_file());
        let replay = run.join("replay.json");
        fs::write(&replay, b"[]")?;
        prune(&run, future, age)?;
        assert!(log.is_file() && replay.is_file());
        fs::remove_file(replay)?;
        let profile = run.join("WebProfile");
        fs::create_dir(&profile)?;
        prune(&run, future, age)?;
        assert!(profile.is_dir() && log.is_file());
        fs::remove_dir(profile)?;
        prune(&run, future, age)?;
        assert!(!run.exists());
        fs::remove_dir(temp)
    }
}
