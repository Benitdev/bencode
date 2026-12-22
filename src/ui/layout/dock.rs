//! Kit handles the affected split. Each sibling is an opaque panel so moving
//! a workspace never flattens nested layouts or changes their persisted IDs.
use super::{
    LayoutNode, PaneEdge, SplitDir, contains_leaf, edit::remove_pane, equal_sizes, leaf,
    map_children, next_split_id,
};
use crate::ui::scale::real_px;
use gpui::base::{
    Placement,
    dock::layout::{InsertTarget, PaneRef, PaneTree, PanelId, RootKind},
};

fn placement(edge: PaneEdge) -> Placement {
    match edge {
        PaneEdge::Left => Placement::Left,
        PaneEdge::Right => Placement::Right,
        PaneEdge::Top => Placement::Top,
        PaneEdge::Bottom => Placement::Bottom,
    }
}

fn direction(edge: PaneEdge) -> SplitDir {
    match edge {
        PaneEdge::Left | PaneEdge::Right => SplitDir::Right,
        PaneEdge::Top | PaneEdge::Bottom => SplitDir::Down,
    }
}

fn panel(ix: usize) -> PanelId {
    PanelId::from_u64(ix as u64)
}

enum Edit<'a> {
    Dock(&'a LayoutNode),
    Split(&'a LayoutNode),
    Move(&'a str),
}

fn edit_split(node: &LayoutNode, target: &str, edge: PaneEdge, edit: &Edit<'_>) -> LayoutNode {
    let dir = direction(edge);
    let (children, sizes, id) = match node {
        LayoutNode::Leaf { id } if id == target => (std::slice::from_ref(node), &[1.0][..], None),
        LayoutNode::Leaf { .. } => return node.clone(),
        LayoutNode::Split {
            id,
            dir: axis,
            children,
            sizes,
        } if *axis == dir => (children.as_slice(), sizes.as_slice(), Some(id)),
        _ => return map_children(node, |child| edit_split(child, target, edge, edit)),
    };
    let index = |path: &str| {
        children
            .iter()
            .position(|child| matches!(child, LayoutNode::Leaf { id } if id == path))
    };
    let Some(to) = index(target) else {
        return map_children(node, |child| edit_split(child, target, edge, edit));
    };
    let mut tree = PaneTree::new(RootKind::Any);
    let after = match dir {
        SplitDir::Right => Placement::Right,
        SplitDir::Down => Placement::Bottom,
    };
    let mut at = tree.root().id();
    for i in 0..children.len() {
        tree.split(at, panel(i), after, None);
        at = tree.find_panel_node(panel(i)).expect("inserted sibling");
    }
    // Kit halves the target slot on edge drops. Shares are dimensionless,
    // so never apply the window's UI scale to them.
    if children.len() > 1 {
        tree.set_sizes(
            tree.root().id(),
            sizes.iter().map(|&s| Some(real_px(s))).collect(),
        );
    }
    let target = InsertTarget::Split {
        node: tree.find_panel_node(panel(to)).expect("target sibling"),
        placement: placement(edge),
        size: None,
    };
    let incoming = match edit {
        Edit::Move(from) => {
            let Some(from) = index(from) else {
                return node.clone();
            };
            tree.move_panel(panel(from), target);
            None
        }
        Edit::Dock(incoming) | Edit::Split(incoming) => {
            tree.insert_panel(panel(children.len()), target);
            Some(*incoming)
        }
    };
    let order: Vec<_> = tree.panels().map(|p| p.as_u64() as usize).collect();
    let next_sizes = match edit {
        Edit::Move(_) => order
            .iter()
            .map(|&ix| sizes.get(ix).copied().unwrap_or_default())
            .collect(),
        Edit::Split(_) => equal_sizes(order.len()),
        Edit::Dock(_) => {
            let PaneRef::Split { sizes, .. } = tree.root().kind() else {
                return node.clone();
            };
            sizes
                .iter()
                .map(|s| s.map(f32::from).unwrap_or(0.5))
                .collect()
        }
    };
    LayoutNode::Split {
        id: id.cloned().unwrap_or_else(next_split_id),
        dir,
        children: order
            .into_iter()
            .map(|ix| children.get(ix).or(incoming).expect("known panel").clone())
            .collect(),
        sizes: next_sizes,
    }
}

pub fn split_pane(
    node: &LayoutNode,
    focused_id: &str,
    dir: SplitDir,
    new_id: String,
) -> LayoutNode {
    let edge = match dir {
        SplitDir::Right => PaneEdge::Right,
        SplitDir::Down => PaneEdge::Bottom,
    };
    edit_split(node, focused_id, edge, &Edit::Split(&leaf(new_id)))
}

fn siblings(node: &LayoutNode, from: &str, to: &str, axis: SplitDir) -> bool {
    let LayoutNode::Split { dir, children, .. } = node else {
        return false;
    };
    let direct = |path: &str| {
        children
            .iter()
            .any(|c| matches!(c, LayoutNode::Leaf { id } if id == path))
    };
    (*dir == axis && direct(from) && direct(to))
        || children.iter().any(|child| siblings(child, from, to, axis))
}

pub fn move_pane(node: &LayoutNode, from_id: &str, to_id: &str, edge: PaneEdge) -> LayoutNode {
    if from_id == to_id || !contains_leaf(node, from_id) || !contains_leaf(node, to_id) {
        return node.clone();
    }
    if siblings(node, from_id, to_id, direction(edge)) {
        return edit_split(node, to_id, edge, &Edit::Move(from_id));
    }
    let Some(rest) = remove_pane(node, from_id) else {
        return node.clone();
    };
    place_layout(&rest, &leaf(from_id), to_id, edge)
}

pub fn place_layout(
    node: &LayoutNode,
    incoming: &LayoutNode,
    to_id: &str,
    edge: PaneEdge,
) -> LayoutNode {
    edit_split(node, to_id, edge, &Edit::Dock(incoming))
}

pub fn place_pane(node: &LayoutNode, leaf_id: String, to_id: &str, edge: PaneEdge) -> LayoutNode {
    if contains_leaf(node, &leaf_id) {
        move_pane(node, &leaf_id, to_id, edge)
    } else {
        place_layout(node, &leaf(leaf_id), to_id, edge)
    }
}
