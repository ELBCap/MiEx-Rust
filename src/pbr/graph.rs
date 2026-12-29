//! Reads the node graphs of packs and compiles them into a list of steps.

use super::nodes::{evaluate, Inputs, Kind, NodeType, Op, Value, NODE_TYPES};
use super::textures::Textures;
use crate::pack::ResourcePack;
use crate::util::graph::evaluation_order;
use crate::util::json::{self, JsonExt, Object, ObjectExt, Value as Json};
use crate::util::{files, log, with_namespace};
use indexmap::IndexMap;
use rustc_hash::FxHashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Separates the names of a node with a sub graph and of the nodes in it.
const SUB_GRAPH_SEPARATOR: &str = ":";
const SUB_GRAPH: &str = "SubGraph";
const OUTPUT: &str = "output";

/// What the inputs of a node are set to while the files are read.
#[derive(Clone)]
enum Source {
    Value(Value),
    Connection { node: String, attribute: Option<String> },
}

#[derive(Clone)]
struct NodeDefinition {
    node_type: &'static NodeType,
    sources: Vec<Source>,
}

/// A graph as it is written in the files, with everything that it includes.
#[derive(Clone, Default)]
struct Definition {
    priority: i32,
    selection: Vec<String>,
    execute_first: Vec<Arc<Graph>>,
    nodes: IndexMap<String, NodeDefinition>,
    /// The names of the nodes that stand for a graph.
    sub_graphs: Vec<String>,
    outputs: Vec<String>,
}

enum Input {
    Value(Value),
    Node(usize),
}

struct Node {
    op: Op,
    inputs: Vec<Input>,
    /// The nodes whose results are not needed after this one.
    finished: Vec<usize>,
}

/// A graph with all nodes that contribute to its outputs, in the order in which they run.
pub struct Graph {
    pub id: String,
    priority: i32,
    selection: Vec<String>,
    execute_first: Vec<Arc<Graph>>,
    nodes: Vec<Node>,
}

impl Graph {
    pub fn is_selected(&self, texture: &str) -> bool {
        self.selection.iter().any(|pattern| matches(pattern, texture))
    }

    pub fn run(&self, textures: &mut Textures) -> Result<(), String> {
        for graph in &self.execute_first {
            graph.run(textures)?;
        }
        let mut results: Vec<Option<Value>> = Vec::with_capacity(self.nodes.len());
        for node in &self.nodes {
            let inputs = node.inputs.iter().map(|input| match input {
                Input::Value(value) => Some(value),
                Input::Node(index) => results[*index].as_ref(),
            });
            let inputs: Option<_> = inputs.collect();
            let inputs = inputs.ok_or("a node that only writes images has no result")?;
            let result = evaluate(node.op, &Inputs(inputs), textures)?;
            for index in &node.finished {
                results[*index] = None;
            }
            results.push(result.map(Value::image));
        }
        Ok(())
    }
}

/// Whether a text matches a pattern in which `*` stands for any number of characters.
fn matches(pattern: &str, text: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else { return pattern == text };
    let Some(mut text) = text.strip_prefix(start) else { return false };
    let (middle, end) = rest.rsplit_once('*').unwrap_or(("", rest));
    for part in middle.split('*') {
        match text.find(part) {
            Some(index) => text = &text[index + part.len()..],
            None => return false,
        }
    }
    text.ends_with(end)
}

impl Definition {
    /// Adds a node or replaces the nodes of a sub graph. Nodes that exist already keep their type.
    fn create_node(&mut self, name: &str, data: &Json, loader: &mut Loader) -> Result<(), String> {
        let Some(type_name) = data.get_text("type").filter(|_| !self.nodes.contains_key(name)) else { return Ok(()) };
        if type_name == SUB_GRAPH {
            let id = data.get_object("attributes").and_then(|attributes| attributes.get_text("graphName"));
            let id = id.ok_or_else(|| format!("the node {name} has no graphName"))?;
            let prefix = format!("{name}{SUB_GRAPH_SEPARATOR}");
            self.nodes.retain(|existing, _| !existing.starts_with(&prefix));
            for (inner, mut node) in loader.get(&with_namespace(&id))?.0.nodes.clone() {
                for source in &mut node.sources {
                    if let Source::Connection { node, .. } = source {
                        node.insert_str(0, &prefix);
                    }
                }
                self.nodes.insert(format!("{prefix}{inner}"), node);
            }
            self.sub_graphs.push(name.to_owned());
            return Ok(());
        }
        let node_type = NODE_TYPES.iter().find(|t| t.name == type_name);
        let node_type = node_type.ok_or_else(|| format!("the node {name} has the unknown type {type_name}"))?;
        let sources = node_type.inputs.iter().map(|(_, kind)| Source::Value(kind.default_value())).collect();
        self.nodes.insert(name.to_owned(), NodeDefinition { node_type, sources });
        Ok(())
    }

