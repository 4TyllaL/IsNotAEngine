# Checklist de release

- [ ] Fechar os alertas RustSec que bloqueiam o gate do repositório.
- [ ] Executar a suíte Windows completa em uma sessão com WebView2, GPU e rede de teste.
- [ ] Confirmar os requisitos do Partner Center com a distribuição oficial passiva do MSIX.
- [ ] Gerar e custodiar a chave de produção. Configurar a variável pública de build.
- [ ] Provisionar o repositório de conteúdo e confirmar que as URLs do catálogo e dos ativos são públicas.
- [ ] Validar o bundle, fazer upload dos ativos antes do catálogo e publicar JSON e assinatura juntos.
- [ ] Exercitar a baseline, as notificações seguintes, importados, multimonitor, cancelamento e persistência offline.
- [ ] Confirmar que o build sem chave mantém a biblioteca local utilizável.

