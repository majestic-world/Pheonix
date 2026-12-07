//! The two PowerShell families on Windows. The preference names a family, never a build,
//! and the executable is looked up at each launch, so updating 7.5 to 7.6 changes nothing.
use crate::chat::process::command_output;
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
    thread,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Family {
    /// PowerShell 7 and later (`pwsh`).
    #[serde(rename = "7")]
    Core,
    /// Windows PowerShell 5.1 (`powershell`), shipped with Windows.
    #[serde(rename = "5")]
    Windows,
}

impl Family {
    pub fn title(self) -> &'static str {
        match self {
            Family::Core => "PowerShell 7",
            Family::Windows => "Windows PowerShell 5.1",
        }
    }

    /// The installed executable of this family, if any.
    pub fn find(self) -> Option<PathBuf> {
        match self {
            Family::Core => which::which("pwsh").ok().or_else(|| {
                // Stable releases install to `PowerShell\<major>`; minor updates reuse it.
                let root = PathBuf::from(env::var_os("ProgramFiles")?).join("PowerShell");
                fs::read_dir(root)
                    .ok()?
                    .flatten()
                    .filter_map(|entry| {
                        let major: u32 = entry.file_name().to_str()?.parse().ok()?;
                        let exe = entry.path().join("pwsh.exe");
                        (major >= 7 && exe.is_file()).then_some((major, exe))
                    })
                    .max_by_key(|(major, _)| *major)
                    .map(|(_, exe)| exe)
            }),
            Family::Windows => which::which("powershell").ok().or_else(|| {
                let exe = PathBuf::from(env::var_os("SystemRoot")?)
                    .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
                exe.is_file().then_some(exe)
            }),
        }
    }
}

/// The family to start: the chosen one when installed, otherwise the other; with no
/// choice, 7 comes first.
pub fn resolve(chosen: Option<Family>) -> Option<(Family, PathBuf)> {
    let order = match chosen {
        Some(Family::Windows) => [Family::Windows, Family::Core],
        _ => [Family::Core, Family::Windows],
    };
    order.into_iter().find_map(|f| f.find().map(|exe| (f, exe)))
}

pub struct Installed {
    pub family: Family,
    pub path: PathBuf,
    /// The exact version, such as `7.5.1`; empty when the shell did not answer.
    pub version: String,
}

/// Every installed family with its exact version. Slow (it starts each shell), so it runs
/// in the background while the preferences page is open.
pub fn survey() -> Vec<Installed> {
    thread::scope(|s| {
        let probes: Vec<_> = [Family::Core, Family::Windows]
            .into_iter()
            .map(|family| {
                s.spawn(move || {
                    let path = family.find()?;
                    let version = command_output(Command::new(&path)
                        .args([
                            "-NoLogo",
                            "-NoProfile",
                            "-NonInteractive",
                            "-Command",
                            "$PSVersionTable.PSVersion.ToString()",
                        ])
                        .creation_flags(0x08000000))
                        .ok()
                        .filter(|o| o.status.success())
                        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                        .unwrap_or_default();
                    Some(Installed {
                        family,
                        path,
                        version,
                    })
                })
            })
            .collect();
        probes
            .into_iter()
            .filter_map(|p| p.join().ok().flatten())
            .collect()
    })
}
