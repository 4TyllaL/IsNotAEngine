# Pacote oficial V1

O pacote é ZIP32, disco único, sem comentário, com dois arquivos regulares na raiz. Os nomes são exatos e diferenciam maiúsculas e minúsculas. A compactação aceita é Stored ou Deflate. O manifesto interno deve ser igual ao objeto assinado do catálogo.

| Arquivo | Limite |
| --- | --- |
| `manifest.json` | 16 KiB |
| `wallpaper.png` | 32 MiB, até 4096 × 4096, PNG estático |
| `wallpaper.mp4` | 256 MiB, dentro do limite total do ZIP. Use H.264 com contêiner MP4 padrão para compatibilidade com Media Foundation. |
| `wallpaper.hlsl` | 512 KiB, UTF-8; contrato HLSL do motor |
| `index.html` | 512 KiB, UTF-8; página autocontida, sujeita às restrições WebView2 |

Cada pacote leva um único arquivo de wallpaper. `preview.png` é servido como artefato separado, com até 512 KiB e 1024 × 1024. Prévia web ou shader em execução fica fora do fluxo de descoberta. A validação MP4 checa o contêiner na instalação. A Media Foundation valida e decodifica a mídia na aplicação.

ZIP com arquivos extras, diretórios, symlinks, caminhos, ADS, aliases, arquivos criptografados ou formatos diferentes é recusado. O extrator confere os limites declarados e reais. A extração usa nomes definidos pela aplicação e arquivos novos em um diretório exclusivo. Os limites não dependem do tamanho do pacote anunciado pelo servidor.

