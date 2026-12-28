use std::future::Future;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use process_wrap::tokio::{CommandWrap, KillOnDrop};
use reqwest::{Client, Url};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader};

use crate::model::{Download, Format, Metadata, QualityOption};

const METADATA_LIMIT: usize = 4 * 1024 * 1024;
const OEMBED_LIMIT: usize = 64 * 1024;
const DOWNLOAD_LINE_LIMIT: usize = 32 * 1024;

#[derive(serde::Deserialize)]
struct RemoteMetadata {
    title: Arc<str>,
    author_name: Option<String>,
    uploader: Option<String>,
    channel: Option<String>,
    thumbnail_url: Option<String>,
    thumbnail: Option<String>,
    duration: Option<f64>,
    height: Option<f64>,
    formats: Option<Vec<RemoteFormat>>,
}

/// Um formato da lista do `yt-dlp`. Números chegam como inteiros ou decimais.
#[derive(serde::Deserialize)]
struct RemoteFormat {
    height: Option<f64>,
    vcodec: Option<String>,
    acodec: Option<String>,
    filesize: Option<f64>,
    filesize_approx: Option<f64>,
    /// Taxa total em kbit/s, para estimar o tamanho quando o site não informa.
    tbr: Option<f64>,
}

impl RemoteFormat {
    fn has(codec: Option<&str>) -> bool {
        codec.is_some_and(|codec| codec != "none")
    }

    fn bytes(&self, duration: Option<f64>) -> Option<f64> {
        self.filesize
            .or(self.filesize_approx)
            .or_else(|| Some(self.tbr? * 1000. / 8. * duration?))
            .filter(|bytes| bytes.is_finite() && *bytes > 0.)
    }
}

fn whole(number: Option<f64>) -> Option<u32> {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "number is checked finite and within 1..=100_000 before rounding and casting"
    )]
    number
        .filter(|number| number.is_finite() && (1. ..=100_000.).contains(number))
        .map(|number| number.round() as u32)
}

/// Uma opção por resolução de vídeo, da maior para a menor, a partir de 360p quando houver. O tamanho soma o maior arquivo
/// de vídeo daquela altura ao maior áudio separado, como o `yt-dlp` costuma combinar.
fn qualities(formats: &[RemoteFormat], duration: Option<f64>) -> Vec<QualityOption> {
    let audio = formats
        .iter()
        .filter(|format| {
            RemoteFormat::has(format.acodec.as_deref())
                && !RemoteFormat::has(format.vcodec.as_deref())
        })
        .filter_map(|format| format.bytes(duration))
        .fold(None, |best: Option<f64>, bytes| {
            Some(best.map_or(bytes, |best| best.max(bytes)))
        });
    let mut options: Vec<(u32, Option<f64>)> = Vec::new();
    for format in formats
        .iter()
        .filter(|format| RemoteFormat::has(format.vcodec.as_deref()))
    {
        let Some(height) = whole(format.height).filter(|height| *height >= 144) else {
            continue;
        };
        let bytes = format.bytes(duration).map(|bytes| {
            if RemoteFormat::has(format.acodec.as_deref()) {
                bytes
            } else {
                bytes + audio.unwrap_or(0.)
            }
        });
        match options.iter_mut().find(|(known, _)| *known == height) {
            Some((_, size)) => {
                *size = match (*size, bytes) {
                    (Some(known), Some(bytes)) => Some(known.max(bytes)),
                    (known, bytes) => known.or(bytes),
                };
            }
            None => options.push((height, bytes)),
        }
    }
    options.sort_by_key(|(height, _)| std::cmp::Reverse(*height));
    // Very low resolutions only lengthen the list when there are better ones.
    if options.iter().any(|(height, _)| *height >= 360) {
        options.retain(|(height, _)| *height >= 360);
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "bytes values come from RemoteFormat::bytes, which guarantees finite positive f64"
    )]
    options
        .into_iter()
        .map(|(height, size)| QualityOption {
            height,
            size: size.map(|bytes| bytes as u64),
        })
        .collect()
}

