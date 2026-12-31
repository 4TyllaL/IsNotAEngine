# Relatório de implementação

## Escopo

- **IAE-HUB-001** Auditoria e baseline em [AUDIT.md](AUDIT.md).
- **IAE-HUB-002 a 005** Contrato V1, confiança Ed25519, transporte HTTPS, verificação e instalação versionada em `src/content_hub/`.
- **IAE-HUB-006 a 008** Registro oficial na engine, integração de monitor, playlist e agenda, Studio em PT-BR e EN-US, preferências, badge e tooltip de bandeja.
- **IAE-HUB-009** CLI `content-publisher`, duas demonstrações, schemas e workflow de validação exportável em `tools/content-repository-template/`.
- **IAE-HUB-010 a 011** Testes locais, verificação no CI, documentação de publicação e revisão final.

O projeto reutiliza serde, serde_json, ureq, zip e png. `ring` e `semver` agora são dependências diretas para Ed25519/SHA-256 e comparação de versões. Já estavam no lockfile, que ganhou apenas as duas referências diretas.

## Verificações

| Verificação | Resultado |
| --- | --- |
| `cargo check --locked` e `cargo clippy --locked --all-targets -- -D warnings` | Passaram |
| `cargo test --locked --test content_hub --test content_publisher` | 7 passaram, 0 falhas e 0 ignorados |
| Testes direcionados da engine | Resolução de IDs, migração por monitor, catálogo de idiomas, compilador isolado, custo de shaders e restrições web verificados |
| `cargo test --locked` | O teste existente de abertura do Studio ficou bloqueado em WebView2, como na baseline. A execução diagnóstica com esse teste filtrado registrou 237 sucessos, 11 falhas preexistentes (10 em IA/HTTP e uma na troca para WebView2) e 6 ignorados preexistentes. Testes direcionados do Hub foram executados separadamente. |
| `cargo build --release --locked` | Executável e publicador compilados com MSVC |
| `cargo audit` | Atualização da base bloqueada pelo sandbox. Com a base RustSec local, o lockfile original e o da feature apresentaram os mesmos 13 alertas de vulnerabilidade e 12 avisos. A indisponibilidade da trava do índice também limitou a checagem de crates removidos. |
| Formatação e JavaScript | rustfmt nos módulos novos e node --check nos scripts novos e no script inline |
| MSIX | MakeAppx gerou o pacote local sem assinatura. Instalação, WACK e aprovação da Store pendentes. |
| Studio interativo | Fluxo visual, aplicação em monitor físico e validação online em GitHub pendentes. A sessão de teste exibiu um erro do processo WebView2. |

## Medições e riscos

A baseline de release do workspace foi de 8.235.520 bytes para o executável. A medição final com o Hub foi de 8.832.000 bytes, acréscimo de 596.480 bytes (7,2%). O Shader Lab compilou **Órbitas de Ardósia** em 56,9 ms e mediu 0,08 ms de GPU para um frame de prévia de 640 × 360. A medição da prévia inclui o renderer e não mede o impacto do Hub durante o uso normal. O render loop ficou sem chamadas HTTP ou processamento por frame de catálogo.

O build de produção precisa da chave pública e da infraestrutura de conteúdo. O pacote MSIX mantém o Hub oficial em formatos passivos até certificação. Confirme disponibilidade e TLS com a base de segurança atualizada, o fluxo interativo em Windows e o desempenho com mídia real. Veja [SECURITY.md](SECURITY.md) e [RELEASE-CHECKLIST.md](RELEASE-CHECKLIST.md).

Artefatos locais em `target/release/IsNotAEngine.exe` e `target/release/content-publisher.exe`. O GitHub CLI retornou token inválido para a conta configurada. A revisão automática também bloqueou o push por exigir autorização direta para o envio do código. O conector do GitHub autenticou a conta, mas retornou HTTP 403 na consulta de permissões do repositório. A branch e os commits permanecem locais.
