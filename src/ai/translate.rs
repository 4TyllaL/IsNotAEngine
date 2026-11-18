//! Traduz o catálogo de textos do Studio com a IA do próprio usuário (mesmo provedor e mesma chave do
//! "Criar com IA"). Só o catálogo de interface vai ao provedor: textos do app, nenhum dado do usuário.
//!
//! A resposta do modelo é entrada **não confiável**: só entra o que passa em
//! [`crate::i18n::validate_translation`] (mesmas chaves, mesmos `{marcadores}`, só `<b>/<i>/<code>`).
//! O que for recusado é pedido de novo uma vez, em lotes menores; o resto cai no fallback (inglês).

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Map, Value, json};

use super::agent::Backend;
use super::provider::{Finish, Msg, Part, Usage};
use crate::i18n::{Messages, validate_translation};

/// Tamanho de um lote (caracteres de chave + fonte + referência). Mantém cada resposta bem abaixo do teto de saída.
const BATCH_CHARS: usize = 9_000;
/// Lotes da segunda passada (o que foi recusado ou cortado).
const RETRY_BATCH_CHARS: usize = 3_000;
const MAX_PROBLEMS: usize = 20;

/// Pedido de tradução da interface para `locale` com o provedor e o modelo escolhidos pelo usuário.
pub struct Request {
    pub kind: super::provider::Kind,
    pub model: String,
    pub locale: String,
}

#[derive(Debug, Default)]
pub struct Outcome {
    /// Traduções aceitas (já validadas).
    pub translated: Messages,
    /// Chaves pedidas que continuam sem tradução.
    pub missing: Vec<String>,
    /// Motivos das recusas (limitado), para diagnóstico.
    pub problems: Vec<String>,
    /// Falha que interrompeu o trabalho (rede, chave, cancelamento). O que já foi aceito continua valendo.
    pub error: Option<String>,
    pub usage: Usage,
    pub calls: usize,
}

pub fn system_prompt(target: &str) -> String {
    format!(
        "You translate the user interface of a Windows desktop app (IsNotAEngine, an animated-wallpaper engine) \
into the language with BCP-47 tag `{target}`.\n\
\n\
You receive ONE JSON object. Each key maps to an array [source, reference]: the source text in Brazilian Portuguese and \
an English version of the same text. Reply with ONE JSON object and nothing else (no markdown fences, no commentary): \
the same keys, each mapped to the translated text as a string.\n\
\n\
Rules:\n\
- Translate the meaning (use both texts) so it reads naturally to a native speaker. Keep it about as short as the original: UI space is tight. Keep the friendly, plain tone.\n\
- Keep every {{placeholder}} exactly as written (same names, same count). Never translate what is inside the braces.\n\
- Keep the inline tags <b>, </b>, <i>, </i>, <code>, </code> exactly (same count of each). Never add any other HTML.\n\
- Do not translate product and technical names: IsNotAEngine, Studio, Shader Lab, Lab, HLSL, GLSL, Shadertoy, WebView2, DirectX, GPU, CPU, FPS, Windows, Claude, Gemini, OpenRouter, Matrix, file names and extensions (.hlsl, .glsl, .html, .livewallpaper, config.toml).\n\
- Keep symbols and numbers as they are: ● ↑ ← … · + © and digits.\n\
- Keys are identifiers: never change, drop or add keys. Output every key you received."
    )
}

fn cost(key: &str, source: &Messages, reference: &Messages) -> usize {
    key.len() + source.get(key).map_or(0, String::len) + reference.get(key).map_or(0, String::len) + 16
}