    fn set_attributes(&mut self, name: &str, data: &Json) -> Result<(), String> {
        let is_sub_graph = self.sub_graphs.iter().any(|n| n == name);
        if !is_sub_graph && !self.nodes.contains_key(name) {
            return Err(format!("there is no node {name}"));
        }
        for (key, value) in data.get_object("attributes").into_iter().flatten() {
            if !is_sub_graph {
                self.set_attribute(name, key, value)?;
            } else if let Some((inner, attribute)) = key.rsplit_once('.') {
                self.set_attribute(&format!("{name}{SUB_GRAPH_SEPARATOR}{inner}"), attribute, value)?;
            } else if key != "graphName" {
                return Err(format!("the attribute {key} of the node {name} has to be <node>.<attribute>"));
            }
        }
        Ok(())
    }

    fn set_attribute(&mut self, name: &str, attribute: &str, data: &Json) -> Result<(), String> {
        let node = self.nodes.get(name).ok_or_else(|| format!("there is no node {name}"))?;
        let input = node.node_type.input(attribute);
        let (index, kind) = input.ok_or_else(|| format!("the node {name} has no attribute {attribute}"))?;
        let source = match data.get_text("conn") {
            Some(target) => {
                let (node, attribute) = match target.rsplit_once('.') {
                    Some((node, attribute)) => (node, Some(attribute.to_owned())),
                    None => (target.as_str(), None),
                };
                Source::Connection { node: node.to_owned(), attribute }
            }
            None => Source::Value(
                kind.parse(data).map_err(|e| format!("the attribute {attribute} of the node {name} is wrong: {e}"))?,
            ),
        };
        if let Some(node) = self.nodes.get_mut(name) {
            node.sources[index] = source;
        }
        Ok(())
    }

    /// Finds the node or the value that an input gets. Inputs can also be connected to other
    /// inputs.
    fn resolve<'a>(&'a self, kind: Kind, mut source: &'a Source) -> Result<Input, String> {
        for _ in 0..=self.nodes.len() {
            let (node, attribute) = match source {
                Source::Value(value) => return kind.convert(value.clone()).map(Input::Value),
                Source::Connection { node, attribute } => (node, attribute.as_deref().unwrap_or(OUTPUT)),
            };
            let (index, _, target) = self.nodes.get_full(node).ok_or_else(|| format!("there is no node {node}"))?;
            if attribute == OUTPUT && target.node_type.op != Op::Write {
                return Ok(Input::Node(index));
            }
            let input = target.node_type.input(attribute);
            let (input, _) = input.ok_or_else(|| format!("the node {node} has no attribute {attribute}"))?;
            source = &target.sources[input];
        }
        Err("some attributes are only connected to each other".to_owned())
    }

    fn compile(&self, id: &str) -> Result<Graph, String> {
        let mut nodes = Vec::with_capacity(self.nodes.len());
        for (name, node) in &self.nodes {
            let inputs = node.node_type.inputs.iter().zip(&node.sources);
            let inputs: Result<_, String> = inputs.map(|((_, kind), source)| self.resolve(*kind, source)).collect();
            let inputs = inputs.map_err(|e| format!("the node {name} has a wrong connection: {e}"))?;
            nodes.push(Some(Node { op: node.node_type.op, inputs, finished: Vec::new() }));
        }
        let mut outputs = Vec::new();
        for name in &self.outputs {
            let (index, _, node) = self.nodes.get_full(name).ok_or_else(|| format!("there is no node {name}"))?;
            // Nothing sees the results of other nodes.
            if node.node_type.op == Op::Write {
                outputs.push(index);
            }
        }
        let order = evaluation_order(nodes.len(), outputs, |index, out| {
            out.extend(nodes[index].iter().flat_map(|node| &node.inputs).filter_map(Input::node));
        });
        let order = order.map_err(|cycle| match self.nodes.get_index(cycle.0) {
            Some((name, _)) => format!("the node {name} depends on itself"),
            None => cycle.to_string(),
        })?;

        let mut positions = vec![0; nodes.len()];
        let mut ordered: Vec<Node> = Vec::with_capacity(order.len());
        let mut last_use = vec![None; order.len()];
        for index in order {
            let Some(mut node) = nodes[index].take() else { continue };
            positions[index] = ordered.len();
            for input in &mut node.inputs {
                if let Input::Node(index) = input {
                    *index = positions[*index];
                    last_use[*index] = Some(ordered.len());
                }
            }
            ordered.push(node);
        }
        for (index, user) in last_use.into_iter().enumerate() {
            if let Some(user) = user {
                ordered[user].finished.push(index);
            }
        }
        Ok(Graph {
            id: id.to_owned(),
            priority: self.priority,
            selection: self.selection.clone(),
            execute_first: self.execute_first.clone(),
            nodes: ordered,
        })
    }
}

