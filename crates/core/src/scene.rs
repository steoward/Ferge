use std::collections::HashMap;
use parking_lot::RwLock;
use ow_math::Transform;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(pub u64);

#[derive(Debug, Clone)]
pub struct SceneNode {
    pub id: NodeId,
    pub name: String,
    pub transform: Transform,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub is_active: bool,
    pub layer: u32,
    pub tags: Vec<String>,
}

impl SceneNode {
    pub fn new(id: NodeId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            transform: Transform::identity(),
            parent: None,
            children: Vec::new(),
            is_active: true,
            layer: 0,
            tags: Vec::new(),
        }
    }

    pub fn with_transform(mut self, transform: Transform) -> Self {
        self.transform = transform;
        self
    }

    pub fn with_parent(mut self, parent: NodeId) -> Self {
        self.parent = Some(parent);
        self
    }

    pub fn with_layer(mut self, layer: u32) -> Self {
        self.layer = layer;
        self
    }

    pub fn with_tags(mut self, tags: Vec<String>) -> Self {
        self.tags = tags;
        self
    }

    pub fn add_child(&mut self, child: NodeId) {
        if !self.children.contains(&child) {
            self.children.push(child);
        }
    }

    pub fn remove_child(&mut self, child: NodeId) {
        self.children.retain(|&c| c != child);
    }

    pub fn has_child(&self, child: NodeId) -> bool {
        self.children.contains(&child)
    }

    pub fn child_count(&self) -> usize {
        self.children.len()
    }

    pub fn is_root(&self) -> bool {
        self.parent.is_none()
    }

    pub fn set_active(&mut self, active: bool) {
        self.is_active = active;
    }

    pub fn is_active(&self) -> bool {
        self.is_active
    }
}

pub struct Scene {
    pub name: String,
    nodes: RwLock<HashMap<NodeId, SceneNode>>,
    root_nodes: RwLock<Vec<NodeId>>,
    next_node_id: RwLock<u64>,
}

