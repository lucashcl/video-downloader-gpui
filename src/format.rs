//! Textos da interface derivados dos dados: datas, tamanhos, tempos e erros.
//!
//! As datas usam o deslocamento UTC local informado pelo worker, sem depender de
//! uma biblioteca de fuso horário.

use std::borrow::Cow;
use std::fmt::Write as _;

const DAY: i64 = 86_400;

/// Grupo de data da lista de downloads, na ordem em que aparece.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DayGroup {
    Today,
    Yesterday,
    ThisWeek,
    Older,
}

impl DayGroup {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Today => "Hoje",
            Self::Yesterday => "Ontem",
            Self::ThisWeek => "Esta semana",
            Self::Older => "Mais antigos",
        }
    }
}

const fn local_day(timestamp: i64, offset: i64) -> i64 {
    timestamp.saturating_add(offset).div_euclid(DAY)
}

/// Classifica um instante em relação a `now`. A semana começa na segunda-feira.
#[must_use]
pub fn day_group(timestamp: Option<i64>, now: i64, offset: i64) -> DayGroup {
    let Some(timestamp) = timestamp else {
        return DayGroup::Older;
    };
    let today = local_day(now, offset);
    let day = local_day(timestamp, offset);
    // 1970-01-01 foi uma quinta-feira; 0 = segunda-feira.
    let week_start = today - (today + 3).rem_euclid(7);
    match today.saturating_sub(day) {
        ..=0 => DayGroup::Today,
        1 => DayGroup::Yesterday,
        _ if day >= week_start => DayGroup::ThisWeek,
        _ => DayGroup::Older,
    }
}

/// Converte dias desde 1970-01-01 em (ano, mês, dia), pelo algoritmo de Howard Hinnant.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// `22:30`, no horário local.
#[must_use]
pub fn time(timestamp: i64, offset: i64) -> String {
    let seconds = timestamp.saturating_add(offset).rem_euclid(DAY);
    format!("{:02}:{:02}", seconds / 3_600, seconds % 3_600 / 60)
}

/// `14/12/2026 às 22:30`, no horário local.
#[must_use]
pub fn date_time(timestamp: i64, offset: i64) -> String {
    let local = timestamp.saturating_add(offset);
    let (year, month, day) = civil_from_days(local.div_euclid(DAY));
    let seconds = local.rem_euclid(DAY);
    format!(
        "{day:02}/{month:02}/{year} às {:02}:{:02}",
        seconds / 3_600,
        seconds % 3_600 / 60
    )
}

/// Quando terminou, como na lista compacta: `agora` ou `há 12 min` na última hora do mesmo
/// dia; nos demais casos (mesmo dia há 1 h ou mais, ontem e anteriores), apenas a hora `09:15`.
#[must_use]
pub fn when(timestamp: i64, now: i64, offset: i64) -> String {
    let elapsed = now.saturating_sub(timestamp);
    if day_group(Some(timestamp), now, offset) == DayGroup::Today && (0..3_600).contains(&elapsed) {
        return match elapsed {
            0..60 => "agora".into(),
            _ => format!("há {} min", elapsed / 60),
        };
    }
    time(timestamp, offset)
}

/// Escreve tamanho legível em unidades binárias (`512 B`, `1,5 KB`, `45,3 MB`) em `buf`.
#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "file sizes are non-negative and formatted to one decimal place for display"
)]
fn write_size(buf: &mut String, bytes: u64) {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        let _ = write!(buf, "{bytes} B");
        return;
    }
    let mut value = bytes as f64 / 1024.;
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    let tenths = (value * 10.).round() as u64;
    let _ = write!(buf, "{},{} {}", tenths / 10, tenths % 10, UNITS[unit]);
}

/// Tamanho legível em unidades binárias: `512 B`, `1,5 KB`, `45,3 MB`.
#[must_use]
pub fn size(bytes: u64) -> String {
    let mut out = String::with_capacity(12);
    write_size(&mut out, bytes);
    out
}

#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "bytes_per_second is checked finite and non-negative before casting"
)]
pub fn speed(bytes_per_second: f64) -> Option<String> {
    (bytes_per_second.is_finite() && bytes_per_second >= 0.).then(|| {
        let mut out = String::with_capacity(14);
        write_size(&mut out, bytes_per_second as u64);
        out.push_str("/s");
        out
    })
}

/// Resumo do cache de miniaturas: `7 miniaturas, 1,2 MB de 16,0 MB.`
#[must_use]
pub fn thumbnail_cache(count: usize, bytes: u64, limit: u64) -> String {
    match count {
        0 => "Nenhuma miniatura salva.".into(),
        1 => format!("1 miniatura, {} de {}.", size(bytes), size(limit)),
        _ => format!("{count} miniaturas, {} de {}.", size(bytes), size(limit)),
    }
}

