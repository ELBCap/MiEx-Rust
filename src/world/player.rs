use crate::nbt::Compound;
use crate::util::json::{self, ObjectExt};
use std::path::Path;

#[derive(Clone, Debug, Default)]
pub struct Player {
    pub uuid: String,
    /// The same as `uuid` until the name is known.
    pub name: String,
    pub position: [f64; 3],
    pub dimension: String,
    pub data: Compound,
}

impl Player {
    /// Reads a `playerdata/<uuid>.dat` file.
    pub fn from_file(path: &Path) -> Option<Self> {
        let uuid = path.file_name()?.to_str()?.strip_suffix(".dat")?.to_owned();
        let data = crate::nbt::read_file(path).ok()?;
        let mut position = [0.0; 3];
        for (to, from) in position.iter_mut().zip(data.list("Pos").unwrap_or_default()) {
            *to = from.as_f64();
        }
        // Before 1.16 the dimension was a number.
        let dimension = match data.text("Dimension").as_deref() {
            None | Some("0") => "minecraft:overworld".to_owned(),
            Some("-1") => "minecraft:the_nether".to_owned(),
            Some("1") => "minecraft:the_end".to_owned(),
            Some(name) => name.to_owned(),
        };
        Some(Self { name: uuid.clone(), uuid, position, dimension, data })
    }
}

/// Asks Mojang for the names of the given players and reports each one as it arrives. Blocks, so
/// call it from a thread of its own, and only when the user allows network access.
pub fn look_up_names(uuids: Vec<String>, mut found: impl FnMut(String, String)) {
    let agent = ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(10)).build();
    for uuid in uuids {
        let id = uuid.replace('-', "");
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let url = format!("https://api.minecraftservices.com/minecraft/profile/lookup/{id}");
        let Ok(response) = agent.get(&url).call() else { continue };
        let name = response.into_string().ok().and_then(|t| json::parse(&t).ok()).and_then(|v| v.get_text("name"));
        if let Some(name) = name {
            found(uuid, name);
        }
    }
}
