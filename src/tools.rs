//! Localização, instalação e atualização do `yt-dlp` e do `ffmpeg`.
//!
//! Os binários gerenciados ficam em `<dados locais>/bin` e têm prioridade sobre o `PATH`.
//! Os downloads vêm exclusivamente das releases oficiais no GitHub e são verificados contra
//! o arquivo de checksums publicado na mesma release.

use std::fmt::Write as _;
use std::io;
#[cfg(any(windows, test))]
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use directories::ProjectDirs;
use reqwest::{Client, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

const YT_DLP_RELEASE: &str = "https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest";
#[cfg(windows)]
const FFMPEG_RELEASE: &str = "https://api.github.com/repos/BtbN/FFmpeg-Builds/releases/latest";
#[cfg(windows)]
const FFMPEG_ARCHIVE: &str = "ffmpeg-master-latest-win64-gpl.zip";
#[cfg(windows)]
const FFMPEG_CHECKSUMS: &str = "checksums.sha256";
const YT_DLP_CHECKSUMS: &str = "SHA2-256SUMS";

const RELEASE_LIMIT: usize = 4 * 1024 * 1024;
const CHECKSUMS_LIMIT: usize = 256 * 1024;
const YT_DLP_LIMIT: u64 = 128 * 1024 * 1024;
#[cfg(windows)]
const FFMPEG_ARCHIVE_LIMIT: u64 = 600 * 1024 * 1024;
#[cfg(any(windows, test))]
const FFMPEG_BINARY_LIMIT: u64 = 1024 * 1024 * 1024;

const YT_DLP_ASSET: &str = if cfg!(windows) {
    "yt-dlp.exe"
} else if cfg!(target_os = "macos") {
    "yt-dlp_macos"
} else {
    "yt-dlp_linux"
};

const EXE: &str = std::env::consts::EXE_SUFFIX;

/// Intervalo entre verificações automáticas de atualização.
pub const CHECK_INTERVAL: Duration = Duration::from_hours(24);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolInfo {
    pub version: Option<String>,
    pub managed: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ToolsStatus {
    pub checked: bool,
    pub yt_dlp: ToolInfo,
    pub ffmpeg: ToolInfo,
    /// Texto de progresso enquanto uma instalação ou atualização está em andamento.
    pub busy: Option<String>,
    pub message: Option<String>,
}

impl ToolsStatus {
    #[must_use]
    pub const fn missing(&self) -> bool {
        self.checked && (self.yt_dlp.version.is_none() || self.ffmpeg.version.is_none())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    /// Detecta as versões e, se `auto_update`, procura uma versão nova do `yt-dlp`.
    Detect { auto_update: bool },
    /// Instala o que estiver faltando e o `yt-dlp` gerenciado, se o em uso for do sistema.
    Install,
    /// Procura uma versão nova do `yt-dlp` por pedido do usuário.
    CheckNow,
}

#[derive(Clone, Debug)]
pub struct Outcome {
    pub status: ToolsStatus,
    /// Uma atualização do `yt-dlp` foi baixada e aguarda um momento sem processos em uso.
    pub staged: bool,
}

pub fn bin_dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        ProjectDirs::from("dev", "lucashcl", "VideoDownloaderRust")
            .map(|dirs| dirs.data_local_dir().join("bin"))
    })
    .as_deref()
}

fn managed(name: &str) -> Option<PathBuf> {
    let path = bin_dir()?.join(format!("{name}{EXE}"));
    path.is_file().then_some(path)
}

/// Caminho do `yt-dlp`: o gerenciado, se existir, ou o do `PATH`.
pub fn yt_dlp_program() -> PathBuf {
    managed("yt-dlp").unwrap_or_else(|| PathBuf::from("yt-dlp"))
}

/// Pasta para `--ffmpeg-location`, apenas quando o `ffmpeg` é o gerenciado.
pub fn ffmpeg_location() -> Option<PathBuf> {
    managed("ffmpeg").and_then(|path| path.parent().map(Path::to_path_buf))
}

fn client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent("VideoDownloader")
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_mins(1))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()?)
}

