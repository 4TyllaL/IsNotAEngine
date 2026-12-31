# Auditoria do Content Hub V1

## Baseline

Branch original `main`, base `012d208`, origin `4TyllaL/IsNotAEngine`. Desenvolvimento em `feature/wallpaper-content-hub-v1`. O workspace continha 93 arquivos modificados (80 apenas com diferenças de fim de linha), seis arquivos novos e nenhum arquivo no índice. Entre as mudanças materiais estavam recuperação, colagem, arte, importação e mídias. Nenhuma atualização remota funcional foi encontrada. `docs/internal/updater-design.md` descreve um futuro atualizador do executável, independente deste projeto.

| Verificação inicial | Resultado |
| --- | --- |
| cargo check --locked | Passou |
| cargo clippy --locked --all-targets -- -D warnings | Passou |
| cargo test --locked | Falhas preexistentes em testes com WebView2 e HTTP da IA, ver relatório final |
| cargo audit | Bloqueado na atualização da base RustSec pelo sandbox |
| cargo build --release --locked | Passou, 8.235.520 bytes para o executável |

## Integração

| Área | Implementação local auditada |
| --- | --- |
| Catálogo e resolução | `wallpaper/catalog.rs` compila 17 entradas HLSL/HTML. Resolve IDs e caminhos antigos por stem. `factory.rs` oferece vídeos empacotados com IDs `video:`. `manager.rs` seleciona a superfície e restaura o wallpaper anterior se a troca falhar. |
| Persistência | `config.rs` lê TOML da pasta de dados, preserva backups e guarda specs por tela, títulos, parâmetros e favoritos. Playlist e agenda referenciam os mesmos specs. O motor usa chaves estáveis de monitor ao mapear telas reconectadas. |
| Importação | `import.rs` copia para a biblioteca local, resolve dentro da pasta e usa a lixeira na remoção. Pacotes importados `.livewallpaper` têm extração própria. O Hub tem contrato mais estreito e armazenamento separado. |
| Previews | `studio/window.rs` responde no protocolo local. Shaders embutidos têm frames renderizados pelo backend. HTML importado usa iframe sandbox, arquivos de imagem e vídeo são servidos localmente. |
| IPC | Wry filtra a origem do documento do Studio. Callbacks ligam a janela à fila de comandos da engine. O pipe de controle e a bandeja também usam specs. |
| Código externo | `web.rs` aplica CSP e isolamento em WebView2. A criação por diretório mantém sem privilégios de conteúdo embutido. `shader.rs`, `compiler_worker.rs` e `render/cost.rs` isolam a compilação e avaliam custo antes da aplicação. Imagem e vídeo usam WIC e Media Foundation. |
| Rede | `ai/http.rs` usa ureq e tem fluxos próprios de autenticação. O Hub usa agente separado e endereços fixos. |
| Distribuição e i18n | MSVC estável, CI Windows e auditoria RustSec. Inno Setup e MSIX incluem o executável e os recursos de distribuição. O MSIX tem identidade detectável em execução. `i18n.rs` e os dicionários PT-BR/EN-US fornecem textos ao Studio. |
