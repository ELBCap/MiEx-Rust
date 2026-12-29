//! Starts the mods to find out which blocks they have and what draws them.

use super::class_path::Jar;
use super::classfile::{parse_descriptor, Constant, MemberRef, Method, Type, STATIC};
use super::game::{Scene, BLOCK};
use super::joml;
use super::names;
use super::shapes::Drawing;
use super::value::{Native, Ref, Value};
use super::vm::{Flow, Result, Vm};
use crate::util::log;
use rustc_hash::FxHashMap;
use std::rc::Rc;

/// How many instructions a mod may run to start.
const START_STEPS: u64 = 60_000_000;
/// And to say how its things are drawn.
const REGISTER_STEPS: u64 = 10_000_000;
/// And to draw a single state.
const DRAW_STEPS: u64 = 30_000_000;

/// The names of the types of the functions that create renderers and of the names of models.
const MARKERS: [&[u8]; 4] = [b"class_5614", b"BlockEntityRendererProvider", b"class_5601", b"ModelLayerLocation"];

/// What a mod draws for a state.
#[derive(Default)]
pub struct Outcome {
    pub drawings: Vec<Drawing>,
    /// Whether the game also shows the model from the files.
    pub shows_model: bool,
    /// Whether there is code that draws it.
    pub has_renderer: bool,
    /// Why something may be missing.
    pub problem: Option<String>,
}

impl Vm {
    /// Runs something with a limited number of instructions. Says why it failed.
    pub fn attempt<T>(
        &mut self,
        steps: u64,
        run: impl FnOnce(&mut Self) -> Result<T>,
    ) -> std::result::Result<T, String> {
        self.steps = steps;
        run(self).map_err(|flow| match flow {
            Flow::Stopped => "it takes too long".to_owned(),
            Flow::Thrown(exception) => {
                let class = self.object(exception).class.replace('/', ".");
                let message = self.game_field(exception, "argument0");
                match self.as_text(message) {
                    Some(message) => format!("{class}: {message}"),
                    None => class,
                }
            }
        })
    }

    /// Runs a method or class that a mod for Fabric names as its beginning.
    fn run_entry_point(&mut self, name: &str, method: &str) -> Result<()> {
        let (class, member) = name.split_once("::").unwrap_or((name, ""));
        let class = class.replace('.', "/");
        let Some(id) = self.class_id(&class) else { return Ok(()) };
        self.initialise(id)?;
        if !member.is_empty() {
            if let Some((class, method)) = self.find_by_name(id, member, 0) {
                let is_static = self.class(class).file.methods[method].access & STATIC != 0;
                let object = if is_static {
                    Vec::new()
                } else {
                    vec![Value::Ref(self.create(&class_name(self, id), Native::None))]
                };
                self.run_method(class, method, object)?;
            }
            return Ok(());
        }
        let constructor = MemberRef { owner: class.into(), name: "<init>".into(), descriptor: "()V".into() };
        let object = self.instantiate(&constructor, Vec::new())?;
        if let Some(result) = object.object().and_then(|o| self.call_named(o, method, &[])) {
            result?;
        }
        Ok(())
    }

    /// Creates the main class of a mod for Forge or NeoForge.
    fn run_mod_class(&mut self, class: &str) -> Result<()> {
        let Some(id) = self.class_id(class) else { return Ok(()) };
        let file = self.class(id);
        let Some(constructor) = file.file.methods.iter().find(|m| &*m.name == "<init>") else { return Ok(()) };
        let member =
            MemberRef { owner: class.into(), name: "<init>".into(), descriptor: constructor.descriptor.clone() };
        let arguments = self.placeholders(constructor);
        self.instantiate(&member, arguments)?;
        Ok(())
    }

    fn placeholders(&mut self, method: &Method) -> Vec<Value> {
        parse_descriptor(&method.descriptor).0.into_iter().map(|p| self.placeholder(p)).collect()
    }

