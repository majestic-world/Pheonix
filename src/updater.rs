use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    env, fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::Builder;
use ureq::{Agent, http::StatusCode, tls::{RootCerts, TlsConfig, TlsProvider}};

const LATEST: &str = "https://api.github.com/repos/majestic-world/Phoenix/releases/latest";
const DOWNLOADS: &str = "https://github.com/majestic-world/Phoenix/releases/download";
const ASSET: &str = "Phoenix.Installer.exe";

#[derive(Clone)]
pub(crate) struct Update {
    pub version: String,
    pub size: u64,
    url: String,
    sha256: [u8; 32],
}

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
    state: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

fn select(release: Release, current: &Version) -> Option<Update> {
    if release.draft || release.prerelease {
        return None;
    }
    let tag = &release.tag_name;
    let raw = tag.strip_prefix('v').unwrap_or(tag);
    let version = Version::parse(raw).or_else(|err| {
        if raw.bytes().filter(|b| *b == b'.').count() == 1 {
            Version::parse(&format!("{raw}.0"))
        } else {
            Err(err)
        }
    }).ok()?;
    if !version.pre.is_empty() || !version.cmp_precedence(current).is_gt() {
        return None;
    }
    let asset = release.assets.into_iter().find(|a| a.name == ASSET)?;
    if asset.state != "uploaded" || asset.size == 0
        || asset.browser_download_url != format!("{DOWNLOADS}/{tag}/{ASSET}")
    {
        return None;
    }
    let mut sha256 = [0; 32];
    hex::decode_to_slice(asset.digest?.strip_prefix("sha256:")?, &mut sha256).ok()?;
    Some(Update { version: version.to_string(), size: asset.size, url: asset.browser_download_url, sha256 })
}

