# Arquitetura do Content Hub

O motor continua resolvendo os IDs embutidos, `video:<nome>` e os caminhos importados já gravados. O prefixo `official:` passa primeiro por um resolvedor próprio. A versão fica no registro do Hub e o spec no `config.toml` continua sendo `official:<id>`, inclusive em parâmetros, agenda, playlist e atribuições de monitor.

| Responsabilidade | Implementação |
| --- | --- |
| Contrato e validação | Biblioteca Rust `content_hub`, usada também pelo publicador |
| Rede e operações | Uma thread com fila limitada. Consultas ficam fora do motor e da WebView. A verificação automática vem desligada e usa prazo de 24 h após sucesso e backoff exponencial até 256 min após erro. |
| Armazenamento | Pasta `content_hub` sob a pasta de dados já usada pelo motor. Lock de processo, catálogo assinado em cache, registro instalado, staging e miniaturas. |
| Instalação | Download exclusivo em staging, verificação, extração confinada, promoção do diretório da versão e troca atômica do registro. |
| Studio | `Explorar` usa o protocolo local para estado e miniaturas e IPC por ID para operações. O mesmo spec aparece na galeria, nas listas de rotação e no seletor de monitores. |
| Notificações | Badge e tooltip da bandeja, com contagem consolidada. Primeiro catálogo estabelece a baseline. O Studio permite marcar avisos como lidos. |

A atualização troca a versão registrada depois de verificar o pacote. O wallpaper em execução pode continuar usando os arquivos da versão que abriu. O motor usa a versão nova na próxima aplicação ou inicialização. O startup limpa staging e as versões órfãs, preservando a versão registrada de cada ID. A remoção verifica o uso na engine, inclusive atribuições de telas desconectadas, antes de enviar a operação ao worker. O espaço informado inclui versões que aguardam limpeza no próximo startup.

Em falha de rede, o último catálogo válido continua disponível. A engine resolve o conteúdo instalado pelo registro local, inclusive quando fica offline ou quando o item desaparece do catálogo.

