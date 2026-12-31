//! Internacionalização: catálogos de texto da interface (Studio) e pacotes de tradução do usuário.
//!
//! - A **fonte** dos textos é o `pt-BR` (`assets/i18n/pt-BR.json`); o `en-US` vai revisado à mão.
//! - Qualquer outro idioma vem de um **pacote do usuário** em `%LOCALAPPDATA%\IsNotAEngine\i18n\<idioma>.json`
//!   (por exemplo, gerado pela IA do próprio usuário). Pacote de fora é entrada **não confiável**:
//!   passa por [`validate_translation`] e o Studio só o insere como texto (`textContent`), nunca como HTML.
//! - Cadeia de fallback de uma chave: idioma pedido → `en-US` → `pt-BR` → a própria chave.

use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Idioma em que os textos originais são escritos.
pub const SOURCE_LOCALE: &str = "pt-BR";
/// Idioma usado quando não há nada melhor para o do usuário.
pub const FALLBACK_LOCALE: &str = "en-US";
/// Valor de `language` na config que segue o idioma do Windows.
pub const AUTO: &str = "auto";

const PT_BR: &str = include_str!("../assets/i18n/pt-BR.json");
const EN_US: &str = include_str!("../assets/i18n/en-US.json");

/// Teto de um pacote de usuário (bytes): o catálogo inteiro tem poucas dezenas de KB.
const MAX_PACK_BYTES: u64 = 512 * 1024;
/// Teto de uma mensagem traduzida (caracteres).
const MAX_MESSAGE_CHARS: usize = 600;

pub type Messages = BTreeMap<String, String>;

fn parse_flat(text: &str) -> Result<Messages, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("JSON inválido: {e}"))?;
    let obj = v.as_object().ok_or("o catálogo deve ser um objeto JSON")?;
    let mut out = Messages::new();
    for (k, v) in obj {
        // Chaves que começam com `_` são metadados (comentários, autor), não texto.
        if k.starts_with('_') {
            continue;
        }
        let s = v.as_str().ok_or_else(|| format!("`{k}` não é texto"))?;
        out.insert(k.clone(), s.to_string());
    }
    Ok(out)
}

/// Catálogo embutido de um idioma, se existir.
pub fn builtin(locale: &str) -> Option<Messages> {
    let text = match locale {
        "pt-BR" => PT_BR,
        "en-US" => EN_US,
        _ => return None,
    };
    parse_flat(text).ok()
}

/// Idiomas embutidos no executável.
pub fn builtin_locales() -> [&'static str; 2] {
    ["pt-BR", "en-US"]
}

/// Normaliza uma etiqueta de idioma (`pt_br` → `pt-BR`, `EN-us` → `en-US`). `None` se não parecer uma.
/// O resultado vira nome de arquivo, então só sai `[A-Za-z0-9-]`.
pub fn normalize_locale(tag: &str) -> Option<String> {
    let tag = tag.trim().replace('_', "-");
    if tag.is_empty() || tag.len() > 35 {
        return None;
    }
    let mut parts = tag.split('-');
    let lang = parts.next()?;
    if !(2..=3).contains(&lang.len()) || !lang.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let mut out = lang.to_ascii_lowercase();
    for p in parts {
        if p.is_empty() || p.len() > 8 || !p.chars().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        out.push('-');
        let alpha = p.chars().all(|c| c.is_ascii_alphabetic());
        if p.len() == 2 && alpha {
            out.push_str(&p.to_ascii_uppercase()); // região
        } else if p.len() == 4 && alpha {
            out.push_str(&(p[..1].to_ascii_uppercase() + &p[1..].to_ascii_lowercase())); // escrita
        } else {
            out.push_str(p);
        }
    }
    Some(out)
}

fn language_of(locale: &str) -> &str {
    locale.split('-').next().unwrap_or(locale)
}

/// Idioma de exibição do Windows (`pt-BR`, `en-US`...). Cai em `en-US` se o sistema não responder.
pub fn system_locale() -> String {
    use windows::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buf = [0u16; 85]; // LOCALE_NAME_MAX_LENGTH
    // SAFETY: `buf` é um buffer local com o tamanho máximo documentado para nomes de localidade.
    let n = unsafe { GetUserDefaultLocaleName(&mut buf) };
    if n > 1 {
        let name = String::from_utf16_lossy(&buf[..(n as usize - 1)]);
        if let Some(l) = normalize_locale(&name) {
            return l;
        }
    }
    FALLBACK_LOCALE.to_string()
}