impl Input {
    fn node(&self) -> Option<usize> {
        match self {
            Self::Node(index) => Some(*index),
            Self::Value(_) => None,
        }
    }
}

/// A graph while it is being read and afterwards.
enum Loaded {
    InProgress,
    Failed,
    Ready(Arc<Definition>, Arc<Graph>),
}

struct Loader {
    /// The files for each graph, from the highest pack to the lowest.
    files: FxHashMap<String, Vec<PathBuf>>,
    loaded: FxHashMap<String, Loaded>,
}

/// Reads all graphs, sorted by priority. Those with mistakes are logged and left out.
pub fn load(packs: &[Arc<dyn ResourcePack>]) -> Vec<Arc<Graph>> {
    let mut files: FxHashMap<String, Vec<PathBuf>> = FxHashMap::default();
    for pack in packs {
        for namespace in files::folders(&pack.info().folder.join("pbr")) {
            for (name, path) in files::walk(&namespace.path.join("nodegraphs"), &["json"]) {
                files.entry(format!("{}:{name}", namespace.name)).or_default().push(path);
            }
        }
    }
    let mut ids: Vec<String> = files.keys().cloned().collect();
    ids.sort_unstable();
    let mut loader = Loader { files, loaded: FxHashMap::default() };
    let mut graphs: Vec<Arc<Graph>> = ids.iter().filter_map(|id| Some(loader.get(id).ok()?.1)).collect();
    graphs.sort_by_key(|graph| std::cmp::Reverse(graph.priority));
    graphs
}

impl Loader {
    fn get(&mut self, id: &str) -> Result<(Arc<Definition>, Arc<Graph>), String> {
        match self.loaded.get(id) {
            Some(Loaded::Ready(definition, graph)) => return Ok((definition.clone(), graph.clone())),
            Some(Loaded::InProgress) => return Err(format!("the graph {id} depends on itself")),
            Some(Loaded::Failed) => return Err(format!("the graph {id} has mistakes")),
            None => {}
        }
        self.loaded.insert(id.to_owned(), Loaded::InProgress);
        let result = self.read(id);
        let loaded = match &result {
            Ok((definition, graph)) => Loaded::Ready(definition.clone(), graph.clone()),
            Err(e) => {
                log::warn(format_args!("Could not load the node graph {id}: {e}"));
                Loaded::Failed
            }
        };
        self.loaded.insert(id.to_owned(), loaded);
        result
    }

    fn read(&mut self, id: &str) -> Result<(Arc<Definition>, Arc<Graph>), String> {
        let mut definition = Definition::default();
        self.include(id, None, &mut Vec::new(), &mut definition)?;
        let graph = definition.compile(id)?;
        Ok((Arc::new(definition), Arc::new(graph)))
    }