fn parse_metadata(body: &[u8]) -> Result<Metadata> {
    let fields: RemoteMetadata = serde_json::from_slice(body)?;
    let duration = fields
        .duration
        .filter(|seconds| seconds.is_finite() && *seconds > 0.);
    Ok(Metadata {
        qualities: fields
            .formats
            .as_deref()
            .map(|formats| Arc::from(qualities(formats, duration))),
        height: whole(fields.height),
        title: fields.title,
        author: fields
            .author_name
            .or(fields.uploader)
            .or(fields.channel)
            .map(Arc::from),
        thumbnail_url: fields
            .thumbnail_url
            .or(fields.thumbnail)
            .filter(|url| !url.is_empty() && url.len() <= 8192)
            .map(Arc::from),
        duration,
    })
}

pub fn http_client() -> Result<Client> {
    Ok(Client::builder()
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

/// Título, miniatura e duração do link. Com `formats`, consulta sempre o `yt-dlp`, que lista as
/// resoluções; sem, o `YouTube` responde mais rápido pelo oEmbed.
pub async fn metadata(
    http: &Client,
    url: &Url,
    formats: bool,
    mut cancelled: tokio::sync::oneshot::Receiver<()>,
) -> Result<Metadata> {
    if !formats && url.host_str() == Some("www.youtube.com") && url.path() == "/watch" {
        tokio::select! {
            _ = &mut cancelled => bail!("Consulta cancelada."),
            info = youtube_metadata(http, url) => {
                if let Ok(info) = info {
                    return Ok(info);
                }
            }
        }
    }
    let mut command = yt_dlp();
    command
        .command_mut()
        .args(["--dump-single-json", "--skip-download", "--", url.as_str()]);
    let output = run(
        command,
        read_metadata,
        async {
            let _ = cancelled.await;
        },
        tokio::time::sleep(Duration::from_secs(30)),
    )
    .await?
    .context("Tempo limite ao consultar os metadados.")?;
    parse_metadata(&output).context("Metadados do yt-dlp inválidos.")
}

async fn youtube_metadata(http: &Client, url: &Url) -> Result<Metadata> {
    let mut response = http
        .get("https://www.youtube.com/oembed")
        .query(&[("format", "json"), ("url", url.as_str())])
        .send()
        .await?
        .error_for_status()?;
    ensure!(
        response
            .content_length()
            .is_none_or(|len| len <= OEMBED_LIMIT as u64),
        "Resposta oEmbed muito grande."
    );
    let capacity = response
        .content_length()
        .and_then(|len| usize::try_from(len).ok())
        .map_or(0, |len| len.min(OEMBED_LIMIT));
    let mut body = Vec::with_capacity(capacity);
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= OEMBED_LIMIT - body.len(),
            "Resposta oEmbed muito grande."
        );
        body.extend_from_slice(&chunk);
    }
    parse_metadata(&body)
}

