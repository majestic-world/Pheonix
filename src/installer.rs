use anyhow::{Context, Result};
use std::{path::Path, process::{Command, Stdio}};

/// Start Inno directly, in its own directory, not through the project shell.
/// Do not wait for setup: the running executable must be released for replacement.
pub(crate) fn launch(path: &Path) -> Result<()> {
    let dir = path.parent().context("Caminho do instalador inválido.")?;
    Command::new(path).current_dir(dir)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().context("O Windows não conseguiu abrir o instalador.")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::launch;
    use anyhow::Result;
    use std::fs;

    #[test]
    fn failed_launch_leaves_existing_files_alone() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let installer = dir.path().join("Phoenix Installer.exe");
        fs::write(&installer, b"not a Windows executable")?;
        assert!(launch(&installer).is_err());
        assert_eq!(fs::read(&installer)?, b"not a Windows executable");
        Ok(())
    }
}