/// Pasta dos pacotes de tradução do usuário.
pub fn user_dir() -> PathBuf {
    crate::config::EngineConfig::config_path().parent().unwrap_or(Path::new(".")).join("i18n")
}

fn user_pack_path(dir: &Path, locale: &str) -> PathBuf {
    dir.join(format!("{locale}.json"))
}

/// Lê um pacote do usuário (limitado em tamanho e validado contra a fonte).
pub fn load_user_pack(dir: &Path, locale: &str) -> Option<Messages> {
    let locale = normalize_locale(locale)?;
    let path = user_pack_path(dir, &locale);
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_PACK_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let parsed = parse_flat(&text).ok()?;
    let source = builtin(SOURCE_LOCALE)?;
    // Pacote com entradas inválidas não é descartado inteiro: as ruins caem no fallback.
    Some(validate_translation(&source, &parsed).0)
}

/// Grava um pacote de tradução (já validado) para `locale`. Escrita atômica.
pub fn save_user_pack(dir: &Path, locale: &str, messages: &Messages) -> Result<(), String> {
    let locale = normalize_locale(locale).ok_or("idioma inválido")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("pasta: {e}"))?;
    let mut obj = serde_json::Map::new();
    obj.insert("_locale".into(), json!(locale));
    for (k, v) in messages {
        obj.insert(k.clone(), json!(v));
    }
    let text = serde_json::to_string_pretty(&Value::Object(obj)).map_err(|e| e.to_string())?;
    let path = user_pack_path(dir, &locale);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("gravar: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("renomear: {e}"))
}

/// Idiomas com pacote do usuário disponível.
pub fn user_locales(dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "json") {
                p.file_stem()?.to_str().map(String::from)
            } else {
                None
            }
        })
        .filter_map(|s| normalize_locale(&s))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Escolhe o idioma efetivo. `pref` é o valor da config (`auto` ou uma etiqueta). Ordem: embutido ou pacote
/// exato → mesmo idioma-base (embutido, depois pacote) → `en-US`.
pub fn resolve(pref: &str, system: &str, dir: &Path) -> String {
    let want = if pref.trim().eq_ignore_ascii_case(AUTO) || pref.trim().is_empty() {
        normalize_locale(system)
    } else {
        normalize_locale(pref)
    }
    .unwrap_or_else(|| FALLBACK_LOCALE.to_string());
    let packs = user_locales(dir);
    if builtin_locales().contains(&want.as_str()) || packs.contains(&want) {
        return want;
    }
    let lang = language_of(&want);
    if let Some(b) = builtin_locales().into_iter().find(|b| language_of(b) == lang) {
        return b.to_string();
    }
    if let Some(p) = packs.into_iter().find(|p| language_of(p) == lang) {
        return p;
    }
    FALLBACK_LOCALE.to_string()
}

/// Mensagens efetivas de `locale`, já com o fallback aplicado (`pt-BR` ← `en-US` ← idioma pedido).
pub fn messages_for(locale: &str, dir: &Path) -> Messages {
    let source = builtin(SOURCE_LOCALE).unwrap_or_default();
    if locale == SOURCE_LOCALE {
        return source;
    }
    let mut out = source;
    out.extend(builtin(FALLBACK_LOCALE).unwrap_or_default());
    if locale != FALLBACK_LOCALE {
        out.extend(load_user_pack(dir, locale).unwrap_or_default());
    }
    out
}

/// Tudo o que o Studio precisa: idioma efetivo, idioma do sistema, se falta tradução para ele, e as mensagens.
pub fn bundle_json(pref: &str) -> Value {
    bundle_json_in(pref, &system_locale(), &user_dir())
}

