# Política de privacidade do IsNotAEngine

Última atualização: 2026-10-16 · Versão do app: 1.0.0 · Responsável: 4TyllaL

## Resumo
O IsNotAEngine **não coleta, não envia e não vende dados pessoais**. Não há conta, anúncios nem telemetria.

## O que fica no seu computador
- Configurações e wallpapers importados: `%LOCALAPPDATA%\IsNotAEngine`.
- Logs locais, quando você liga o console de logs nos Ajustes. Eles não são enviados a ninguém.
- A chave de API do "Criar com IA", se você cadastrar uma, fica no **Gerenciador de Credenciais do Windows**.

## O que o app lê do seu computador
- **Áudio que está tocando** (WASAPI loopback), só para animar o wallpaper. Nada é gravado nem enviado. O microfone não é usado.
- **Música em reprodução** (título e artista, via Windows) e **métricas do sistema** (uso de CPU, memória etc.), apenas para wallpapers do catálogo que as mostram. Wallpapers importados não recebem esses dados.
- Estado do Windows (bateria, jogo em tela cheia, janela cobrindo a tela) para pausar sozinho.

## Rede
No recurso **opcional "Criar com IA"**, o texto que você escreve é enviado ao provedor que você escolheu
(Anthropic, Google ou OpenRouter), com a **sua** chave, para gerar um wallpaper. Esse envio segue a política do provedor.
O recurso **opcional "Traduzir a interface com a IA"** (Ajustes › Sistema) usa o mesmo provedor e a mesma chave, só quando você
confirma: envia ao provedor os **textos do próprio app** (nomes de botões, mensagens), em português e inglês, para gerar um
pacote de idioma salvo no seu computador. Nada seu vai junto (nem wallpapers, nem arquivos, nem configurações).
O **Content Hub** consulta o GitHub para obter o catálogo oficial quando você pede uma verificação ou ativa as consultas automáticas. Elas vêm desativadas. Explorar o catálogo pode baixar miniaturas. Os pacotes só são baixados quando você escolhe instalar ou atualizar um item. O GitHub recebe os dados normais da conexão HTTP, como o IP. O aplicativo não envia configurações, dados de áudio, listas de wallpapers instalados ou credenciais nessas consultas.

Wallpapers web rodam sem acesso à internet.

## Crianças
O app não coleta dados de ninguém, incluindo crianças.

## Contato
Abra uma issue no repositório do projeto ou use o contato da página do produto.