async fn version_output(program: &Path, arg: &str) -> Option<String> {
    let mut command = tokio::process::Command::new(program);
    command
        .arg(arg)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let output = tokio::time::timeout(Duration::from_secs(15), command.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(output.stdout.get(..4096.min(output.stdout.len()))?);
    text.lines().next().map(|line| line.trim().to_owned())
}

fn parse_ffmpeg_version(line: &str) -> Option<String> {
    line.strip_prefix("ffmpeg version ")?
        .split_whitespace()
        .next()
        .map(str::to_owned)
}

pub async fn detect() -> ToolsStatus {
    let yt_dlp_path = managed("yt-dlp");
    let ffmpeg_path = managed("ffmpeg");
    let (yt_dlp, ffmpeg) = tokio::join!(
        async {
            version_output(
                yt_dlp_path.as_deref().unwrap_or(Path::new("yt-dlp")),
                "--version",
            )
            .await
            .filter(|version| !version.is_empty())
        },
        async {
            version_output(
                ffmpeg_path.as_deref().unwrap_or(Path::new("ffmpeg")),
                "-version",
            )
            .await
            .and_then(|line| parse_ffmpeg_version(&line))
        },
    );
    ToolsStatus {
        checked: true,
        yt_dlp: ToolInfo {
            managed: yt_dlp.is_some() && yt_dlp_path.is_some(),
            version: yt_dlp,
        },
        ffmpeg: ToolInfo {
            managed: ffmpeg.is_some() && ffmpeg_path.is_some(),
            version: ffmpeg,
        },
        busy: None,
        message: None,
    }
}

/// Executa um trabalho de manutenção das ferramentas. `progress` recebe textos curtos.
pub async fn run(job: Job, progress: impl Fn(String)) -> Outcome {
    let mut messages = Vec::new();
    let mut staged = false;
    let mut changed = false;
    let mut status = detect().await;
    if let Err(error) = work(
        job,
        &status,
        &progress,
        &mut messages,
        &mut staged,
        &mut changed,
    )
    .await
    {
        messages.push(format!("{error:#}"));
    }
    let message = (!messages.is_empty()).then(|| messages.join(" "));
    if changed {
        status = detect().await;
    }
    status.message = message;
    Outcome { status, staged }
}

async fn work(
    job: Job,
    status: &ToolsStatus,
    progress: &impl Fn(String),
    messages: &mut Vec<String>,
    staged: &mut bool,
    changed: &mut bool,
) -> Result<()> {
    match job {
        Job::Install => {
            let need_yt_dlp = !status.yt_dlp.managed;
            let need_ffmpeg = status.ffmpeg.version.is_none();
            let http = (need_yt_dlp || (cfg!(windows) && need_ffmpeg))
                .then(client)
                .transpose()?;
            // Also used to switch from a system yt-dlp to the managed one, which can update.
            if need_yt_dlp && let Some(client) = &http {
                let tag = stage_yt_dlp(client, None, progress).await?;
                apply_staged().context("Não foi possível instalar o yt-dlp.")?;
                *changed = true;
                messages.push(format!("yt-dlp {tag} instalado."));
            }
            if need_ffmpeg {
                #[cfg(windows)]
                if let Some(client) = &http {
                    install_ffmpeg(client, progress).await?;
                    *changed = true;
                    messages.push("ffmpeg instalado.".into());
                }
                #[cfg(not(windows))]
                bail!(
                    "A instalação automática do ffmpeg só está disponível no Windows. Instale-o \
                     pelo gerenciador de pacotes."
                );
            }
        }
        Job::Detect { auto_update: false } => {}
        Job::Detect { auto_update: true } | Job::CheckNow => {
            let Some(current) = status.yt_dlp.version.as_deref() else {
                return Ok(());
            };
            if !status.yt_dlp.managed {
                if job == Job::CheckNow {
                    messages.push(
                        "O yt-dlp em uso vem do sistema. Instale a versão do aplicativo para \
                         mantê-lo atualizado automaticamente."
                            .into(),
                    );
                }
                return Ok(());
            }
            let client = client()?;
            progress("Verificando atualizações do yt-dlp…".into());
            let release = latest_release(&client, YT_DLP_RELEASE).await?;
            if is_newer(&release.tag_name, current) {
                let tag = stage_yt_dlp(&client, Some(&release), progress).await?;
                *staged = true;
                messages.push(format!("yt-dlp {tag} baixado."));
            } else if job == Job::CheckNow {
                messages.push("O yt-dlp já está na versão mais recente.".into());
            }
        }
    }
    *staged |= staged_path().is_some_and(|path| path.is_file());
    Ok(())
}

fn staged_path() -> Option<PathBuf> {
    Some(bin_dir()?.join(format!("yt-dlp{EXE}.new")))
}

/// Substitui o `yt-dlp` pela versão baixada. Retorna `Ok(false)` se o arquivo ainda está em uso.
pub fn apply_staged() -> Result<bool> {
    let (Some(dir), Some(new)) = (bin_dir(), staged_path()) else {
        return Ok(false);
    };
    if !new.is_file() {
        return Ok(false);
    }
    match std::fs::rename(&new, dir.join(format!("yt-dlp{EXE}"))) {
        Ok(()) => Ok(true),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error).context("Não foi possível substituir o yt-dlp."),
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

impl Release {
    fn asset(&self, name: &str) -> Result<Url> {
        let asset = self
            .assets
            .iter()
            .find(|asset| asset.name == name)
            .with_context(|| format!("A release não contém {name}."))?;
        let url = Url::parse(&asset.browser_download_url)?;
        ensure!(
            url.scheme() == "https" && url.host_str() == Some("github.com"),
            "Endereço de download inesperado."
        );
        Ok(url)
    }
}

async fn latest_release(client: &Client, api: &str) -> Result<Release> {
    let body = fetch(client, api, RELEASE_LIMIT).await?;
    serde_json::from_slice(&body).context("Resposta inválida do GitHub.")
}

async fn fetch(client: &Client, url: &str, limit: usize) -> Result<Vec<u8>> {
    let mut response = client
        .get(url)
        .header("Accept", "application/vnd.github+json, */*")
        .send()
        .await?
        .error_for_status()?;
    ensure!(
        response
            .content_length()
            .is_none_or(|len| len <= limit as u64),
        "Resposta muito grande."
    );
    let capacity = response
        .content_length()
        .and_then(|len| usize::try_from(len).ok())
        .map_or(0, |len| len.min(limit));
    let mut body = Vec::with_capacity(capacity);
    while let Some(chunk) = response.chunk().await? {
        ensure!(chunk.len() <= limit - body.len(), "Resposta muito grande.");
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Baixa o `yt-dlp` mais recente para `yt-dlp.new`, já verificado. Retorna a versão.
async fn stage_yt_dlp(
    client: &Client,
    release: Option<&Release>,
    progress: &impl Fn(String),
) -> Result<String> {
    let dir = bin_dir().context("Pasta de dados indisponível.")?;
    tokio::fs::create_dir_all(dir).await?;
    let fetched;
    let release = if let Some(release) = release {
        release
    } else {
        fetched = latest_release(client, YT_DLP_RELEASE).await?;
        &fetched
    };
    let sums = fetch(
        client,
        release.asset(YT_DLP_CHECKSUMS)?.as_str(),
        CHECKSUMS_LIMIT,
    )
    .await?;
    let expected = parse_checksum(&String::from_utf8_lossy(&sums), YT_DLP_ASSET)
        .context("Checksum do yt-dlp não encontrado.")?;
    let target = staged_path().context("Pasta de dados indisponível.")?;
    download_verified(
        client,
        release.asset(YT_DLP_ASSET)?.as_str(),
        &expected,
        &target,
        YT_DLP_LIMIT,
        |percent| progress(format!("Baixando yt-dlp… {percent}%")),
    )
    .await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).await?;
    }
    Ok(release.tag_name.clone())
}

#[cfg(windows)]
async fn install_ffmpeg(client: &Client, progress: &impl Fn(String)) -> Result<()> {
    let dir = bin_dir().context("Pasta de dados indisponível.")?;
    tokio::fs::create_dir_all(dir).await?;
    let release = latest_release(client, FFMPEG_RELEASE).await?;
    let sums = fetch(
        client,
        release.asset(FFMPEG_CHECKSUMS)?.as_str(),
        CHECKSUMS_LIMIT,
    )
    .await?;
    let expected = parse_checksum(&String::from_utf8_lossy(&sums), FFMPEG_ARCHIVE)
        .context("Checksum do ffmpeg não encontrado.")?;
    let archive = dir.join("ffmpeg.zip.part");
    let result = async {
        download_verified(
            client,
            release.asset(FFMPEG_ARCHIVE)?.as_str(),
            &expected,
            &archive,
            FFMPEG_ARCHIVE_LIMIT,
            |percent| progress(format!("Baixando ffmpeg… {percent}%")),
        )
        .await?;
        progress("Extraindo ffmpeg…".into());
        let (archive, dir) = (archive.clone(), dir.to_path_buf());
        let wanted = [format!("ffmpeg{EXE}"), format!("ffprobe{EXE}")];
        tokio::task::spawn_blocking(move || extract_ffmpeg(&archive, &dir, &wanted))
            .await
            .context("A extração foi interrompida.")?
    }
    .await;
    let _ = tokio::fs::remove_file(&archive).await;
    result
}

/// Extrai `ffmpeg` e `ffprobe` de `<raiz>/bin/` do zip para `dir`, de forma atômica por arquivo.
#[cfg(any(windows, test))]
fn extract_ffmpeg(archive: &Path, dir: &Path, wanted: &[String]) -> Result<()> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive)?)
        .context("Arquivo do ffmpeg inválido.")?;
    let mut found = 0;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index)?;
        if !entry.is_file() {
            continue;
        }
        let Ok(entry_name) = entry.name() else {
            continue;
        };
        let path = PathBuf::from(entry_name.into_owned());
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let in_bin = path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|parent| parent == "bin");
        if !in_bin || !wanted.iter().any(|wanted| wanted == name) {
            continue;
        }
        let target = dir.join(name);
        let part = dir.join(format!("{name}.part"));
        let mut file = std::fs::File::create(&part)?;
        let copied = io::copy(&mut (&mut entry).take(FFMPEG_BINARY_LIMIT + 1), &mut file)?;
        file.flush()?;
        drop(file);
        if copied > FFMPEG_BINARY_LIMIT {
            let _ = std::fs::remove_file(&part);
            bail!("Arquivo do ffmpeg grande demais.");
        }
        std::fs::rename(&part, &target)
            .with_context(|| format!("Não foi possível gravar {name}."))?;
        found += 1;
        if found == wanted.len() {
            break;
        }
    }
    ensure!(found == wanted.len(), "O pacote do ffmpeg está incompleto.");
    Ok(())
}