    /// Adds the first file for a graph to the definition, or the one after `below`.
    fn include(
        &mut self,
        id: &str,
        below: Option<&Path>,
        including: &mut Vec<PathBuf>,
        definition: &mut Definition,
    ) -> Result<(), String> {
        let files = self.files.get(id).map(Vec::as_slice).unwrap_or_default();
        let start = below.and_then(|below| files.iter().position(|path| path == below)).map_or(0, |index| index + 1);
        let path = files.get(start).ok_or_else(|| format!("there is no graph {id} to include"))?.clone();
        if including.contains(&path) {
            return Err(format!("the graph {id} includes itself"));
        }
        let data = json::read(&path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
        let data = data.as_object().ok_or_else(|| format!("{} is not a JSON object", path.display()))?;
        including.push(path.clone());
        for other in texts(data, "include") {
            let other = with_namespace(&other);
            // A graph that includes itself extends the one from a lower pack.
            let below = (other == id).then_some(path.as_path());
            self.include(&other, below, including, definition)?;
        }
        including.pop();
        self.apply(data, definition)
    }

    fn apply(&mut self, data: &Object, definition: &mut Definition) -> Result<(), String> {
        if data.contains_key("executeFirst") {
            definition.execute_first.clear();
        }
        for id in texts(data, "executeFirst").into_iter().chain(texts(data, "executeFirst.add")) {
            definition.execute_first.push(self.get(&with_namespace(&id))?.1);
        }
        if let Some(priority) = data.get_i32("priority") {
            definition.priority = priority;
        }
        if data.contains_key("selection") {
            definition.selection = texts(data, "selection");
        }
        if let Some(nodes) = data.get_object("nodes") {
            for (name, node) in nodes {
                definition.create_node(name, node, self)?;
            }
            for (name, node) in nodes {
                definition.set_attributes(name, node)?;
            }
        }
        if data.contains_key("outputs") {
            definition.outputs.clear();
        }
        definition.outputs.extend(texts(data, "outputs"));
        definition.outputs.extend(texts(data, "outputs.add"));
        Ok(())
    }
}

/// An array of texts, or a single one.
fn texts(data: &Object, name: &str) -> Vec<String> {
    match data.field(name) {
        Some(Json::Array(items)) => items.iter().filter_map(JsonExt::text).collect(),
        Some(value) => value.text().into_iter().collect(),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(files: &[&str]) -> Result<Graph, String> {
        let mut loader = Loader { files: FxHashMap::default(), loaded: FxHashMap::default() };
        let mut definition = Definition::default();
        for text in files {
            let data = json::parse(text).map_err(|e| e.to_string())?;
            loader.apply(data.as_object().ok_or("not an object")?, &mut definition)?;
        }
        definition.compile("test:graph")
    }

    fn operations(graph: &Graph) -> Vec<Op> {
        graph.nodes.iter().map(|node| node.op).collect()
    }

    const BASE: &str = r#"{
        "priority": 3,
        "selection": ["minecraft:block/*"],
        "nodes": {
            "write": { "type": "Write", "attributes": { "input": { "conn": "blur" } } },
            "blur": { "type": "Blur", "attributes": { "input": { "conn": "read.output" }, "radiusX": 2 } },
            "math": { "type": "Math", "attributes": { "a": { "conn": "read" } } },
            "read": { "type": "Read" }
        },
        "outputs": ["write", "math"]
    }"#;

    #[test]
    fn patterns() {
        assert!(matches("minecraft:block/*_glazed_*", "minecraft:block/red_glazed_terracotta"));
        assert!(matches("*glass*", "minecraft:block/glass"));
        assert!(matches("a:b", "a:b"));
        assert!(!matches("a:b", "a:bc"));
        assert!(!matches("ab*ba", "aba"));
        assert!(!matches("*glass*pane", "minecraft:block/glass"));
    }

    #[test]
    fn only_needed_nodes_run_in_order() {
        let graph = compile(&[BASE]).unwrap();
        assert_eq!(operations(&graph), [Op::Read, Op::Blur, Op::Write]);
        assert_eq!(graph.nodes[1].finished, [0]);
        assert_eq!(graph.priority, 3);
        assert!(graph.is_selected("minecraft:block/stone") && !graph.is_selected("minecraft:item/stone"));
    }

    #[test]
    fn later_files_change_nodes() {
        let changes = r#"{
            "nodes": {
                "blur": { "type": "None", "attributes": { "input": [1, 0, 0] } },
                "second": { "type": "Write", "attributes": { "input": { "conn": "math.a" } } }
            },
            "outputs.add": ["second"]
        }"#;
        let graph = compile(&[BASE, changes]).unwrap();
        assert_eq!(operations(&graph), [Op::Blur, Op::Write, Op::Read, Op::Write]);
    }

    #[test]
    fn rejects_mistakes() {
        let graph = |nodes: &str| compile(&[&format!(r#"{{ "nodes": {{ {nodes} }}, "outputs": ["w"] }}"#)]).map(|_| ());
        let write = r#""w": { "type": "Write", "attributes": { "input": { "conn": "a" } } }"#;
        let cycle = r#""a": { "type": "Blur", "attributes": { "input": { "conn": "b" } } },
            "b": { "type": "Blur", "attributes": { "input": { "conn": "a" } } }"#;
        assert!(graph(&format!("{write}, {cycle}")).is_err());
        let inputs = r#""a": { "type": "Blur", "attributes": { "input": { "conn": "a.input" } } }"#;
        assert!(graph(&format!("{write}, {inputs}")).is_err());
        assert!(graph(write).is_err());
        assert!(graph(r#""w": { "type": "Unknown" }"#).is_err());
        assert!(graph(r#""w": { "type": "Write", "attributes": { "applyGamma": "?" } }"#).is_err());
    }
}