pub fn bundle_json_in(pref: &str, system: &str, dir: &Path) -> Value {
    let locale = resolve(pref, system, dir);
    let sys = normalize_locale(system).unwrap_or_else(|| FALLBACK_LOCALE.to_string());
    let packs = user_locales(dir);
    let covered = builtin_locales().iter().any(|b| language_of(b) == language_of(&sys))
        || packs.iter().any(|p| language_of(p) == language_of(&sys));
    json!({
        "locale": locale,
        "system": sys,
        // O idioma do sistema não tem tradução embutida nem pacote: o Studio pode oferecer traduzir com a IA.
        "needs_translation": !covered,
        "builtin": builtin_locales(),
        "packs": packs,
        "messages": messages_for(&locale, dir),
    })
}

fn placeholders(s: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = s;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        match after.find('}') {
            Some(j) if j > 0 && after[..j].chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => {
                out.insert(after[..j].to_string());
                rest = &after[j + 1..];
            }
            _ => rest = after,
        }
    }
    out
}

/// Marcação inline permitida num texto "rico" (o Studio monta nós DOM só para estas tags, sem atributos).
const RICH_TAGS: [&str; 3] = ["b", "i", "code"];

/// Conta as tags permitidas de `s`. `None` se houver qualquer outro `<` ou `>` (HTML não aceito).
fn tag_counts(s: &str) -> Option<BTreeMap<String, usize>> {
    let mut out = BTreeMap::new();
    let mut rest = s;
    while let Some(i) = rest.find(['<', '>']) {
        if rest.as_bytes()[i] == b'>' {
            return None;
        }
        let after = &rest[i + 1..];
        let end = after.find('>')?;
        let name = &after[..end];
        let bare = name.strip_prefix('/').unwrap_or(name);
        if !RICH_TAGS.contains(&bare) {
            return None;
        }
        *out.entry(name.to_string()).or_insert(0) += 1;
        rest = &after[end + 1..];
    }
    Some(out)
}

/// Valida uma tradução (da IA ou de um arquivo) contra a fonte. Devolve só as chaves **aceitas** e a lista de
/// problemas das rejeitadas. Regras: a chave existe na fonte; os `{marcadores}` são os mesmos; só as tags
/// `<b>`, `<i>` e `<code>` (sem atributos) e na mesma quantidade da fonte; sem caracteres de controle; tamanho
/// razoável.
pub fn validate_translation(source: &Messages, candidate: &Messages) -> (Messages, Vec<String>) {
    let mut ok = Messages::new();
    let mut problems = Vec::new();
    for (k, v) in candidate {
        let Some(src) = source.get(k) else {
            problems.push(format!("{k}: chave desconhecida"));
            continue;
        };
        let v = v.trim();
        if v.is_empty() {
            problems.push(format!("{k}: vazio"));
        } else if v.chars().count() > MAX_MESSAGE_CHARS.max(src.chars().count() * 4 + 40) {
            problems.push(format!("{k}: longo demais"));
        } else if v.chars().any(|c| c.is_control() && c != '\n') {
            problems.push(format!("{k}: caractere de controle"));
        } else if tag_counts(v).is_none() || tag_counts(v) != tag_counts(src) {
            problems.push(format!("{k}: marcação não permitida ou diferente da fonte"));
        } else if placeholders(v) != placeholders(src) {
            problems.push(format!("{k}: marcadores {{..}} diferentes da fonte"));
        } else {
            ok.insert(k.clone(), v.to_string());
        }
    }
    (ok, problems)
}

/// Chaves da fonte que ainda não têm tradução em `have` (o que falta pedir à IA).
pub fn missing_keys(source: &Messages, have: &Messages) -> Vec<String> {
    source.keys().filter(|k| !have.contains_key(*k)).cloned().collect()
}

// ---------------------------------------------------------------------------- tradutor do motor (Rust)

/// Textos do idioma ativo para o que o motor mostra ao usuário (menu da bandeja, mensagens de erro enviadas ao Studio).
/// Antes de `set_active` (e nos testes) vale o `pt-BR`, a fonte: o comportamento é determinístico.
static ACTIVE: std::sync::RwLock<Option<(String, Messages)>> = std::sync::RwLock::new(None);

/// Fonte (`pt-BR`) lida uma vez: reserva quando o idioma ativo não tem a chave.
fn source_messages() -> &'static Messages {
    static SOURCE: std::sync::OnceLock<Messages> = std::sync::OnceLock::new();
    SOURCE.get_or_init(|| builtin(SOURCE_LOCALE).unwrap_or_default())
}

