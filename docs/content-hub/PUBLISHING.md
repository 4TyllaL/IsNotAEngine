# Publicar um wallpaper oficial

As etapas de GitHub neste tutorial são para o mantenedor executar após revisar os artefatos. A ferramenta opera localmente.

## 1. Preparar as duas pastas

No workspace da engine, rode `cargo build --release --locked --bin content-publisher`. Copie `tools/content-repository-template/` para uma pasta fora do repositório da engine, incluindo `.github` e `.gitignore`. Quando estiver pronto para publicar, use essa pasta como checkout do repositório público `4TyllaL/IsNotAEngine-Wallpapers`.

## 2. Gerar uma chave de produção uma vez

Use uma pasta privada fora de qualquer checkout, com ACL acessível apenas pela sua conta e backup seguro. Preencha os caminhos com pastas que já existam. O arquivo privado é criado de forma exclusiva e o publicador imprime apenas o resultado das operações.

```powershell
$publisher = (Resolve-Path 'target/release/content-publisher.exe').Path
$privateKey = 'C:/caminho-privado/content-hub.pk8'
$publicKey = 'C:/caminho-do-repositorio-de-conteudo/catalog/public.hex'
& $publisher keygen $privateKey $publicKey
$env:IAE_CONTENT_HUB_PUBLIC_KEY = (Get-Content -Raw $publicKey).Trim()
cargo build --release --locked --bin IsNotAEngine
```

No GitHub da engine, configure a variável de Actions `IAE_CONTENT_HUB_PUBLIC_KEY` com o conteúdo de `public.hex`. O job de compilação do workflow de release incorpora a chave pública. Arquive a chave privada fora do Git e dos serviços de CI. Chaves de demonstração devem ficar em builds separados e locais. A primeira ativação de uma chave no cliente exige distribuir o build que a incorpora. As publicações subsequentes usam o mesmo executável.

## 3. Criar e testar o wallpaper

Da pasta de conteúdo, mantendo `$publisher` com caminho absoluto:

```powershell
& $publisher new wallpapers neon-rain shader
& $publisher preview wallpapers/neon-rain C:/caminho/IsNotAEngine.exe preview-runs
```

Edite o HLSL conforme o [contrato](../shader-contract.md) e os campos nos dois idiomas. Antes de validar, adicione `preview.png` com até 1024 × 1024 e 512 KiB. Para HLSL, o comando `preview` com o executável chama o Shader Lab e renderiza um frame local de 640 × 360. Confira o frame e copie o PNG escolhido para `preview.png`. Valide com `& $publisher validate wallpapers/neon-rain` após adicionar a miniatura. O comando `preview wallpapers/neon-rain` exibe os caminhos do conteúdo e da miniatura. Para imagem use PNG, para vídeo MP4 e para web HTML autocontido. Aplique o ativo na biblioteca local com a edição de teste para verificar compilação, imagem, áudio opcional e custo.

## 4. Montar, assinar e verificar

Aumente a versão SemVer do wallpaper ao mudar o pacote. Preserve a data de primeira publicação no manifesto. Escolha um número de catálogo maior que qualquer número já publicado e um nome de release simples.

```powershell
& $publisher build-catalog wallpapers out-42 42 content-42
& $publisher sign-catalog $privateKey out-42/catalog/catalog.json out-42/catalog/catalog.sig
& $publisher verify-release $publicKey out-42
```

O comando `package wallpapers/neon-rain arquivo.zip` também gera um pacote individual. `build-catalog` prepara todos os arquivos que a release referenciará e cria as URLs para o repositório fixo. Garante que a saída seja uma pasta nova. A assinatura é binária e depende dos bytes do JSON, incluindo espaços e quebras de linha.

## 5. Disponibilizar

1. Crie a GitHub Release pública `content-42` no repositório de conteúdo e envie todos os arquivos em `out-42/assets`. Confira que os arquivos baixam sem login.
2. Copie `out-42/catalog/catalog.json` e `out-42/catalog/catalog.sig` para `catalog/` e faça um único commit com ambos na branch `main`. Use os bytes originais. Mantenha o atributo Git do template para evitar conversões de fim de linha.
3. No Studio do build com a chave pública, abra **Explorar** e clique em **Verificar agora**. A primeira sincronização estabelece a baseline. Publique um segundo catálogo com número maior para confirmar as notificações.
4. Instale o item e aplique ao monitor desejado. Reabra offline para conferir a persistência. Mantenha os ativos da release disponíveis enquanto o catálogo apontar para ela.

Se precisar voltar um wallpaper a uma implementação anterior, empacote os arquivos desejados sob uma nova versão SemVer e incremente a versão do catálogo. A atualização mantém a configuração associada ao ID.

