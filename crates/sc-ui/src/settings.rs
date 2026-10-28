use sc_craft_adapter::{docking::Workspace, theme::Brightness};
use serde::{Deserialize, Serialize};

pub const KEY: &str = "siliconcraft.ui.v1";
const MAX_BYTES: usize = 256 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    version: u32,
    brightness: Brightness,
    workspace: String,
}

pub fn decode(text: &str) -> Result<(Brightness, Workspace), String> {
    if text.len() > MAX_BYTES {
        return Err("UI settings exceed the 256 KiB limit".into());
    }
    let saved: Saved =
        serde_json::from_str(text).map_err(|error| format!("Cannot read UI settings: {error}"))?;
    if saved.version != 1 {
        return Err(format!("Unsupported UI settings version {}", saved.version));
    }
    let workspace = Workspace::from_json(&saved.workspace)?;
    Ok((saved.brightness, workspace))
}

pub fn encode(brightness: Brightness, workspace: &Workspace) -> Result<String, String> {
    serde_json::to_string(&Saved {
        version: 1,
        brightness,
        workspace: workspace.to_json()?,
    })
    .map_err(|error| format!("Cannot encode UI settings: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn brightness_and_layout_roundtrip() -> Result<(), String> {
        let original = Workspace::default();
        let encoded = encode(Brightness::Light, &original)?;
        let (brightness, restored) = decode(&encoded)?;
        assert_eq!(brightness, Brightness::Light);
        assert_eq!(restored.layout(), original.layout());
        Ok(())
    }
    #[test]
    fn unknown_version_and_malformed_data_are_diagnostics() -> Result<(), String> {
        let encoded = encode(Brightness::Dark, &Workspace::default())?;
        assert!(
            decode(&encoded.replacen("\"version\":1", "\"version\":99", 1))
                .is_err_and(|error| error == "Unsupported UI settings version 99")
        );
        assert!(decode("{").is_err_and(|error| error.starts_with("Cannot read UI settings:")));
        assert!(
            decode(&"x".repeat(MAX_BYTES + 1))
                .is_err_and(|error| error == "UI settings exceed the 256 KiB limit")
        );
        Ok(())
    }
}
