# Segurança

- O aplicativo confia na chave pública Ed25519 fornecida no build via `IAE_CONTENT_HUB_PUBLIC_KEY`. Um build sem chave fica com o catálogo desabilitado. O cliente e o CI usam a biblioteca ring. O teste gera chaves efêmeras. A chave privada PKCS#8 fica com o mantenedor.
- A assinatura autentica os bytes e a origem. O cliente valida schema, catálogo monotônico, compatibilidade, tamanho, SHA-256, ZIP e formatos separadamente.
- O agente Rust usa HTTPS com lista fechada de destinos e redirecionamentos individuais. A origem do catálogo é `raw.githubusercontent.com`. Os ativos começam no caminho fixo de releases em `github.com`, com redirecionamento permitido para as rotas de artefatos de `release-assets.githubusercontent.com` e `objects.githubusercontent.com`. O IPC recebe IDs, sem URLs, chaves ou credenciais de IA.
- O pacote é verificado antes da extração. A criação exclusiva em staging evita colisões entre downloads. Diretórios e arquivos de conteúdo gerenciado recusam reparse points. O registro é promovido por rename dentro do mesmo volume. A versão anterior fica disponível até a limpeza segura.
- O carregamento HLSL oficial usa o mesmo caminho de arquivo externo, incluindo processo separado de compilação na instalação e guarda de custo D3D11 na aplicação. Páginas oficiais usam `WebSource::Dir`, com CSP sem saída de rede, bloqueio de navegação e permissões, e sem métricas do sistema, dados de reprodução ou IPC administrativo. Shader e Web exigem confirmação de cada versão ao instalar.
- A aplicação trata o diretório de dados do usuário como armazenamento local, não como proteção contra processos já executados pela mesma conta. Um agente com acesso de escrita à pasta do usuário pode adulterar a instalação e apagar seu estado de rollback. Uma perda da chave exige novo build com nova chave e procedimento para troca da confiança.
- O cancelamento interrompe a operação nos pontos entre leituras e antes da promoção. Uma leitura bloqueada pode permanecer até o timeout do transporte. Após o commit, a instalação já foi concluída.

## Microsoft Store

A política 10.2.2 restringe mudanças substanciais de funcionalidade via código dinâmico. A distribuição MSIX do Hub aceita PNG e MP4. Shader e HTML oficiais ficam indisponíveis nessa edição até revisão de certificação. Aplicativos empacotados usam a pasta de dados do aplicativo para escrita. [Microsoft Store Policies, § 10.2.2](https://learn.microsoft.com/en-us/windows/uwp/publish/store-policies)

