use super::eval::Context;
use super::value::{Name, Value};
use crate::math::Vec3;
use crate::nbt::{Compound, Tag};
use crate::util::log;

/// The functions of `query`, with the names of the properties they read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum QueryFn {
    /// What cannot be known for an exported world.
    Constant(f32),
    /// Whether a property is set and greater than 0.
    Flag(&'static str),
    /// A property, or a default value.
    Number(&'static str, f32),
    Whole(&'static str),
    All,
    Any,
    AllTags,
    AnyTag,
    AnyFamily,
    ApproxEqual,
    /// The first three arguments are the position of the block.
    BlockTags { relative: bool, all: bool },
    Property,
    HasProperty,
    Count,
    Log,
    Name,
    BlockName,
    HasBiomeTag,
    HasBiome,
    /// Height of the highest block plus an offset.
    Height(i32),
    InRange,
    Position,
    EquippedItem,
    IsItemEquipped,
    IsNameAny,
    IsItemNameAny,
    HeadPitch,
    HeadYaw,
    BodyPitch,
    BodyYaw,
    MovementDirection,
    PositionDelta,
    IsMoving,
    VerticalSpeed,
    ModifiedMoveSpeed,
    GroundSpeed,
    CardinalFacing { vertical: bool },
    DistanceFromCamera,
    LodIndex,
    CameraRotation,
    RotationToCamera,
    HadComponentGroup,
    HasComponent,
    HasArmorSlot,
    HasTarget,
    IsAlive,
    IsLevitating,
    TouchesWater,
    IsInFluid(&'static str),
    DeltaTime,
    AnimTime,
    LifeTime,
    LerpTime,
    AllAnimationsFinished,
    AnyAnimationFinished,
    BoneBox,
    BoneTransform,
    BoneOrigin,
    BoneRotation,
    BonePivot,
    LocatorOffset,
}

/// Collision boxes larger than this are not real.
const MAX_BOX_BLOCKS: i32 = 64;

impl QueryFn {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "cape_flap_amount" | "death_ticks" | "frame_alpha" | "moon_phase" | "standing_scale" | "yaw_speed" => {
                Self::Constant(0.0)
            }
            "day" | "is_on_screen" | "moon_brightness" => Self::Constant(1.0),
            "health" | "max_health" => Self::Constant(20.0),
            "time_of_day" => Self::Constant(0.5),

            "can_climb" => Self::Flag("CanClimb"),
            "can_fly" => Self::Flag("CanFly"),
            "has_collision" => Self::Flag("HasCollision"),
            "has_gravity" => Self::Flag("HasGravity"),
            "is_angry" => Self::Flag("IsAngry"),
            "is_baby" => Self::Flag("IsBaby"),
            "is_charging" => Self::Flag("IsCharged"),
            "is_chested" => Self::Flag("Chested"),
            "is_croaking" => Self::Flag("IsCroaking"),
            "is_eating" => Self::Flag("IsEating"),
            "is_gliding" => Self::Flag("IsGliding"),
            "is_ignited" => Self::Flag("IsFuseLit"),
            "is_illager_captain" => Self::Flag("IsIllagerCaptain"),
            "is_jumping" => Self::Flag("IsJumping"),
            "is_laying_down" => Self::Flag("IsLayingDown"),
            "is_on_fire" | "is_onfire" | "on_fire_time" => Self::Flag("Fire"),
            "is_on_ground" => Self::Flag("OnGround"),
            "is_orphaned" => Self::Flag("IsOrphaned"),
            "is_roaring" => Self::Flag("IsRoaring"),
            "is_saddled" => Self::Flag("Saddled"),
            "is_scared" => Self::Flag("IsScared"),
            "is_sheared" => Self::Flag("Sheared"),
            "is_sitting" => Self::Flag("Sitting"),
            "is_stackable" => Self::Flag("IsStackable"),
            "is_stunned" => Self::Flag("IsStunned"),
            "is_swimming" => Self::Flag("IsSwimming"),
            "is_tamed" => Self::Flag("IsTamed"),
            "out_of_control" => Self::Flag("IsOutOfControl"),
            "show_bottom" => Self::Flag("ShowBottom"),

            "model_scale" => Self::Number("Scale", 1.0),
            "modified_distance_moved" => Self::Number("NormalisedDistanceMoved", 1.0),
            "walk_distance" => Self::Number("DistanceMoved", 1.0),
            "anger_level" => Self::Whole("IsAngry"),
            "mark_variant" => Self::Whole("MarkVariant"),
            "skin_id" => Self::Whole("SkinID"),
            "variant" => Self::Whole("Variant"),

            "all" => Self::All,
            "any" => Self::Any,
            "all_tags" => Self::AllTags,
            "any_tag" => Self::AnyTag,
            "has_any_family" => Self::AnyFamily,
            "approx_eq" => Self::ApproxEqual,
            "block_has_all_tags" => Self::BlockTags { relative: false, all: true },
            "block_has_any_tags" => Self::BlockTags { relative: false, all: false },
            "block_neighbor_has_all_tags" | "relative_block_has_all_tags" => {
                Self::BlockTags { relative: true, all: true }
            }
            "block_neighbor_has_any_tags" | "relative_block_has_any_tags" => {
                Self::BlockTags { relative: true, all: false }
            }
            "block_property" | "block_state" | "property" => Self::Property,
            "has_block_property" | "has_block_state" | "has_property" => Self::HasProperty,
            "count" => Self::Count,
            "debug_output" | "log" => Self::Log,
            "get_name" => Self::Name,
            "get_block_name" => Self::BlockName,
            "has_biome_tag" => Self::HasBiomeTag,
            "has_biome" => Self::HasBiome,
            "heightmap" => Self::Height(0),
            "above_top_solid" => Self::Height(1),
            "in_range" => Self::InRange,
            "position" => Self::Position,
            "get_equipped_item_name" => Self::EquippedItem,
            "is_item_equipped" => Self::IsItemEquipped,
            "is_name_any" => Self::IsNameAny,
            "is_item_name_any" => Self::IsItemNameAny,
            "head_x_rotation" | "target_x_rotation" => Self::HeadPitch,
            "head_y_rotation" | "target_y_rotation" => Self::HeadYaw,
            "body_x_rotation" => Self::BodyPitch,
            "body_y_rotation" => Self::BodyYaw,
            "movement_direction" => Self::MovementDirection,
            "position_delta" => Self::PositionDelta,
            "is_moving" => Self::IsMoving,
            "vertical_speed" => Self::VerticalSpeed,
            "modified_move_speed" => Self::ModifiedMoveSpeed,
            "ground_speed" => Self::GroundSpeed,
            "cardinal_facing" => Self::CardinalFacing { vertical: true },
            "cardinal_facing_2d" => Self::CardinalFacing { vertical: false },
            "distance_from_camera" => Self::DistanceFromCamera,
            "lod_index" => Self::LodIndex,
            "camera_rotation" => Self::CameraRotation,
            "rotation_to_camera" => Self::RotationToCamera,
            "had_component_group" => Self::HadComponentGroup,
            "has_component" => Self::HasComponent,
            "has_armor_slot" => Self::HasArmorSlot,
            "has_target" => Self::HasTarget,
            "is_alive" => Self::IsAlive,
            "is_levitating" => Self::IsLevitating,
            "is_in_contact_with_water" => Self::TouchesWater,
            "is_in_water" | "is_in_water_or_rain" => Self::IsInFluid("minecraft:water"),
            "is_in_lava" => Self::IsInFluid("minecraft:lava"),
            "average_frame_time" | "delta_time" | "last_frame_time" | "maximum_frame_time" | "minimum_frame_time" => {
                Self::DeltaTime
            }
            "anim_time" => Self::AnimTime,
            "life_time" => Self::LifeTime,
            "key_frame_lerp_time" => Self::LerpTime,
            "all_animations_finished" => Self::AllAnimationsFinished,
            "any_animation_finished" => Self::AnyAnimationFinished,
            "bone_aabb" => Self::BoneBox,
            "bone_orientation_trs" => Self::BoneTransform,
            "bone_origin" => Self::BoneOrigin,
            "bone_rotation" => Self::BoneRotation,
            "get_default_bone_pivot" => Self::BonePivot,
            "get_locator_offset" | "get_root_locator_offset" => Self::LocatorOffset,
            _ => return None,
        })
    }

    pub fn eval(self, args: &[Value], ctx: &Context) -> Value {
        let number = |i: usize| args.get(i).map_or(0.0, Value::as_number);
        let text = |i: usize| args.get(i).map(Value::as_text).unwrap_or_default();
        let properties = ctx.properties;
        let property = |name| properties.get(name).map(Tag::as_f32);
        let clock = ctx.clock.unwrap_or_default();
        match self {
            Self::Constant(v) => v.into(),
            Self::Flag(name) => flag(properties, name).into(),
            Self::Number(name, default) => property(name).unwrap_or(default).into(),
            Self::Whole(name) => (properties.i32(name).unwrap_or(0) as f32).into(),
            Self::All => args.iter().skip(1).all(|a| a.equals(&args[0])).into(),
            Self::Any => args.iter().skip(1).any(|a| a.equals(&args[0])).into(),
            Self::AllTags => args.iter().all(|a| has_tag(ctx, ctx.name, a)).into(),
            Self::AnyTag => args.iter().any(|a| has_tag(ctx, ctx.name, a)).into(),
            Self::AnyFamily => {
                args.iter().any(|a| list_contains(properties, "TypeFamilies", |v| v == a.as_text())).into()
            }
            Self::ApproxEqual => {
                args.iter().skip(1).all(|a| (a.as_number() - args[0].as_number()).abs() < 1e-7).into()
            }
            Self::BlockTags { relative, all } => {
                let origin = if relative { ctx.position.map(|v| v.floor() as i32) } else { [0; 3] };
                let position = [0, 1, 2].map(|i| origin[i].saturating_add(number(i) as i32));
                let block = block_name(ctx, position, 0);
                let mut tags = args.iter().skip(3);
                if all { tags.all(|a| has_tag(ctx, block, a)) } else { tags.any(|a| has_tag(ctx, block, a)) }.into()
            }
            Self::Property => properties.get(&text(0)).map(Value::from).unwrap_or_default(),
            Self::HasProperty => properties.contains(&text(0)).into(),
            Self::Count => {
                (args.iter().map(|a| if let Value::Array(v) = a { v.len() } else { 1 }).sum::<usize>() as f32).into()
            }
            Self::Log => {
                log::info(args.iter().map(Value::as_text).collect::<Vec<_>>().join(" "));
                Value::Null
            }
            Self::Name => ctx.name.into(),
            Self::BlockName => block_name(ctx, block_position(ctx), 0).into(),
            Self::HasBiomeTag => {
                let biome = biome_name(ctx);
                (has_tag(ctx, biome, &text(0).as_ref().into()) || same_name(biome, &text(0))).into()
            }
            Self::HasBiome => same_name(biome_name(ctx), &text(0)).into(),
            Self::Height(offset) => {
                let [x, _, z] = ctx.position;
                let (x, z) = if args.len() >= 2 { (number(0), number(1)) } else { (x, z) };
                let height = ctx.session.world_height(x.floor() as i32, z.floor() as i32, i32::MIN, i32::MAX);
                (height.map_or(0, |h| h.saturating_add(offset)) as f32).into()
            }
            Self::InRange => (number(0) >= number(1) && number(0) <= number(2)).into(),
            Self::Position => ctx.position.get(number(0) as usize).copied().unwrap_or(0.0).into(),
            Self::EquippedItem => hand(properties, &text(0)).map(Value::from).unwrap_or_default(),
            Self::IsItemEquipped => {
                let name = args.first().map_or("main_hand".into(), Value::as_text);
                hand(properties, &name).is_some_and(|item| !item.is_empty()).into()
            }
            Self::IsNameAny => {
                let name = properties.str("CustomName").unwrap_or_default();
                args.iter().any(|a| a.as_text() == name).into()
            }
            Self::IsItemNameAny => {
                let slot = args.get(1).map_or(-1, |v| v.as_number() as i32);
                let names = args.get(2..).unwrap_or_default();
                any_item(properties, &text(0), slot, |item| names.iter().any(|a| a.as_text() == item)).into()
            }
            Self::HeadPitch => rotation(ctx, "HeadPitch").into(),
            Self::HeadYaw => rotation(ctx, "HeadYaw").into(),
            Self::BodyPitch => rotation(ctx, "Pitch").into(),
            Self::BodyYaw => rotation(ctx, "Yaw").into(),
            Self::MovementDirection => {
                let motion = motion(properties);
                let length = motion.length();
                axis(if length > 1e-7 { motion * (1.0 / length) } else { motion }, number(0)).into()
            }
            Self::PositionDelta => (axis(motion(properties), number(0)) / 20.0).into(),
            Self::IsMoving => (motion(properties).length() > 0.0001).into(),
            Self::VerticalSpeed => motion(properties).y.into(),
            Self::ModifiedMoveSpeed => {
                let speed = property("MovementSpeed").unwrap_or(0.1) * property("Scale").unwrap_or(1.0);
                let motion = motion(properties);
                (motion.x.hypot(motion.z) / speed).into()
            }
            Self::GroundSpeed => property("MovementSpeed").map_or(1.0, |v| v * 20.0).into(),
            Self::CardinalFacing { vertical } => {
                let pitch = if vertical { rotation(ctx, "Pitch") } else { 0.0 };
                cardinal_facing(pitch, rotation(ctx, "Yaw")).into()
            }
            Self::DistanceFromCamera => from_camera(ctx).length().into(),
            Self::LodIndex => {
                let distance = from_camera(ctx).length();
                (args.iter().position(|a| distance < a.as_number()).unwrap_or(args.len()) as f32).into()
            }
            Self::CameraRotation => look_angle(from_camera(ctx), number(0)).into(),
            Self::RotationToCamera => look_angle(from_camera(ctx) * -1.0, number(0)).into(),
            Self::HadComponentGroup => {
                let group = text(0);
                list_contains(properties, "definitions", |v| v.trim_start_matches(['+', '-']) == group).into()
            }
            Self::HasComponent => {
                let component = text(0);
                list_contains(properties, "ActiveComponents", |v| v == component).into()
            }
            Self::HasArmorSlot => {
                item_at(properties, "Armor", number(0) as usize).is_some_and(|n| !n.is_empty()).into()
            }
            // -1 is what the game saves when there is none.
            Self::HasTarget => properties.get("TargetID").is_some_and(|t| !matches!(t.as_i64(), 0 | -1)).into(),
            Self::IsAlive => (!flag(properties, "Dead")).into(),
            Self::IsLevitating => properties.get("OnGround").is_some_and(|t| t.as_i64() == 0).into(),
            Self::TouchesWater => {
                let scale = property("Scale").unwrap_or(1.0);
                let radius = property("CollisionBoxWidth").unwrap_or(0.0) * scale / 2.0;
                let height = property("CollisionBoxHeight").unwrap_or(0.0) * scale;
                let [x, y, z] = ctx.position;
                let range = |min: f32, max: f32| {
                    let min = min.floor() as i32;
                    min..=(max.floor() as i32).min(min.saturating_add(MAX_BOX_BLOCKS))
                };
                let water = |x, y, z| is_fluid(ctx, [x, y, z], "minecraft:water");
                range(y, y + height)
                    .any(|y| {
                        range(z - radius, z + radius).any(|z| range(x - radius, x + radius).any(|x| water(x, y, z)))
                    })
                    .into()
            }
            Self::IsInFluid(fluid) => is_fluid(ctx, block_position(ctx), fluid).into(),
            Self::DeltaTime => ctx.clock.map_or(1.0 / 20.0, |c| c.delta_time).into(),
            Self::AnimTime => clock.anim_time.into(),
            Self::LifeTime => clock.global_time.into(),
            Self::LerpTime => clock.lerp_time.into(),
            Self::AllAnimationsFinished => clock.all_finished.into(),
            Self::AnyAnimationFinished => clock.any_finished.into(),
            Self::BoneBox => Value::object([
                (Name::new("min"), Value::vector([-1.0; 3])),
                (Name::new("max"), Value::vector([1.0; 3])),
            ]),
            Self::BoneTransform => {
                let bone = ctx.pose.and_then(|p| p.bone(Name::new(&text(0))));
                let [t, r, s] = bone.map_or([[0.0; 3], [0.0; 3], [1.0; 3]], |b| b.transform_at(clock.global_time));
                Value::object([("t", t), ("r", r), ("s", s)].map(|(name, v)| (Name::new(name), Value::vector(v))))
            }
            Self::BoneOrigin => Value::vector(bone_pivot(ctx, &text(0))),
            Self::BoneRotation => {
                let bone = ctx.pose.and_then(|p| p.bone(Name::new(&text(0))));
                Value::vector(bone.map_or([0.0; 3], |b| b.bind.rotation))
            }
            Self::BonePivot => axis(Vec3::from_array(bone_pivot(ctx, &text(0))), number(1)).into(),
            Self::LocatorOffset => {
                let Some(pose) = ctx.pose else { return 0.0.into() };
                let matrix = pose.locator_matrix(Name::new(&text(0)), clock.global_time);
                axis(matrix.transform_point(Vec3::default()), number(1)).into()
            }
        }
    }
}