#[derive(Clone, Debug)]
pub enum Update {
    Metadata(Metadata),
    Progress(Progress),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Progress {
    pub percent: Option<u8>,
    /// Bytes por segundo.
    pub speed: Option<f64>,
    /// Segundos restantes.
    pub eta: Option<u64>,
}

pub async fn download(
    item: &Download,
    concurrent_fragments: usize,
    notify: impl Fn(Update),
    cancel: impl Future<Output = ()>,
) -> Result<Option<PathBuf>> {
    tokio::fs::create_dir_all(&item.folder)
        .await
        .context("Não foi possível criar a pasta de saída.")?;
    let folder = tokio::fs::canonicalize(&item.folder).await?;
    let command = download_command(item, &folder, concurrent_fragments);

    let path = run(
        command,
        |stdout, stderr| async {
            let (output, errors) = tokio::try_join!(
                read_download(stdout, &notify),
                read_download(stderr, &notify)
            )?;
            Ok((output.path.or(errors.path), errors.error))
        },
        cancel,
        std::future::pending(),
    )
    .await?;
    let Some(path) = path else { return Ok(None) };
    let path = path.context("O yt-dlp não informou o caminho do arquivo final.")?;
    Ok(Some(
        checked_output(&folder, &folder.join(path), item.id, item.format).await?,
    ))
}

fn download_command(item: &Download, folder: &Path, concurrent_fragments: usize) -> CommandWrap {
    let output = format!("%(title).140B [VD-%(id).48B-R{}].%(ext)s", item.id);
    let mut command = yt_dlp();
    command.command_mut().current_dir(folder).args([
        "--concurrent-fragments",
        &concurrent_fragments.to_string(),
        "--no-overwrites",
        "--no-simulate",
        "--progress",
        "--newline",
        "--progress-delta",
        "0.25",
        "--progress-template",
        "download:vd-progress:%(progress._percent_str)s|%(progress.speed)s|%(progress.eta)s",
        "--print",
        "before_dl:vd-info:%(.{title,thumbnail,duration,height})j",
        "--print",
        "after_move:vd-path:%(filepath)j",
        "--windows-filenames",
        "--output",
        &output,
    ]);
    match item.format {
        Format::Video => {
            // A chosen height comes first: the largest resolution up to it, then the usual
            // preferences.
            let sort = "vcodec:h264,lang,quality,res,fps,hdr:12,acodec:aac";
            let sort = match item.max_height {
                Some(height) => format!("res:{height},{sort}"),
                None => sort.to_owned(),
            };
            command.command_mut().args([
                "--merge-output-format",
                "mp4",
                "--remux-video",
                "mp4",
                "--format-sort",
                &sort,
            ]);
            if item.subtitles {
                command
                    .command_mut()
                    .args(["--embed-subs", "--sub-langs", "pt.*,en.*,-live_chat"]);
            }
            command.command_mut()
        }
        Format::Audio => command.command_mut().args([
            "--format",
            "ba[acodec^=aac]/ba[acodec^=mp4a.40.]/ba/b",
            "--extract-audio",
            "--audio-format",
            "mp3",
        ]),
    };
    if let Some(location) = crate::tools::ffmpeg_location() {
        command.command_mut().arg("--ffmpeg-location").arg(location);
    }
    command.command_mut().args(["--", item.url.as_ref()]);
    command
}

pub async fn checked_output(
    folder: &Path,
    path: &Path,
    id: i64,
    format: Format,
) -> Result<PathBuf> {
    let folder = tokio::fs::canonicalize(folder).await?;
    let file = tokio::fs::symlink_metadata(path)
        .await
        .context("Não foi possível localizar o arquivo do download.")?;
    ensure!(
        file.is_file(),
        "O caminho não aponta para um arquivo regular."
    );
    let path = tokio::fs::canonicalize(path).await?;
    let suffix = format!("-R{id}].{}", format.extension());
    ensure!(
        path.parent() == Some(folder.as_path())
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(&suffix)),
        "O caminho informado está fora da pasta ou não corresponde ao download."
    );
    Ok(path)
}

