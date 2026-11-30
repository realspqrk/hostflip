//! Optional TOML config. Only follower slot maps for now:
//!
//! ```toml
//! # Keyboard channel 1 -> this follower's slot 2, 2 -> 1, 3 -> 3.
//! [[map]]
//! follower = "CF92191C"   # serial or unit id, as `hostflip status` prints it
//! slots = [2, 1, 3]
//! ```

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::engine::SlotMap;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    map: Vec<Map>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Map {
    follower: String,
    slots: Vec<u8>,
}

/// Load `explicit` (must exist) or the default file (if it exists).
pub fn load(explicit: Option<&Path>) -> Result<(Vec<SlotMap>, Option<PathBuf>)> {
    let path = match explicit {
        Some(p) => p.to_path_buf(),
        None => match crate::dirs::config_file().filter(|p| p.exists()) {
            Some(p) => p,
            None => return Ok((vec![], None)),
        },
    };
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let maps = parse(&text).with_context(|| format!("config {}", path.display()))?;
    Ok((maps, Some(path)))
}

fn parse(text: &str) -> Result<Vec<SlotMap>> {
    let f: File = toml::from_str(text)?;
    let mut out = vec![];
    for m in f.map {
        let follower = m.follower.trim().to_string();
        if follower.is_empty() {
            bail!("[[map]] follower is empty");
        }
        if m.slots.is_empty() || m.slots.iter().any(|s| !(1..=15).contains(s)) {
            bail!("[[map]] {follower}: slots must be 1-based channel numbers (1..=15)");
        }
        if out
            .iter()
            .any(|o: &SlotMap| o.follower.eq_ignore_ascii_case(&follower))
        {
            bail!("[[map]] {follower} appears twice");
        }
        out.push(SlotMap {
            follower,
            slots: m.slots,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_maps_and_rejects_junk() {
        let m = parse("[[map]]\nfollower = \"CF92191C\"\nslots = [2, 1, 3]\n").unwrap();
        assert_eq!(
            m,
            vec![SlotMap {
                follower: "CF92191C".into(),
                slots: vec![2, 1, 3]
            }]
        );
        assert!(parse("").unwrap().is_empty());
        assert!(parse("[[map]]\nfollower = \"x\"\nslots = [0]\n").is_err());
        assert!(parse("[[map]]\nfollower = \"x\"\nslots = [1]\nname = 1\n").is_err());
        assert!(parse("verbose = true\n").is_err());
    }
}
