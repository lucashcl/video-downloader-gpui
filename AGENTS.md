# VideoDownloader Desktop em Rust

Estas orientações se aplicam a `rust-desktop/`. O port é um aplicativo desktop independente. Use o projeto Kotlin/Compose Multiplatform como referência de interface e comportamento. Restrinja as mudanças do port a esta pasta, com seu próprio `Cargo.lock` e dados de execução. As convenções de shell do ambiente continuam valendo. Execute comandos da ferramenta em Bash e apresente comandos ao usuário em Nushell.

## Ambiente

- Rust 1.92 ou mais recente, edição 2024, com Cargo e GPUI Kit. Use as versões do `Cargo.lock` para compilar e testar.
- O alvo validado é Fedora Linux com GNOME. A janela deve funcionar em Wayland e X11. O GPUI Kit desenha a barra de título quando a janela usa decoração do lado do cliente, com controles de janela conforme o suporte do compositor.
- `yt-dlp` e `ffmpeg` devem estar no `PATH`. O `ffmpeg` precisa oferecer codificação MP3. Veja o [README](README.md) para os pacotes DNF, incluindo `libxkbcommon-x11-devel`, exigido na linkedição.

## Onde trabalhar

| Arquivo | Responsabilidade |
| --- | --- |
| `src/main.rs` | Inicialização do GPUI Kit, opções de janela, single-instance e bandeja do sistema. |
| `src/ui/` (`mod.rs`, `theme.rs`, `components.rs`, `downloads.rs`, `preview.rs`, `details.rs`, `settings.rs`), `src/assets.rs` e `assets/` | Tema, componentes reutilizáveis, telas, modais e ícones tipados. |
| `src/model.rs` e `src/format.rs` | Modelos, validação de configurações, normalização de URLs e formatação de exibição. |
| `src/paths.rs` e `src/http.rs` | Identificador/pastas do aplicativo e leitura HTTP com limite de tamanho. |
| `src/worker.rs` | Fila em Tokio, canal de comandos da UI e snapshots. |
| `src/media.rs` | Argumentos, progresso e cancelamento do `yt-dlp`, além da consulta oEmbed e seu fallback. |
| `src/store.rs` | Histórico, cache de metadados e cache de miniaturas (`BLOB`) em SQLite, configurações em TOML e recuperação de downloads interrompidos. |
| `src/tools.rs` | Detecção, instalação (GitHub: `yt-dlp/yt-dlp` e `BtbN/FFmpeg-Builds`, com SHA-256) e atualização em segundo plano do `yt-dlp` e do `ffmpeg` em `<dados locais>/bin`, que têm prioridade sobre o `PATH`. |
| `src/thumbnail.rs` | Download com `reqwest`, limites de leitura e decodificação de miniaturas com `image`. |

## Ao alterar o port

- Preserve o fluxo `UI → Request → worker → Snapshot`. O worker possui a conexão SQLite, limita os downloads e agrupa progresso. Mantenha rede, disco, subprocessos e decodificação fora da thread da interface. O código próprio proíbe `unsafe`.
- Mantenha `concurrent_fragments` entre 1 e 32 e passe o valor ao `yt-dlp --concurrent-fragments` por download DASH/HLS. A fila tem um limite independente de quatro downloads. TOMLs antigos com `max_parallel` preservam a pasta de saída e recebem o padrão de quatro fragmentos.
- Invoque o `yt-dlp` com argumentos explícitos, sem shell. Preserve o cancelamento da árvore do subprocesso via `process-wrap` e os limites de leitura de saída. O histórico separa a remoção do registro da exclusão confirmada do arquivo.
- Mantenha os dados do port no namespace próprio `videodownloaderrust` no Linux. Preserve a leitura de registros antigos ao adicionar campos persistidos.
- Para mudanças de UI, confira o fluxo correspondente no KMP. Na tela inicial, campo de URL, seletor Vídeo/Áudio e botão Baixar têm 40 px de altura e ficam alinhados. A confirmação se atualiza quando chegam os metadados e a miniatura. Preserve o espaço reservado quando a imagem estiver indisponível.

O `ffmpeg` gerenciado só é instalado no Windows. A atualização do `yt-dlp` é baixada para `yt-dlp.new` e só substitui o binário quando nenhum download ou consulta o usa. O teste `installs_and_detects_yt_dlp_from_github` usa a rede e deve rodar com `PATH` sem `yt-dlp` e `XDG_DATA_HOME` temporário.

## Executar e validar

A partir de `rust-desktop/`:

```nu
cargo run --locked --release
cargo fmt -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked -- --ignored
```

Adicione testes focados ao introduzir lógica nova. O teste de integração ignorado por padrão está em `src/worker/integration_tests.rs` e requer `yt-dlp` e `ffmpeg` reais. Ele gera um clipe temporário e usa um servidor local. Para mudanças de layout ou decoração, valide também na janela.