fn yt_dlp() -> CommandWrap {
    let mut command = CommandWrap::with_new(crate::tools::yt_dlp_program(), |command| {
        command
            .args([
                "--ignore-config",
                "--no-plugin-dirs",
                "--no-playlist",
                "--no-color",
                "--encoding",
                "utf-8",
                "--socket-timeout",
                "15",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_remove("PYTHONPATH");
    });
    command.wrap(KillOnDrop);
    #[cfg(unix)]
    command.wrap(process_wrap::tokio::ProcessGroup::leader());
    #[cfg(windows)]
    {
        use windows::Win32::System::Threading::CREATE_NO_WINDOW;
        command.wrap(process_wrap::tokio::CreationFlags(CREATE_NO_WINDOW));
        command.wrap(process_wrap::tokio::JobObject);
    }
    command
}

type Pipe = BufReader<tokio::process::ChildStdout>;
type ErrorPipe = BufReader<tokio::process::ChildStderr>;

async fn run<T, Read>(
    mut command: CommandWrap,
    read: impl FnOnce(Pipe, ErrorPipe) -> Read,
    cancel: impl Future<Output = ()>,
    timeout: impl Future<Output = ()>,
) -> Result<Option<T>>
where
    Read: Future<Output = Result<(T, String)>>,
{
    let mut child = command
        .spawn()
        .context("Não foi possível iniciar o yt-dlp. Instale-o em Configurações > Ferramentas.")?;
    let result = {
        let stdout = child
            .stdout()
            .take()
            .context("Saída do yt-dlp indisponível.")?;
        let stderr = child
            .stderr()
            .take()
            .context("Saída de erros do yt-dlp indisponível.")?;
        tokio::select! {
            biased;
            () = cancel => None,
            () = timeout => None,
            result = async {
                // Drain the pipes before reaping the leader, so that its group can still
                // be cancelled while another process is writing into an inherited pipe.
                let (value, stderr) = read(BufReader::new(stdout), BufReader::new(stderr)).await?;
                let status = child.wait().await?;
                check_exit(status, &stderr)?;
                Ok(value)
            } => Some(result),
        }
    };
    match result {
        Some(Ok(value)) => Ok(Some(value)),
        Some(Err(error)) => {
            // A failed exit has already been reaped. On a read error the child is still live.
            if child.id().is_some() {
                terminate(child.as_mut()).await?;
            }
            Err(error)
        }
        None => {
            terminate(child.as_mut()).await?;
            Ok(None)
        }
    }
}

async fn terminate(child: &mut dyn process_wrap::tokio::ChildWrapper) -> Result<()> {
    // The group may have exited after the cancellation was requested.
    if let Err(error) = child.start_kill()
        && error.kind() != ErrorKind::NotFound
        && child.id().is_some()
        && child.try_wait()?.is_none()
    {
        return Err(error).context("Não foi possível encerrar o yt-dlp.");
    }
    child
        .wait()
        .await
        .context("Não foi possível aguardar o yt-dlp.")?;
    Ok(())
}

fn check_exit(status: ExitStatus, stderr: &str) -> Result<()> {
    if !status.success() {
        if stderr.is_empty() {
            bail!("O yt-dlp terminou com {status}.");
        }
        bail!("{stderr}");
    }
    Ok(())
}

async fn read_metadata(mut stdout: Pipe, mut stderr: ErrorPipe) -> Result<(Vec<u8>, String)> {
    let mut body = Vec::new();
    let mut stderr_last = String::new();
    tokio::try_join!(
        async {
            while let Some(chunk) = read_line(&mut stdout, &mut body, METADATA_LIMIT).await? {
                if !chunk.is_empty() {
                    break;
                }
            }
            // --dump-single-json emits one JSON line. Drain what follows before waiting.
            read_errors(&mut stdout, &mut String::new()).await
        },
        read_errors(&mut stderr, &mut stderr_last)
    )?;
    Ok((body, stderr_last))
}

async fn read_errors(reader: &mut (impl AsyncBufRead + Unpin), last: &mut String) -> Result<()> {
    let mut line = Vec::new();
    while let Some(bytes) = read_line(reader, &mut line, DOWNLOAD_LINE_LIMIT).await? {
        remember_error(bytes, last);
    }
    Ok(())
}

#[derive(Default)]
struct DownloadOutput {
    path: Option<PathBuf>,
    error: String,
}

async fn read_download(
    mut reader: impl AsyncBufRead + Unpin,
    notify: &impl Fn(Update),
) -> Result<DownloadOutput> {
    let mut output = DownloadOutput::default();
    let mut line = Vec::new();
    while let Some(bytes) = read_line(&mut reader, &mut line, DOWNLOAD_LINE_LIMIT).await? {
        if let Ok(text) = std::str::from_utf8(bytes) {
            if let Some(value) = text.strip_prefix("vd-progress:") {
                let progress = parse_progress(value);
                if progress != Progress::default() {
                    notify(Update::Progress(progress));
                }
            } else if let Some(value) = text.strip_prefix("vd-info:") {
                if let Ok(metadata) = parse_metadata(value.as_bytes()) {
                    notify(Update::Metadata(metadata));
                }
            } else if let Some(value) = text.strip_prefix("vd-path:") {
                output.path = Some(serde_json::from_str(value)?);
            } else {
                remember_error(bytes, &mut output.error);
            }
        }
    }
    Ok(output)
}

/// Lê `percentual|velocidade|restante`. Campos ausentes chegam como `NA`.
fn parse_progress(value: &str) -> Progress {
    let mut fields = value.split('|');
    let percent = fields.next().and_then(parse_percent);
    let number = |field: Option<&str>| {
        field
            .and_then(|field| field.trim().parse::<f64>().ok())
            .filter(|number| number.is_finite() && *number >= 0.)
    };
    let speed = number(fields.next());
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "number filters for finite non-negative f64 before rounding and casting"
    )]
    let eta = number(fields.next()).map(|seconds| seconds.round() as u64);
    Progress {
        percent,
        speed,
        eta,
    }
}

