//! The engine's identification cache on disk (`devices.json`, see [`crate::dirs`]).
//! A missing, unreadable or other-version file starts empty: it is only a cache.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::engine::CachedDevice;

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    devices: Vec<CachedDevice>,
}

/// Entries, plus a note when the file existed but was not usable.
pub fn load(path: &Path) -> (Vec<CachedDevice>, Option<String>) {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (vec![], None),
        Err(e) => return (vec![], Some(format!("read {}: {e}", path.display()))),
    };
    match serde_json::from_str::<File>(&text) {
        Ok(f) if f.version == VERSION => (f.devices, None),
        Ok(f) => (
            vec![],
            Some(format!("{}: version {} ignored", path.display(), f.version)),
        ),
        Err(e) => (vec![], Some(format!("parse {}: {e}", path.display()))),
    }
}

pub fn save(path: &Path, devices: Vec<CachedDevice>) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string_pretty(&File {
        version: VERSION,
        devices,
    })
    .map_err(std::io::Error::other)?;
    crate::status::write_atomic(path, &json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::DeviceInfo;

    #[test]
    fn round_trip_and_bad_file() {
        let dir = std::env::temp_dir().join(format!("hostflip-devcache-{}", std::process::id()));
        let path = dir.join("devices.json");
        let e = CachedDevice {
            serial: "91AC364B".into(),
            firmware: "RBK68.03_B0010".into(),
            link: "C548:ABC".into(),
            devnum: 2,
            wpid: Some(0xB366),
            pairing_kind: Some(1),
            info: DeviceInfo::default(),
        };
        save(&path, vec![e.clone()]).unwrap();
        assert_eq!(load(&path), (vec![e], None));
        std::fs::write(&path, "{").unwrap();
        let (v, note) = load(&path);
        assert!(v.is_empty() && note.is_some());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(load(&path), (vec![], None));
    }
}