fn flag(properties: &Compound, name: &str) -> bool {
    properties.get(name).is_some_and(|t| t.as_i64() > 0)
}

/// Selects 0, 1 or 2; everything else counts as the closest of them.
fn axis(v: Vec3, axis: f32) -> f32 {
    v.to_array()[(axis as usize).min(2)]
}

/// Tags can be given without namespace and without the folder of their type.
fn has_tag(ctx: &Context, resource: &str, tag: &Value) -> bool {
    let tag = tag.as_text();
    let (namespace, path) = crate::util::split_namespace(&tag);
    ctx.session.tags.tags_of(resource).iter().any(|t| {
        let (other_namespace, other) = crate::util::split_namespace(t);
        let folders = ["block/", "blocks/", "item/", "items/", "worldgen/biome/"];
        namespace == other_namespace
            && (path == other || folders.iter().any(|folder| other.strip_prefix(folder) == Some(path)))
    })
}

/// Compares names of which the second can lack its namespace.
fn same_name(name: &str, other: &str) -> bool {
    let (a, b) = (crate::util::split_namespace(name), crate::util::split_namespace(other));
    a.0.eq_ignore_ascii_case(b.0) && a.1.eq_ignore_ascii_case(b.1)
}

fn block_position(ctx: &Context) -> [i32; 3] {
    ctx.position.map(|v| v.floor() as i32)
}

