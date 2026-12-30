//! Finds units near a cell without looking at the whole map.

use rusthena_protocol::Pos;

use crate::ids::IdMap;
use crate::map::distance;

const BLOCK: u16 = 8;

/// Units sorted into square blocks of cells, with what is needed so often that
/// looking up each unit would take too long.
pub struct Grid<T = ()>(IdMap<Vec<Entry<T>>, (u16, u16)>);

pub struct Entry<T> {
    pub id: u32,
    pub pos: Pos,
    pub with: T,
}

impl<T> Default for Grid<T> {
    fn default() -> Self {
        Self(IdMap::default())
    }
}

fn block_of(p: Pos) -> (u16, u16) {
    (p.x / BLOCK, p.y / BLOCK)
}

impl Grid {
    pub fn add(&mut self, id: u32, pos: Pos) {
        self.add_with(id, pos, ());
    }
}

impl<T> Grid<T> {
    pub fn add_with(&mut self, id: u32, pos: Pos, with: T) {
        self.0.entry(block_of(pos)).or_default().push(Entry { id, pos, with });
    }

    pub fn remove(&mut self, id: u32, pos: Pos) -> Option<T> {
        let block = self.0.get_mut(&block_of(pos))?;
        let at = block.iter().position(|e| e.id == id)?;
        Some(block.swap_remove(at).with)
    }

    /// Has to be told about every step.
    pub fn shift(&mut self, id: u32, from: Pos, to: Pos) {
        if block_of(from) != block_of(to) {
            if let Some(with) = self.remove(id, from) {
                self.add_with(id, to, with);
            }
        } else if let Some(entry) = self.0.get_mut(&block_of(to)).and_then(|b| b.iter_mut().find(|e| e.id == id)) {
            entry.pos = to;
        }
    }

    /// Everyone not farther away than this.
    pub fn near(&self, pos: Pos, reach: u16) -> impl Iterator<Item = &Entry<T>> {
        let low = block_of(Pos::new(pos.x.saturating_sub(reach), pos.y.saturating_sub(reach)));
        let high = block_of(Pos::new(pos.x.saturating_add(reach), pos.y.saturating_add(reach)));
        (low.0..=high.0)
            .flat_map(move |x| (low.1..=high.1).map(move |y| (x, y)))
            .filter_map(|block| self.0.get(&block))
            .flatten()
            .filter(move |e| distance(e.pos, pos) <= reach)
    }

    /// The ids of everyone not farther away than this.
    pub fn around(&self, pos: Pos, reach: u16) -> impl Iterator<Item = u32> {
        self.near(pos, reach).map(|e| e.id)
    }
}

#[cfg(test)]
mod tests {
    use super::Grid;
    use rusthena_protocol::Pos;

    #[test]
    fn finds_units_where_they_are_now() {
        let mut grid = Grid::default();
        let mut at = Pos::new(10, 10);
        grid.add(1, at);
        grid.add(2, Pos::new(200, 200));
        for x in 11..60 {
            let to = Pos::new(x, 10 + x % 3);
            grid.shift(1, at, to);
            at = to;
            assert_eq!(grid.around(Pos::new(x + 5, 10), 5).collect::<Vec<_>>(), [1]);
            assert_eq!(grid.around(Pos::new(x + 6, 10), 5).count(), 0);
        }
        assert!(grid.remove(1, at).is_some());
        assert_eq!(grid.around(at, 20).count(), 0);
    }
}