/// Passa a usar o idioma de `pref` (`auto` ou uma etiqueta) nos textos do motor.
pub fn set_active(pref: &str) {
    let dir = user_dir();
    let locale = resolve(pref, &system_locale(), &dir);
    let messages = messages_for(&locale, &dir);
    *ACTIVE.write().unwrap_or_else(|e| e.into_inner()) = Some((locale, messages));
}

/// Idioma efetivo dos textos do motor (`pt-BR` antes de `set_active`).
pub fn active_locale() -> String {
    ACTIVE.read().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(l, _)| l.clone()).unwrap_or_else(|| SOURCE_LOCALE.to_string())
}

/// Texto da chave no idioma ativo, se existir (ativo, depois a fonte pt-BR). `None` para chave desconhecida.
pub fn lookup(key: &str) -> Option<String> {
    if let Some((_, m)) = ACTIVE.read().unwrap_or_else(|e| e.into_inner()).as_ref()
        && let Some(s) = m.get(key)
    {
        return Some(s.clone());
    }
    source_messages().get(key).cloned()
}

/// Como [`t`], mas devolve `default` (e não a chave) quando a chave não existe: para dados que têm texto próprio.
pub fn t_or(key: &str, default: &str) -> String {
    lookup(key).unwrap_or_else(|| default.to_string())
}

/// Texto da chave no idioma ativo (reserva: pt-BR; sem nada: a própria chave).
pub fn t(key: &str) -> String {
    lookup(key).unwrap_or_else(|| key.to_string())
}

/// Como [`t`], trocando cada `{nome}` pelo valor de `vars`.
pub fn tf(key: &str, vars: &[(&str, &str)]) -> String {
    fill(&t(key), vars)
}

