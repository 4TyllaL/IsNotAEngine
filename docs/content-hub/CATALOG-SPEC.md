# Catálogo V1

O cliente usa `catalog/catalog.json` e `catalog/catalog.sig` da branch `main` de `4TyllaL/IsNotAEngine-Wallpapers`. JSON em UTF-8, até 1 MiB e 256 entradas. A assinatura é Ed25519 binária, com 64 bytes cobrindo o JSON byte a byte.

| Campo | Contrato |
| --- | --- |
| `schema_version` | Inteiro 1 |
| `catalog_version` | Inteiro positivo, incrementado sempre que os bytes publicados mudarem |
| `published_at` | Segundos UNIX em UTC |
| `wallpapers` | Entradas com `manifest`, `package` e `thumbnail` |

O manifesto tem ID único em ASCII minúsculo, letras, dígitos e hífen interno, com até 48 caracteres. Nomes de dispositivo do Windows são recusados. `version` e `min_engine_version` usam SemVer, incluindo pré-lançamentos. Metadados de build SemVer são recusados para evitar versões ambíguas. `published_at` em cada manifesto marca a primeira publicação do item para ordenação. O autor, categoria, títulos, descrições e tags têm limites de comprimento. Os campos `titles` e `descriptions` exigem `pt-BR` e `en-US`. A descrição é texto simples.

Cada artefato inclui URL, tamanho exato em bytes e SHA-256 em hexadecimal minúsculo. As URLs iniciais dos artefatos apontam para um ativo da release do repositório fixo. Um catálogo com versão menor, ou com a mesma versão e bytes diferentes, é recusado. A resposta condicional HTTP usa ETag. O arquivo atômico `catalog-cache.json` guarda os bytes, a assinatura, a data da última verificação e o estado das notificações. Se o cache local existente estiver corrompido, o cliente interrompe sincronizações para preservar a proteção contra rollback. O conteúdo já instalado ainda é resolvido pelo registro.

- [JSON Schema do catálogo](../../tools/content-repository-template/schemas/catalog.schema.json)
- [JSON Schema do manifesto](../../tools/content-repository-template/schemas/manifest.schema.json)

