use super::loaders;
use crate::model::baked::{AnimationHandler, BakeContext, BakedBlockState, BlockPos};
use crate::model::custom::{Look, ModelBuilder, Placement};
use crate::model::{BlockStateHandler, DefaultTexture, Model};
use crate::nbt::{text_matches, Compound};
use crate::pack::bedrock;
use crate::session::Session;
use crate::util::json::{JsonExt, ObjectExt, Value};
use crate::util::{log, with_namespace};
use rustc_hash::FxHashSet;
use std::sync::Arc;

const CONNECT: &str = "miex_connect_";

/// Decides whether a part of a blockstate file is used.
#[derive(Debug)]
enum Condition {
    All(Vec<Condition>),
    Any(Vec<Condition>),
    Property { name: String, values: Vec<String>, invert: bool },
    /// `miex_connect_<dx>_<dy>_<dz>`: tests a neighbouring block.
    Neighbour { offset: [i32; 3], blocks: Vec<(NeighbourMatch, bool)> },
}

#[derive(Debug)]
enum NeighbourMatch {
    /// The same block with the same properties.
    This,
    Names(FxHashSet<String>),
}

struct State<'a> {
    session: &'a Session,
    properties: &'a Compound,
    pos: BlockPos,
    defaults: &'a [(String, String)],
}

impl Condition {
    fn always() -> Self {
        Self::All(Vec::new())
    }

    /// The key of a variant: `a=b,c=d`, with `||` between alternatives.
    fn from_variant(session: &Session, key: &str) -> Self {
        let group = |text: &str| {
            let checks = text.split(',').filter_map(|c| c.split_once('='));
            Self::All(checks.map(|(k, v)| Self::check(session, k.trim(), vec![v.trim().to_owned()], false)).collect())
        };
        match key.contains("||") {
            true => Self::Any(key.split("||").map(group).collect()),
            false => group(key),
        }
    }

    /// The `when` of a multipart entry.
    fn from_json(session: &Session, value: &Value) -> Self {
        let Some(object) = value.as_object() else { return Self::always() };
        let list = |v: &Value| -> Vec<Self> {
            v.as_array().into_iter().flatten().map(|v| Self::from_json(session, v)).collect()
        };
        let checks = object.iter().map(|(key, value)| match key.as_str() {
            "OR" => Self::Any(list(value)),
            "AND" => Self::All(list(value)),
            _ => {
                let texts: Vec<String> = match value {
                    Value::Array(items) => items.iter().filter_map(JsonExt::text).collect(),
                    other => other.text().into_iter().collect(),
                };
                let connects = key.starts_with(CONNECT);
                let invert = !connects && texts.first().is_some_and(|t| t.starts_with('!'));
                let texts = texts.iter().map(|t| if invert { t.trim_start_matches('!') } else { t });
                let values = texts.flat_map(|t| t.split('|')).map(str::to_owned).collect();
                Self::check(session, key, values, invert)
            }
        });
        Self::All(checks.collect())
    }

    fn check(session: &Session, name: &str, values: Vec<String>, invert: bool) -> Self {
        let offset = name.strip_prefix(CONNECT).and_then(|rest| {
            let mut parts = rest.split('_').map(|p| p.parse().ok());
            Some([parts.next()??, parts.next()??, parts.next()??])
        });
        let Some(offset) = offset else {
            return Self::Property { name: name.to_owned(), values, invert };
        };
        let blocks = values.iter().flat_map(|v| v.split('|')).map(|value| {
            let (name, invert) = value.strip_prefix('!').map_or((value, false), |v| (v, true));
            let names = if name.eq_ignore_ascii_case("this") {
                NeighbourMatch::This
            } else {
                NeighbourMatch::Names(session.tags.expand(name).into_iter().collect())
            };
            (names, invert)
        });
        Self::Neighbour { offset, blocks: blocks.collect() }
    }

    fn matches(&self, state: &State) -> bool {
        match self {
            Self::All(conditions) => conditions.iter().all(|c| c.matches(state)),
            Self::Any(conditions) => conditions.iter().any(|c| c.matches(state)),
            Self::Property { name, values, invert } => {
                let found = match state.properties.get(name) {
                    Some(tag) => values.iter().any(|v| tag.matches_text(v)),
                    None => {
                        let default = state.defaults.iter().find(|(n, _)| n == name).map_or("", |(_, v)| v);
                        values.iter().any(|v| text_matches(default, v))
                    }
                };
                found != *invert
            }
            Self::Neighbour { offset: [dx, dy, dz], blocks } => {
                let (session, pos) = (state.session, state.pos);
                let this = session.world_block(pos.x, pos.y, pos.z, pos.layer);
                session.world_blocks(pos.x + dx, pos.y + dy, pos.z + dz).iter().any(|id| {
                    blocks.iter().any(|(block, invert)| {
                        let matches = match block {
                            NeighbourMatch::This => *id == this,
                            NeighbourMatch::Names(names) => names.contains(&*session.blocks.get(*id).name),
                        };
                        matches != *invert
                    })
                })
            }
        }
    }

