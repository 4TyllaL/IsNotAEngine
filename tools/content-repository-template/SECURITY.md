# Segurança da distribuição

Mantenha o PKCS#8 de produção em armazenamento privado offline. Somente a chave pública, os manifestos, as miniaturas e os pacotes verificados pertencem ao repositório de conteúdo.

Faça upload dos ativos públicos da GitHub Release antes de publicar `catalog.json` e `catalog.sig` no mesmo commit. Nunca reutilize um número de catálogo para outros bytes. Se houver suspeita de comprometimento, suspenda a publicação e prepare uma nova chave e uma atualização do cliente.

