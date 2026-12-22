//! Scoped, promptless chezmoi runs that never discard a hand edit.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::config::{env_home_dir, ConfigError};
use crate::process::{run_limited, LimitedOutput};

/// Longest any single chezmoi call may run before it is killed.
const CHEZMOI_TIME_LIMIT: Duration = Duration::from_secs(10);

/// Install locations tried after `PATH`, because an app started at login has a bare `PATH`.
const SYSTEM_BIN_DIRS: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];
const HOME_BIN_DIRS: [&str; 2] = [".local/bin", ".nix-profile/bin"];

/// Find the `chezmoi` executable on `PATH`, then in the usual install locations.
pub fn find_chezmoi() -> Option<PathBuf> {
    find_chezmoi_in(
        std::env::var_os("PATH").as_deref(),
        &SYSTEM_BIN_DIRS.map(PathBuf::from),
        env_home_dir().as_deref(),
    )
}

fn find_chezmoi_in(
    path: Option<&OsStr>,
    system_dirs: &[PathBuf],
    home: Option<&Path>,
) -> Option<PathBuf> {
    let on_path = path.into_iter().flat_map(std::env::split_paths);
    let in_home = home
        .into_iter()
        .flat_map(|home| HOME_BIN_DIRS.map(|dir| home.join(dir)));
    on_path
        .chain(system_dirs.iter().cloned())
        .chain(in_home)
        .map(|dir| dir.join("chezmoi"))
        .find(|candidate| is_executable(candidate))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// A resolved chezmoi executable, used on one deployed file at a time.
#[derive(Debug, Clone)]
pub(crate) struct Chezmoi {
    bin: PathBuf,
}

impl Chezmoi {
    pub fn locate(target: &Path) -> Result<Self, ConfigError> {
        find_chezmoi()
            .map(|bin| Self { bin })
            .ok_or_else(|| ConfigError::ChezmoiMissing {
                target: target.to_path_buf(),
            })
    }

    /// Refuse when `target` holds text chezmoi did not write.
    ///
    /// Call this only when `target` and `source` differ. The first column of
    /// `chezmoi status` compares the file with chezmoi's own record of its last write, so
    /// a blank there means only the source moved on. It is also blank when chezmoi has no
    /// record at all, and then nothing proves the file is not somebody's own work.
    pub fn ensure_not_hand_edited(&self, target: &Path, source: &Path) -> Result<(), ConfigError> {
        let edited = || ConfigError::ChezmoiTargetEdited {
            target: target.to_path_buf(),
            source_path: source.to_path_buf(),
        };
        let status = self.run(target, |command| {
            command.arg("status").arg(target);
        })?;
        let mut lines = status.stdout.lines().filter(|line| !line.is_empty());
        let Some(first) = lines.next() else {
            return Err(ConfigError::ChezmoiApplyFailed {
                target: target.to_path_buf(),
                detail: format!(
                    "chezmoi sees nothing to apply, but it differs from {}",
                    source.display()
                ),
            });
        };
        if std::iter::once(first)
            .chain(lines)
            .any(|line| !line.starts_with(' '))
        {
            return Err(edited());
        }

        let record = self.run(target, |command| {
            let mut key = std::ffi::OsString::from("--key=");
            key.push(target);
            command.args(["state", "get", "--bucket=entryState"]);
            command.arg(key);
        })?;
        if record.stdout.trim().is_empty() {
            return Err(edited());
        }
        Ok(())
    }

    /// Write the source state of `target` to disk without asking.
    ///
    /// `--force` overwrites hand edits, so check [`Self::ensure_not_hand_edited`] first.
    pub fn force_apply(&self, target: &Path) -> Result<(), ConfigError> {
        self.run(target, |command| {
            command.args(["apply", "--force"]).arg(target);
        })?;
        Ok(())
    }

    fn run(
        &self,
        target: &Path,
        configure: impl FnOnce(&mut Command),
    ) -> Result<LimitedOutput, ConfigError> {
        let failed = |detail: String| ConfigError::ChezmoiApplyFailed {
            target: target.to_path_buf(),
            detail,
        };
        let mut command = Command::new(&self.bin);
        configure(&mut command);
        let output = run_limited(&mut command, CHEZMOI_TIME_LIMIT)
            .map_err(|error| failed(error.to_string()))?;
        if output.status.success() {
            Ok(output)
        } else {
            Err(failed(output.failure_detail()))
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn install(dir: &Path, mode: u32) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let bin = dir.join("chezmoi");
        fs::write(&bin, "").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(mode)).unwrap();
        bin
    }

    #[test]
    fn chezmoi_is_found_on_path_then_system_dirs_then_home() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let system = [temp.path().join("brew"), temp.path().join("local")];
        let path_dir = temp.path().join("path");
        let path = path_dir.as_os_str();
        let find = || find_chezmoi_in(Some(path), &system, Some(&home));

        assert_eq!(find(), None);
        let nix = install(&home.join(".nix-profile/bin"), 0o755);
        assert_eq!(find(), Some(nix));
        let home_local = install(&home.join(".local/bin"), 0o755);
        assert_eq!(find(), Some(home_local));
        let local = install(&system[1], 0o755);
        assert_eq!(find(), Some(local));
        let brew = install(&system[0], 0o755);
        assert_eq!(find(), Some(brew.clone()));
        install(&path_dir, 0o644);
        assert_eq!(find(), Some(brew), "a file that cannot run is skipped");
        let on_path = install(&path_dir, 0o755);
        assert_eq!(find(), Some(on_path));
    }
}