impl Scene {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            nodes: RwLock::new(HashMap::new()),
            root_nodes: RwLock::new(Vec::new()),
            next_node_id: RwLock::new(0),
        }
    }

    pub fn create_node(&self, name: impl Into<String>) -> NodeId {
        let id = {
            let mut next_id = self.next_node_id.write();
            let id = NodeId(*next_id);
            *next_id += 1;
            id
        };

        let node = SceneNode::new(id, name);
        self.nodes.write().insert(id, node);
        self.root_nodes.write().push(id);
        id
    }

    /// Destroys `id` and its whole subtree, detaching it from its parent.
    pub fn destroy_node(&self, id: NodeId) {
        // Collect the node and its descendants while only holding a read
        // lock; recursing while holding the write lock would deadlock.
        let doomed = {
            let nodes = self.nodes.read();
            if !nodes.contains_key(&id) {
                return;
            }
            let mut doomed = Vec::new();
            let mut stack = vec![id];
            while let Some(current) = stack.pop() {
                // Guard against pre-existing cycles instead of looping forever.
                if doomed.contains(&current) {
                    continue;
                }
                doomed.push(current);
                if let Some(node) = nodes.get(&current) {
                    stack.extend(node.children.iter().copied());
                }
            }
            doomed
        };

        let mut nodes = self.nodes.write();
        if let Some(parent) = nodes.get(&id).and_then(|node| node.parent) {
            if let Some(parent_node) = nodes.get_mut(&parent) {
                parent_node.remove_child(id);
            }
        }
        for node_id in &doomed {
            nodes.remove(node_id);
        }
        drop(nodes);

        self.root_nodes.write().retain(|root| !doomed.contains(root));
    }

    pub fn get_node(&self, id: NodeId) -> Option<SceneNode> {
        self.nodes.read().get(&id).cloned()
    }

    pub fn get_node_mut(&self, id: NodeId) -> Option<SceneNode> {
        self.nodes.write().get_mut(&id).cloned()
    }

    /// Reparents `child`. Unknown nodes and requests that would create a cycle
    /// (including parenting a node to itself) are ignored, leaving the graph
    /// unchanged.
    pub fn set_parent(&self, child: NodeId, parent: Option<NodeId>) {
        let mut nodes = self.nodes.write();
        if !nodes.contains_key(&child) {
            return;
        }
        if let Some(parent_id) = parent {
            if parent_id == child || !nodes.contains_key(&parent_id) {
                return;
            }
            // Walk up from the prospective parent: if we meet `child`, the
            // edge would close a cycle.
            let mut cursor = Some(parent_id);
            let mut steps = 0usize;
            while let Some(current) = cursor {
                if current == child {
                    return;
                }
                steps += 1;
                if steps > nodes.len() {
                    // Pre-existing corruption elsewhere; refuse to make it worse.
                    return;
                }
                cursor = nodes.get(&current).and_then(|node| node.parent);
            }
        }

        if let Some(old_parent) = nodes.get(&child).and_then(|node| node.parent) {
            if let Some(parent_node) = nodes.get_mut(&old_parent) {
                parent_node.remove_child(child);
            }
        }

        if let Some(parent_id) = parent {
            if let Some(parent_node) = nodes.get_mut(&parent_id) {
                parent_node.add_child(child);
            }
        }

        if let Some(node) = nodes.get_mut(&child) {
            node.parent = parent;
        }
        drop(nodes);

        let mut roots = self.root_nodes.write();
        match parent {
            Some(_) => roots.retain(|&n| n != child),
            None => {
                if !roots.contains(&child) {
                    roots.push(child);
                }
            }
        }
    }

    pub fn node_count(&self) -> usize {
        self.nodes.read().len()
    }

    pub fn root_count(&self) -> usize {
        self.root_nodes.read().len()
    }

    pub fn get_root_nodes(&self) -> Vec<NodeId> {
        self.root_nodes.read().clone()
    }

    pub fn get_children(&self, id: NodeId) -> Vec<NodeId> {
        self.nodes
            .read()
            .get(&id)
            .map(|n| n.children.clone())
            .unwrap_or_default()
    }

    pub fn find_by_name(&self, name: &str) -> Option<NodeId> {
        let nodes = self.nodes.read();
        nodes
            .iter()
            .filter(|(_, node)| node.name == name)
            .map(|(id, _)| *id)
            .min_by_key(|id| id.0)
    }

    pub fn find_by_tag(&self, tag: &str) -> Vec<NodeId> {
        let nodes = self.nodes.read();
        let mut found: Vec<NodeId> = nodes
            .iter()
            .filter(|(_, node)| node.tags.iter().any(|node_tag| node_tag == tag))
            .map(|(id, _)| *id)
            .collect();
        found.sort_unstable_by_key(|id| id.0);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_rng::Lcg;
    use std::collections::HashSet;

    #[test]
    fn create_get_and_query_nodes() {
        let scene = Scene::new("main");
        let a = scene.create_node("a");
        let b = scene.create_node("b");
        assert_eq!(scene.node_count(), 2);
        assert_eq!(scene.root_count(), 2);
        assert_eq!(scene.get_root_nodes(), vec![a, b]);
        assert_eq!(scene.find_by_name("b"), Some(b));
        assert_eq!(scene.find_by_name("missing"), None);

        {
            let node = scene.get_node(a).unwrap();
            assert!(node.is_root());
            assert!(node.is_active());
        }
        let node = scene.get_node_mut(a).unwrap();
        assert_eq!(node.id, a);
    }

    #[test]
    fn destroying_a_parent_with_children_removes_the_whole_subtree() {
        let scene = Scene::new("s");
        let root = scene.create_node("root");
        let child = scene.create_node("child");
        let grandchild = scene.create_node("grandchild");
        scene.set_parent(child, Some(root));
        scene.set_parent(grandchild, Some(child));

        scene.destroy_node(root);
        assert_eq!(scene.node_count(), 0);
        assert_eq!(scene.root_count(), 0);
    }

    #[test]
    fn destroying_a_child_detaches_it_from_its_parent() {
        let scene = Scene::new("s");
        let parent = scene.create_node("parent");
        let child = scene.create_node("child");
        scene.set_parent(child, Some(parent));

        scene.destroy_node(child);
        assert_eq!(scene.get_children(parent), Vec::new());
        assert_eq!(scene.node_count(), 1);
        assert_eq!(scene.root_count(), 1);
        // Destroying again is a no-op.
        scene.destroy_node(child);
        assert_eq!(scene.node_count(), 1);
    }

    #[test]
    fn reparenting_moves_the_child_between_parents() {
        let scene = Scene::new("s");
        let a = scene.create_node("a");
        let b = scene.create_node("b");
        let child = scene.create_node("child");

        scene.set_parent(child, Some(a));
        assert_eq!(scene.get_node(child).unwrap().parent, Some(a));
        assert!(scene.get_children(a).contains(&child));
        assert_eq!(scene.root_count(), 2);

        scene.set_parent(child, Some(b));
        assert_eq!(scene.get_node(child).unwrap().parent, Some(b));
        assert_eq!(scene.get_children(a), Vec::new());
        assert_eq!(scene.get_children(b), vec![child]);

        scene.set_parent(child, None);
        assert_eq!(scene.get_node(child).unwrap().parent, None);
        assert_eq!(scene.get_children(b), Vec::new());
        assert_eq!(scene.root_count(), 3);
    }

    #[test]
    fn set_parent_rejects_cycles_and_unknown_nodes() {
        let scene = Scene::new("s");
        let a = scene.create_node("a");
        let b = scene.create_node("b");
        let c = scene.create_node("c");
        scene.set_parent(b, Some(a));
        scene.set_parent(c, Some(b));

        // `c` is a descendant of `a`: making `c` the parent of `a` would cycle.
        scene.set_parent(a, Some(c));
        assert_eq!(scene.get_node(a).unwrap().parent, None);
        assert!(!scene.get_children(c).contains(&a));
        // A node cannot be its own parent.
        scene.set_parent(b, Some(b));
        assert_eq!(scene.get_node(b).unwrap().parent, Some(a));

        // Unknown nodes are ignored without leaving phantom links.
        let bogus = NodeId(999);
        scene.set_parent(bogus, Some(a));
        assert!(!scene.get_children(a).contains(&bogus));
        scene.set_parent(a, Some(bogus));
        assert_eq!(scene.get_node(a).unwrap().parent, None);
        assert_eq!(scene.root_count(), 1); // only `a` is a root; c is under b
    }

    #[test]
    fn find_by_tag_returns_sorted_matches() {
        let scene = Scene::new("s");
        let a = scene.create_node("a");
        let b = scene.create_node("b");
        let c = scene.create_node("c");
        {
            let mut nodes = scene.nodes.write();
            nodes.get_mut(&a).unwrap().tags = vec!["enemy".to_string()];
            nodes.get_mut(&c).unwrap().tags = vec!["enemy".to_string(), "boss".to_string()];
            nodes.get_mut(&b).unwrap().tags = vec!["prop".to_string()];
        }
        assert_eq!(scene.find_by_tag("enemy"), vec![a, c]);
        assert_eq!(scene.find_by_tag("boss"), vec![c]);
        assert!(scene.find_by_tag("missing").is_empty());
    }

    fn check_invariants(scene: &Scene) {
        let mut nodes = Vec::new();
        for id in 0..4096u64 {
            if let Some(node) = scene.get_node(NodeId(id)) {
                nodes.push(node);
            }
        }
        let ids: HashSet<u64> = nodes.iter().map(|node| node.id.0).collect();
        assert_eq!(ids.len(), nodes.len());
        assert_eq!(ids.len(), scene.node_count());

        let mut roots = Vec::new();
        for node in &nodes {
            match node.parent {
                Some(parent) => {
                    assert!(ids.contains(&parent.0), "parent must exist");
                    assert!(
                        scene.get_node(parent).unwrap().children.contains(&node.id),
                        "parent must list the child"
                    );
                }
                None => roots.push(node.id),
            }
            let mut unique_children = HashSet::new();
            for &child in &node.children {
                assert!(unique_children.insert(child), "children must not repeat");
                assert!(ids.contains(&child.0), "child must exist");
                assert_eq!(
                    scene.get_node(child).unwrap().parent,
                    Some(node.id),
                    "child must point back at the parent"
                );
            }
        }

        for node in &nodes {
            let mut cursor = node.parent;
            let mut steps = 0;
            while let Some(parent) = cursor {
                steps += 1;
                assert!(steps <= ids.len(), "cycle detected");
                cursor = scene.get_node(parent).and_then(|n| n.parent);
            }
        }

        let mut actual_roots: Vec<u64> = scene.get_root_nodes().iter().map(|r| r.0).collect();
        actual_roots.sort_unstable();
        let mut expected_roots: Vec<u64> = roots.iter().map(|r| r.0).collect();
        expected_roots.sort_unstable();
        assert_eq!(actual_roots, expected_roots);
        assert_eq!(scene.root_count(), expected_roots.len());
    }

    #[test]
    fn randomized_operations_preserve_graph_invariants() {
        let scene = Scene::new("random");
        let mut rng = Lcg::new(0x5CE);
        let mut live: Vec<NodeId> = Vec::new();

        for step in 0..800 {
            match rng.below(100) {
                0..=34 => {
                    let id = scene.create_node(format!("node{step}"));
                    live.push(id);
                }
                35..=59 if !live.is_empty() => {
                    let index = rng.below(live.len() as u32) as usize;
                    let id = live.swap_remove(index);
                    scene.destroy_node(id);
                    // Destroying a node may also destroy descendants.
                    live.retain(|&node| scene.get_node(node).is_some());
                }
                60..=89 if !live.is_empty() => {
                    let child = live[rng.below(live.len() as u32) as usize];
                    let parent = if rng.below(100) < 70 {
                        Some(live[rng.below(live.len() as u32) as usize])
                    } else {
                        None
                    };
                    scene.set_parent(child, parent);
                }
                _ => {
                    let bogus = NodeId(1_000_000 + rng.below(10) as u64);
                    scene.set_parent(bogus, live.first().copied());
                    scene.set_parent(live.first().copied().unwrap_or(bogus), Some(bogus));
                    scene.destroy_node(bogus);
                }
            }

            if step % 20 == 0 {
                check_invariants(&scene);
            }
        }
        check_invariants(&scene);
    }
}