/// Baixa `url` para `dest` (via `.part`), conferindo o tamanho máximo e o SHA-256.
async fn download_verified(
    client: &Client,
    url: &str,
    expected_sha256: &str,
    dest: &Path,
    limit: u64,
    progress: impl Fn(u64),
) -> Result<()> {
    let mut response = client.get(url).send().await?.error_for_status()?;
    let total = response.content_length();
    ensure!(
        total.is_none_or(|total| total <= limit),
        "Arquivo grande demais."
    );
    let part = dest.with_extension(format!(
        "{}.part",
        dest.extension().and_then(|e| e.to_str()).unwrap_or("bin")
    ));
    let result = async {
        let mut file = tokio::fs::File::create(&part).await?;
        let mut hasher = Sha256::new();
        let (mut done, mut shown) = (0u64, u64::MAX);
        while let Some(chunk) = response.chunk().await? {
            let chunk_len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
            done = done.saturating_add(chunk_len);
            ensure!(done <= limit, "Arquivo grande demais.");
            hasher.update(&chunk);
            file.write_all(&chunk).await?;
            if let Some(total) = total.filter(|total| *total > 0) {
                let percent = done.saturating_mul(100) / total;
                if percent != shown {
                    shown = percent;
                    progress(percent);
                }
            }
        }
        file.flush().await?;
        drop(file);
        let digest = hasher.finalize();
        let mut actual = String::with_capacity(64);
        for byte in &digest {
            write!(actual, "{byte:02x}")?;
        }
        ensure!(
            actual.eq_ignore_ascii_case(expected_sha256),
            "A verificação de integridade (SHA-256) falhou."
        );
        tokio::fs::rename(&part, dest)
            .await
            .context("Não foi possível gravar o arquivo baixado.")
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&part).await;
    }
    result
}

