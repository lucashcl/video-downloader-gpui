//! Identificador do aplicativo e resolução centralizada de pastas locais.

use directories::ProjectDirs;

/// Identificador estável usado em `app_id`, mutex do Windows e diretórios de dados.
pub const APP_ID: &str = "dev.lucashcl.VideoDownloaderRust";

pub fn project_dirs() -> Option<ProjectDirs> {
    ProjectDirs::from("dev", "lucashcl", "VideoDownloaderRust")
}
