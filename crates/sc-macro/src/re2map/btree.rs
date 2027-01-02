//! The corner packing tree: a binary tree of blocks packed into one corner, as Re2MaP section
//! II-D1 describes the B*-tree of its relocation. The root sits at the corner; in pre-order a
//! left child is placed right of its parent (`x` = the parent's `x` plus its width) and a
//! right child above it (the same `x`); each block's `y` is the height of the contour over its
//! span, and the contour then rises by its height there.
//!
//! The tree is packed in the frame of its corner (origin at the corner, axes pointing into the
//! core); the caller mirrors the frame. Integer arithmetic; a pack is `O(k^2)` in the blocks of
//! the tree, which is small (the macros of one corner).

use craft_kernel::Rng;

/// No node.
pub const NIL: u32 = u32::MAX;

/// One block of a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node {
    /// What the block stands for (the caller's index).
    pub item: u32,
    /// The size of the block.
    pub w: i64,
    /// The height of the block.
    pub h: i64,
    /// The block placed right of this one.
    pub left: u32,
    /// The block placed above this one.
    pub right: u32,
    /// The parent.
    pub parent: u32,
}

/// An empty child place of a tree: the root of an empty tree, or the left or right child of a
/// node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// The root of an empty tree.
    Root,
    /// The left child of the node.
    Left(u32),
    /// The right child of the node.
    Right(u32),
}

/// A packing tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tree {
    /// The nodes.
    pub nodes: Vec<Node>,
    /// The root, [`NIL`] for an empty tree.
    pub root: u32,
}

impl Tree {
    /// An empty tree.
    #[must_use]
    pub fn new() -> Self {
        Tree {
            nodes: Vec::new(),
            root: NIL,
        }
    }

    /// The nodes in pre-order.
    #[must_use]
    pub fn preorder(&self) -> Vec<u32> {
        let mut out = Vec::with_capacity(self.nodes.len());
        let mut stack = Vec::new();
        if self.root != NIL {
            stack.push(self.root);
        }
        while let Some(v) = stack.pop() {
            out.push(v);
            let n = &self.nodes[v as usize];
            if n.right != NIL {
                stack.push(n.right);
            }
            if n.left != NIL {
                stack.push(n.left);
            }
        }
        out
    }

    /// The empty child places in pre-order of their node, left before right; one root slot for
    /// an empty tree. A tree of `k` nodes has `k + 1`.
    #[must_use]
    pub fn slots(&self) -> Vec<Slot> {
        if self.root == NIL {
            return vec![Slot::Root];
        }
        let mut out = Vec::new();
        for v in self.preorder() {
            let n = &self.nodes[v as usize];
            if n.left == NIL {
                out.push(Slot::Left(v));
            }
            if n.right == NIL {
                out.push(Slot::Right(v));
            }
        }
        out
    }

    /// The lower-left corner of every node in the corner frame, by node index.
    #[must_use]
    pub fn pack(&self) -> Vec<(i64, i64)> {
        let mut at = vec![(0_i64, 0_i64); self.nodes.len()];
        // The contour: steps (x from, height), sorted by x, the last step to infinity.
        let mut contour: Vec<(i64, i64)> = vec![(0, 0)];
        for v in self.preorder() {
            let n = self.nodes[v as usize];
            let x = if n.parent == NIL {
                0
            } else {
                let p = &self.nodes[n.parent as usize];
                let px = at[n.parent as usize].0;
                if p.left == v { px + p.w } else { px }
            };
            let (x0, x1) = (x, x + n.w);
            let mut y = 0;
            for (k, &(sx, sh)) in contour.iter().enumerate() {
                let ex = contour.get(k + 1).map_or(i64::MAX, |s| s.0);
                if sx < x1 && ex > x0 {
                    y = y.max(sh);
                }
            }
            at[v as usize] = (x, y);
            set_span(&mut contour, x0, x1, y + n.h);
        }
        at
    }

