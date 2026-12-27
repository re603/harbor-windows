//! Settings and history on disk, as small JSON files in the user's app-data folder.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// Shared secret from pairing, hex.
    pub psk: String,
    #[serde(default)]
    pub addr: Option<String>,
    /// "phone" or "tablet"; empty in settings written before this was known.
    #[serde(default)]
    pub kind: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Config {
    pub id: String,
    pub name: String,
    pub download_dir: Option<String>,
    pub autostart_decided: bool,
    pub devices: Vec<Device>,
    /// Devices removed while they were away; kept until they have been told.
    pub removed: Vec<Device>,
    pub target: Option<String>,
}

pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("HARBOR_DATA") {
        return PathBuf::from(dir);
    }
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("Harbor")
}

/// Reads a file. If it is missing or damaged, the spare copy from the save before is used.
pub fn load<T: DeserializeOwned + Default>(name: &str) -> T {
    let dir = data_dir();
    read_json(&dir.join(name)).or_else(|| read_json(&dir.join(format!("{name}.bak")))).unwrap_or_default()
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Replaces a file so that a power cut at any moment leaves a complete version behind:
/// the new content is forced onto the disk before it takes the file's name, and the
/// version it replaces stays next to it as a spare.
pub fn save<T: Serialize>(name: &str, value: &T) {
    let dir = data_dir();
    let _ = fs::create_dir_all(&dir);
    let Ok(bytes) = serde_json::to_vec_pretty(value) else { return };
    let path = dir.join(name);
    let tmp = dir.join(format!("{name}.tmp"));
    let written = File::create(&tmp).and_then(|mut f| {
        f.write_all(&bytes)?;
        f.sync_all()
    });
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
        return;
    }
    if read_json::<serde_json::Value>(&path).is_some() {
        let _ = fs::rename(&path, dir.join(format!("{name}.bak")));
    }
    let _ = fs::rename(&tmp, &path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_file_falls_back_to_the_spare() {
        let dir = std::env::temp_dir().join(format!("harbor-store-test-{}", std::process::id()));
        std::env::set_var("HARBOR_DATA", &dir);
        let first = Config { id: "a".repeat(32), name: "one".into(), ..Default::default() };
        save("settings.json", &first);
        let second = Config { name: "two".into(), ..first.clone() };
        save("settings.json", &second);
        assert_eq!(load::<Config>("settings.json").name, "two");

        // What a power cut can leave behind: the right size, but no content.
        fs::write(dir.join("settings.json"), vec![0u8; 180]).unwrap();
        let back: Config = load("settings.json");
        assert_eq!((back.id.len(), back.name.as_str()), (32, "one"));

        // Saving over the damaged file must not throw the spare away.
        save("settings.json", &Config { name: "three".into(), ..first.clone() });
        fs::write(dir.join("settings.json"), b"").unwrap();
        assert_eq!(load::<Config>("settings.json").name, "one");

        std::env::remove_var("HARBOR_DATA");
        let _ = fs::remove_dir_all(&dir);
    }
}
