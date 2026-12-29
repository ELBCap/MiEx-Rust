//! Wavefront OBJ files used as models. Materials are names of textures, optionally with a tint
//! index in front: `[0]minecraft:block/grass_block_top`.

use crate::color::Color;
use crate::model::baked::AnimationFrame;
use crate::model::{Direction, Model, ModelFace, ShadingMode, TexId};
use crate::pack::ModelHandler;
use crate::session::Session;
use std::path::{Path, PathBuf};

/// The options of the `obj` format of mod loaders.
#[derive(Debug, Default)]
pub struct ObjSettings {
    pub flip_v: bool,
    /// The file with the materials, instead of the one that the model names.
    pub materials: Option<PathBuf>,
    /// Objects and groups that are not shown.
    pub hidden: Vec<String>,
    /// The format of mod loaders: coordinates are in blocks, V points down and materials are
    /// defined in another file.
    pub of_loader: bool,
}

#[derive(Debug, Default)]
pub struct ObjModelHandler {
    textures: Vec<String>,
    faces: Vec<ObjFace>,
    /// The file with the materials.
    library: Option<String>,
    materials: Vec<Material>,
}

#[derive(Debug, Default, PartialEq)]
struct Material {
    name: String,
    texture: Option<String>,
    color: Option<[f32; 3]>,
    tint_index: Option<i32>,
}

/// Reads an MTL file.
fn read_materials(text: &str) -> Vec<Material> {
    let mut res: Vec<Material> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let (kind, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        if kind == "newmtl" {
            res.push(Material { name: rest.to_owned(), ..Default::default() });
        }
        let Some(material) = res.last_mut() else { continue };
        match kind.to_ascii_lowercase().as_str() {
            // Options come before the name.
            "map_kd" => material.texture = rest.split_whitespace().last().map(str::to_owned),
            "kd" => material.color = Some(numbers(rest)).filter(|c| *c != [1.0; 3]),
            "forge_tintindex" | "neoforge_tintindex" | "tintindex" => material.tint_index = rest.parse().ok(),
            _ => {}
        }
    }
    res
}

#[derive(Debug, PartialEq)]
struct ObjFace {
    points: [[f32; 3]; 4],
    uvs: [[f32; 2]; 4],
    texture: usize,
    tint_index: i32,
}

impl ObjModelHandler {
    pub fn read(path: &Path, settings: &ObjSettings) -> std::io::Result<Self> {
        let read = |path: &Path| Ok::<_, std::io::Error>(String::from_utf8_lossy(&std::fs::read(path)?).into_owned());
        let mut res = Self::parse(&read(path)?, settings);
        if settings.of_loader {
            // Names of materials in other packs contain a namespace, but the file lies next to the model.
            let library = res.library.as_deref().and_then(|l| l.rsplit(['/', ':']).next());
            let file = settings.materials.clone().or_else(|| Some(path.with_file_name(library?)));
            res.materials = file.and_then(|f| read(&f).ok()).map(|t| read_materials(&t)).unwrap_or_default();
        }
        Ok(res)
    }

