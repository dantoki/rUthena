//! Walking paths.
//!
//! The client computes its own path and only tells us the destination, so this
//! must pick the same cells the client does. It therefore follows rAthena's A*
//! exactly, including how ties are ordered in its heap and the size limit of
//! its node table. `tests/paths.rs` checks it against paths from rAthena.

use rusthena_protocol::Pos;

use crate::cells::Cells;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum Dir {
    #[default]
    North = 0,
    NorthWest = 1,
    West = 2,
    SouthWest = 3,
    South = 4,
    SouthEast = 5,
    East = 6,
    NorthEast = 7,
}

impl Dir {
    /// The direction with this number; they go round, so 8 is 0 again.
    pub fn numbered(number: u8) -> Self {
        const ALL: [Dir; 8] = [
            Dir::North,
            Dir::NorthWest,
            Dir::West,
            Dir::SouthWest,
            Dir::South,
            Dir::SouthEast,
            Dir::East,
            Dir::NorthEast,
        ];
        ALL[usize::from(number % 8)]
    }

    pub fn offset(self) -> (i32, i32) {
        match self {
            Dir::North => (0, 1),
            Dir::NorthWest => (-1, 1),
            Dir::West => (-1, 0),
            Dir::SouthWest => (-1, -1),
            Dir::South => (0, -1),
            Dir::SouthEast => (1, -1),
            Dir::East => (1, 0),
            Dir::NorthEast => (1, 1),
        }
    }

    pub fn is_diagonal(self) -> bool {
        self as u8 % 2 == 1
    }

    pub fn step(self, p: Pos) -> Pos {
        let (dx, dy) = self.offset();
        Pos::new((i32::from(p.x) + dx) as u16, (i32::from(p.y) + dy) as u16)
    }

    /// The rough direction of a distant cell; `None` for the same cell.
    pub fn towards(from: Pos, to: Pos) -> Option<Self> {
        let sign = |a: u16, b: u16| (i32::from(b) - i32::from(a)).signum();
        let offset = (sign(from.x, to.x), sign(from.y, to.y));
        let all = [Dir::North, Dir::NorthWest, Dir::West, Dir::SouthWest, Dir::South, Dir::SouthEast, Dir::East];
        all.into_iter().chain([Dir::NorthEast]).find(|d| d.offset() == offset)
    }

    fn between(from: Pos, to: Pos) -> Self {
        let dx = i32::from(to.x) - i32::from(from.x);
        let dy = i32::from(to.y) - i32::from(from.y);
        [Dir::North, Dir::NorthWest, Dir::West, Dir::SouthWest, Dir::South, Dir::SouthEast, Dir::East]
            .into_iter()
            .find(|d| d.offset() == (dx, dy))
            .unwrap_or(Dir::NorthEast)
    }
}

/// Longest walk a player may request.
pub const MAX_WALK: usize = 17;
/// Longest walk around an obstacle.
const MAX_DETOUR: usize = 14;

const TABLE_SIDE: usize = 32;
const TABLE: usize = TABLE_SIDE * TABLE_SIDE;
const STRAIGHT: i32 = 10;
const DIAGONAL: i32 = 14;

#[derive(Clone, Copy, Default)]
struct Node {
    /// Zero marks an unused entry; otherwise the search that wrote it.
    search: u32,
    pos: Pos,
    parent: u16,
    cost: i32,
    total: i32,
    open: bool,
}

/// Reusable scratch memory, one per map worker.
pub struct PathFinder {
    nodes: Box<[Node; TABLE]>,
    heap: Vec<u16>,
    search: u32,
}

impl Default for PathFinder {
    fn default() -> Self {
        Self { nodes: Box::new([Node::default(); TABLE]), heap: Vec::with_capacity(TABLE), search: 0 }
    }
}

fn slot(p: Pos) -> usize {
    (usize::from(p.x) + usize::from(p.y) * TABLE_SIDE) & (TABLE - 1)
}

fn estimate(a: Pos, b: Pos) -> i32 {
    STRAIGHT * (i32::from(a.x.abs_diff(b.x)) + i32::from(a.y.abs_diff(b.y)))
}

impl PathFinder {
    /// The path a player would walk, or `None` if the client may not walk there.
    pub fn walk(&mut self, cells: &Cells, from: Pos, to: Pos) -> Option<Vec<Dir>> {
        // Cheap test first: hostile clients can ask for far-away cells.
        if usize::from(from.x.abs_diff(to.x).max(from.y.abs_diff(to.y))) > MAX_WALK {
            return None;
        }
        self.redirect(cells, from, to).filter(|path| path.len() <= MAX_WALK)
    }

    /// The path to a destination that `walk` allowed one cell ago. The step
    /// since then may have led away from it, so `MAX_WALK` does not apply.
    pub fn redirect(&mut self, cells: &Cells, from: Pos, to: Pos) -> Option<Vec<Dir>> {
        let path = self.search(cells, from, to)?;
        (path.len() <= MAX_DETOUR || line_is_clear(cells, from, to)).then_some(path)
    }