fn block_name<'a>(ctx: &'a Context, [x, y, z]: [i32; 3], layer: usize) -> &'a str {
    &ctx.session.blocks.get(ctx.session.world_block(x, y, z, layer)).name
}

fn biome_name<'a>(ctx: &'a Context) -> &'a str {
    let [x, y, z] = block_position(ctx);
    &ctx.session.biomes.get(ctx.session.world_biome(x, y, z)).name
}

fn is_fluid(ctx: &Context, position: [i32; 3], fluid: &str) -> bool {
    (0..2).any(|layer| block_name(ctx, position, layer) == fluid)
}

fn rotation(ctx: &Context, name: &str) -> f32 {
    let track = ctx.pose.map(|pose| match name {
        "Yaw" => &pose.yaw,
        "Pitch" => &pose.pitch,
        "HeadYaw" => &pose.head_yaw,
        _ => &pose.head_pitch,
    });
    match track.filter(|t| !t.is_empty()) {
        Some(track) => track.at(ctx.clock.map_or(0.0, |c| c.global_time)),
        None => ctx.properties.f32(name).unwrap_or(0.0),
    }
}

/// The number of the face that something looks at: down, up, north, south, west, east.
fn cardinal_facing(pitch: f32, yaw: f32) -> f32 {
    if pitch >= 45.0 {
        return 0.0;
    }
    if pitch <= -45.0 {
        return 1.0;
    }
    [3.0, 4.0, 2.0, 5.0][((yaw + 45.0).rem_euclid(360.0) / 90.0) as usize % 4]
}

