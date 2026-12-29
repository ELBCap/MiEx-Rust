//! Creates the textures of banners from their patterns.

use super::mesh::Mesh;
use crate::model::builtins::create_banner_texture;
use crate::session::Session;
use parking_lot::Mutex;

/// The lock is held while a texture is created, so that no two threads write the same file.
#[derive(Default)]
pub struct Banners(Mutex<()>);

impl Banners {
    /// Replaces the texture of a mesh if it stands for a banner.
    pub fn resolve(&self, session: &Session, mesh: &mut Mesh) {
        let Some(name) = mesh.texture.strip_prefix("banner:") else { return };
        let _guard = self.0.lock();
        let texture = create_banner_texture(session, &mesh.extra_data, &format!("banner/{name}"));
        mesh.texture.clone_from(&texture);
        mesh.mat_texture = texture;
        mesh.animated_texture = false;
    }
}