    /// Starts all given mods.
    pub fn start_mods(&mut self, jars: &[Rc<Jar>]) {
        for (step, method) in ["onInitialize", "onInitializeClient"].into_iter().enumerate() {
            for jar in jars {
                self.game.namespace = jar.metadata.name.as_deref().unwrap_or_default().into();
                for name in &jar.metadata.entry_points[step] {
                    if let Err(e) = self.attempt(START_STEPS, |vm| vm.run_entry_point(name, method)) {
                        log::info(format_args!(
                            "The code of {} could not be followed completely ({name}): {e}",
                            jar.name
                        ));
                    }
                }
                if step == 0 && jar.metadata.is_forge {
                    for class in main_classes(jar) {
                        if let Err(e) = self.attempt(START_STEPS, |vm| vm.run_mod_class(&class)) {
                            log::info(format_args!("The code of {} could not be followed completely: {e}", jar.name));
                        }
                    }
                }
            }
            for register in self.game.deferred_registers.clone() {
                let entries = match &self.object(register).native {
                    Native::DeferredRegister(register) => register.entries().to_vec(),
                    _ => Vec::new(),
                };
                for entry in entries {
                    // One broken block must not hide the others.
                    let _ = self.attempt(REGISTER_STEPS, |vm| vm.resolve_holder(entry));
                }
            }
        }
        for jar in jars {
            self.run_registrations(jar);
        }
    }

    /// Runs methods that register renderers or models and that nothing called so far, because they
    /// wait for an event or belong to another way to start the mod.
    fn run_registrations(&mut self, jar: &Jar) {
        let names: Vec<&str> = jar.files().filter_map(|f| f.strip_suffix(".class")).collect();
        for name in names {
            let is_candidate = jar
                .read(&format!("{name}.class"))
                .is_some_and(|data| MARKERS.iter().any(|marker| data.windows(marker.len()).any(|w| w == *marker)));
            let Some(id) = self.class_id(name).filter(|_| is_candidate) else { continue };
            let class = self.class(id);
            for (index, method) in class.file.methods.iter().enumerate() {
                if self.ran.contains(&(id, index)) || !registers(method, &class.file.constants) {
                    continue;
                }
                let mut arguments = self.placeholders(method);
                if method.access & STATIC == 0 {
                    arguments.insert(0, Value::Ref(self.create(name, Native::None)));
                }
                // Whatever it registered before a problem counts.
                let _ = self.attempt(REGISTER_STEPS, |vm| {
                    vm.initialise(id)?;
                    vm.run_method(id, index, arguments)
                });
            }
        }
    }

    /// Finds the function that creates the renderer for a block entity.
    fn renderer_provider(&mut self, entity: Ref) -> Result<Option<Ref>> {
        let wanted = match self.call_named(entity, "getType", &[]) {
            Some(kind) => kind?,
            None => self.game_field(entity, "type"),
        };
        let wanted = self.resolved(wanted)?;
        for (kind, provider) in self.game.renderers.clone().into_iter().rev() {
            if wanted != Value::Null && self.resolved(kind)? == wanted {
                return Ok(provider.object());
            }
        }
        Ok(None)
    }

    /// Lets a mod draw a state of one of its blocks.
    pub fn draw_state(&mut self, state: Value, renderers: &mut FxHashMap<Ref, Value>) -> Outcome {
        self.shapes.missing.clear();
        self.take_drawings();
        let (mut shows_model, mut has_renderer) = (true, false);
        let result = self.attempt(DRAW_STEPS, |vm| {
            let shape = vm.render_shape(state)?;
            shows_model = vm.constant_name(shape).as_deref() == Some("MODEL");
            has_renderer = vm.draw_entity(state, renderers)?;
            Ok(())
        });
        let drawings = self.take_drawings();
        self.game.scene = None;
        let missing = std::mem::take(&mut self.shapes.missing);
        let problem = result.err().or_else(|| missing.into_iter().next().map(|m| format!("{m} is missing")));
        Outcome { drawings, shows_model, has_renderer, problem }
    }