/// Lê `"<hash>  <arquivo>"` (com ou sem `*` antes do nome) e devolve o hash de `name`.
fn parse_checksum(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (hash, file) = line.trim().split_once(char::is_whitespace)?;
        (file.trim_start().trim_start_matches('*') == name
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| hash.to_ascii_lowercase())
    })
}

/// Compara versões do `yt-dlp` no formato `AAAA.MM.DD[.N]`.
fn is_newer(latest: &str, current: &str) -> bool {
    fn parts(version: &str) -> Option<Vec<u64>> {
        version
            .trim()
            .split('.')
            .map(|part| part.parse().ok())
            .collect()
    }
    match (parts(latest), parts(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => latest.trim() != current.trim(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn reads_checksums_in_both_formats() {
        let text = format!("{HASH}  yt-dlp.exe\n{HASH} *other.zip\nnot a line\n");
        assert_eq!(parse_checksum(&text, "yt-dlp.exe").as_deref(), Some(HASH));
        assert_eq!(parse_checksum(&text, "other.zip").as_deref(), Some(HASH));
        assert_eq!(parse_checksum(&text, "missing"), None);
        assert_eq!(parse_checksum("abc  yt-dlp.exe", "yt-dlp.exe"), None);
    }

    #[test]
    fn compares_versions_numerically() {
        assert!(is_newer("2025.01.15", "2025.01.02"));
        assert!(is_newer("2025.01.15.1", "2025.01.15"));
        assert!(!is_newer("2025.01.15", "2025.01.15"));
        assert!(!is_newer("2025.01.02", "2025.01.15"));
        assert!(is_newer("nightly", "2025.01.15"));
    }

    #[test]
    fn parses_ffmpeg_banner() {
        assert_eq!(
            parse_ffmpeg_version("ffmpeg version N-1234-gabc Copyright (c) 2000").as_deref(),
            Some("N-1234-gabc")
        );
        assert_eq!(parse_ffmpeg_version("something else"), None);
    }

    #[test]
    fn extracts_only_the_binaries_from_bin() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let archive = dir.path().join("ffmpeg.zip");
        {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive)?);
            let options = zip::write::SimpleFileOptions::default();
            for (name, body) in [
                ("pkg/bin/ffmpeg.exe", "a"),
                ("pkg/bin/ffprobe.exe", "b"),
                ("pkg/bin/ffplay.exe", "c"),
                ("pkg/doc/ffmpeg.exe", "d"),
            ] {
                zip.start_file(name, options)?;
                zip.write_all(body.as_bytes())?;
            }
            zip.finish()?;
        }
        let out = dir.path().join("out");
        std::fs::create_dir(&out)?;
        let wanted = ["ffmpeg.exe".to_owned(), "ffprobe.exe".to_owned()];
        extract_ffmpeg(&archive, &out, &wanted)?;
        assert_eq!(std::fs::read_to_string(out.join("ffmpeg.exe"))?, "a");
        assert!(!out.join("ffplay.exe").exists());
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requer rede; defina XDG_DATA_HOME ou LOCALAPPDATA para uma pasta temporária"]
    async fn installs_and_detects_yt_dlp_from_github() {
        let outcome = run(Job::Install, |_| {}).await;
        assert!(
            outcome.status.yt_dlp.managed,
            "{:?}",
            outcome.status.message
        );
        assert!(outcome.status.yt_dlp.version.is_some());
    }
}
