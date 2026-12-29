use super::Entity;
use crate::export::settings::ExportSettings;
use crate::export::ExportError;
use crate::session::Session;
use crate::util::binary::BinaryWrite;
use crate::util::log;
use crate::util::progress::Progress;
use std::io::Write;

/// Writes the `_entities.miex` file. Entities are not exported, so it is empty.
pub fn write_entities(
    _session: &Session,
    settings: &ExportSettings,
    out: &mut dyn Write,
    _progress: &Progress,
) -> Result<(), ExportError> {
    if !settings.entities.export.is_empty() {
        log::warn("The export settings choose entities, but this version does not export them.");
    }
    // No models and no entities.
    out.put_i32s(&[0, 0])?;
    Ok(())
}

/// The entities of the regions that are exported as part of the blocks (`exportEntityAsBlocks`).
pub fn entities_as_blocks(_session: &Session, _min: (i32, i32), _max: (i32, i32)) -> Vec<Entity> {
    Vec::new()
}