fn parse_percent(value: &str) -> Option<u8> {
    let number = value.trim().strip_suffix('%')?;
    let (whole, _) = number.split_once('.').unwrap_or((number, ""));
    whole.parse::<u8>().ok().filter(|p| *p <= 100)
}

fn remember_error(bytes: &[u8], error: &mut String) {
    if bytes.starts_with(b"ERROR:") {
        *error = String::from_utf8_lossy(bytes)
            .chars()
            .filter(|character| !character.is_control())
            .take(600)
            .collect();
    }
}

async fn read_line<'line>(
    reader: &mut (impl AsyncBufRead + Unpin),
    line: &'line mut Vec<u8>,
    limit: usize,
) -> io::Result<Option<&'line [u8]>> {
    line.clear();
    loop {
        let buffer = reader.fill_buf().await?;
        if buffer.is_empty() {
            return Ok((!line.is_empty()).then_some(line));
        }
        let newline = buffer.iter().position(|byte| *byte == b'\n');
        let len = newline.unwrap_or(buffer.len());
        if len > limit.saturating_sub(line.len()) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "Saída do yt-dlp muito grande.",
            ));
        }
        line.extend_from_slice(&buffer[..len]);
        reader.consume(len + usize::from(newline.is_some()));
        if newline.is_some() {
            return Ok(Some(line.strip_suffix(b"\r").unwrap_or(line)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_fragment_limit_to_yt_dlp() {
        let item = Download {
            id: 1,
            url: "https://example.org/video".into(),
            format: Format::Video,
            folder: Path::new(".").into(),
            title: None,
            thumbnail_url: None,
            status: crate::model::Status::Pending,
            progress: 0,
            created_at: None,
            finished_at: None,
            duration: None,
            speed: None,
            eta: None,
            file: crate::model::FileState::Unknown,
            max_height: None,
            subtitles: false,
            height: None,
        };
        let mut command = download_command(&item, &item.folder, 12);
        let args: Vec<_> = command.command_mut().as_std().get_args().collect();
        assert!(
            args.windows(2)
                .any(|args| args == ["--concurrent-fragments", "12"])
        );
    }

    #[test]
    fn reads_progress_without_trusting_unexpected_strings() {
        assert_eq!(parse_percent(" 50.2%"), Some(50));
        assert_eq!(parse_percent("100%"), Some(100));
        assert_eq!(parse_percent("101%"), None);
        assert_eq!(parse_percent("N/A"), None);
        assert_eq!(
            parse_progress(" 50.2%|1048576.5|42.4"),
            Progress {
                percent: Some(50),
                speed: Some(1_048_576.5),
                eta: Some(42),
            }
        );
        assert_eq!(
            parse_progress("10%|NA|NA"),
            Progress {
                percent: Some(10),
                ..Progress::default()
            }
        );
        assert_eq!(parse_progress("N/A|-1|inf"), Progress::default());
    }

    #[test]
    fn reads_duration_from_yt_dlp_metadata() -> Result<()> {
        let info =
            parse_metadata(br#"{"title":"Clip","duration":187.4,"thumbnail":"https://x/y.jpg"}"#)?;
        assert_eq!(info.duration, Some(187.4));
        assert!(parse_metadata(br#"{"title":"Clip"}"#)?.duration.is_none());
        Ok(())
    }

    #[test]
    fn lists_qualities_with_estimated_sizes() -> Result<()> {
        let info = parse_metadata(
            br#"{"title":"Clip","duration":100,"height":1080,"formats":[
                {"format_id":"sb0","vcodec":"none","acodec":"none","height":90},
                {"format_id":"140","vcodec":"none","acodec":"mp4a.40.2","filesize":1000000},
                {"format_id":"251","vcodec":"none","acodec":"opus","filesize_approx":1500000.5},
                {"format_id":"137","vcodec":"avc1","acodec":"none","height":1080,"filesize":20000000},
                {"format_id":"248","vcodec":"vp9","acodec":"none","height":1080,"filesize":25000000},
                {"format_id":"136","vcodec":"avc1","acodec":"none","height":720,"tbr":800},
                {"format_id":"18","vcodec":"avc1","acodec":"mp4a","height":360,"filesize":5000000},
                {"format_id":"160","vcodec":"avc1","acodec":"none","height":144,"filesize":100},
                {"format_id":"x","vcodec":"avc1","acodec":"none","height":480}
            ]}"#,
        )?;
        assert_eq!(info.height, Some(1080));
        let sizes: Vec<_> = info
            .qualities
            .unwrap_or_default()
            .iter()
            .map(|option| (option.height, option.size))
            .collect();
        assert_eq!(
            sizes,
            [
                (1080, Some(26_500_000)),
                (720, Some(11_500_000)),
                (480, None),
                (360, Some(5_000_000)),
            ]
        );
        // oEmbed lists no formats: the qualities stay unknown.
        assert!(parse_metadata(br#"{"title":"Clip"}"#)?.qualities.is_none());
        Ok(())
    }

    #[test]
    fn asks_yt_dlp_for_the_chosen_height_and_subtitles() {
        let mut item = Download {
            id: 1,
            url: "https://example.org/video".into(),
            format: Format::Video,
            folder: Path::new(".").into(),
            title: None,
            thumbnail_url: None,
            status: crate::model::Status::Pending,
            progress: 0,
            created_at: None,
            finished_at: None,
            duration: None,
            speed: None,
            eta: None,
            file: crate::model::FileState::Unknown,
            max_height: Some(720),
            subtitles: true,
            height: None,
        };
        let args = |item: &Download| -> Vec<String> {
            let mut command = download_command(item, &item.folder, 4);
            command
                .command_mut()
                .as_std()
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect()
        };
        let video = args(&item);
        assert!(
            video
                .iter()
                .any(|arg| arg.starts_with("res:720,vcodec:h264"))
        );
        assert!(video.iter().any(|arg| arg == "--embed-subs"));
        item.max_height = None;
        item.subtitles = false;
        let best = args(&item);
        assert!(best.iter().any(|arg| arg.starts_with("vcodec:h264")));
        assert!(!best.iter().any(|arg| arg == "--embed-subs"));
    }

    #[tokio::test]
    async fn bounds_subprocess_output() -> Result<()> {
        let mut line = Vec::new();
        let mut reader = BufReader::with_capacity(3, &b"hello\r\nworld"[..]);
        assert_eq!(
            read_line(&mut reader, &mut line, 6).await?,
            Some(&b"hello"[..])
        );
        assert_eq!(
            read_line(&mut reader, &mut line, 5).await?,
            Some(&b"world"[..])
        );
        assert!(read_line(&mut reader, &mut line, 5).await?.is_none());
        assert!(
            read_line(&mut BufReader::new(&b"big"[..]), &mut line, 2)
                .await
                .is_err()
        );
        Ok(())
    }
}