fn from_camera(ctx: &Context) -> Vec3 {
    Vec3::from_array(ctx.position) - Vec3::from_array(ctx.camera)
}

/// Pitch or yaw of a direction.
fn look_angle(direction: Vec3, axis: f32) -> f32 {
    let length = direction.length();
    if length == 0.0 {
        return 0.0;
    }
    if axis < 1.0 {
        (direction.y / length).asin().to_degrees()
    } else {
        (-direction.x).atan2(direction.z).to_degrees()
    }
}

fn bone_pivot(ctx: &Context, name: &str) -> [f32; 3] {
    ctx.pose.and_then(|p| p.bone(Name::new(name))).map_or([0.0; 3], |b| b.bind.pivot)
}

fn motion(properties: &Compound) -> Vec3 {
    match properties.list("Motion") {
        Some([x, y, z, ..]) => Vec3::new(x.as_f32(), y.as_f32(), z.as_f32()),
        _ => Vec3::default(),
    }
}

fn list_contains(properties: &Compound, name: &str, matches: impl Fn(&str) -> bool) -> bool {
    properties.list(name).unwrap_or_default().iter().filter_map(Tag::as_str).any(matches)
}

/// The name of the item in a list of items.
fn item_at<'a>(properties: &'a Compound, list: &str, index: usize) -> Option<&'a str> {
    properties.list(list)?.get(index)?.as_compound()?.str("Name")
}