    /// Attaches `sub` at the empty place `slot` of this tree; its nodes follow the nodes of
    /// this tree, in their order.
    pub fn attach(&mut self, slot: Slot, sub: &Tree) {
        let base = u32::try_from(self.nodes.len()).unwrap_or(NIL);
        let shift = |v: u32| if v == NIL { NIL } else { v + base };
        for n in &sub.nodes {
            self.nodes.push(Node {
                left: shift(n.left),
                right: shift(n.right),
                parent: shift(n.parent),
                ..*n
            });
        }
        if sub.root == NIL {
            return;
        }
        let r = sub.root + base;
        match slot {
            Slot::Root => {
                self.root = r;
                self.nodes[r as usize].parent = NIL;
            }
            Slot::Left(v) => {
                self.nodes[v as usize].left = r;
                self.nodes[r as usize].parent = v;
            }
            Slot::Right(v) => {
                self.nodes[v as usize].right = r;
                self.nodes[r as usize].parent = v;
            }
        }
    }

    /// A random tree of the blocks `blocks` (item, width, height): each block in a random
    /// order goes to a random empty place of the tree so far.
    #[must_use]
    pub fn random(blocks: &[(u32, i64, i64)], rng: &mut Rng) -> Tree {
        let mut order: Vec<usize> = (0..blocks.len()).collect();
        for k in (1..order.len()).rev() {
            let j = usize::try_from(rng.below(k as u64 + 1)).unwrap_or(0);
            order.swap(k, j);
        }
        let mut t = Tree::new();
        for &b in &order {
            let (item, w, h) = blocks[b];
            let slots = t.slots();
            let s = slots[usize::try_from(rng.below(slots.len() as u64)).unwrap_or(0)];
            let leaf = Tree {
                nodes: vec![Node {
                    item,
                    w,
                    h,
                    left: NIL,
                    right: NIL,
                    parent: NIL,
                }],
                root: 0,
            };
            t.attach(s, &leaf);
        }
        t
    }

    /// One mutation sequence of Re2MaP section II-D1: while a draw is below `p`, one of swap
    /// (exchange the children of a node), rotate left and rotate right at a random node, each
    /// equally likely.
    pub fn mutate(&mut self, p: f64, rng: &mut Rng) {
        if self.nodes.is_empty() {
            return;
        }
        while rng.next_f64() < p {
            let op = rng.below(3);
            let v = u32::try_from(rng.below(self.nodes.len() as u64)).unwrap_or(0);
            match op {
                0 => {
                    let n = &mut self.nodes[v as usize];
                    std::mem::swap(&mut n.left, &mut n.right);
                }
                1 => self.rotate_left(v),
                _ => self.rotate_right(v),
            }
        }
    }

    /// Puts `new` where `old` hangs under its parent (or at the root).
    fn replace_child(&mut self, old: u32, new: u32) {
        let p = self.nodes[old as usize].parent;
        if p == NIL {
            self.root = new;
        } else if self.nodes[p as usize].left == old {
            self.nodes[p as usize].left = new;
        } else {
            self.nodes[p as usize].right = new;
        }
        if new != NIL {
            self.nodes[new as usize].parent = p;
        }
    }

    /// Left rotation at `x`: its right child takes its place; nothing without a right child.
    pub fn rotate_left(&mut self, x: u32) {
        let y = self.nodes[x as usize].right;
        if y == NIL {
            return;
        }
        let b = self.nodes[y as usize].left;
        self.replace_child(x, y);
        self.nodes[x as usize].right = b;
        if b != NIL {
            self.nodes[b as usize].parent = x;
        }
        self.nodes[y as usize].left = x;
        self.nodes[x as usize].parent = y;
    }

    /// Right rotation at `x`: its left child takes its place; nothing without a left child.
    pub fn rotate_right(&mut self, x: u32) {
        let y = self.nodes[x as usize].left;
        if y == NIL {
            return;
        }
        let b = self.nodes[y as usize].right;
        self.replace_child(x, y);
        self.nodes[x as usize].left = b;
        if b != NIL {
            self.nodes[b as usize].parent = x;
        }
        self.nodes[y as usize].right = x;
        self.nodes[x as usize].parent = y;
    }
}

