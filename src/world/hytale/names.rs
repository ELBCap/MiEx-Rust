//! The names of blocks in saved worlds, which can include the state of the block.

use crate::nbt::Compound;

/// Splits `*Door_State_Definitions_Open` into the block `hytale:Door` and the property
/// `Definitions` with the value `Open`.
pub fn split_block_name(saved: &str) -> (String, Compound) {
    let mut properties = Compound::new();
    let mut name = saved;
    if let Some(rest) = saved.strip_prefix('*') {
        name = rest;
        if let Some((block, state)) = rest.split_once("_State_Definitions") {
            name = block;
            if let Some(state) = state.strip_prefix('_') {
                properties.set_str("Definitions", state);
            }
        } else if let Some((block, state)) = rest.split_once("_State_") {
            // Newer versions leave out the word: `*Deco_Mug_State_Filled_Water`.
            name = block;
            properties.set_str("Definitions", state);
        }
    }
    (with_hytale_namespace(name), properties)
}

pub fn with_hytale_namespace(name: &str) -> String {
    if name.contains(':') { name.to_owned() } else { format!("hytale:{name}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_states() {
        let split = |name| {
            let (name, properties) = split_block_name(name);
            (name, properties.text("Definitions"))
        };
        assert_eq!(split("Soil_Grass"), ("hytale:Soil_Grass".into(), None));
        assert_eq!(split("*Door_State_Definitions_OpenDoor_In"), ("hytale:Door".into(), Some("OpenDoor_In".into())));
        assert_eq!(split("*Deco_Mug_State_Filled_Water"), ("hytale:Deco_Mug".into(), Some("Filled_Water".into())));
        assert_eq!(split("*mod:Thing"), ("mod:Thing".into(), None));
    }
}
