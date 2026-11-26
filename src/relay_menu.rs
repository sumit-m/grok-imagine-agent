//! Publishes the message-box panel to the relay, so clients that can't read
//! Buzz Desktop's `custom_harnesses` folder (the web client) can show it.
//!
//! The panel is a NIP-78 application-data event: kind 30078, `d` tag
//! `buzz-composer`, signed with the agent's own key through `buzz raw
//! publish`, so each agent identity has one current panel. Its content is
//! `{"v":1,"harness":"imagine","label":"Imagine","composer":{…}}`, where
//! `composer` is the same block `install.ps1` writes into `imagine.json`,
//! minus the `refresh` command only Desktop can run. It is rebuilt from
//! `models.ini` and `presets.ini` and published again whenever it changes.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::{job, models, presets, proc};

pub const KIND: u32 = 30078;
pub const D_TAG: &str = "buzz-composer";
const VERSION: u32 = 1;
/// How often the ini files are read again; an edit shows up within this.
const POLL: Duration = Duration::from_secs(30);
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(30);

/// Starts publishing when running as an agent (buzz-acp gives the key), unless
/// `IMAGINE_AGENT_PUBLISH_MENU=0`.
pub fn spawn(config: Arc<job::Config>) {
    if std::env::var_os("BUZZ_PRIVATE_KEY").is_none()
        || std::env::var("IMAGINE_AGENT_PUBLISH_MENU").as_deref() == Ok("0")
    {
        return;
    }
    std::thread::spawn(move || {
        let mut published: Option<String> = None;
        loop {
            let content = content(&composer(config.imagine_dir()));
            if published.as_ref() != Some(&content) {
                match publish(&config, &content) {
                    Ok(()) => {
                        eprintln!("imagine-agent: panel published to the relay");
                        published = Some(content);
                    }
                    Err(e) => eprintln!("imagine-agent: panel not published: {e}"),
                }
            }
            std::thread::sleep(POLL);
        }
    });
}

/// The panel `install.ps1` writes, filled from the ini files.
pub fn composer(ini_dir: Option<&Path>) -> Value {
    let mut composer = json!({
        "modes": [{ "id": "image", "label": "Image" }],
        "controls": [{
            "id": "repo", "kind": "repoFolder", "label": "Save to repository",
            "icon": "git-branch", "defaultFolder": "assets/", "options": []
        }]
    });
    if let Some(dir) = ini_dir {
        if let Err(e) = models::refresh_composer(&mut composer, &dir.join("models.ini")) {
            eprintln!("imagine-agent: panel models not read: {e}");
        }
        if let Err(e) = presets::refresh_composer(&mut composer, &dir.join("presets.ini")) {
            eprintln!("imagine-agent: panel presets not read: {e}");
        }
    }
    for control in composer
        .get_mut("controls")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(map) = control.as_object_mut() {
            map.remove("refresh");
        }
    }
    composer
}

fn content(composer: &Value) -> String {
    json!({
        "v": VERSION,
        "harness": crate::composer::HARNESS_ID,
        "label": "Imagine",
        "composer": composer,
    })
    .to_string()
}

fn publish(config: &job::Config, content: &str) -> Result<(), String> {
    let event = json!({
        "kind": KIND,
        "tags": [
            ["d", D_TAG],
            ["harness", crate::composer::HARNESS_ID],
            ["alt", "Message-box panel for the Imagine agent"]
        ],
        "content": content,
    })
    .to_string();
    let mut cmd = proc::command(&config.buzz);
    cmd.args(["raw", "publish", "--event-json", "-"]);
    match proc::run(cmd, Some(&event), PUBLISH_TIMEOUT) {
        Ok(output) if output.success => Ok(()),
        Ok(output) => Err(output.failure_text()),
        Err(e) => Err(format!("{}: {e}", config.buzz.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_ini_files_give_a_full_panel() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../grok-imagine-cli");
        if !dir.join("models.ini").is_file() {
            return;
        }
        let composer = composer(Some(&dir));
        let modes: Vec<&str> = composer["modes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert!(modes.contains(&"image"), "{modes:?}");
        assert!(composer["controls"].as_array().unwrap().len() > 1);
        assert!(!composer.to_string().contains("\"refresh\""));
        let content: Value = serde_json::from_str(&content(&composer)).unwrap();
        assert_eq!(content["harness"], "imagine");
    }

    #[test]
    fn without_ini_files_the_base_panel_is_published() {
        let composer = composer(None);
        assert_eq!(composer["controls"][0]["id"], "repo");
    }
}