    fn needs_neighbours(&self) -> bool {
        match self {
            Self::All(conditions) | Self::Any(conditions) => conditions.iter().any(Self::needs_neighbours),
            Self::Property { .. } => false,
            Self::Neighbour { .. } => true,
        }
    }

    /// Collects every value that is mentioned for each property.
    fn collect_properties(&self, out: &mut Vec<(String, Vec<String>)>) {
        match self {
            Self::All(conditions) | Self::Any(conditions) => conditions.iter().for_each(|c| c.collect_properties(out)),
            Self::Neighbour { .. } => {}
            Self::Property { name, values, .. } => {
                let index = out.iter().position(|(n, _)| n == name).unwrap_or_else(|| {
                    out.push((name.clone(), Vec::new()));
                    out.len() - 1
                });
                for value in values {
                    if !out[index].1.contains(value) {
                        out[index].1.push(value.clone());
                    }
                }
            }
        }
    }
}

struct Part {
    condition: Condition,
    /// One of them is picked by weight.
    models: Vec<Arc<Model>>,
    animation: Option<Arc<AnimationHandler>>,
}

/// A file in `blockstates`.
pub struct JavaBlockStateHandler {
    parts: Vec<Part>,
    /// Used instead of the animations of the models.
    animation: Option<Arc<AnimationHandler>>,
    /// Values for properties that a saved block does not mention.
    defaults: Vec<(String, String)>,
    needs_neighbours: bool,
    /// Whether some models depend on the data of the block.
    has_custom_models: bool,
}

fn read_model(session: &Session, block: &str, value: &Value, double_sided: bool) -> Option<Arc<Model>> {
    let Some(name) = value.get_text("model") else {
        // Newer loaders allow several models at once: `{"fabric:type": "fabric:composite", "models": [..]}`.
        let mut models = value.get_array("models")?.iter().filter_map(|v| read_model(session, block, v, double_sided));
        let mut res = (*models.next()?).clone();
        res.weight = value.get_f32("weight").unwrap_or(1.0);
        res.resolve_textures();
        models.for_each(|m| loaders::merge(&mut res, &m));
        res.update_occludes();
        return Some(Arc::new(res));
    };
    let name = loaders::existing_name(block, with_namespace(&name), |name| {
        // Models that are made in code have no file, but neither are there two of the same path.
        loaders::exists(session, name)
    });
    let model = session.models.get(session, &name, double_sided);
    let angle = |key| value.get_f32(key).unwrap_or(0.0);
    let (x, y, z) = (angle("x"), angle("y"), angle("z"));
    let weight = value.get_f32("weight").unwrap_or(1.0);
    let is_locked = model.custom.is_some() && value.get_bool("uvlock") == Some(true);
    if (x, y, z) == (0.0, 0.0, 0.0) && weight == model.weight && !is_locked {
        return Some(model);
    }
    let mut model = (*model).clone();
    model.weight = weight;
    let uv_lock = value.get_bool("uvlock").unwrap_or(false);
    if (x, y, z) != (0.0, 0.0, 0.0) {
        model.rotate(x, y, z, uv_lock);
        model.update_occludes();
    }
    if let Some(custom) = &mut model.custom {
        custom.placement = Placement { rotation: [x, y, z], uv_lock };
    }
    Some(Arc::new(model))
}

impl Part {
    fn new(session: &Session, block: &str, condition: Condition, models: &Value, double_sided: bool) -> Self {
        let read = |value| read_model(session, block, value, double_sided);
        let models: Vec<_> = match models {
            Value::Array(items) => items.iter().filter_map(read).collect(),
            other => read(other).into_iter().collect(),
        };
        let animation = models.iter().find_map(|m| m.animation.as_deref());
        let animation = animation.and_then(|a| bedrock::block_animation(session, a));
        Self { condition, models, animation }
    }
}

