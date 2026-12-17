use std::collections::{HashMap, HashSet};
use parking_lot::{MappedRwLockWriteGuard, RwLock, RwLockWriteGuard};
use ow_math::Transform;

/// Handle to a scene node.
///
/// Node ids are identifiers, not capabilities: they are predictable and a
/// forged id can refer to a real node. Do not use them for authorization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u64);

#[derive(Debug, Clone)]
pub struct SceneNode {
    /// Canonical handle. The scene indexes the node by this id, so changing it
    /// (possible through [`Scene::get_node_mut`]) desynchronises the field from
    /// the map key; treat it as immutable.
    pub id: NodeId,
    pub name: String,
    /// Local transform, stored verbatim. The scene does not sanitise it, so
    /// consumers must reject non-finite values before using it.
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

    /// Sets this node's parent pointer.
    ///
    /// This is a descriptor-only builder for a standalone [`SceneNode`]: it
    /// does not add `self.id` to the referenced parent's `children`, and a
    /// node built this way never becomes part of a [`Scene`]. Nodes enter the
    /// graph through [`Scene::create_node`], and links are made with
    /// [`Scene::set_parent`], which maintains both sides and rejects cycles.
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

/// All scene state lives behind one lock so every graph operation is atomic;
/// `root_nodes` is derived from `nodes` instead of being a second source of
/// truth that could drift out of sync.
struct SceneInner {
    nodes: HashMap<NodeId, SceneNode>,
    next_node_id: u64,
}

impl SceneInner {
    fn root_nodes(&self) -> Vec<NodeId> {
        // Canonical ids are the map keys: use them even if a node's public
        // `id` field was changed through a live guard, so root queries never
        // return an id that no longer resolves.
        let mut roots: Vec<NodeId> = self
            .nodes
            .iter()
            .filter(|(_, node)| node.parent.is_none())
            .map(|(id, _)| *id)
            .collect();
        roots.sort_unstable();
        roots
    }
}

pub struct Scene {
    pub name: String,
    inner: RwLock<SceneInner>,
}

impl Scene {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            inner: RwLock::new(SceneInner {
                nodes: HashMap::new(),
                next_node_id: 0,
            }),
        }
    }

    /// Creates a node with the next id and returns it.
    ///
    /// # Panics
    ///
    /// Panics if the `u64` node id space is exhausted: wrapping would reuse a
    /// live id and make a stale handle alias a new node.
    pub fn create_node(&self, name: impl Into<String>) -> NodeId {
        let mut inner = self.inner.write();
        let id = NodeId(inner.next_node_id);
        inner.next_node_id = inner
            .next_node_id
            .checked_add(1)
            .expect("Scene: node id space exhausted");
        inner.nodes.insert(id, SceneNode::new(id, name));
        id
    }

    /// Destroys `id` and its whole subtree, detaching it from its parent.
    ///
    /// Runs in time linear in the size of the destroyed subtree, plus the
    /// parent's child list when the destroyed node has a parent (detaching is
    /// a linear scan of that list).
    pub fn destroy_node(&self, id: NodeId) {
        let mut inner = self.inner.write();
        if !inner.nodes.contains_key(&id) {
            return;
        }
        let parent = inner.nodes.get(&id).and_then(|node| node.parent);

        // HashSet instead of Vec: the cycle guard must not make the walk
        // quadratic on wide subtrees.
        let mut doomed: HashSet<NodeId> = HashSet::new();
        let mut stack = vec![id];
        while let Some(current) = stack.pop() {
            if !doomed.insert(current) {
                continue;
            }
            if let Some(node) = inner.nodes.get(&current) {
                stack.extend(node.children.iter().copied());
            }
        }

        if let Some(parent) = parent {
            if let Some(parent_node) = inner.nodes.get_mut(&parent) {
                parent_node.remove_child(id);
            }
        }
        for node_id in &doomed {
            inner.nodes.remove(node_id);
        }
    }

    pub fn get_node(&self, id: NodeId) -> Option<SceneNode> {
        self.inner.read().nodes.get(&id).cloned()
    }

    /// Returns a live write guard for the node, or `None` if it does not
    /// exist. Mutations through the guard are visible to the scene.
    ///
    /// The guard holds the scene lock: do not call other `Scene` methods (or
    /// take another guard) while holding it, and do not modify `id`, `parent`
    /// or `children` through it (use [`Self::set_parent`] /
    /// [`Self::destroy_node`] for the graph). It also pins the node, so a
    /// concurrent [`Self::destroy_node`] waits until the guard is dropped.
    ///
    /// Because the guard holds an internal lock, keep the external lock that
    /// may wrap this scene (`Engine::get_scene`) out of the picture while it
    /// is alive to avoid lock-order inversion.
    pub fn get_node_mut(&self, id: NodeId) -> Option<MappedRwLockWriteGuard<'_, SceneNode>> {
        let guard = self.inner.write();
        if !guard.nodes.contains_key(&id) {
            return None;
        }
        Some(RwLockWriteGuard::map(guard, |inner| {
            inner.nodes.get_mut(&id).expect("presence checked above")
        }))
    }

    /// Reparents `child`. Unknown nodes and requests that would create a cycle
    /// (including parenting a node to itself) are ignored, leaving the graph
    /// unchanged.
    pub fn set_parent(&self, child: NodeId, parent: Option<NodeId>) {
        let mut inner = self.inner.write();
        if !inner.nodes.contains_key(&child) {
            return;
        }
        if let Some(parent_id) = parent {
            if parent_id == child || !inner.nodes.contains_key(&parent_id) {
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
                if steps > inner.nodes.len() {
                    // Pre-existing corruption elsewhere; refuse to make it worse.
                    return;
                }
                cursor = inner.nodes.get(&current).and_then(|node| node.parent);
            }
        }

        if let Some(old_parent) = inner.nodes.get(&child).and_then(|node| node.parent) {
            if let Some(parent_node) = inner.nodes.get_mut(&old_parent) {
                parent_node.remove_child(child);
            }
        }

        if let Some(parent_id) = parent {
            if let Some(parent_node) = inner.nodes.get_mut(&parent_id) {
                parent_node.add_child(child);
            }
        }

        if let Some(node) = inner.nodes.get_mut(&child) {
            node.parent = parent;
        }
    }

    pub fn node_count(&self) -> usize {
        self.inner.read().nodes.len()
    }

    pub fn root_count(&self) -> usize {
        self.inner
            .read()
            .nodes
            .values()
            .filter(|node| node.parent.is_none())
            .count()
    }

    /// Root nodes sorted by id (creation order).
    pub fn get_root_nodes(&self) -> Vec<NodeId> {
        self.inner.read().root_nodes()
    }

    pub fn get_children(&self, id: NodeId) -> Vec<NodeId> {
        self.inner
            .read()
            .nodes
            .get(&id)
            .map(|n| n.children.clone())
            .unwrap_or_default()
    }

    pub fn find_by_name(&self, name: &str) -> Option<NodeId> {
        let inner = self.inner.read();
        inner
            .nodes
            .iter()
            .filter(|(_, node)| node.name == name)
            .map(|(id, _)| *id)
            .min()
    }

    pub fn find_by_tag(&self, tag: &str) -> Vec<NodeId> {
        let inner = self.inner.read();
        let mut found: Vec<NodeId> = inner
            .nodes
            .iter()
            .filter(|(_, node)| node.tags.iter().any(|node_tag| node_tag == tag))
            .map(|(id, _)| *id)
            .collect();
        found.sort_unstable();
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_rng::Lcg;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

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
    fn node_id_exhaustion_panics_instead_of_reusing_ids() {
        let scene = Scene::new("exhaust");
        scene.inner.write().next_node_id = u64::MAX;

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            scene.create_node("doomed")
        }));
        assert!(result.is_err());
        // The panic happens before insertion and the counter does not wrap.
        assert_eq!(scene.node_count(), 0);
        assert_eq!(scene.inner.read().next_node_id, u64::MAX);
    }

    #[test]
    fn get_node_mut_returns_a_live_guard() {
        let scene = Scene::new("s");
        let id = scene.create_node("orig");
        {
            let mut node = scene.get_node_mut(id).unwrap();
            node.name = "mutated".to_string();
            node.layer = 3;
        }
        let node = scene.get_node(id).unwrap();
        assert_eq!(node.name, "mutated");
        assert_eq!(node.layer, 3);
        assert!(scene.get_node_mut(NodeId(999)).is_none());
    }

    #[test]
    fn root_queries_use_canonical_map_keys_even_if_a_node_id_is_mutated() {
        let scene = Scene::new("s");
        let a = scene.create_node("a");
        let b = scene.create_node("b");
        {
            // `id` is public, so safe code can change it through the live
            // guard. The map key is the canonical handle and root queries must
            // keep returning it, never the mutated field.
            let mut node = scene.get_node_mut(a).unwrap();
            node.id = NodeId(999);
        }

        assert_eq!(scene.get_root_nodes(), vec![a, b]);
        assert_eq!(scene.root_count(), 2);
        assert_eq!(scene.find_by_name("a"), Some(a));
        assert!(scene.get_node(NodeId(999)).is_none());
    }

    #[test]
    fn node_guard_holds_the_scene_lock_until_dropped() {
        let scene = Scene::new("s");
        let id = scene.create_node("n");

        let guard = scene.get_node_mut(id).unwrap();
        // The guard is live: no other writer can enter, so the node cannot be
        // destroyed or replaced while it is held.
        assert!(scene.inner.try_write().is_none());
        drop(guard);
        assert!(scene.inner.try_write().is_some());
    }

    #[test]
    fn a_panicking_guard_holder_does_not_poison_the_scene() {
        let scene = Scene::new("panic-guard");
        let id = scene.create_node("n");

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut node = scene.get_node_mut(id).unwrap();
            node.name = "changed".to_string();
            panic!("guard holder boom");
        }));
        assert!(result.is_err());

        // parking_lot does not poison: unwinding drops the guard and releases
        // the scene lock, and the mutation made before the panic is committed.
        assert!(scene.inner.try_write().is_some());
        assert_eq!(scene.get_node(id).unwrap().name, "changed");
        let other = scene.create_node("after");
        scene.destroy_node(id);
        assert_eq!(scene.node_count(), 1);
        assert_eq!(scene.get_root_nodes(), vec![other]);
    }

    #[test]
    fn destroyed_node_ids_stay_dead_after_new_nodes_are_created() {
        let scene = Scene::new("s");
        let stale = scene.create_node("stale");
        scene.destroy_node(stale);
        for index in 0..100 {
            scene.create_node(format!("fresh{index}"));
        }

        assert!(scene.get_node(stale).is_none());
        assert!(scene.get_node_mut(stale).is_none());
        assert!(!scene.get_root_nodes().contains(&stale));
        assert_eq!(scene.node_count(), 100);
    }

    #[test]
    fn destroying_a_cyclic_subtree_terminates_and_removes_every_member() {
        let scene = Scene::new("cyclic");
        let a = scene.create_node("a");
        let b = scene.create_node("b");
        let c = scene.create_node("c");
        {
            // Pre-existing corruption (only reachable by bypassing the graph
            // API): b -> c -> b is a cycle below a. The destroy walk must
            // terminate instead of looping forever.
            let mut inner = scene.inner.write();
            inner.nodes.get_mut(&a).unwrap().children = vec![b];
            inner.nodes.get_mut(&b).unwrap().children = vec![c];
            inner.nodes.get_mut(&c).unwrap().children = vec![b];
            inner.nodes.get_mut(&b).unwrap().parent = Some(a);
            inner.nodes.get_mut(&c).unwrap().parent = Some(b);
        }

        scene.destroy_node(a);
        assert_eq!(scene.node_count(), 0);
        assert_eq!(scene.root_count(), 0);
    }

    #[test]
    fn non_finite_transforms_are_stored_verbatim_without_poisoning_the_graph() {
        use ow_math::{Quat, Vec3};

        let scene = Scene::new("s");
        let parent = scene.create_node("parent");
        {
            let mut node = scene.get_node_mut(parent).unwrap();
            node.transform = Transform::new(
                Vec3::new(f32::NAN, f32::INFINITY, 0.0),
                Quat::IDENTITY,
                Vec3::new(1.0, f32::NEG_INFINITY, 1.0),
            );
        }

        // The scene is a container: it neither sanitises nor interprets the
        // transform, and graph operations stay independent of its values.
        let stored = scene.get_node(parent).unwrap().transform;
        assert!(stored.position.x.is_nan());
        assert!(stored.scale.y.is_infinite());

        let child = scene.create_node("child");
        scene.set_parent(child, Some(parent));
        assert_eq!(scene.get_children(parent), vec![child]);
        scene.destroy_node(parent);
        assert_eq!(scene.node_count(), 0);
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
            let mut inner = scene.inner.write();
            inner.nodes.get_mut(&a).unwrap().tags = vec!["enemy".to_string()];
            inner.nodes.get_mut(&c).unwrap().tags =
                vec!["enemy".to_string(), "boss".to_string()];
            inner.nodes.get_mut(&b).unwrap().tags = vec!["prop".to_string()];
        }
        assert_eq!(scene.find_by_tag("enemy"), vec![a, c]);
        assert_eq!(scene.find_by_tag("boss"), vec![c]);
        assert!(scene.find_by_tag("missing").is_empty());
    }

    #[test]
    fn destroying_a_wide_subtree_is_linear() {
        let scene = Scene::new("wide");
        let root = scene.create_node("root");
        let children = 60_000u64;
        {
            let mut inner = scene.inner.write();
            let ids: Vec<NodeId> = (0..children).map(|index| NodeId(index + 1)).collect();
            for &id in &ids {
                let mut node = SceneNode::new(id, "child");
                node.parent = Some(root);
                inner.nodes.insert(id, node);
            }
            inner.nodes.get_mut(&root).unwrap().children = ids;
            inner.next_node_id = children + 1;
        }

        let started = Instant::now();
        scene.destroy_node(root);
        let elapsed = started.elapsed();
        assert_eq!(scene.node_count(), 0);
        // Quadratic behaviour took ~2.3 s for half this width; linear takes
        // milliseconds. The bound is generous for slow machines.
        assert!(elapsed < Duration::from_secs(3), "destroy took {elapsed:?}");
    }

    fn check_invariants(scene: &Scene) {
        let inner = scene.inner.read();
        let ids: HashSet<NodeId> = inner.nodes.keys().copied().collect();

        let mut roots = Vec::new();
        for node in inner.nodes.values() {
            match node.parent {
                Some(parent) => {
                    assert!(ids.contains(&parent), "parent must exist");
                    assert!(
                        inner.nodes.get(&parent).unwrap().children.contains(&node.id),
                        "parent must list the child"
                    );
                }
                None => roots.push(node.id),
            }
            let mut unique_children = HashSet::new();
            for &child in &node.children {
                assert!(unique_children.insert(child), "children must not repeat");
                assert!(ids.contains(&child), "child must exist");
                assert_eq!(
                    inner.nodes.get(&child).unwrap().parent,
                    Some(node.id),
                    "child must point back at the parent"
                );
            }
        }

        for node in inner.nodes.values() {
            let mut cursor = node.parent;
            let mut steps = 0;
            while let Some(parent) = cursor {
                steps += 1;
                assert!(steps <= ids.len(), "cycle detected");
                cursor = inner.nodes.get(&parent).and_then(|n| n.parent);
            }
        }

        let mut expected_roots = roots;
        expected_roots.sort_unstable();
        assert_eq!(scene.get_root_nodes(), expected_roots);
        assert_eq!(scene.root_count(), expected_roots.len());
        assert_eq!(scene.node_count(), ids.len());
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

    #[test]
    fn concurrent_mutation_preserves_graph_invariants() {
        let scene = Scene::new("stress");
        let shared: Mutex<Vec<NodeId>> = Mutex::new(Vec::new());

        std::thread::scope(|scope| {
            for thread_index in 0..8u64 {
                let scene = &scene;
                let shared = &shared;
                scope.spawn(move || {
                    let mut rng = Lcg::new(0xA11CE + thread_index);
                    for _ in 0..150 {
                        match rng.below(100) {
                            0..=39 => {
                                let id = scene.create_node(format!("t{thread_index}"));
                                shared.lock().unwrap().push(id);
                            }
                            40..=79 => {
                                let ids: Vec<NodeId> = shared
                                    .lock()
                                    .unwrap()
                                    .iter()
                                    .copied()
                                    .filter(|&id| scene.get_node(id).is_some())
                                    .collect();
                                if ids.len() >= 2 {
                                    let child = ids[rng.below(ids.len() as u32) as usize];
                                    let parent = ids[rng.below(ids.len() as u32) as usize];
                                    scene.set_parent(child, Some(parent));
                                }
                            }
                            _ => {
                                let victim = {
                                    let mut ids = shared.lock().unwrap();
                                    if ids.is_empty() {
                                        None
                                    } else {
                                        let index = rng.below(ids.len() as u32) as usize;
                                        Some(ids.swap_remove(index))
                                    }
                                };
                                if let Some(id) = victim {
                                    scene.destroy_node(id);
                                }
                            }
                        }
                    }
                });
            }
        });

        check_invariants(&scene);
    }

    /// `SceneNode::with_parent` is a descriptor-only builder (its doc now says
    /// so): it writes one side of the link. Pin that, and pin that the scene
    /// API is what produces a symmetric link, so nobody "fixes" the builder by
    /// making it claim a back-reference it cannot maintain.
    #[test]
    fn with_parent_is_a_descriptor_only_link() {
        let parent = SceneNode::new(NodeId(1), "parent");
        let child = SceneNode::new(NodeId(2), "child").with_parent(NodeId(1));
        assert_eq!(child.parent, Some(NodeId(1)));
        assert!(
            !parent.has_child(child.id),
            "with_parent must not pretend the parent registered the child"
        );

        let scene = Scene::new("graph");
        let real_parent = scene.create_node("parent");
        let real_child = scene.create_node("child");
        scene.set_parent(real_child, Some(real_parent));
        assert!(scene.get_node(real_parent).expect("parent").has_child(real_child));
        assert_eq!(
            scene.get_node(real_child).expect("child").parent,
            Some(real_parent)
        );
    }
}
