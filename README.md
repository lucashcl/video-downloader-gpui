# VideoDownloader Desktop em Rust

Port desktop do VideoDownloader. A fila baixa vídeos em MP4 e extrai áudio em MP3 com
`yt-dlp` e `ffmpeg`. É possível consultar título, duração e as resoluções disponíveis antes
de enfileirar, escolher a qualidade e incorporar legendas, cancelar, tentar novamente, abrir a
pasta do resultado e gerenciar o histórico. A tela de configurações permite escolher a pasta
de saída, o formato e a qualidade padrão (Melhor, 1080p, 720p ou Perguntar) e baixar de 1 a
32 fragmentos por download
(`yt-dlp --concurrent-fragments`, para DASH/HLS). A fila executa até quatro downloads
independentemente desse ajuste. Configurações antigas usam o padrão de quatro fragmentos
até que o ajuste seja salvo.

## Capturas de tela

### Tela principal e histórico de downloads

![Tela principal com campo de link, filtros, busca e histórico de downloads](docs/screenshots/downloads.png)

### Prévia do vídeo e escolha de qualidade

![Prévia do vídeo com miniatura, resoluções disponíveis, opção de legendas e pasta de saída](docs/screenshots/preview.png)

### Configurações e ferramentas

![Tela de configurações com pasta de saída, formato, qualidade padrão, conexões simultâneas e status de yt-dlp e ffmpeg](docs/screenshots/settings.png)

## Executar no Fedora

Use Rust 1.92 ou mais recente e mantenha `yt-dlp` e `ffmpeg` no `PATH`. O `ffmpeg`
precisa ter suporte à codificação MP3. Para compilar a interface GPUI no Fedora, instale
as dependências de desenvolvimento do sistema.

```nu
sudo dnf install gcc-c++ cmake pkgconf-pkg-config fontconfig-devel freetype-devel libxcb-devel libxkbcommon-devel libxkbcommon-x11-devel wayland-devel vulkan-loader
```

A partir da raiz do repositório, rode:

```nu
cargo run --locked --release --manifest-path rust-desktop/Cargo.toml
```

## Gerar builds com Task

Execute os comandos em `rust-desktop/` com o Go Task instalado.

- **Linux x86_64.** Instale as dependências de compilação do Fedora listadas acima
  e tenha `curl` no `PATH`. A tarefa baixa uma versão fixa do linuxdeploy na
  primeira execução e gera `dist/VideoDownloader-x86_64.AppImage`. O AppImage usa
  a glibc e a pilha gráfica do sistema. Para distribuir em uma versão mais antiga
  do Linux, gere e teste o pacote na distribuição mais antiga que pretende suportar.

  ```nu
  task build:linux
  ```

- **Windows x64.** Use um ambiente de desenvolvimento nativo do Visual Studio
  com o workload de C++ para desktop, CMake e o Windows SDK com `fxc.exe`.
  Instale o alvo Rust MSVC. A tarefa gera o executável portátil
  `dist/VideoDownloader-x64.exe`.

  ```nu
  rustup target add x86_64-pc-windows-msvc
  task build:windows
  ```

Em ambos os sistemas, disponibilize `yt-dlp` e `ffmpeg` no `PATH` para fazer
downloads e conversões.

## Dados e comportamento

- No Linux, o port armazena `config.toml` em `$XDG_CONFIG_HOME/videodownloaderrust/`
  e `downloads.sqlite3` em `$XDG_DATA_HOME/videodownloaderrust/`. Os padrões XDG são
  `~/.config` e `~/.local/share`. O port tem dados próprios e começa com o histórico vazio.
- A lista de downloads carrega o histórico aos poucos e separa a remoção do registro da exclusão confirmada do arquivo.
  Ao reabrir, itens interrompidos ficam disponíveis para nova tentativa. Arquivos parciais
  podem ficar na pasta de saída para o `yt-dlp` retomar quando possível.
- O port executa o `yt-dlp` com argumentos explícitos e ignora a configuração e os plugins
  globais dessa ferramenta. Opções locais como cookies e plugins personalizados exigiriam
  suporte correspondente no port.
- A consulta de metadados usa o oEmbed do YouTube, com fallback para o `yt-dlp`. Com a
  qualidade padrão "Perguntar", a prévia consulta sempre o `yt-dlp`, que lista as resoluções. O cache
  SQLite expira em sete dias e guarda até 500 entradas.
- A implementação atual cobre as telas e o fluxo principal no Linux. Preferências
  de notificações, telemetria, importação de dados do Kotlin e instaladores estão fora desta
  versão. As rotas de execução e cancelamento para Windows estão previstas no código,
  com validação pendente nessa plataforma.

## Bibliotecas

| Biblioteca | Uso no port |
| --- | --- |
| `gpui-kit` | Reexporta GPUI e reúne campos de texto, botões e demais componentes da interface desktop. |
| `tokio` e `process-wrap` | Executam tarefas e subprocessos com cancelamento por grupo de processos Unix ou Job Object Windows. |
| `reqwest` | Cliente HTTP reutilizável para o oEmbed e as miniaturas. |
| `image` | Decodifica e redimensiona miniaturas JPEG, PNG e WebP. |
| `rusqlite` | SQLite embarcado para histórico e cache. |
| `serde`, `serde_json` e `toml` | Serialização de metadados, registros e configurações. |
| `directories` e `tempfile` | Localizam as pastas do usuário e gravam o TOML com substituição atômica. |
| `anyhow` e `open` | Acrescentam contexto a erros e abrem a pasta no gerenciador de arquivos. |

O código próprio proíbe `unsafe`. Um worker separado possui a conexão SQLite e recebe
comandos por canal limitado. A saída dos subprocessos é lida em buffers limitados e o
progresso é agrupado antes de chegar à interface.

## Testes

```nu
cargo fmt --manifest-path rust-desktop/Cargo.toml -- --check
cargo clippy --locked --manifest-path rust-desktop/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path rust-desktop/Cargo.toml
cargo test --locked --manifest-path rust-desktop/Cargo.toml -- --ignored
```

O teste de integração requer `yt-dlp` e `ffmpeg`. Ele gera um clipe temporário e o serve
em loopback para exercitar a fila, cancelamento, nova tentativa, MP4, MP3, metadados e
persistência no SQLite.