impl JavaBlockStateHandler {
    pub fn new(session: &Session, name: &str, value: &Value) -> Self {
        let config = &session.config;
        let double_sided = config.double_sided.contains(name) || config.force_double_sided_on_everything;
        let mut parts = Vec::new();
        for (key, models) in value.get_object("variants").into_iter().flatten() {
            let condition = Condition::from_variant(session, key);
            parts.push(Part::new(session, name, condition, models, double_sided));
        }
        if parts.is_empty() {
            for part in value.get_array("multipart").into_iter().flatten() {
                let condition = part.field("when").map_or_else(Condition::always, |w| Condition::from_json(session, w));
                let models = part.field("apply").unwrap_or(&Value::Null);
                parts.push(Part::new(session, name, condition, models, double_sided));
            }
        }
        if parts.iter().any(|p| p.models.is_empty()) {
            log::warn(format_args!("The blockstate file of {name} has entries without a model"));
        }
        if let Some(frame) = loaders::for_block(name) {
            for model in parts.iter_mut().flat_map(|p| &mut p.models).filter(|m| m.custom.is_none()) {
                Arc::make_mut(model).custom = Some(frame.clone());
            }
        }
        // Many plants have a face for each side in the same place, which renderers draw black.
        for model in parts.iter_mut().flat_map(|p| &mut p.models) {
            for (face, offset) in model.coinciding_backs() {
                Arc::make_mut(model).faces[face].translate(offset);
            }
        }
        let transparent = config.transparent_occlusion.contains(name) && !config.leaves_occlusion.contains(name);
        for model in parts.iter_mut().flat_map(|p| &mut p.models) {
            if config.no_occlusion.contains(name) {
                let model = Arc::make_mut(model);
                model.faces.iter_mut().for_each(|f| f.no_occlusion());
                model.update_occludes();
            }
            // Transparent blocks next to each other would otherwise have coinciding faces.
            if config.move_transparent_faces && transparent && model.has_faces_on_border() {
                Arc::make_mut(model).move_faces_from_border();
            }
        }

        let mut properties = Vec::new();
        parts.iter().for_each(|p| p.condition.collect_properties(&mut properties));
        let defaults = properties.into_iter().map(|(name, mut values)| {
            if values.iter().any(|v| v == "true" || v == "false") {
                for value in ["false", "true"] {
                    if !values.iter().any(|v| v == value) {
                        values.push(value.to_owned());
                    }
                }
            }
            let default = session.translations.java_defaults.general(&name, &values).to_owned();
            (name, default)
        });
        let defaults = defaults.collect();
        Self {
            defaults,
            animation: value.get_text("animation").and_then(|a| bedrock::block_animation(session, &a)),
            needs_neighbours: parts.iter().any(|p| p.condition.needs_neighbours()),
            has_custom_models: parts.iter().flat_map(|p| &p.models).any(|m| m.custom.is_some()),
            parts,
        }
    }

    /// Stands in for `minecraft:air` when no pack defines it.
    pub fn empty() -> Self {
        Self { parts: Vec::new(), animation: None, defaults: Vec::new(), needs_neighbours: false, has_custom_models: false }
    }
}

impl BlockStateHandler for JavaBlockStateHandler {
    fn bake(&self, ctx: &BakeContext) -> BakedBlockState {
        let state =
            State { session: ctx.session, properties: ctx.properties, pos: ctx.pos, defaults: &self.defaults };
        let used = self.parts.iter().filter(|p| !p.models.is_empty() && p.condition.matches(&state));
        let used: Vec<_> = used.collect();
        let animation = self.animation.as_ref().or_else(|| used.iter().find_map(|p| p.animation.as_ref()));
        let mut models: Vec<_> = used.iter().map(|p| p.models.clone()).collect();
        if let (Some(frame), Some(animation)) = (ctx.animation, animation) {
            for model in models.iter_mut().flatten() {
                bedrock::animate_model(ctx.session, Arc::make_mut(model), animation, frame.time);
            }
        }
        let look = self.has_custom_models.then(|| {
            let tint = ctx.state.tint.as_ref().map(|t| t.layers(Some(ctx.properties)).clone());
            let mut look = Look::new(tint, ctx.state.flags);
            for model in models.iter_mut().flatten() {
                if let Some(built) = ModelBuilder::run(model, ctx, &mut look) {
                    *model = Arc::new(built);
                }
            }
            look
        });
        ctx.apply_extra_animation(&mut models);
        let mut res = BakedBlockState::new(ctx, models, animation.cloned());
        if let Some(look) = look {
            (res.tint, res.flags) = (look.tint, look.flags);
        }
        res.location_dependent = self.needs_neighbours;
        res
    }

    fn default_texture(&self) -> DefaultTexture {
        let models = self.parts.iter().filter_map(|p| p.models.first());
        models.into_iter().map(|m| m.default_texture()).find(|t| !t.texture.is_empty()).unwrap_or_default()
    }

    fn needs_connection_info(&self) -> bool {
        self.needs_neighbours
    }
}