/// Sets the contour to `h` on `[x0, x1)`.
fn set_span(contour: &mut Vec<(i64, i64)>, x0: i64, x1: i64, h: i64) {
    let height_at = |c: &[(i64, i64)], x: i64| -> i64 {
        let k = c.partition_point(|s| s.0 <= x);
        if k == 0 { 0 } else { c[k - 1].1 }
    };
    let after = height_at(contour, x1);
    contour.retain(|s| s.0 < x0 || s.0 > x1);
    let k = contour.partition_point(|s| s.0 < x0);
    contour.insert(k, (x0, h));
    contour.insert(k + 1, (x1, after));
    // Merge equal neighbours.
    let mut out: Vec<(i64, i64)> = Vec::with_capacity(contour.len());
    for &s in contour.iter() {
        if out.last().is_some_and(|l: &(i64, i64)| l.1 == s.1) {
            continue;
        }
        out.push(s);
    }
    *contour = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(item: u32, w: i64, h: i64) -> Node {
        Node {
            item,
            w,
            h,
            left: NIL,
            right: NIL,
            parent: NIL,
        }
    }

    /// A root, its left child right of it and its right child above it; the right child of
    /// the left child stands on the contour of both: on the root where they overlap.
    #[test]
    fn left_goes_right_and_right_goes_up_on_the_contour() {
        let mut t = Tree {
            nodes: vec![leaf(0, 4, 3), leaf(1, 2, 5), leaf(2, 3, 2), leaf(3, 3, 1)],
            root: 0,
        };
        t.nodes[0].left = 1;
        t.nodes[1].parent = 0;
        t.nodes[0].right = 2;
        t.nodes[2].parent = 0;
        // Node 3 above node 1 (right child of 1), at x 4 of width 3: contour over [4, 7) is
        // 5 (node 1 on [4, 6)) and 0 on [6, 7).
        t.nodes[1].right = 3;
        t.nodes[3].parent = 1;
        assert_eq!(t.preorder(), [0, 1, 3, 2]);
        let at = t.pack();
        assert_eq!(at, [(0, 0), (4, 0), (0, 3), (4, 5)]);
        // No two blocks overlap.
        for a in 0..4 {
            for b in a + 1..4 {
                let (na, nb) = (t.nodes[a], t.nodes[b]);
                let ov = at[a].0 < at[b].0 + nb.w
                    && at[b].0 < at[a].0 + na.w
                    && at[a].1 < at[b].1 + nb.h
                    && at[b].1 < at[a].1 + na.h;
                assert!(!ov, "{a} and {b} overlap");
            }
        }
        assert_eq!(
            t.slots(),
            [
                Slot::Left(1),
                Slot::Left(3),
                Slot::Right(3),
                Slot::Left(2),
                Slot::Right(2)
            ]
        );
    }

    /// Rotations keep every node in the tree once and the parent links consistent; a random
    /// tree and many mutations never lose a node, and packs never overlap.
    #[test]
    fn mutations_keep_a_tree_and_packs_never_overlap() {
        let blocks: Vec<(u32, i64, i64)> = (0..9)
            .map(|k| (k, 3 + i64::from(k % 4), 2 + i64::from(k % 3)))
            .collect();
        let mut rng = Rng::new(1, "t", craft_kernel::TaskKey(0));
        for _ in 0..200 {
            let mut t = Tree::random(&blocks, &mut rng);
            t.mutate(0.9, &mut rng);
            let mut seen = t.preorder();
            assert_eq!(seen.len(), 9);
            seen.sort_unstable();
            assert_eq!(seen, (0..9).collect::<Vec<u32>>());
            for (v, n) in t.nodes.iter().enumerate() {
                for c in [n.left, n.right] {
                    if c != NIL {
                        assert_eq!(t.nodes[c as usize].parent, u32::try_from(v).unwrap());
                    }
                }
            }
            let at = t.pack();
            for a in 0..9 {
                for b in a + 1..9 {
                    let (na, nb) = (t.nodes[a], t.nodes[b]);
                    let ov = at[a].0 < at[b].0 + nb.w
                        && at[b].0 < at[a].0 + na.w
                        && at[a].1 < at[b].1 + nb.h
                        && at[b].1 < at[a].1 + na.h;
                    assert!(!ov);
                }
            }
        }
    }

    /// Attaching a subtree at a slot keeps the positions of the nodes packed before it in
    /// pre-order and places the subtree root where the slot says.
    #[test]
    fn attach_hangs_the_subtree_at_the_slot() {
        let mut t = Tree {
            nodes: vec![leaf(0, 4, 3)],
            root: 0,
        };
        let sub = Tree {
            nodes: vec![leaf(7, 2, 2)],
            root: 0,
        };
        let mut a = t.clone();
        a.attach(Slot::Left(0), &sub);
        assert_eq!(a.pack(), [(0, 0), (4, 0)]);
        t.attach(Slot::Right(0), &sub);
        assert_eq!(t.pack(), [(0, 0), (0, 3)]);
        assert_eq!(t.nodes[1].item, 7);
    }
}