/// Tempo restante estimado: `cerca de 1 min restante`, `cerca de 3 min restantes`.
#[must_use]
pub fn remaining(seconds: u64) -> String {
    match seconds {
        1 => "cerca de 1 s restante".into(),
        0..60 => format!("cerca de {seconds} s restantes"),
        60..3_600 => {
            let minutes = seconds.div_ceil(60);
            if minutes == 1 {
                "cerca de 1 min restante".into()
            } else {
                format!("cerca de {minutes} min restantes")
            }
        }
        _ => format!(
            "cerca de {} h {:02} min restantes",
            seconds / 3_600,
            seconds % 3_600 / 60
        ),
    }
}

/// Rótulo de uma resolução: `"1080p"`.
#[must_use]
pub fn height_label(height: u32) -> String {
    format!("{height}p")
}

/// Duração de mídia: `3:07` ou `1:02:03`.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "seconds is checked finite and non-negative before rounding and casting"
)]
pub fn duration(seconds: f64) -> Option<String> {
    if !seconds.is_finite() || seconds < 0. {
        return None;
    }
    let total = seconds.round() as u64;
    let (hours, minutes, seconds) = (total / 3_600, total % 3_600 / 60, total % 60);
    Some(if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    })
}

/// Causas comuns de falha do `yt-dlp`, em linguagem simples. A primeira que casar vence.
const KNOWN_ERRORS: &[(&[&str], &str)] = &[
    (&["private video", "video is private"], "O vídeo é privado."),
    // Before "is not available", which it also contains.
    (
        &["requested format is not available"],
        "A qualidade escolhida não está disponível para este vídeo.",
    ),
    (
        &["confirm your age", "age-restricted", "age restricted"],
        "O vídeo tem restrição de idade e exige login.",
    ),
    (
        &["not a bot"],
        "O site pediu login para confirmar que você não é um robô. Tente mais tarde.",
    ),
    (
        &["members-only", "join this channel"],
        "O vídeo é exclusivo para membros do canal.",
    ),
    (
        &[
            "video unavailable",
            "is unavailable",
            "is not available",
            "has been removed",
            "http error 404",
        ],
        "O vídeo não está disponível ou foi removido.",
    ),
    (&["http error 403"], "O site recusou o acesso ao vídeo."),
    (
        &["unsupported url"],
        "Este link não é de um site compatível.",
    ),
    (&["is not a valid url"], "O link é inválido."),
    (
        &[
            "unable to download webpage",
            "failed to resolve",
            "name or service not known",
            "name resolution",
            "network is unreachable",
            "connection refused",
            "connection reset",
            "timed out",
            "getaddrinfo",
            "tempo limite",
        ],
        "Sem conexão com o site. Verifique a internet e tente de novo.",
    ),
    (
        &["ffmpeg not found", "ffprobe and ffmpeg not found"],
        "O ffmpeg não foi encontrado. Instale-o em Configurações › Ferramentas.",
    ),
    (&["no space left"], "Não há espaço livre no disco."),
    (
        &["permission denied"],
        "Sem permissão para gravar na pasta de saída.",
    ),
];

fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    let needle = needle.as_bytes();
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Resume um erro numa frase: a causa em linguagem simples quando é conhecida, senão a
/// primeira linha sem os prefixos do `yt-dlp`.
#[must_use]
pub fn error_summary(error: &str) -> Cow<'static, str> {
    if let Some((_, text)) = KNOWN_ERRORS.iter().find(|(patterns, _)| {
        patterns
            .iter()
            .any(|pattern| contains_ascii_ignore_case(error, pattern))
    }) {
        return Cow::Borrowed(text);
    }
    let line = error
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Erro desconhecido.");
    let mut text = line.strip_prefix("ERROR:").unwrap_or(line).trim_start();
    // `[youtube] dQw4w9WgXcQ: Video unavailable` → `Video unavailable`.
    if text.starts_with('[')
        && let Some((_, rest)) = text.split_once("] ")
    {
        text = rest;
        if let Some((id, rest)) = text.split_once(": ")
            && !id.contains(' ')
        {
            text = rest;
        }
    }
    let mut summary: String = text.chars().take(160).collect();
    if summary.len() < text.len() {
        summary.push('…');
    }
    Cow::Owned(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-14 (segunda-feira) 12:00 UTC.
    const MONDAY_NOON: i64 = 1_797_249_600;
    const BRT: i64 = -3 * 3_600;

    #[test]
    fn groups_by_local_day_and_week() {
        let now = MONDAY_NOON + 2 * DAY; // quarta-feira
        assert_eq!(day_group(Some(now - 60), now, BRT), DayGroup::Today);
        assert_eq!(day_group(Some(now - DAY), now, BRT), DayGroup::Yesterday);
        assert_eq!(day_group(Some(MONDAY_NOON), now, BRT), DayGroup::ThisWeek);
        assert_eq!(
            day_group(Some(MONDAY_NOON - DAY), now, BRT),
            DayGroup::Older
        );
        assert_eq!(day_group(None, now, BRT), DayGroup::Older);
        // 01:00 UTC de terça ainda é segunda-feira em Brasília.
        let late = MONDAY_NOON + 13 * 3_600;
        assert_eq!(day_group(Some(MONDAY_NOON), late, BRT), DayGroup::Today);
        assert_eq!(day_group(Some(MONDAY_NOON), late, 0), DayGroup::Yesterday);
    }

    #[test]
    fn formats_local_dates() {
        assert_eq!(date_time(MONDAY_NOON, BRT), "14/12/2026 às 09:00");
        assert_eq!(date_time(0, 0), "01/01/1970 às 00:00");
        assert_eq!(date_time(951_782_400, 0), "29/02/2000 às 00:00");
    }

    #[test]
    fn describes_recent_times_relatively() {
        let now = MONDAY_NOON;
        assert_eq!(when(now - 20, now, BRT), "agora");
        assert_eq!(when(now - 12 * 60, now, BRT), "há 12 min");
        assert_eq!(when(now - 2 * 3_600, now, BRT), "07:00");
        assert_eq!(when(now - DAY, now, BRT), "09:00");
        assert_eq!(when(now - 3 * DAY, now, BRT), "09:00");
    }

    #[test]
    fn summarizes_thumbnail_cache() {
        assert_eq!(thumbnail_cache(0, 0, 16 << 20), "Nenhuma miniatura salva.");
        assert_eq!(
            thumbnail_cache(1, 1_536, 16 << 20),
            "1 miniatura, 1,5 KB de 16,0 MB."
        );
        assert_eq!(
            thumbnail_cache(7, 1_536, 16 << 20),
            "7 miniaturas, 1,5 KB de 16,0 MB."
        );
    }

    #[test]
    fn formats_sizes_speeds_and_times() {
        assert_eq!(size(512), "512 B");
        assert_eq!(size(1_536), "1,5 KB");
        assert_eq!(size(47_500_000), "45,3 MB");
        assert_eq!(speed(3_355_443.).as_deref(), Some("3,2 MB/s"));
        assert_eq!(speed(f64::NAN), None);
        assert_eq!(remaining(1), "cerca de 1 s restante");
        assert_eq!(remaining(45), "cerca de 45 s restantes");
        assert_eq!(remaining(60), "cerca de 1 min restante");
        assert_eq!(remaining(130), "cerca de 3 min restantes");
        assert_eq!(remaining(3_900), "cerca de 1 h 05 min restantes");
        assert_eq!(duration(187.4).as_deref(), Some("3:07"));
        assert_eq!(duration(3_723.).as_deref(), Some("1:02:03"));
    }

    #[test]
    fn summarizes_yt_dlp_errors() {
        assert_eq!(
            error_summary("ERROR: [youtube] dQw4w9WgXcQ: Video unavailable"),
            "O vídeo não está disponível ou foi removido."
        );
        assert_eq!(
            error_summary(
                "ERROR: [youtube] abc: Private video. Sign in if you've been granted access"
            ),
            "O vídeo é privado."
        );
        assert_eq!(
            error_summary(
                "\nERROR: Unable to download webpage: <urlopen error [Errno -2] Name or service not known>\nmore"
            ),
            "Sem conexão com o site. Verifique a internet e tente de novo."
        );
        assert_eq!(
            error_summary("ERROR: [generic] '%%' is not a valid URL"),
            "O link é inválido."
        );
        assert_eq!(
            error_summary("ERROR: [youtube] zz: Video unavailable. This video is private"),
            "O vídeo é privado."
        );
        assert_eq!(
            error_summary("ERROR: [youtube] zz: This video is unavailable"),
            "O vídeo não está disponível ou foi removido."
        );
        assert_eq!(
            error_summary("ERROR: [vimeo] 123: Something odd happened"),
            "Something odd happened"
        );
        assert_eq!(
            error_summary("ERROR: [youtube] abc: Requested format is not available"),
            "A qualidade escolhida não está disponível para este vídeo."
        );
        assert_eq!(
            error_summary("Download interrompido ao fechar o aplicativo."),
            "Download interrompido ao fechar o aplicativo."
        );
        assert!(error_summary(&"x".repeat(400)).ends_with('…'));
    }
}