fn agent(timeout: Duration) -> Agent {
    Agent::config_builder()
        .https_only(true)
        .tls_config(TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build())
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_global(Some(timeout))
        .user_agent(concat!("Phoenix-IDE/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// Blocking; call on a worker. Checking for an update must never interrupt startup.
/// `Ok(None)`: no newer published release.
pub(crate) fn check() -> Result<Option<Update>> {
    let response = agent(Duration::from_secs(10)).get(LATEST)
        .header("Accept", "application/vnd.github+json").call();
    let mut response = match response {
        Ok(response) => response,
        // A repository without releases yet.
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        Err(ureq::Error::StatusCode(403 | 429)) => {
            anyhow::bail!("O GitHub limitou as verificações. Tente de novo mais tarde.")
        }
        Err(ureq::Error::StatusCode(code)) => anyhow::bail!("O GitHub respondeu {code}."),
        Err(error) => return Err(anyhow::Error::new(error).context("Não foi possível falar com o GitHub.")),
    };
    ensure!(response.status() == StatusCode::OK, "O GitHub respondeu {}.", response.status());
    let bytes = response.body_mut().with_config().limit(1024 * 1024).read_to_vec()
        .context("Não foi possível ler a resposta do GitHub.")?;
    let release = serde_json::from_slice(&bytes).context("Resposta inesperada do GitHub.")?;
    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
    Ok(select(release, &current))
}

/// GitHub serves the official release file either directly or via its signed asset CDN.
/// Handle that redirect ourselves rather than accepting arbitrary redirect destinations.
pub(crate) fn download(update: &Update, progress: impl FnMut(u64)) -> Result<PathBuf> {
    let agent = agent(Duration::from_secs(600));
    let get = |url: &str| agent.get(url).call().context("Não foi possível baixar o instalador do GitHub.");
    let mut response = get(&update.url)?;
    if response.status().is_redirection() {
        let location = response.headers().get("Location").and_then(|v| v.to_str().ok())
            .filter(|url| url.starts_with("https://release-assets.githubusercontent.com/"))
            .context("O GitHub não indicou um endereço oficial para baixar o instalador.")?;
        response = get(location)?;
    }
    ensure!(response.status() == StatusCode::OK, "O GitHub não retornou o instalador solicitado.");
    save_verified(update, response.body_mut().as_reader(), &env::temp_dir(), progress)
}

fn save_verified(update: &Update, mut source: impl Read, parent: &Path, mut progress: impl FnMut(u64)) -> Result<PathBuf> {
    let dir = Builder::new().prefix("phoenix-update-").tempdir_in(parent)
        .context("Não foi possível criar a pasta temporária da atualização.")?;
    let path = dir.path().join(ASSET);
    let mut file = File::create_new(&path).context("Não foi possível criar o arquivo do instalador.")?;
    let mut hash = Sha256::new();
    let mut total = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let n = source.read(&mut buffer).context("O download do instalador foi interrompido.")?;
        if n == 0 { break; }
        total += n as u64;
        ensure!(total <= update.size, "O instalador é maior que o tamanho publicado.");
        file.write_all(&buffer[..n]).context("Não foi possível gravar o instalador na pasta temporária.")?;
        hash.update(&buffer[..n]);
        progress(total);
    }
    ensure!(total == update.size, "O download do instalador está incompleto.");
    ensure!(hash.finalize()[..] == update.sha256, "O instalador não passou na verificação de integridade (SHA-256).");
    file.sync_all().context("Não foi possível concluir a gravação do instalador.")?;
    drop(file);
    let _ = dir.keep();
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    // SHA-256 of the three literal payload bytes below ("abc").
    const ABC_DIGEST: &str = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn release(tag: &str) -> Release {
        Release {
            tag_name: tag.to_owned(), draft: false, prerelease: false,
            assets: vec![Asset {
                name: ASSET.to_owned(), state: "uploaded".to_owned(), size: 3,
                digest: Some(ABC_DIGEST.to_owned()), browser_download_url: format!("{DOWNLOADS}/{tag}/{ASSET}"),
            }],
        }
    }

    #[test]
    fn selects_only_a_newer_stable_version() {
        let current = Version::new(0, 2, 0);
        for tag in ["v0.10.0", "0.10"] {
            assert_eq!(select(release(tag), &current).unwrap().version, "0.10.0");
        }
        for tag in ["0.1", "v0.2.0", "0.2", "v0.2.0+rebuild", "1.0.0-beta.2", "latest", "v1.2.3/other"] {
            assert!(select(release(tag), &current).is_none(), "{tag}");
        }
        for (draft, prerelease) in [(true, false), (false, true)] {
            let mut r = release("1.0");
            r.draft = draft;
            r.prerelease = prerelease;
            assert!(select(r, &current).is_none());
        }
    }

    #[test]
    fn rejects_untrusted_or_incomplete_assets() {
        let current = Version::new(0, 1, 0);
        for change in [
            (|a: &mut Asset| a.name = "Other.exe".into()) as fn(&mut Asset),
            |a| a.state = "new".into(), |a| a.size = 0,
            |a| a.digest = None, |a| a.digest = Some("sha256:42".into()),
            |a| a.browser_download_url = a.browser_download_url.replace("majestic-world", "other-org"),
            |a| a.browser_download_url = a.browser_download_url.replace("/0.2/", "/0.1/"),
        ] {
            let mut r = release("0.2");
            change(&mut r.assets[0]);
            assert!(select(r, &current).is_none());
        }
    }

    #[test]
    fn publishes_only_the_verified_file() {
        let update = select(release("0.2"), &Version::new(0, 1, 0)).unwrap();
        let temp = tempdir().unwrap();
        let mut received = 0;
        let path = save_verified(&update, &b"abc"[..], temp.path(), |n| received = n).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"abc");
        assert_eq!(received, 3);
    }

    #[test]
    fn removes_truncated_oversized_and_corrupt_downloads() {
        let update = select(release("v0.2.0"), &Version::new(0, 1, 0)).unwrap();
        let temp = tempdir().unwrap();
        for (body, error) in [(b"ab".as_slice(), "incompleto"), (b"abcd", "maior"), (b"abd", "SHA-256")] {
            let err = save_verified(&update, body, temp.path(), |_| {}).unwrap_err();
            assert!(err.to_string().contains(error), "{err}");
            assert!(temp.path().read_dir().unwrap().next().is_none());
        }
    }
}
