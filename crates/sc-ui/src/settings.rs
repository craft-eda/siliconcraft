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
    /// The rulers along the canvas; settings saved before they existed have them off.
    #[serde(default)]
    view_rulers: bool,
}

pub fn decode(text: &str) -> Result<(Brightness, Workspace, bool), String> {
    if text.len() > MAX_BYTES {
        return Err("UI settings exceed the 256 KiB limit".into());
    }
    let saved: Saved =
        serde_json::from_str(text).map_err(|error| format!("Cannot read UI settings: {error}"))?;
    if saved.version != 1 {
        return Err(format!("Unsupported UI settings version {}", saved.version));
    }
    let workspace = Workspace::from_json(&saved.workspace)?;
    Ok((saved.brightness, workspace, saved.view_rulers))
}

pub fn encode(
    brightness: Brightness,
    workspace: &Workspace,
    view_rulers: bool,
) -> Result<String, String> {
    serde_json::to_string(&Saved {
        version: 1,
        brightness,
        workspace: workspace.to_json()?,
        view_rulers,
    })
    .map_err(|error| format!("Cannot encode UI settings: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn brightness_and_layout_roundtrip() -> Result<(), String> {
        let original = Workspace::default();
        let encoded = encode(Brightness::Light, &original, true)?;
        let (brightness, restored, rulers) = decode(&encoded)?;
        assert_eq!(brightness, Brightness::Light);
        assert_eq!(restored.layout(), original.layout());
        assert!(rulers);
        assert!(!decode(&encode(Brightness::Dark, &original, false)?)?.2);
        Ok(())
    }
    #[test]
    fn settings_saved_before_the_rulers_have_them_off() -> Result<(), String> {
        let encoded = encode(Brightness::Dark, &Workspace::default(), true)?;
        let old = encoded.replace(",\"view_rulers\":true", "");
        assert!(!old.contains("view_rulers"));
        assert!(!decode(&old)?.2);
        Ok(())
    }
    #[test]
    fn unknown_version_and_malformed_data_are_diagnostics() -> Result<(), String> {
        let encoded = encode(Brightness::Dark, &Workspace::default(), false)?;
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
