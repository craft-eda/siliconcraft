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
    /// Reduced motion: every duration is 0 and the loops stop; settings saved before it was
    /// there have it off.
    #[serde(default)]
    reduced_motion: bool,
    /// The saved presets of the Layers tab, as the text `layers::SavedPresets` writes. It is
    /// read on its own, so text that cannot be read stays as it is until an explicit Reset.
    #[serde(default)]
    layer_presets: String,
    /// The workspace was saved after the default width of the Hierarchy dock changed, so a dock
    /// at the old default is a width the user set; settings saved before it lack it.
    #[serde(default)]
    hierarchy_width: bool,
}

/// What the settings hold.
pub struct Prefs {
    pub brightness: Brightness,
    pub workspace: Workspace,
    pub view_rulers: bool,
    pub reduced_motion: bool,
    pub layer_presets: String,
}

pub fn decode(text: &str) -> Result<Prefs, String> {
    if text.len() > MAX_BYTES {
        return Err("UI settings exceed the 256 KiB limit".into());
    }
    let saved: Saved =
        serde_json::from_str(text).map_err(|error| format!("Cannot read UI settings: {error}"))?;
    if saved.version != 1 {
        return Err(format!("Unsupported UI settings version {}", saved.version));
    }
    let workspace = Workspace::from_json_with(&saved.workspace, !saved.hierarchy_width)?;
    Ok(Prefs {
        brightness: saved.brightness,
        workspace,
        view_rulers: saved.view_rulers,
        reduced_motion: saved.reduced_motion,
        layer_presets: saved.layer_presets,
    })
}

pub fn encode(
    brightness: Brightness,
    workspace: &Workspace,
    view_rulers: bool,
    reduced_motion: bool,
    layer_presets: &str,
) -> Result<String, String> {
    serde_json::to_string(&Saved {
        version: 1,
        brightness,
        workspace: workspace.to_json()?,
        view_rulers,
        reduced_motion,
        layer_presets: layer_presets.to_owned(),
        hierarchy_width: true,
    })
    .map_err(|error| format!("Cannot encode UI settings: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn brightness_and_layout_roundtrip() -> Result<(), String> {
        let original = Workspace::default();
        let encoded = encode(Brightness::Light, &original, true, true, "")?;
        let restored = decode(&encoded)?;
        assert_eq!(restored.brightness, Brightness::Light);
        assert_eq!(restored.workspace.layout(), original.layout());
        assert!(restored.view_rulers && restored.reduced_motion);
        let off = decode(&encode(Brightness::Dark, &original, false, false, "")?)?;
        assert!(!off.view_rulers && !off.reduced_motion);
        Ok(())
    }
    #[test]
    fn settings_saved_before_the_rulers_have_them_off() -> Result<(), String> {
        let encoded = encode(Brightness::Dark, &Workspace::default(), true, true, "")?;
        let old = encoded
            .replace(",\"view_rulers\":true", "")
            .replace(",\"reduced_motion\":true", "");
        assert!(!old.contains("view_rulers") && !old.contains("reduced_motion"));
        let restored = decode(&old)?;
        assert!(!restored.view_rulers && !restored.reduced_motion);
        Ok(())
    }
    /// The old default width of the Hierarchy dock is widened once: in settings saved before the
    /// default changed. Settings saved since keep a dock the user set to that width.
    #[test]
    fn the_old_dock_width_is_widened_once() -> Result<(), String> {
        let wide = Workspace::default().to_json()?;
        assert!(wide.contains("480.0"), "the default dock is 480 wide");
        let narrow = Workspace::from_json_with(&wide.replace("480.0", "400.0"), false)?;
        let saved = encode(Brightness::Dark, &narrow, false, false, "")?;
        assert!(saved.contains("\"hierarchy_width\":true"));
        let kept = decode(&saved)?.workspace.to_json()?;
        assert!(
            kept.contains("400.0") && !kept.contains("480.0"),
            "a width set after the change is kept: {kept}"
        );
        let old = saved.replace(",\"hierarchy_width\":true", "");
        let widened = decode(&old)?.workspace.to_json()?;
        assert!(
            widened.contains("480.0") && !widened.contains("400.0"),
            "settings from before the change take the new width: {widened}"
        );
        Ok(())
    }
    #[test]
    fn unknown_version_and_malformed_data_are_diagnostics() -> Result<(), String> {
        let encoded = encode(Brightness::Dark, &Workspace::default(), false, false, "")?;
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