    /// Returns whether there is something that draws the block entity.
    fn draw_entity(&mut self, state: Value, renderers: &mut FxHashMap<Ref, Value>) -> Result<bool> {
        let Native::State(content) = self.native(state) else { return Ok(false) };
        let block = content.block;
        let position = self.new_vector("net/minecraft/core/BlockPos", [0.0; 3]);
        self.game.scene = Some(Scene { state, entity: Value::Null });
        let entity = match self.call_named(block, "newBlockEntity", &[position, state]) {
            Some(entity) => entity?,
            None => return Ok(false),
        };
        let Some(object) = entity.object() else { return Ok(false) };
        self.game.scene = Some(Scene { state, entity });
        let level = self.level();
        if let Some(result) = self.call_named(object, "setLevel", &[level]) {
            result?;
        }
        self.set_game_field(object, "level", level);
        let Some(provider) = self.renderer_provider(object)? else { return Ok(false) };
        let renderer = match renderers.get(&provider) {
            Some(renderer) => *renderer,
            None => {
                let context =
                    self.singleton("net/minecraft/client/renderer/blockentity/BlockEntityRendererProvider$Context");
                let renderer = self.call_function(Value::Ref(provider), &[Value::Ref(context)])?;
                renderers.insert(provider, renderer);
                renderer
            }
        };
        let Some(renderer) = renderer.object() else { return Ok(false) };
        let pose = self.new_pose_stack(joml::IDENTITY);
        let buffers = Value::Ref(self.singleton("net/minecraft/client/renderer/MultiBufferSource"));
        let camera = self.new_vector("net/minecraft/world/phys/Vec3", [0.0; 3]);
        let arguments =
            [entity, Value::Float(0.0), pose, buffers, Value::Int(0xf0_00_f0), Value::Int(0xa_00_00), camera];
        // Newer versions also give the position of the camera.
        let result = self
            .call_named(renderer, "render", &arguments[..6])
            .or_else(|| self.call_named(renderer, "render", &arguments));
        match result {
            Some(result) => result.map(|_| true),
            None => {
                let class = self.game_class_of(renderer);
                self.shapes.missing.push(format!("the renderer {}", names::class(&class)));
                Ok(true)
            }
        }
    }

    /// The block with a name if a mod created it.
    pub fn block(&self, id: &str) -> Option<Ref> {
        self.registered(BLOCK, id)?.object()
    }
}

fn class_name(vm: &Vm, id: u32) -> Rc<str> {
    vm.class(id).file.name.clone()
}

/// The classes that are the beginning of a mod for Forge.
fn main_classes(jar: &Jar) -> Vec<String> {
    let is_main = |name: &&str| {
        let marker = b"fml/common/Mod;";
        jar.read(name).is_some_and(|data| data.windows(marker.len()).any(|w| w == marker))
    };
    jar.files()
        .filter(|f| f.ends_with(".class"))
        .filter(is_main)
        .filter_map(|f| f.strip_suffix(".class"))
        .map(str::to_owned)
        .collect()
}

/// Whether a method calls another one that takes a function for a renderer or the name of a model.
fn registers(method: &Method, constants: &[Constant]) -> bool {
    let Some(code) = &method.code else { return false };
    if method.name.starts_with('<') {
        return false;
    }
    let takes_provider = |member: &MemberRef| {
        let (parameters, _) = parse_descriptor(&member.descriptor);
        let class = |t: &Type| match t {
            Type::Class(class) => matches!(names::class(class), "BlockEntityRendererProvider" | "ModelLayerLocation"),
            _ => false,
        };
        parameters.len() >= 2 && parameters.iter().rev().take(2).any(class)
    };
    // Only looks for the bytes of a call, so it can also find something that is none.
    code.bytes.windows(3).any(|w| {
        let member = constants.get(usize::from(u16::from_be_bytes([w[1], w[2]])));
        (0xb6..=0xb9).contains(&w[0]) && matches!(member, Some(Constant::Member(m)) if takes_provider(m))
    })
}