    /// Lines that make no sense are skipped, as are faces without a texture or UVs.
    fn parse(text: &str, settings: &ObjSettings) -> Self {
        let mut res = Self::default();
        let mut points: Vec<[f32; 3]> = Vec::new();
        let mut uvs: Vec<[f32; 2]> = Vec::new();
        let mut tint_index = -1;
        let mut hidden = false;
        let scale = if settings.of_loader { 16.0 } else { 1.0 };
        let flip_v = settings.of_loader && !settings.flip_v;
        for line in text.lines() {
            let line = line.trim();
            let (kind, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            match kind {
                "v" => points.push(numbers(rest).map(|v: f32| v * scale)),
                "vt" => {
                    let [u, v] = numbers(rest);
                    uvs.push([u, if flip_v { 1.0 - v } else { v }].map(|v: f32| v * 16.0));
                }
                "mtllib" => res.library = Some(rest.trim().to_owned()),
                "o" | "g" => hidden = settings.hidden.iter().any(|name| name == rest.trim()),
                "usemtl" if !rest.trim().is_empty() => {
                    let tinted = rest.trim().strip_prefix('[').and_then(|r| r.split_once(']'));
                    let (tint, texture) = tinted.unwrap_or(("", rest.trim()));
                    tint_index = tint.trim().parse().unwrap_or(-1);
                    res.textures.push(texture.trim().to_owned());
                }
                "f" if !res.textures.is_empty() && !hidden => {
                    let corner = |token: &str| {
                        let mut parts = token.split('/');
                        let point = points.get(resolve(parts.next()?, points.len())?)?;
                        Some((*point, *uvs.get(resolve(parts.next()?, uvs.len())?)?))
                    };
                    if let Some(corners) = rest.split_whitespace().map(corner).collect::<Option<Vec<_>>>() {
                        res.add_polygon(&corners, tint_index);
                    }
                }
                _ => {}
            }
        }
        res
    }

    fn add_polygon(&mut self, corners: &[([f32; 3], [f32; 2])], tint_index: i32) {
        let texture = self.textures.len() - 1;
        // Larger polygons become a fan of quads.
        for start in (1..corners.len().saturating_sub(1)).step_by(2) {
            let (a, b, c) = (corners[0], corners[start], corners[start + 1]);
            // The fourth corner of a triangle lies on its last edge.
            let middle = || {
                let (p, q) = (std::array::from_fn(|i| (a.0[i] + c.0[i]) / 2.0), std::array::from_fn(|i| (a.1[i] + c.1[i]) / 2.0));
                (p, q)
            };
            let d = corners.get(start + 2).copied().unwrap_or_else(middle);
            let quad = [a, b, c, d];
            self.faces.push(ObjFace { points: quad.map(|v| v.0), uvs: quad.map(|v| v.1), texture, tint_index });
        }
    }
}

/// Missing or invalid numbers are 0.
fn numbers<const N: usize>(text: &str) -> [f32; N] {
    let mut res = [0.0; N];
    for (slot, token) in res.iter_mut().zip(text.split_whitespace()) {
        *slot = token.parse().unwrap_or(0.0);
    }
    res
}

/// Indices start at 1. Negative ones count from the end.
fn resolve(token: &str, count: usize) -> Option<usize> {
    match token.parse::<i64>().ok()? {
        0 => None,
        i if i > 0 => usize::try_from(i - 1).ok(),
        i => count.checked_sub(usize::try_from(-i).ok()?),
    }
}

fn direction([a, b, _, d]: &[[f32; 3]; 4]) -> Direction {
    let edge = |to: &[f32; 3]| -> [f32; 3] { std::array::from_fn(|i| to[i] - a[i]) };
    let ([x1, y1, z1], [x2, y2, z2]) = (edge(b), edge(d));
    let [x, y, z] = [y1 * z2 - z1 * y2, z1 * x2 - x1 * z2, x1 * y2 - y1 * x2];
    let pick = |v: f32, positive, negative| if v >= 0.0 { positive } else { negative };
    if x.abs() >= y.abs() && x.abs() >= z.abs() {
        pick(x, Direction::East, Direction::West)
    } else if y.abs() >= z.abs() {
        pick(y, Direction::Up, Direction::Down)
    } else {
        pick(z, Direction::South, Direction::North)
    }
}

impl ModelHandler for ObjModelHandler {
    fn geometry(&self, _session: &Session, model: &mut Model, _animation: Option<AnimationFrame>) {
        if self.faces.is_empty() {
            return;
        }
        let materials: Vec<Option<&Material>> =
            self.textures.iter().map(|name| self.materials.iter().find(|m| m.name == *name)).collect();
        let ids: Vec<String> = (0..self.textures.len()).map(|i| format!("#tex{i}")).collect();
        for ((id, texture), material) in ids.iter().zip(&self.textures).zip(&materials) {
            model.add_texture(id, material.and_then(|m| m.texture.as_deref()).unwrap_or(texture));
        }
        let ids: Vec<TexId> = ids.iter().map(|id| TexId::new(id)).collect();
        for face in &self.faces {
            let material = materials[face.texture];
            let mut res = ModelFace::from_points(
                face.points,
                face.uvs,
                ids[face.texture],
                material.and_then(|m| m.tint_index).unwrap_or(face.tint_index),
                direction(&face.points),
                model.double_sided,
                ShadingMode::Standard,
            );
            if let Some([r, g, b]) = material.and_then(|m| m.color) {
                res.set_color(Color::rgb(r, g, b));
            }
            model.faces.push(res);
        }
        model.update_occludes();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::AppOptions;
    use crate::pack::PackData;
    use std::sync::Arc;

    #[test]
    fn reads_faces() {
        let obj = ObjModelHandler::parse(
            "v 0 0 0\r\nv 16 0 0\r\nv 16 16 0\r\nv 0 16 .5\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nf 1/1 2/2 3/3\n\
             usemtl [2]minecraft:block/stone\nf 1/1 2/2 3/3 4/4\nf -4/1/1 -3/2/1 -2/3/1\nf 1 2 3\nf 1/1 2/2 9/3\n",
            &ObjSettings::default(),
        );
        assert_eq!(obj.textures, ["minecraft:block/stone"]);
        assert_eq!(obj.faces.len(), 2);
        assert_eq!(obj.faces[0].points[3], [0.0, 16.0, 0.5]);
        assert_eq!(obj.faces[0].uvs[2], [16.0, 16.0]);
        assert_eq!(obj.faces[1].points[3], [8.0, 8.0, 0.0]);
        assert_eq!(obj.faces[1].tint_index, 2);
        assert_eq!(direction(&obj.faces[1].points), Direction::South);
    }

    #[test]
    fn reads_models_of_loaders() {
        let settings = ObjSettings { of_loader: true, hidden: vec!["lid".into()], ..Default::default() };
        let quad = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 .75\nmtllib a.mtl\nusemtl m\n\
                    f 1/1 2/2 3/3\ng lid\nf 1/1 2/2 3/3\n";
        let mut obj = ObjModelHandler::parse(quad, &settings);
        assert_eq!(obj.faces.len(), 1);
        assert_eq!(obj.faces[0].points[2], [16.0, 16.0, 0.0]);
        assert_eq!(obj.faces[0].uvs[2], [16.0, 4.0]);
        obj.materials = read_materials("newmtl m\nKd 1 1 1\nmap_Kd #side\nforge_TintIndex 1\nnewmtl b\nKd 0 1 0");
        assert_eq!(obj.materials[0].texture.as_deref(), Some("#side"));
        assert_eq!((obj.materials[0].color, obj.materials[1].color), (None, Some([0.0, 1.0, 0.0])));
        let session = Session::new(PackData::empty(Arc::new(AppOptions::from_env())).into(), None);
        let mut model = Model::new("a", false);
        model.add_texture("#side", "a:b");
        obj.geometry(&session, &mut model, None);
        assert_eq!((model.texture(model.faces[0].texture), model.faces[0].tint_index), ("a:b", 1));
    }

    #[test]
    fn splits_polygons() {
        let mut obj = ObjModelHandler { textures: vec!["a".into()], ..Default::default() };
        let corners: Vec<_> = (0..6).map(|i| ([i as f32, 0.0, 0.0], [0.0; 2])).collect();
        obj.add_polygon(&corners[..5], -1);
        assert_eq!(obj.faces.len(), 2);
        assert_eq!(obj.faces[1].points.map(|p| p[0]), [0.0, 3.0, 4.0, 2.0]);
        obj.faces.clear();
        obj.add_polygon(&corners, -1);
        assert_eq!(obj.faces[1].points.map(|p| p[0]), [0.0, 3.0, 4.0, 5.0]);
        obj.add_polygon(&corners[..2], -1);
        assert_eq!(obj.faces.len(), 2);
    }
}
