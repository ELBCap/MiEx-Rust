//! Supports the library GeckoLib. Most of its own code runs like that of the mods, so only the
//! parts that read files and move bones over time are replaced here.

use super::classfile::MemberRef;
use super::value::{Native, Value};
use super::vm::{Result, Vm};

pub(super) const PACKAGE: &str = "software/bernie/geckolib/";

fn member(class: &str, name: &str, descriptor: &str) -> MemberRef {
    let descriptor = descriptor.replace("G/", PACKAGE).replace("ResourceLocation", "net/minecraft/class_2960");
    let descriptor = descriptor.replace("ResourceManager", "net/minecraft/class_3300");
    MemberRef { owner: format!("{PACKAGE}{class}").into(), name: name.into(), descriptor: descriptor.into() }
}

impl Vm {
    /// Runs in place of a method of GeckoLib. `None` if it should run itself.
    pub(super) fn replace_gecko(&mut self, name: &str, arguments: &[Value]) -> Result<Option<Value>> {
        Ok(match (name, arguments) {
            // Other mods could stop the drawing.
            ("firePreRenderEvent", _) => Some(Value::Int(1)),
            ("handleAnimations", [model, animatable, instance, state, ..]) => {
                if let Some(model) = model.object() {
                    let result = self.call_named(model, "setCustomAnimations", &[*animatable, *instance, *state]);
                    result.transpose()?;
                }
                Some(Value::Null)
            }
            ("getBakedModel", [_, id]) => {
                self.load_geo_model(*id)?;
                None
            }
            _ => None,
        })
    }

    /// Reads a model and puts it where the library looks for it.
    fn load_geo_model(&mut self, id: Value) -> Result<()> {
        let models = member("cache/GeckoLibCache", "getBakedModels", "()Ljava/util/Map;");
        let models = self.call_static(&models, Vec::new())?;
        let key = self.key(id);
        match self.native(models) {
            Native::Map(known) if known.get(&key).is_none() => {}
            _ => return Ok(()),
        }
        let manager = Value::Ref(self.singleton("net/minecraft/server/packs/resources/ResourceManager"));
        let path = self.id_text(id).unwrap_or_default();
        if self.asset(&path).is_none() {
            self.shapes.missing.push(format!("the file {path}"));
        }
        let read = self.any_static("loading/FileLoader", "loadModelFile", vec![id, manager])?;
        let tree = self.any_static("loading/object/GeometryTree", "fromModel", vec![read])?;
        let namespace = self.text(path.split(':').next().unwrap_or_default());
        let factory = self.any_static("loading/object/BakedModelFactory", "getForNamespace", vec![namespace])?;
        let baked = match factory.object().and_then(|f| self.call_named(f, "constructGeoModel", &[tree])) {
            Some(baked) => baked?,
            None => return Ok(()),
        };
        if let Some(Native::Map(models)) = models.object().map(|m| &mut self.object_mut(m).native) {
            models.insert(key, (id, baked));
        }
        Ok(())
    }

    /// Calls a static method of the library whatever its exact types are.
    fn any_static(&mut self, class: &str, name: &str, arguments: Vec<Value>) -> Result<Value> {
        let id = self.class_id(&format!("{PACKAGE}{class}"));
        match id.and_then(|id| self.find_by_name(id, name, arguments.len())) {
            Some((class, method)) => {
                self.initialise(class)?;
                self.run_method(class, method, arguments)
            }
            None => Ok(Value::Null),
        }
    }
}
