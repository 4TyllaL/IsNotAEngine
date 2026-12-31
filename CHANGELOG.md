# Changelog

## Não lançado
- Content Hub V1: catálogo oficial assinado no Studio, instalações e atualizações offline, notificações opcionais e ferramenta de publicação.
- Segurança: guarda de custo de shader. Antes de aplicar um shader de fora do catálogo (e no hot-reload, nas prévias, no Lab e nas ferramentas da IA), o app mede o custo na GPU e recusa o que levaria mais de 1 s por quadro numa tela 4K, que faria o driver reiniciar; o wallpaper anterior continua e o erro diz o custo. Shaders lentos (acima de 33 ms em 1080p) são aplicados com um aviso. Veja F10 em `docs/SECURITY-REVIEW.md`.
- Regras por aplicativo: uma lista de executáveis que pausa o wallpaper em todas as telas enquanto algum deles estiver em primeiro plano (útil para jogos em janela sem borda). Escolha entre os aplicativos abertos ou digite o nome, em Ajustes; sem custo quando desligada. Veja `docs/performance.md`.
- Desempenho: wallpapers de vídeo agora são decodificados e convertidos na GPU (antes, em software na CPU). Nos vídeos de teste, a CPU por quadro caiu de ~30 ms para ~0,5 ms em 1080p e de ~118 ms para ~0,8 ms em 4K (cerca de 90% e 350% de um núcleo a 30 fps, antes; 1 a 3%, depois). Vídeos que a GPU não decodifica seguem pelo caminho antigo. Medida e ressalvas em `docs/performance.md`.
- Idiomas: títulos, descrições, categorias e parâmetros dos wallpapers embutidos e dos modelos do Lab, as mensagens da IA e do HTTP e o rótulo do seletor de arquivos agora aceitam tradução; o assistente de IA escreve no idioma da interface; datas seguem o idioma. Catálogo com 630 chaves.
- Idiomas: o menu da bandeja, as mensagens do motor (importar, congelar, remover, Shadertoy) e a página do Shader Lab agora seguem o idioma escolhido, com o mesmo catálogo (510 chaves) e a mesma tradução por IA.
- Segurança: WebRTC bloqueado nos wallpapers e nas prévias (não passava pela CSP e podia vazar o IP), `sandbox` também no header das prévias importadas, CSP dos wallpapers com `base-uri`/`form-action` fechados e `dns-prefetch` desligado. Veja F7 a F9 em `docs/SECURITY-REVIEW.md`.
- Tradução automática da interface com a IA do usuário (mesma chave do Criar com IA): gera um pacote de idioma só com os textos do app, valida cada texto, mostra estimativa de tokens antes de confirmar e permite cancelar. Veja `docs/i18n.md` e `docs/PRIVACY.md`.
- Idiomas da interface: base de i18n com português (fonte) e inglês, seletor em Ajustes (`Automático` segue o Windows), troca sem recarregar e pacotes de tradução do usuário em `%LOCALAPPDATA%\IsNotAEngine\i18n\`, validados antes de uso. Veja `docs/i18n.md`.

## 1.0.0 — 2026-10-16
Primeira versão pública.

- Um wallpaper independente por monitor (shaders, vídeo, páginas HTML/WebGL), com pausa por monitor.
- Studio: galeria, ajustes, playlist, editor de cores, tour inicial e Criar com IA (chave do usuário).
- Importação de shaders `.hlsl`, vídeos, imagens, páginas e pacotes `.livewallpaper`, com confirmação para páginas e pacotes.
- Modo desempenho (automático em jogos e apresentações), pausa por cobertura e bateria.
- Ãcone e menu na bandeja (recriado se o Explorer reiniciar), console de logs opcional.
- Instalador (Inno Setup) e pacote MSIX para a Microsoft Store (com StartupTask para iniciar com o Windows).
- Segurança: DLLs só do System32, `rustls` 0.23.46 (4 avisos do `cargo audit` corrigidos), sem wallpapers por endereço da internet, CSP sem rede nas páginas, análise em `docs/SECURITY-REVIEW.md`.
- Ambient: Fumaça e Gyroid · Seda ganharam ajustes (velocidade, brilho, calor/cores, densidade/névoa); o Gyroid foi reescrito em HLSL nativo, sem as faixas de cor. Tokyo Rain e Winter Cabin saíram do catálogo.
- Vídeos de fábrica: vídeos na pasta `videos` do app (ou `assets/wallpapers/videos` no desenvolvimento) entram na galeria e na bandeja com id estável `video:<nome>`; instalador e MSIX levam a pasta.
- Vídeos em loop: o fim do vídeo se mistura com o começo (fade de 1,5 s) em vez de cortar, e um loop que travava depois de 2-3 repetições foi corrigido (rebobinar inválido; agora reabre o leitor se falhar).
