use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, bail, ensure};
use reqwest::Url;
use serde::{Deserialize, Serialize};

pub const MAX_CONCURRENT_FRAGMENTS: usize = 32;
pub const DEFAULT_CONCURRENT_FRAGMENTS: usize = 4;
pub const QUEUE_LIMIT: usize = 64;
pub const PAGE_SIZE: usize = 25;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Settings {
    pub output_folder: PathBuf,
    #[serde(default = "default_concurrent_fragments")]
    pub concurrent_fragments: usize,
    #[serde(default = "default_auto_update")]
    pub auto_update: bool,
    /// Formato pré-selecionado na tela de downloads.
    #[serde(default)]
    pub default_format: Format,
    /// Qualidade usada ao baixar vídeo. "Perguntar" mostra as opções na prévia do link.
    #[serde(default)]
    pub default_quality: DefaultQuality,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultQuality {
    Best,
    P1080,
    P720,
    #[default]
    Ask,
}

impl DefaultQuality {
    pub const ALL: [Self; 4] = [Self::Best, Self::P1080, Self::P720, Self::Ask];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Best => "Melhor",
            Self::P1080 => "1080p",
            Self::P720 => "720p",
            Self::Ask => "Perguntar",
        }
    }

    /// Altura máxima fixa; `None` para a melhor disponível ou quando a escolha é na prévia.
    #[must_use]
    pub const fn max_height(self) -> Option<u32> {
        match self {
            Self::P1080 => Some(1080),
            Self::P720 => Some(720),
            Self::Best | Self::Ask => None,
        }
    }
}

/// O que baixar de um link: formato, altura máxima e legendas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub format: Format,
    pub max_height: Option<u32>,
    pub subtitles: bool,
}

impl From<Format> for Choice {
    fn from(format: Format) -> Self {
        Self {
            format,
            max_height: None,
            subtitles: false,
        }
    }
}

/// Uma resolução oferecida pelo site, com o tamanho estimado do arquivo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct QualityOption {
    pub height: u32,
    /// Bytes estimados de vídeo e áudio, quando o site informa.
    pub size: Option<u64>,
}

/// Altura recomendada: a maior até 1080p, que equilibra qualidade e tamanho. Sem nenhuma
/// até 1080p, a menor disponível.
pub fn recommended_height(options: &[QualityOption]) -> Option<u32> {
    let heights = options.iter().map(|option| option.height);
    heights
        .clone()
        .filter(|height| *height <= 1080)
        .max()
        .or_else(|| heights.min())
}

/// Rótulo de uma resolução: "1080p".
pub fn height_label(height: u32) -> String {
    format!("{height}p")
}

const fn default_auto_update() -> bool {
    true
}

const fn default_concurrent_fragments() -> usize {
    DEFAULT_CONCURRENT_FRAGMENTS
}

/// Lê o campo de conexões simultâneas: um inteiro de 1 a 32.
pub fn parse_concurrent_fragments(input: &str) -> Option<usize> {
    input
        .trim()
        .parse()
        .ok()
        .filter(|value| (1..=MAX_CONCURRENT_FRAGMENTS).contains(value))
}

/// Próximo valor dos botões − e + do campo, sempre dentro dos limites.
pub fn step_concurrent_fragments(input: &str, increment: bool) -> usize {
    let current = input
        .trim()
        .parse::<usize>()
        .unwrap_or(DEFAULT_CONCURRENT_FRAGMENTS);
    let next = if increment {
        current.saturating_add(1)
    } else {
        current.saturating_sub(1)
    };
    next.clamp(1, MAX_CONCURRENT_FRAGMENTS)
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.output_folder.is_absolute(),
            "Informe uma pasta absoluta."
        );
        ensure!(
            self.output_folder.to_str().is_some(),
            "A pasta deve ter um caminho em UTF-8."
        );
        ensure!(
            (1..=MAX_CONCURRENT_FRAGMENTS).contains(&self.concurrent_fragments),
            "Informe um limite entre 1 e {MAX_CONCURRENT_FRAGMENTS}."
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    #[default]
    Video,
    Audio,
}

