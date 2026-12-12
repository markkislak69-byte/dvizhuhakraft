use crate::util::Res;
use serde_json::{json, Value};
use std::collections::HashMap;

/// expand a list of args (strings or {rules, value}) with variables
fn expand(list: &Value, vars: &HashMap<&str, String>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(arr) = list.as_array() else { return out };
    for item in arr {
        if let Some(s) = item.as_str() {
            out.push(fill(s, vars));
        } else if let Some(v) = item.get("value") {
            let allow = item.get("rules").map(|r| rules_allow(r)).unwrap_or(true);
            if !allow {
                continue;
            }
            match v {
                Value::String(s) => out.push(fill(s, vars)),
                Value::Array(a) => {
                    for x in a {
                        if let Some(s) = x.as_str() {
                            out.push(fill(s, vars));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn fill(s: &str, vars: &HashMap<&str, String>) -> String {
    let mut r = s.to_string();
    for (k, v) in vars {
        r = r.replace(&format!("${{{k}}}"), v);
    }
    r
}

fn rules_allow(rules: &Value) -> bool {
    crate::version::rules_json_allow(rules, &["has_custom_resolution"])
}

/// Build jvm and game args. Returns (jvm, game with placeholders filled).
pub fn build(resolved: &crate::version::Resolved, vars: &HashMap<&str, String>) -> Res<(Vec<String>, Vec<String>)> {
    if let Some(legacy) = &resolved.legacy_args {
        let game: Vec<String> = legacy.split_whitespace().map(|t| fill(t, vars)).collect();
        let jvm = vec![
            format!("-Djava.library.path={}", vars.get("natives_directory").cloned().unwrap_or_default()),
            "-cp".to_string(),
            vars.get("classpath").cloned().unwrap_or_default(),
        ];
        return Ok((jvm, game));
    }
    let jvm_raw = resolved.args.get("jvm").cloned().unwrap_or(json!([]));
    let game_raw = resolved.args.get("game").cloned().unwrap_or(json!([]));
    Ok((expand(&jvm_raw, vars), expand(&game_raw, vars)))
}
