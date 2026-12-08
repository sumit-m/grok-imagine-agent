//! The CLI's `--json` result for a command that makes files: the files it
//! saved, each with its `.json` sidecar, and its estimated cost; or the
//! `{"error": {...}}` line it prints when it fails.

use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Debug, Default, PartialEq)]
pub struct Made {
    pub media: Vec<PathBuf>,
    pub sidecars: Vec<PathBuf>,
    pub cost: Option<f64>,
}

/// The saved files the result names, if stdout holds one; files that aren't
/// there are left out.
pub fn parse(stdout: &str) -> Option<Made> {
    let result = stdout
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .find(|value| value.get("items").is_some())?;
    let mut made = Made {
        cost: result.get("cost").and_then(Value::as_f64),
        ..Made::default()
    };
    for item in result["items"].as_array().into_iter().flatten() {
        let path = |key: &str| item.get(key).and_then(Value::as_str).map(PathBuf::from);
        if let (Some(media), Some(sidecar)) = (path("path"), path("sidecar")) {
            if media.is_file() && sidecar.is_file() {
                made.media.push(media);
                made.sidecars.push(sidecar);
            }
        }
    }
    Some(made)
}

/// The output for people: the result line dropped, an error line as its
/// message and hint.
pub fn readable(text: &str) -> String {
    text.lines()
        .filter_map(|line| {
            let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
                return Some(line.to_string());
            };
            if value.get("items").is_some() {
                return None;
            }
            let error = value.get("error")?;
            let field = |key: &str| error.get(key).and_then(Value::as_str);
            let message = field("message").unwrap_or("failed").to_string();
            Some(match field("hint") {
                Some(hint) => format!("{message}\n  → {hint}"),
                None => message,
            })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A one-line summary from a sidecar, for commit messages:
/// `model: <id>, <aspect>, <resolution> (<w>x<h>), history_id: <id>`.
pub fn summary(sidecar: &Path) -> String {
    let Some(value) = std::fs::read_to_string(sidecar)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    else {
        return String::new();
    };
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let mut parts = Vec::new();
    if let Some(model) = text("model_id") {
        parts.push(format!("model: {model}"));
    }
    parts.extend(text("aspect_ratio").map(str::to_string));
    let size = value["width"]
        .as_u64()
        .zip(value["height"].as_u64())
        .map(|(w, h)| format!("({w}x{h})"));
    match (text("resolution"), size) {
        (Some(res), Some(size)) => parts.push(format!("{res} {size}")),
        (Some(res), None) => parts.push(res.to_string()),
        (None, Some(size)) => parts.push(size),
        (None, None) => {}
    }
    if let Some(id) = text("history_id") {
        parts.push(format!("history_id: {id}"));
    }
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_names_the_saved_files_and_the_cost() {
        let dir = std::env::temp_dir().join(format!("result-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (media, sidecar) = (dir.join("a.jpg"), dir.join("a.json"));
        std::fs::write(&media, b"x").unwrap();
        std::fs::write(
            &sidecar,
            r#"{"model_id":"m1","aspect_ratio":"16:9","resolution":"2K","width":2048,"height":1152,"history_id":"h1"}"#,
        )
        .unwrap();
        let stdout = format!(
            "{}\n",
            serde_json::json!({"items": [
                {"path": media, "sidecar": sidecar},
                {"path": dir.join("gone.jpg"), "sidecar": dir.join("gone.json")},
                {"result_url": "https://u"}
            ], "cost": 0.05})
        );
        assert_eq!(
            parse(&stdout),
            Some(Made {
                media: vec![media],
                sidecars: vec![sidecar.clone()],
                cost: Some(0.05)
            })
        );
        assert_eq!(
            summary(&sidecar),
            "model: m1, 16:9, 2K (2048x1152), history_id: h1"
        );
        assert_eq!(parse("no json here"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn readable_drops_the_result_and_spells_out_errors() {
        let text = "warning: kept @fox as text\n\
                    {\"items\":[],\"cost\":null}\n\
                    {\"error\":{\"code\":4,\"message\":\"Rate limited.\",\"hint\":\"Wait a minute.\"}}";
        assert_eq!(
            readable(text),
            "warning: kept @fox as text\nRate limited.\n  → Wait a minute."
        );
    }
}