impl Format {
    /// Nome exibido na interface, com o contêiner do arquivo final.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Video => "Vídeo (MP4)",
            Self::Audio => "Áudio (MP3)",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Video => "MP4",
            Self::Audio => "MP3",
        }
    }

    /// Extensão esperada do arquivo final no sistema de arquivos.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Video => "mp4",
            Self::Audio => "mp3",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub enum Status {
    #[default]
    Pending,
    Running,
    Cancelling,
    Cancelled,
    Completed(PathBuf),
    Failed(String),
}

impl Status {
    #[must_use]
    pub const fn is_active(&self) -> bool {
        matches!(self, Self::Pending | Self::Running | Self::Cancelling)
    }
}

/// Situação do arquivo de um download concluído, conferida pelo worker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileState {
    #[default]
    Unknown,
    Present(u64),
    Missing,
}

/// Filtro da lista de downloads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Active,
    Completed,
    Failed,
}

impl Filter {
    pub const ALL: [Self; 4] = [Self::All, Self::Active, Self::Completed, Self::Failed];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "Todos",
            Self::Active => "Em andamento",
            Self::Completed => "Concluídos",
            Self::Failed => "Com erro",
        }
    }

    #[must_use]
    pub const fn accepts(self, status: &Status) -> bool {
        match self {
            Self::All => true,
            Self::Active => status.is_active(),
            Self::Completed => matches!(status, Status::Completed(_)),
            Self::Failed => matches!(status, Status::Failed(_)),
        }
    }

    /// O filtro que a lista deve usar: "Todos" quando os filtros estão escondidos (menos de
    /// `FILTERS_FROM` downloads) ou quando o filtro escolhido ficou sem itens.
    #[must_use]
    pub const fn or_all(self, total: usize, count: usize) -> Self {
        if total < FILTERS_FROM || count == 0 {
            Self::All
        } else {
            self
        }
    }
}

/// Filtros e busca só aparecem a partir deste número de downloads.
pub const FILTERS_FROM: usize = 5;

/// Normaliza uma consulta de busca uma única vez para reutilização em loops de filtragem.
#[must_use]
pub fn normalize_query(query: &str) -> String {
    query.trim().to_lowercase()
}

/// Busca simples por título ou link usando uma consulta já normalizada por [`normalize_query`].
#[must_use]
pub fn matches_normalized_query(item: &Download, normalized: &str) -> bool {
    if normalized.is_empty() {
        return true;
    }
    if normalized.is_ascii() {
        return contains_ascii_ignore_case(&item.url, normalized)
            || item
                .title
                .as_deref()
                .is_some_and(|title| contains_ascii_ignore_case(title, normalized));
    }
    item.url.to_lowercase().contains(normalized)
        || item
            .title
            .as_deref()
            .is_some_and(|title| title.to_lowercase().contains(normalized))
}

fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    let needle = needle.as_bytes();
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Busca simples por título ou link, sem diferenciar maiúsculas.
#[cfg(test)]
#[must_use]
pub fn matches_query(item: &Download, query: &str) -> bool {
    matches_normalized_query(item, &normalize_query(query))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Download {
    #[serde(skip)]
    pub id: i64,
    pub url: Arc<str>,
    pub format: Format,
    pub folder: Arc<Path>,
    pub title: Option<Arc<str>>,
    #[serde(default)]
    pub thumbnail_url: Option<Arc<str>>,
    pub status: Status,
    #[serde(skip)]
    pub progress: u8,
    /// Momento em que entrou na fila, em segundos Unix. Ausente em registros antigos.
    #[serde(default)]
    pub created_at: Option<i64>,
    /// Momento em que terminou (concluído, falhou ou cancelado), em segundos Unix.
    #[serde(default)]
    pub finished_at: Option<i64>,
    /// Duração da mídia em segundos, quando conhecida.
    #[serde(default)]
    pub duration: Option<f64>,
    /// Velocidade em bytes por segundo, durante o download.
    #[serde(skip)]
    pub speed: Option<f64>,
    /// Tempo restante estimado, em segundos, durante o download.
    #[serde(skip)]
    pub eta: Option<u64>,
    #[serde(skip)]
    pub file: FileState,
    /// Altura máxima pedida para o vídeo; `None` para a melhor disponível.
    #[serde(default)]
    pub max_height: Option<u32>,
    /// Incorporar legendas ao vídeo, se o site tiver.
    #[serde(default)]
    pub subtitles: bool,
    /// Altura do vídeo baixado, informada pelo `yt-dlp`.
    #[serde(default)]
    pub height: Option<u32>,
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Metadata {
    pub title: Arc<str>,
    pub author: Option<Arc<str>>,
    #[serde(default)]
    pub thumbnail_url: Option<Arc<str>>,
    /// Duração em segundos, quando a fonte informa (o oEmbed do `YouTube` não informa).
    #[serde(default)]
    pub duration: Option<f64>,
    /// Resoluções disponíveis, da maior para a menor. `None` quando a consulta não listou os
    /// formatos (oEmbed ou cache antigo).
    #[serde(default)]
    pub qualities: Option<Arc<[QualityOption]>>,
    /// Altura do formato escolhido pelo `yt-dlp`, durante o download.
    #[serde(default)]
    pub height: Option<u32>,
}

#[derive(Clone, Debug)]
pub enum Preview {
    Loading,
    Ready(Metadata),
    Failed(String),
}

pub fn youtube_thumbnail(url: &str) -> Option<Arc<str>> {
    let id = url.strip_prefix("https://www.youtube.com/watch?v=")?;
    (id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)))
    .then(|| Arc::from(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")))
}

/// Indica se vale consultar a prévia enquanto o usuário digita: um link válido com domínio
/// completo, para não consultar `https://y` no meio de `youtube.com`.
pub fn previewable(input: &str) -> bool {
    video_url(input).is_ok_and(|url| {
        url.host_str()
            .and_then(|host| host.rsplit_once('.'))
            .is_some_and(|(name, tld)| !name.is_empty() && tld.len() >= 2)
    })
}

pub fn video_url(input: &str) -> Result<Url> {
    let input = input.trim();
    ensure!(
        !input.is_empty() && input.len() <= 8192 && !input.chars().any(char::is_control),
        "Informe um link válido."
    );
    let url = match input.split_once("://") {
        Some(_) => Url::parse(input),
        None => Url::parse(&format!("https://{input}")),
    }?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        bail!("Use um link HTTP ou HTTPS sem credenciais.");
    }

    let id = match url.host_str() {
        Some("youtu.be" | "www.youtu.be") => url
            .path_segments()
            .and_then(|mut path| path.next())
            .map(str::to_owned),
        Some("youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com") => {
            if url.path() == "/watch" {
                url.query_pairs()
                    .find(|(key, _)| key == "v")
                    .map(|(_, value)| value.into_owned())
            } else {
                url.path_segments().and_then(|mut path| match path.next() {
                    Some("shorts" | "embed" | "v" | "live") => path.next().map(str::to_owned),
                    _ => None,
                })
            }
        }
        _ => None,
    };
    match id {
        Some(id)
            if id.len() == 11
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)) =>
        {
            // Fast path: already canonical YouTube watch URL with no extra parameters/fragment.
            if url
                .as_str()
                .strip_prefix("https://www.youtube.com/watch?v=")
                == Some(id.as_str())
            {
                return Ok(url);
            }
            Ok(Url::parse(&format!(
                "https://www.youtube.com/watch?v={id}"
            ))?)
        }
        _ => Ok(url),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_settings_use_the_fragment_default() -> Result<()> {
        let settings: Settings = toml::from_str("output_folder = '/media'\nmax_parallel = 8")?;
        assert_eq!(settings.output_folder, PathBuf::from("/media"));
        assert_eq!(settings.concurrent_fragments, DEFAULT_CONCURRENT_FRAGMENTS);
        assert!(settings.auto_update);
        assert_eq!(settings.default_format, Format::Video);
        Ok(())
    }

    #[test]
    fn recommends_the_largest_quality_up_to_1080p() {
        let options = |heights: &[u32]| -> Vec<QualityOption> {
            heights
                .iter()
                .map(|height| QualityOption {
                    height: *height,
                    size: None,
                })
                .collect()
        };
        assert_eq!(
            recommended_height(&options(&[2160, 1440, 1080, 720])),
            Some(1080)
        );
        assert_eq!(recommended_height(&options(&[720, 480])), Some(720));
        assert_eq!(recommended_height(&options(&[2160, 1440])), Some(1440));
        assert_eq!(recommended_height(&[]), None);
        assert_eq!(DefaultQuality::P720.max_height(), Some(720));
        assert_eq!(DefaultQuality::Ask.max_height(), None);
    }

    #[test]
    fn falls_back_to_all_when_filters_hide_or_empty() {
        assert_eq!(Filter::Failed.or_all(5, 1), Filter::Failed);
        assert_eq!(Filter::Failed.or_all(5, 0), Filter::All);
        assert_eq!(Filter::Completed.or_all(4, 4), Filter::All);
        assert_eq!(Filter::All.or_all(0, 0), Filter::All);
    }

    #[test]
    fn filters_and_searches_downloads() {
        let item = Download {
            id: 1,
            url: "https://example.org/clip".into(),
            format: Format::Video,
            folder: Path::new("/media").into(),
            title: Some("Aula de Música".into()),
            thumbnail_url: None,
            status: Status::Failed("ERROR: falhou".into()),
            progress: 0,
            created_at: None,
            finished_at: None,
            duration: None,
            speed: None,
            eta: None,
            file: FileState::Unknown,
            max_height: None,
            subtitles: false,
            height: None,
        };
        assert!(Filter::All.accepts(&item.status));
        assert!(Filter::Failed.accepts(&item.status));
        assert!(!Filter::Completed.accepts(&item.status));
        assert!(!Filter::Active.accepts(&item.status));
        assert!(Filter::Active.accepts(&Status::Pending));
        assert!(matches_query(&item, "  música "));
        assert!(matches_query(&item, "EXAMPLE.org"));
        assert!(matches_query(&item, ""));
        assert!(!matches_query(&item, "outro"));
    }

    #[test]
    fn normalizes_youtube_and_preserves_other_query_parameters() -> Result<()> {
        let expected = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        for url in [
            "youtu.be/dQw4w9WgXcQ?t=12",
            "https://m.youtube.com/shorts/dQw4w9WgXcQ?si=123",
            "https://www.youtube.com/watch?list=123&v=dQw4w9WgXcQ",
        ] {
            assert_eq!(video_url(url)?.as_str(), expected);
        }
        let other = "https://example.org/video?token=a%2Fb&start=12";
        assert_eq!(video_url(other)?.as_str(), other);
        Ok(())
    }

    #[test]
    fn parses_and_steps_concurrent_fragments_within_limits() {
        assert_eq!(parse_concurrent_fragments(" 8 "), Some(8));
        assert_eq!(parse_concurrent_fragments("0"), None);
        assert_eq!(parse_concurrent_fragments("33"), None);
        assert_eq!(parse_concurrent_fragments("abc"), None);
        assert_eq!(step_concurrent_fragments("8", true), 9);
        assert_eq!(step_concurrent_fragments("1", false), 1);
        assert_eq!(step_concurrent_fragments("32", true), 32);
        assert_eq!(step_concurrent_fragments("99", false), 32);
        assert_eq!(
            step_concurrent_fragments("", true),
            DEFAULT_CONCURRENT_FRAGMENTS + 1
        );
    }

    #[test]
    fn previews_only_complete_links() {
        assert!(previewable("https://youtu.be/dQw4w9WgXcQ"));
        assert!(previewable("example.org/video"));
        assert!(!previewable("youtube"));
        assert!(!previewable("youtube.c"));
        assert!(!previewable("https://a"));
        assert!(!previewable(""));
    }

    #[test]
    fn rejects_unsupported_schemes_and_credentials() {
        for url in [
            "file:///etc/passwd",
            "ftp://example.org",
            "https://a:b@example.org",
            "",
        ] {
            assert!(video_url(url).is_err());
        }
    }

    #[test]
    fn format_extension_matches_expected_containers() {
        assert_eq!(Format::Video.extension(), "mp4");
        assert_eq!(Format::Audio.extension(), "mp3");
    }
}