/// Agrupa `keys` (na ordem recebida) em lotes de até `limit` caracteres; um item maior que o limite vai sozinho.
pub fn batches(keys: &[String], source: &Messages, reference: &Messages, limit: usize) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    let mut size = 0;
    for k in keys {
        let c = cost(k, source, reference);
        if !cur.is_empty() && size + c > limit {
            out.push(std::mem::take(&mut cur));
            size = 0;
        }
        cur.push(k.clone());
        size += c;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Estimativa grosseira (entrada + saída) de tokens para traduzir `keys`. Serve para o usuário decidir; o preço real
/// depende do modelo e do idioma (escritas não latinas gastam mais).
pub fn estimate_tokens(target: &str, keys: &[String], source: &Messages, reference: &Messages) -> u64 {
    let calls = batches(keys, source, reference, BATCH_CHARS).len();
    let input = calls * system_prompt(target).len() + keys.iter().map(|k| cost(k, source, reference)).sum::<usize>();
    let output: usize = keys.iter().map(|k| source.get(k).map_or(0, String::len) * 13 / 10 + k.len() + 6).sum();
    ((input + output) / 3) as u64
}

fn user_json(batch: &[String], source: &Messages, reference: &Messages) -> String {
    let mut obj = Map::new();
    for k in batch {
        obj.insert(k.clone(), json!([source.get(k).cloned().unwrap_or_default(), reference.get(k).cloned().unwrap_or_default()]));
    }
    Value::Object(obj).to_string()
}

/// Extrai o objeto JSON da resposta (tolera cercas de markdown e texto em volta). Valores que não são texto são ignorados.
pub fn parse_reply(text: &str) -> Result<Messages, String> {
    let t = text.trim();
    let start = t.find('{').ok_or("the reply has no JSON object")?;
    let end = t.rfind('}').filter(|e| *e > start).ok_or("the reply has no complete JSON object")?;
    let v: Value = serde_json::from_str(&t[start..=end]).map_err(|e| format!("the reply is not valid JSON: {e}"))?;
    let obj = v.as_object().ok_or("the reply is not a JSON object")?;
    Ok(obj.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect())
}

/// Traduz `todo` (chaves da fonte). `progress(feitas, total)` é chamado depois de cada lote.
pub fn run(
    backend: &dyn Backend,
    target: &str,
    source: &Messages,
    reference: &Messages,
    todo: Vec<String>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
) -> Outcome {
    let total = todo.len();
    let system = system_prompt(target);
    let mut out = Outcome::default();
    let mut pending = todo.clone();
    'passes: for limit in [BATCH_CHARS, RETRY_BATCH_CHARS] {
        if pending.is_empty() {
            break;
        }
        for batch in batches(&pending, source, reference, limit) {
            if cancel.load(Ordering::SeqCst) {
                out.error = Some("cancelled".into());
                break 'passes;
            }
            let history = [Msg::User(vec![Part::Text(user_json(&batch, source, reference))])];
            out.calls += 1;
            let turn = match backend.complete(&system, &history, &[]) {
                Ok(t) => t,
                Err(e) => {
                    out.error = Some(e);
                    break 'passes;
                }
            };
            out.usage.input += turn.usage.input;
            out.usage.output += turn.usage.output;
            out.usage.cached += turn.usage.cached;
            if turn.finish == Finish::Refusal {
                out.error = Some("The model declined to translate.".into());
                break 'passes;
            }
            match parse_reply(&turn.text) {
                Ok(reply) => {
                    // Só as chaves pedidas neste lote: uma chave a mais na resposta não entra.
                    let wanted: Messages = reply.into_iter().filter(|(k, _)| batch.contains(k)).collect();
                    let (ok, problems) = validate_translation(source, &wanted);
                    out.translated.extend(ok);
                    for p in problems {
                        if out.problems.len() < MAX_PROBLEMS {
                            out.problems.push(p);
                        }
                    }
                }
                Err(e) => {
                    if out.problems.len() < MAX_PROBLEMS {
                        out.problems.push(e);
                    }
                }
            }
            progress(out.translated.len(), total);
        }
        pending.retain(|k| !out.translated.contains_key(k));
    }
    out.missing = todo.into_iter().filter(|k| !out.translated.contains_key(k)).collect();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::provider::{ToolDef, Turn};
    use std::collections::VecDeque;
    use std::sync::Mutex;

    fn pairs(items: [(&str, &str); 4]) -> Messages {
        items.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn source() -> Messages {
        pairs([("a", "Aplicar"), ("b", "Aplicar em {n} telas"), ("c", "Ela <b>não tem rede</b>"), ("d", "Salvar")])
    }

    fn english() -> Messages {
        pairs([("a", "Apply"), ("b", "Apply to {n} screens"), ("c", "It has <b>no network</b>"), ("d", "Save")])
    }

    struct Mock {
        replies: Mutex<VecDeque<Result<String, String>>>,
        seen: Mutex<Vec<String>>,
    }

    impl Mock {
        fn new(replies: Vec<Result<&str, &str>>) -> Self {
            Mock {
                replies: Mutex::new(replies.into_iter().map(|r| r.map(String::from).map_err(String::from)).collect()),
                seen: Mutex::default(),
            }
        }
    }

    impl Backend for Mock {
        fn complete(&self, _system: &str, history: &[Msg], tools: &[ToolDef]) -> Result<Turn, String> {
            assert!(tools.is_empty(), "tradução não usa ferramentas");
            if let Some(Msg::User(parts)) = history.first()
                && let Some(Part::Text(t)) = parts.first()
            {
                self.seen.lock().unwrap().push(t.clone());
            }
            let reply = self.replies.lock().unwrap().pop_front().unwrap_or_else(|| Err("sem resposta combinada".into()))?;
            Ok(Turn { text: reply, calls: vec![], raw: Value::Null, usage: Usage { input: 100, output: 50, cached: 0 }, finish: Finish::Done })
        }
    }

    fn keys() -> Vec<String> {
        source().keys().cloned().collect()
    }

    #[test]
    fn batches_cover_every_key_once_and_respect_the_limit() {
        let (s, e) = (source(), english());
        assert_eq!(batches(&keys(), &s, &e, 10_000).len(), 1);
        let many = batches(&keys(), &s, &e, 30);
        assert!(many.len() > 1);
        let flat: Vec<_> = many.iter().flatten().cloned().collect();
        assert_eq!(flat, keys(), "ordem e unicidade preservadas");
        assert!(batches(&[], &s, &e, 100).is_empty());
    }

    #[test]
    fn reply_parser_tolerates_fences_and_chatter_but_not_garbage() {
        let ok = parse_reply("Claro!\n```json\n{\"a\": \"Apply\", \"n\": 3}\n```").unwrap();
        assert_eq!(ok.get("a").map(String::as_str), Some("Apply"));
        assert!(!ok.contains_key("n"), "valor que não é texto é ignorado");
        assert!(parse_reply("sem json").is_err());
        assert!(parse_reply("{ quebrado").is_err());
        assert!(parse_reply("[1,2]").is_err());
    }

    #[test]
    fn everything_valid_is_accepted_in_one_call() {
        let reply = r#"{"a":"Anwenden","b":"Auf {n} Bildschirme anwenden","c":"Es hat <b>kein Netzwerk</b>","d":"Speichern"}"#;
        let mock = Mock::new(vec![Ok(reply)]);
        let mut seen = Vec::new();
        let out = run(&mock, "de-DE", &source(), &english(), keys(), &AtomicBool::new(false), &mut |d, t| seen.push((d, t)));
        assert_eq!(out.translated.len(), 4);
        assert!(out.missing.is_empty() && out.error.is_none());
        assert_eq!(out.calls, 1);
        assert_eq!(seen.last(), Some(&(4, 4)));
        assert_eq!(out.usage.input, 100);
        assert!(mock.seen.lock().unwrap()[0].contains("Apply to {n} screens"), "o lote leva fonte e referência");
    }

    #[test]
    fn rejected_entries_are_retried_once_and_hostile_output_never_gets_in() {
        // 1ª resposta: "b" perdeu o marcador, "c" trouxe HTML, "d" ok, "extra" não foi pedida. 2ª corrige b e c.
        let first = r#"{"a":"Anwenden","b":"Auf alle Bildschirme","c":"<img src=x onerror=alert(1)>","d":"Speichern","extra":"x"}"#;
        let second = r#"{"b":"Auf {n} Bildschirme anwenden","c":"Es hat <b>kein Netzwerk</b>"}"#;
        let mock = Mock::new(vec![Ok(first), Ok(second)]);
        let out = run(&mock, "de-DE", &source(), &english(), keys(), &AtomicBool::new(false), &mut |_, _| {});
        assert_eq!(out.calls, 2);
        assert!(out.missing.is_empty(), "{:?}", out.missing);
        assert_eq!(out.translated.get("c").map(String::as_str), Some("Es hat <b>kein Netzwerk</b>"));
        assert!(!out.translated.contains_key("extra"));
        assert!(out.problems.iter().any(|p| p.starts_with("b:")) && out.problems.iter().any(|p| p.starts_with("c:")));
        let second_req = mock.seen.lock().unwrap()[1].clone();
        assert!(second_req.contains("\"b\"") && second_req.contains("\"c\"") && !second_req.contains("\"d\""), "só as recusadas");
    }

    #[test]
    fn a_backend_error_keeps_what_was_already_accepted() {
        // a pedida e b; só "a" volta; o reenvio de "b" falha com erro de chave.
        let mock = Mock::new(vec![Ok(r#"{"a":"Anwenden"}"#), Err("401 invalid x-api-key")]);
        let out = run(&mock, "de-DE", &source(), &english(), keys()[..2].to_vec(), &AtomicBool::new(false), &mut |_, _| {});
        assert_eq!(out.translated.len(), 1);
        assert_eq!(out.error.as_deref(), Some("401 invalid x-api-key"));
        assert_eq!(out.missing, vec!["b".to_string()]);
    }

    #[test]
    fn cancelling_stops_before_the_next_call() {
        let mock = Mock::new(vec![Ok("{}")]);
        let out = run(&mock, "de-DE", &source(), &english(), keys(), &AtomicBool::new(true), &mut |_, _| {});
        assert_eq!(out.calls, 0);
        assert_eq!(out.error.as_deref(), Some("cancelled"));
        assert_eq!(out.missing.len(), 4);
    }

    #[test]
    fn estimate_grows_with_the_work_and_prompt_names_the_target() {
        let (s, e) = (source(), english());
        let small = estimate_tokens("de-DE", &keys()[..1], &s, &e);
        let all = estimate_tokens("de-DE", &keys(), &s, &e);
        assert!(all > small && small > 0);
        assert!(system_prompt("ja-JP").contains("ja-JP"));
    }
}
