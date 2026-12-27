//! How the tiles of the workspace lie: a tile, or parts side by side or above
//! each other, each of which is a tile or more parts.

#[derive(Clone, Debug, PartialEq)]
pub enum Tree {
    Tile(String),
    /// The number names it, so that the sizes the user drew stay with it.
    Split { across: bool, id: usize, parts: Vec<Tree> },
}

/// Where in a tile something is dropped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side {
    Left,
    Right,
    Above,
    Below,
    Middle,
}

impl Side {
    /// `x` and `y` go from 0 to 1 over the tile. The outer quarters are its sides.
    pub fn at(x: f32, y: f32) -> Side {
        let sides = [(x, Side::Left), (1. - x, Side::Right), (y, Side::Above), (1. - y, Side::Below)];
        let (far, side) = sides.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
        if far < 0.25 { side } else { Side::Middle }
    }
}

impl Tree {
    pub fn tile(name: &str) -> Tree {
        Tree::Tile(name.to_owned())
    }

    /// Left to right and top to bottom.
    pub fn names(&self) -> Vec<String> {
        match self {
            Tree::Tile(n) => vec![n.clone()],
            Tree::Split { parts, .. } => parts.iter().flat_map(Tree::names).collect(),
        }
    }

    /// How many tiles are side by side, at most.
    pub fn across(&self) -> usize {
        match self {
            Tree::Tile(_) => 1,
            Tree::Split { across: true, parts, .. } => parts.iter().map(Tree::across).sum(),
            Tree::Split { parts, .. } => parts.iter().map(Tree::across).max().unwrap_or(1),
        }
    }

    /// Only the tiles that `keep` wants, or nothing.
    pub fn only(&self, keep: &impl Fn(&str) -> bool) -> Option<Tree> {
        match self {
            Tree::Tile(n) => keep(n).then(|| self.clone()),
            Tree::Split { across, id, parts } => {
                let mut left: Vec<_> = parts.iter().filter_map(|p| p.only(keep)).collect();
                match left.len() {
                    0 => None,
                    1 => left.pop(),
                    _ => Some(Tree::Split { across: *across, id: *id, parts: left }),
                }
            }
        }
    }

    fn highest(&self) -> usize {
        match self {
            Tree::Tile(_) => 0,
            Tree::Split { id, parts, .. } => parts.iter().map(Tree::highest).max().unwrap_or(0).max(*id),
        }
    }

    /// Puts `new` beside the whole.
    pub fn beside(self, new: &str) -> Tree {
        match self {
            Tree::Split { across: true, id, mut parts } => {
                parts.push(Tree::tile(new));
                Tree::Split { across: true, id, parts }
            }
            one => Tree::Split { across: true, id: one.highest() + 1, parts: vec![one, Tree::tile(new)] },
        }
    }

    /// Puts `new` at a side of the tile `at`, or in its place. `new` is not in the tree yet.
    pub fn put(&mut self, new: &str, at: &str, side: Side) {
        let id = self.highest() + 1;
        self.insert(new, at, side, id);
    }

    fn insert(&mut self, new: &str, at: &str, side: Side, id: usize) {
        let is_it = |t: &Tree| matches!(t, Tree::Tile(n) if n == at);
        let (across, after) = (matches!(side, Side::Left | Side::Right), matches!(side, Side::Right | Side::Below));
        if is_it(self) {
            let old = std::mem::replace(self, Tree::tile(new));
            if side != Side::Middle {
                let one = Tree::tile(new);
                *self = Tree::Split { across, id, parts: if after { vec![old, one] } else { vec![one, old] } };
            }
        } else if let Tree::Split { across: now, parts, .. } = self {
            match parts.iter().position(is_it) {
                // Beside it in a row that is there already.
                Some(n) if side != Side::Middle && *now == across => parts.insert(n + usize::from(after), Tree::tile(new)),
                _ => parts.iter_mut().for_each(|p| p.insert(new, at, side, id)),
            }
        }
    }

    pub fn rename(&mut self, f: &impl Fn(&str) -> Option<String>) {
        match self {
            Tree::Tile(n) => {
                if let Some(new) = f(n) {
                    *n = new;
                }
            }
            Tree::Split { parts, .. } => parts.iter_mut().for_each(|p| p.rename(f)),
        }
    }

    pub fn swap(&mut self, a: &str, b: &str) {
        self.rename(&|n| if n == a { Some(b.into()) } else if n == b { Some(a.into()) } else { None });
    }
}

#[cfg(test)]
mod tests {
    use super::{Side, Tree};

    fn show(t: &Tree) -> String {
        match t {
            Tree::Tile(n) => n.clone(),
            Tree::Split { across, parts, .. } => format!("({})", parts.iter().map(show).collect::<Vec<_>>().join(if *across { "|" } else { "/" })),
        }
    }

    #[test]
    fn tiles_go_where_they_are_dropped() {
        let mut t = Tree::tile("a");
        t.put("b", "a", Side::Right);
        assert_eq!(show(&t), "(a|b)");
        t.put("c", "b", Side::Below);
        assert_eq!(show(&t), "(a|(b/c))");
        t.put("d", "a", Side::Left);
        t.put("e", "b", Side::Above);
        assert_eq!(show(&t), "(d|a|(e/b/c))");
        t.put("f", "b", Side::Left);
        assert_eq!(show(&t), "(d|a|(e/(f|b)/c))");
        assert_eq!((t.across(), t.names().join("")), (4, "daefbc".into()));
        t.put("x", "b", Side::Middle);
        t.swap("d", "x");
        assert_eq!(show(&t), "(x|a|(e/(f|d)/c))");
        assert_eq!(show(&t.only(&|n| "afc".contains(n)).unwrap()), "(a|(f/c))");
        assert_eq!(t.only(&|_| false), None);
        assert_eq!(show(&t.beside("n")), "(x|a|(e/(f|d)/c)|n)");
    }

    #[test]
    fn each_split_has_its_own_number() {
        let mut t = Tree::tile("a");
        t.put("b", "a", Side::Right);
        t.put("c", "b", Side::Below);
        let Tree::Split { id: 1, parts, .. } = &t else { panic!("{t:?}") };
        assert!(matches!(parts[1], Tree::Split { id: 2, .. }), "{t:?}");
    }

    #[test]
    fn the_nearest_side_counts() {
        for (x, y, side) in [(0.1, 0.5, Side::Left), (0.95, 0.9, Side::Right), (0.4, 0.05, Side::Above), (0.2, 0.9, Side::Below), (0.5, 0.5, Side::Middle), (0.3, 0.7, Side::Middle)] {
            assert_eq!(Side::at(x, y), side, "{x} {y}");
        }
    }
}