fn fill(text: &str, vars: &[(&str, &str)]) -> String {
    vars.iter().fold(text.to_string(), |s, (k, v)| s.replace(&format!("{{{k}}}"), v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("inae_i18n_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn embedded_catalogs_parse_and_en_matches_source_keys() {
        let pt = builtin("pt-BR").expect("pt-BR");
        let en = builtin("en-US").expect("en-US");
        assert!(!pt.is_empty());
        let missing = missing_keys(&pt, &en);
        assert!(missing.is_empty(), "en-US sem tradução para: {missing:?}");
        let extra: Vec<_> = en.keys().filter(|k| !pt.contains_key(*k)).collect();
        assert!(extra.is_empty(), "en-US com chaves que não existem na fonte: {extra:?}");
    }

    /// Chaves citadas no `studio.html` (atributos `data-i18n*="..."` e literais `'toast.x'`/`'lang.x'`).
    fn keys_used_by_studio() -> BTreeSet<String> {
        let html = [
            include_str!("studio/studio.html"),
            include_str!("studio/lab.html"),
            include_str!("studio/content_hub.js"),
        ]
        .concat();
        let mut keys = BTreeSet::new();
        let mut rest = html.as_str();
        while let Some(i) = rest.find("data-i18n") {
            rest = &rest[i + 9..];
            if let Some(q) = rest.find("=\"") {
                let after = &rest[q + 2..];
                // só atributos logo após o nome (`-title`, `-rich`...); evita casar texto solto
                if rest[..q].chars().all(|c| c.is_ascii_alphabetic() || c == '-')
                    && let Some(end) = after.find('"')
                {
                    keys.insert(after[..end].to_string());
                }
            }
        }
        for prefix in ["'toast.", "'lang.", "'ui.", "'tour.", "'tr.", "'labui.", "'hub."] {
            let mut rest = html.as_str();
            while let Some(i) = rest.find(prefix) {
                let after = &rest[i + 1..];
                let end = after.find('\'').unwrap_or(0);
                keys.insert(after[..end].to_string());
                rest = &after[end..];
            }
        }
        keys
    }

    #[test]
    fn every_key_the_studio_uses_exists_in_the_source_catalog() {
        let pt = builtin("pt-BR").unwrap();
        let used = keys_used_by_studio();
        assert!(used.len() > 100, "extração falhou: só {} chaves", used.len());
        let missing: Vec<_> = used.iter().filter(|k| !pt.contains_key(*k)).collect();
        assert!(missing.is_empty(), "chaves do Studio sem texto no catálogo: {missing:?}");
        // `rs.*` é do motor (Rust, conferido por outro teste); `wp.*`, `tpl.*`, `param.*` e `cat.*` descrevem os wallpapers
        // embutidos e chegam ao Studio já traduzidos pelo Rust (conferidos no teste de `catalog.rs`).
        let unused: Vec<_> = pt
            .keys()
            .filter(|k| !used.contains(*k) && !["rs.", "wp.", "tpl.", "param.", "cat."].iter().any(|p| k.starts_with(p)))
            .collect();
        assert!(unused.is_empty(), "chaves no catálogo que o Studio não usa: {unused:?}");
    }

    #[test]
    fn every_engine_text_key_used_in_rust_exists_and_none_is_unused() {
        fn scan(dir: &std::path::Path, keys: &mut BTreeSet<String>) {
            let needle = format!("\"{}.", "rs");
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let path = e.path();
                if path.is_dir() {
                    scan(&path, keys);
                } else if path.extension().is_some_and(|x| x == "rs") && !path.ends_with("i18n.rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    let mut rest = text.as_str();
                    while let Some(i) = rest.find(&needle) {
                        let after = &rest[i + 1..];
                        let end = after.find('"').unwrap_or(0);
                        keys.insert(after[..end].to_string());
                        rest = &after[end..];
                    }
                }
            }
        }
        let mut used = BTreeSet::new();
        scan(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut used);
        assert!(used.len() > 20, "extração falhou: só {} chaves", used.len());
        let pt = builtin("pt-BR").unwrap();
        let missing: Vec<_> = used.iter().filter(|k| !pt.contains_key(*k)).collect();
        assert!(missing.is_empty(), "chaves do motor sem texto no catálogo: {missing:?}");
        let unused: Vec<_> = pt.keys().filter(|k| k.starts_with("rs.") && !used.contains(*k)).collect();
        assert!(unused.is_empty(), "chaves rs.* que o motor não usa: {unused:?}");
    }

    #[test]
    fn engine_text_lookup_falls_back_to_the_source_and_fills_placeholders() {
        // Sem `set_active` (é o caso dos testes) vale o pt-BR; chave desconhecida devolve a própria chave.
        assert_eq!(t("chave.que.nao.existe"), "chave.que.nao.existe");
        assert_eq!(fill("Não consegui ler: {error} ({code})", &[("error", "boom"), ("code", "5")]), "Não consegui ler: boom (5)");
        assert_eq!(fill("sem marcador", &[("x", "y")]), "sem marcador");
        assert_eq!(fill("{a}{a}", &[("a", "1")]), "11");
    }

    #[test]
    fn embedded_english_keeps_placeholders() {
        let pt = builtin("pt-BR").unwrap();
        let en = builtin("en-US").unwrap();
        let (ok, problems) = validate_translation(&pt, &en);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(ok.len(), en.len());
    }

    #[test]
    fn locale_tags_are_normalised_and_unsafe_ones_rejected() {
        assert_eq!(normalize_locale("pt_br").as_deref(), Some("pt-BR"));
        assert_eq!(normalize_locale("EN-us").as_deref(), Some("en-US"));
        assert_eq!(normalize_locale("zh-hans-cn").as_deref(), Some("zh-Hans-CN"));
        assert_eq!(normalize_locale("es").as_deref(), Some("es"));
        for bad in ["", "x", "../evil", "pt-BR/../..", "pt BR", "en-", "abcd", "pt-BR\\x"] {
            assert!(normalize_locale(bad).is_none(), "{bad:?} deveria ser recusado");
        }
    }

    #[test]
    fn resolve_prefers_exact_then_same_language_then_english() {
        let d = tmp("resolve");
        assert_eq!(resolve("auto", "pt-BR", &d), "pt-BR");
        assert_eq!(resolve("auto", "pt-PT", &d), "pt-BR");
        assert_eq!(resolve("auto", "en-GB", &d), "en-US");
        assert_eq!(resolve("auto", "ja-JP", &d), "en-US");
        assert_eq!(resolve("en-US", "pt-BR", &d), "en-US");
        assert_eq!(resolve("lixo/..", "pt-BR", &d), "en-US");
        let mut m = Messages::new();
        m.insert(builtin("pt-BR").unwrap().keys().next().unwrap().clone(), "x".into());
        save_user_pack(&d, "ja-JP", &m).unwrap();
        assert_eq!(resolve("auto", "ja-JP", &d), "ja-JP");
        assert_eq!(resolve("auto", "ja", &d), "ja-JP");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn fallback_chain_fills_gaps_from_english_then_source() {
        let d = tmp("chain");
        let pt = builtin("pt-BR").unwrap();
        let key = pt.keys().next().unwrap().clone();
        let mut m = Messages::new();
        m.insert(key.clone(), "traducido".into());
        save_user_pack(&d, "es-ES", &m).unwrap();
        let es = messages_for("es-ES", &d);
        assert_eq!(es.get(&key).map(String::as_str), Some("traducido"));
        assert_eq!(es.len(), pt.len(), "chaves sem tradução caem no en-US/pt-BR");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn validation_rejects_markup_wrong_placeholders_unknown_keys_and_junk() {
        let mut src = Messages::new();
        src.insert("a".into(), "Aplicar em {n} telas".into());
        src.insert("b".into(), "Salvar".into());
        let mut c = Messages::new();
        c.insert("a".into(), "Apply to {n} screens".into());
        c.insert("b".into(), "<img src=x onerror=alert(1)>".into());
        c.insert("zzz".into(), "?".into());
        let (ok, problems) = validate_translation(&src, &c);
        assert_eq!(ok.keys().collect::<Vec<_>>(), ["a"]);
        assert_eq!(problems.len(), 2);

        let mut c = Messages::new();
        c.insert("a".into(), "Apply to {count} screens".into());
        assert!(validate_translation(&src, &c).0.is_empty());
        let mut c = Messages::new();
        c.insert("b".into(), "x".repeat(900));
        assert!(validate_translation(&src, &c).0.is_empty());
        let mut c = Messages::new();
        c.insert("b".into(), "ok\u{0007}".into());
        assert!(validate_translation(&src, &c).0.is_empty());
    }

    #[test]
    fn rich_tags_must_match_the_source_and_nothing_else_is_allowed() {
        let mut src = Messages::new();
        src.insert("r".into(), "Ela <b>não tem rede</b> e usa <code>x</code>".into());
        let ok = |s: &str| {
            let mut c = Messages::new();
            c.insert("r".into(), s.into());
            validate_translation(&src, &c).0.len() == 1
        };
        assert!(ok("It has <b>no network</b> and uses <code>x</code>"));
        assert!(!ok("It has no network and uses x")); // tags sumiram
        assert!(!ok("It has <b>no network</b> and uses <code>x</code><b>")); // sobrou tag
        assert!(!ok("It has <b onclick=1>no network</b> and uses <code>x</code>")); // atributo
        assert!(!ok("It has <b>no network</b> and uses <code>x</code><script>1</script>"));
        assert!(!ok("a > b <b>no network</b> <code>x</code>")); // `>` solto
    }

    #[test]
    fn user_pack_with_bad_entries_loads_only_the_good_ones() {
        let d = tmp("badpack");
        let pt = builtin("pt-BR").unwrap();
        let key = pt.keys().next().unwrap().clone();
        let text = format!(r#"{{"_locale":"fr-FR","{key}":"Bonjour","chave.inexistente":"x"}}"#);
        std::fs::write(d.join("fr-FR.json"), text).unwrap();
        let loaded = load_user_pack(&d, "fr-FR").unwrap();
        assert_eq!(loaded.len(), 1);
        std::fs::write(d.join("de-DE.json"), "isto não é json").unwrap();
        assert!(load_user_pack(&d, "de-DE").is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn bundle_flags_languages_that_need_a_translation() {
        let d = tmp("bundle");
        let b = bundle_json_in("auto", "ja-JP", &d);
        assert_eq!(b["locale"], "en-US");
        assert_eq!(b["needs_translation"], true);
        let b = bundle_json_in("auto", "pt-BR", &d);
        assert_eq!(b["needs_translation"], false);
        assert!(b["messages"].as_object().is_some_and(|m| !m.is_empty()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn system_locale_returns_a_usable_tag() {
        assert!(normalize_locale(&system_locale()).is_some());
    }
}
