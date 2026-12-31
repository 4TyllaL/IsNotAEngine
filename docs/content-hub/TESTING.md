# Testes

```powershell
cargo check --locked
cargo test --locked --test content_hub --test content_publisher
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --release --locked
cargo audit
node --check src/studio/content_hub.js
```

O transporte injetável fornece catálogo, assinatura, redirect, pacote e falhas sem GitHub. O teste principal usa as duas demonstrações, assina a baseline e uma atualização, verifica ETag, aplica as operações de armazenamento, reabre o registro offline e testa remoção. O publicador cria uma chave efêmera, gera os ZIPs e recusa adulteração. Os testes usam pastas temporárias exclusivas.

As proteções do renderer continuam cobertas pelos testes existentes de shaders, custo de GPU, compilador externo e CSP/navegação WebView2. A regressão de namespace é verificada na resolução da engine. Os testes de configuração existentes cobrem migrações e reordenação de monitores.

Para um teste interativo, use perfil Windows e repositório de QA separados da produção. Verifique o catálogo de baseline, uma nova edição com aviso discreto, instalação sem troca automática, aplicação em cada monitor, reinício offline, cancelamento e atualização. Confirme o bloqueio ao remover conteúdo referenciado e a limpeza de miniaturas sem afetar os wallpapers. No MSIX, confira a aplicação de PNG e MP4 e a restrição de shader e HTML. Registre observações reais no relatório.