fn hand<'a>(properties: &'a Compound, hand: &str) -> Option<&'a str> {
    if hand.eq_ignore_ascii_case("main_hand") || matches!(hand, "0" | "0.0") {
        item_at(properties, "Mainhand", 0)
    } else if hand.eq_ignore_ascii_case("off_hand") || matches!(hand, "1" | "1.0") {
        item_at(properties, "Offhand", 0)
    } else {
        None
    }
}

/// Whether an item in the given kind of slot matches. Negative indices stand for all slots.
fn any_item(properties: &Compound, slot: &str, index: i32, matches: impl Fn(&str) -> bool) -> bool {
    let slot = slot.to_ascii_lowercase();
    let is = |name: &str| slot == name || slot == "slot.any";
    let found = |name: Option<&str>| name.is_some_and(|n| !n.is_empty() && matches(n));
    let stored = |list: &str, first: i32| {
        properties.list(list).unwrap_or_default().iter().filter_map(Tag::as_compound).any(|item| {
            let position = item.i32("Slot").map(|s| s - first);
            position.is_some_and(|p| index < 0 || p == index) && found(item.str("Name"))
        })
    };
    let main_hand = || {
        let item = item_at(properties, "Mainhand", 0).filter(|n| !n.is_empty());
        item.or_else(|| properties.compound("ItemInHand")?.str("Name"))
    };
    let armor = ["slot.armor.head", "slot.armor.chest", "slot.armor.legs", "slot.armor.feet"];
    (is("slot.weapon_mainhand") || is("slot.weapon.mainhand")) && found(main_hand())
        || (is("slot.weapon_offhand") || is("slot.weapon.offhand")) && found(item_at(properties, "Offhand", 0))
        || (0..4).any(|i| (is(armor[i]) || is("slot.armor")) && found(item_at(properties, "Armor", i)))
        || is("slot.hotbar") && stored("Inventory", 27)
        || is("slot.inventory") && stored("Inventory", 0)
        || slot == "slot.enderchest" && stored("EnderChestInventory", 0)
}
