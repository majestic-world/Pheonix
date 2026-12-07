//! Refresh the signed-in user's Windows environment without losing deliberate
//! overrides (or unset variables) inherited from the process that launched Phoenix.
use anyhow::{Context, Result};
use std::{
    env,
    ffi::{OsStr, OsString, c_void},
    os::windows::{ffi::OsStringExt, io::{AsRawHandle, FromRawHandle, OwnedHandle}},
    path::PathBuf,
    process::Command,
    ptr,
    sync::LazyLock,
    thread,
};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Security::{TOKEN_DUPLICATE, TOKEN_QUERY},
        System::{
            Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    },
    core::PCWSTR,
};

// Keep only override names, never a second long-lived copy of environment values.
static OVERRIDES: LazyLock<Option<Vec<OsString>>> = LazyLock::new(|| {
    let profile = Profile::read().ok()?;
    Some(override_names(env::vars_os().map(|(key, _)| key), profile.entries(), |key| env::var_os(key)))
});

pub(crate) fn initialize_environment() {
    let _ = thread::Builder::new().name("terminal-env".into()).spawn(|| { LazyLock::force(&OVERRIDES); });
}

struct Profile(*mut c_void);
impl Profile {
    fn read() -> windows::core::Result<Self> {
        let mut token = HANDLE::default();
        let mut block = ptr::null_mut();
        unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut token)?;
            let token = OwnedHandle::from_raw_handle(token.0);
            CreateEnvironmentBlock(&mut block, Some(HANDLE(token.as_raw_handle())), false)?;
        }
        Ok(Self(block))
    }
    fn entries(&self) -> impl Iterator<Item = (OsString, OsString)> + '_ {
        let mut cursor = self.0.cast::<u16>();
        std::iter::from_fn(move || loop {
            // CreateEnvironmentBlock returns consecutive NUL-terminated UTF-16
            // key=value strings, with an empty final entry. Profile owns the block.
            let pointer = PCWSTR(cursor);
            let entry = unsafe { pointer.as_wide() };
            if entry.is_empty() { return None; }
            cursor = unsafe { cursor.add(entry.len() + 1) };
            if let Some(i) = entry.iter().position(|&c| c == u16::from(b'=')) && i != 0 {
                return Some((OsString::from_wide(&entry[..i]), OsString::from_wide(&entry[i + 1..])));
            }
        })
    }
}
impl Drop for Profile {
    fn drop(&mut self) { let _ = unsafe { DestroyEnvironmentBlock(self.0) }; }
}


fn override_names(
    inherited_keys: impl Iterator<Item = OsString>,
    profile: impl Iterator<Item = (OsString, OsString)>,
    inherited: impl Fn(&OsStr) -> Option<OsString>,
) -> Vec<OsString> {
    // Command's key map uses Windows' native case-insensitive comparison.
    let mut names = Command::new("");
    names.env_clear();
    for key in inherited_keys { names.env(key, ""); }
    for (key, standard) in profile {
        if inherited(&key).as_deref() == Some(&standard) { names.env_remove(key); }
        else { names.env(key, ""); }
    }
    names.get_envs().map(|(key, _)| key.to_owned()).collect()
}

fn apply_overrides(vars: &mut Command, keys: &[OsString], inherited: impl Fn(&OsStr) -> Option<OsString>) {
    for key in keys {
        match inherited(key) {
            Some(value) => { vars.env(key, value); }
            None => { vars.env_remove(key); }
        }
    }
}

pub(super) fn prepare(program: &OsStr) -> Result<(PathBuf, Command)> {
    let mut vars = Command::new(program);
    vars.env_clear();
    if let Some(keys) = &*OVERRIDES && let Ok(profile) = Profile::read() {
        vars.envs(profile.entries());
        apply_overrides(&mut vars, keys, |key| env::var_os(key));
    } else {
        // A missing Windows profile must never prevent opening a shell or replace
        // an isolated launch environment with settings of unknown provenance.
        vars.envs(env::vars_os());
    }
    vars.env("TERM", "xterm-256color");
    let path = vars.get_envs().find(|(key, _)| key.eq_ignore_ascii_case("PATH")).and_then(|(_, value)| value);
    let exe = which::which_in(program, path, env::current_dir()?)
        .with_context(|| format!("Executável não encontrado: {}", program.to_string_lossy()))?;
    Ok((exe, vars))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_refresh_updates_standard_values_but_preserves_explicit_values_and_removals() {
        let inherited = [("PATH", "old path"), ("LOCALAPPDATA", "isolated"), ("CUSTOM", "local"), ("REMOVED", "old")];
        let lookup = |key: &OsStr| inherited.iter().find(|(name, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| OsString::from(*value));
        let profile = [("Path", "old path"), ("LOCALAPPDATA", "standard"), ("UNSET", "default"), ("REMOVED", "old")];
        let keys = override_names(inherited.iter().map(|(key, _)| OsString::from(*key)),
            profile.into_iter().map(|(k,v)| (k.into(), v.into())), lookup);
        let mut vars = Command::new("");
        vars.env_clear().envs([("Path", "new path"), ("LOCALAPPDATA", "changed"), ("UNSET", "updated"), ("ADDED", "new")]);
        apply_overrides(&mut vars, &keys, lookup);
        let value = |name: &str| vars.get_envs().find(|(key, _)| key.eq_ignore_ascii_case(name)).and_then(|(_, v)| v);
        assert_eq!(value("Path"), Some(OsStr::new("new path")));
        assert_eq!(value("ADDED"), Some(OsStr::new("new")));
        assert_eq!(value("CUSTOM"), Some(OsStr::new("local")));
        assert_eq!(value("LOCALAPPDATA"), Some(OsStr::new("isolated")));
        assert_eq!(value("UNSET"), None);
        assert_eq!(value("REMOVED"), None);
    }
}