    pub fn search(&mut self, cells: &Cells, from: Pos, to: Pos) -> Option<Vec<Dir>> {
        let inside = from.x < cells.width() && from.y < cells.height();
        if !inside || !cells.walkable_at(to) {
            return None;
        }

        self.search = self.search.checked_add(1).unwrap_or_else(|| {
            self.nodes.fill(Node::default());
            1
        });
        self.heap.clear();
        let start = slot(from);
        self.nodes[start] = Node {
            search: self.search,
            pos: from,
            parent: start as u16,
            cost: 0,
            total: estimate(from, to),
            open: true,
        };
        self.push(start as u16);

        let goal = loop {
            let index = self.pop()?;
            let node = &mut self.nodes[usize::from(index)];
            node.open = false;
            let (at, cost) = (node.pos, node.cost);
            if at == to {
                break index;
            }

            let (x, y) = (i32::from(at.x), i32::from(at.y));
            let free = |d: Dir| cells.walkable(x + d.offset().0, y + d.offset().1);
            let (n, s) = (free(Dir::North), free(Dir::South));
            let (e, w) = (free(Dir::East), free(Dir::West));
            // Diagonals may not cut corners. The order decides ties.
            let steps = [
                (Dir::SouthEast, s && e && free(Dir::SouthEast)),
                (Dir::East, e),
                (Dir::NorthEast, n && e && free(Dir::NorthEast)),
                (Dir::North, n),
                (Dir::NorthWest, n && w && free(Dir::NorthWest)),
                (Dir::West, w),
                (Dir::SouthWest, s && w && free(Dir::SouthWest)),
                (Dir::South, s),
            ];
            let mut table_full = false;
            for (dir, ok) in steps {
                if ok {
                    let step = if dir.is_diagonal() { DIAGONAL } else { STRAIGHT };
                    table_full |= !self.visit(dir.step(at), cost + step, index, to);
                }
            }
            if table_full {
                return None;
            }
        };

        let mut path = Vec::with_capacity(MAX_WALK);
        let mut index = usize::from(goal);
        while usize::from(self.nodes[index].parent) != index {
            let parent = usize::from(self.nodes[index].parent);
            path.push(Dir::between(self.nodes[parent].pos, self.nodes[index].pos));
            index = parent;
        }
        path.reverse();
        (path.len() <= TABLE_SIDE).then_some(path)
    }

    /// Returns false when the table entry already belongs to another cell.
    fn visit(&mut self, pos: Pos, cost: i32, parent: u16, to: Pos) -> bool {
        let index = slot(pos);
        let node = &mut self.nodes[index];
        let total = cost + estimate(pos, to);
        if node.search != self.search {
            *node = Node { search: self.search, pos, parent, cost, total, open: true };
            self.push(index as u16);
        } else if node.pos != pos {
            return false;
        } else if cost < node.cost {
            let was_open = node.open;
            *node = Node { cost, parent, total, open: true, ..*node };
            if was_open {
                let at = self.heap.iter().position(|i| usize::from(*i) == index);
                self.update(at.expect("open nodes are in the heap"));
            } else {
                self.push(index as u16);
            }
        }
        true
    }

    // Binary heap. std's BinaryHeap orders ties differently than rAthena's.

    fn total(&self, at: usize) -> i32 {
        self.nodes[usize::from(self.heap[at])].total
    }

    fn push(&mut self, index: u16) {
        self.heap.push(index);
        self.rise(0, self.heap.len() - 1);
    }

    fn pop(&mut self) -> Option<u16> {
        let last = self.heap.pop()?;
        let Some(top) = self.heap.first_mut() else {
            return Some(last);
        };
        let top = std::mem::replace(top, last);
        self.sink(0);
        Some(top)
    }

    fn update(&mut self, at: usize) {
        self.rise(0, at);
        self.sink(at);
    }

    fn rise(&mut self, stop: usize, mut at: usize) {
        while at > stop {
            let parent = (at - 1) / 2;
            if self.total(parent) <= self.total(at) {
                break;
            }
            self.heap.swap(parent, at);
            at = parent;
        }
    }

    /// Moves an entry all the way down, then back up to its place.
    fn sink(&mut self, start: usize) {
        let mut at = start;
        loop {
            let left = at * 2 + 1;
            if left >= self.heap.len() {
                break;
            }
            let right = left + 1;
            let take_left = right >= self.heap.len() || self.total(left) < self.total(right);
            let child = if take_left { left } else { right };
            self.heap.swap(at, child);
            at = child;
        }
        self.rise(start, at);
    }
}

/// Whether the straight line between two cells crosses only walkable ground.
/// The end cells themselves are not checked.
pub fn line_is_clear(cells: &Cells, from: Pos, to: Pos) -> bool {
    let (mut a, mut b) = ((i32::from(from.x), i32::from(from.y)), (i32::from(to.x), i32::from(to.y)));
    if b.0 < a.0 {
        std::mem::swap(&mut a, &mut b);
    }
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let longest = dx.max(dy.abs());
    let (mut x, mut y) = a;
    let (mut wx, mut wy) = (0, 0);
    while (x, y) != b {
        wx += dx;
        wy += dy;
        if wx >= longest {
            wx -= longest;
            x += 1;
        }
        if wy >= longest {
            wy -= longest;
            y += 1;
        } else if wy < 0 {
            wy += longest;
            y -= 1;
        }
        if (x, y) != b && !cells.walkable(x, y) {
            return false;
        }
    }
    true
}
