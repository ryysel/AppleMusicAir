//! Quasar clock display via its persisted settings file.
//!
//! Alice already understands `включи часы` / `выключи часы`; for the API path
//! the plugin updates the same file `maind` reads for the Mini 2 LED clock.

use anyhow::{ensure, Result};
use serde_json::json;

/// Quasar's persisted clock display state.
const CLOCK_SETTINGS: &str = "/data/quasar/data/clock_display_settings.dat";

/// Ask Quasar to show or hide the LED clock.
pub async fn clock(enabled: bool) -> Result<()> {
    clock_at(CLOCK_SETTINGS, enabled).await
}

async fn clock_at(path: &str, enabled: bool) -> Result<()> {
    let raw = tokio::fs::read(path).await?;
    let mut value: serde_json::Value = serde_json::from_slice(&raw)?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("Clock settings is not a JSON object"))?;
    object.insert("clockEnabled".into(), json!(enabled));
    object.insert("isClockOn".into(), json!(enabled));
    let temp = format!("{path}.tmp");
    tokio::fs::write(&temp, serde_json::to_vec(&value)?).await?;
    tokio::fs::rename(&temp, path).await?;
    let check: serde_json::Value = serde_json::from_slice(&tokio::fs::read(path).await?)?;
    ensure!(
        check["clockEnabled"].as_bool() == Some(enabled)
            && check["isClockOn"].as_bool() == Some(enabled),
        "Clock settings write was not applied"
    );
    println!("quasar_clock_file enabled={enabled}");
    Ok(())
}

/// The phrase Alice already understands.
#[allow(dead_code)]
pub fn clock_phrase(enabled: bool) -> &'static str {
    if enabled {
        "включи часы"
    } else {
        "выключи часы"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_phrases_are_the_native_ones() {
        assert_eq!(clock_phrase(true), "включи часы");
        assert_eq!(clock_phrase(false), "выключи часы");
    }

    #[tokio::test]
    async fn clock_file_roundtrip_preserves_other_fields() {
        let path = std::env::temp_dir().join(format!("clock-{}.json", uuid::Uuid::new_v4()));
        tokio::fs::write(
            &path,
            br#"{"brightness":0.5,"clockEnabled":false,"isClockOn":false,"showClockDuringDnd":true}"#,
        )
        .await
        .unwrap();
        clock_at(path.to_str().unwrap(), true).await.unwrap();
        let value: serde_json::Value =
            serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
        assert_eq!(value["clockEnabled"], json!(true));
        assert_eq!(value["isClockOn"], json!(true));
        assert_eq!(value["brightness"], json!(0.5));
        assert_eq!(value["showClockDuringDnd"], json!(true));
        let _ = tokio::fs::remove_file(path).await;
    }
}
