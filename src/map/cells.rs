//! Map terrain, loaded from rAthena's `map_cache.dat`.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, bail, ensure};
use flate2::read::ZlibDecoder;
use rusthena_protocol::Pos;

#[derive(Debug, Clone)]
pub struct Cells {
    width: u16,
    height: u16,
    /// Raw terrain types, row by row.
    terrain: Box<[u8]>,
}

impl Cells {
    pub fn new(width: u16, height: u16, terrain: Vec<u8>) -> anyhow::Result<Self> {
        ensure!(
            terrain.len() == usize::from(width) * usize::from(height),
            "terrain does not fill a {width}x{height} map"
        );
        Ok(Self { width, height, terrain: terrain.into() })
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    fn terrain(&self, x: i32, y: i32) -> Option<u8> {
        let inside = (0..i32::from(self.width)).contains(&x) && (0..i32::from(self.height)).contains(&y);
        inside.then(|| self.terrain[y as usize * usize::from(self.width) + x as usize])
    }

    /// The raw terrain type; `None` outside.
    pub fn kind(&self, x: i32, y: i32) -> Option<u8> {
        self.terrain(x, y)
    }

    pub fn change(&mut self, p: Pos, kind: u8) {
        if self.terrain(p.x.into(), p.y.into()).is_some() {
            self.terrain[usize::from(p.y) * usize::from(self.width) + usize::from(p.x)] = kind;
        }
    }

    /// Outside the map counts as blocked.
    pub fn walkable(&self, x: i32, y: i32) -> bool {
        self.terrain(x, y).is_some_and(|t| t != 1 && t != 5)
    }

    pub fn walkable_at(&self, p: Pos) -> bool {
        self.walkable(p.x.into(), p.y.into())
    }

    /// The closest walkable cell, searching outwards in growing squares.
    pub fn nearest_walkable(&self, p: Pos) -> Option<Pos> {
        let (cx, cy) = (i32::from(p.x), i32::from(p.y));
        (0..=i32::from(self.width.max(self.height))).find_map(|r| {
            let ring = (-r..=r).flat_map(|d| [(d, -r), (d, r), (-r, d), (r, d)]);
            ring.map(|(dx, dy)| (cx + dx, cy + dy))
                .find(|(x, y)| self.walkable(*x, *y))
                .map(|(x, y)| Pos::new(x as u16, y as u16))
        })
    }
}

const FILE_HEADER: usize = 8;
const MAX_CELLS: usize = 512 * 512 * 4;

/// Later files replace maps from earlier ones.
pub fn load_caches(paths: &[impl AsRef<Path>]) -> anyhow::Result<HashMap<String, Cells>> {
    let mut maps = HashMap::new();
    for path in paths {
        let path = path.as_ref();
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        maps.extend(parse(&data).with_context(|| format!("map cache {}", path.display()))?);
    }
    Ok(maps)
}

fn parse(data: &[u8]) -> anyhow::Result<Vec<(String, Cells)>> {
    let count = data.get(4..6).context("header is cut short")?;
    let count = u16::from_le_bytes([count[0], count[1]]);
    let mut entries = Vec::with_capacity(count.into());
    let mut rest = data.get(FILE_HEADER..).context("header is cut short")?;
    for _ in 0..count {
        let (head, tail) = rest.split_first_chunk::<20>().context("entry is cut short")?;
        let name = String::from_utf8(head[..12].split(|b| *b == 0).next().unwrap_or_default().to_vec())?;
        let width = u16::from_le_bytes([head[12], head[13]]);
        let height = u16::from_le_bytes([head[14], head[15]]);
        let len = u32::from_le_bytes([head[16], head[17], head[18], head[19]]) as usize;
        let (packed, tail) = tail.split_at_checked(len).context("entry is cut short")?;
        entries.push((name, width, height, packed));
        rest = tail;
    }

    // Unpacking is the slow part of startup, so it uses every core.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = entries.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let jobs: Vec<_> = entries
            .chunks(chunk)
            .map(|part| scope.spawn(move || part.iter().map(unpack).collect::<anyhow::Result<Vec<_>>>()))
            .collect();
        let mut maps = Vec::with_capacity(entries.len());
        for job in jobs {
            match job.join() {
                Ok(part) => maps.extend(part?),
                Err(_) => bail!("map loader crashed"),
            }
        }
        Ok(maps)
    })
}

fn unpack((name, width, height, packed): &(String, u16, u16, &[u8])) -> anyhow::Result<(String, Cells)> {
    let size = usize::from(*width) * usize::from(*height);
    ensure!((1..=MAX_CELLS).contains(&size), "{name} has an invalid size");
    let mut terrain = Vec::with_capacity(size);
    ZlibDecoder::new(*packed)
        .take(size as u64 + 1)
        .read_to_end(&mut terrain)
        .with_context(|| format!("unpacking {name}"))?;
    let cells = Cells::new(*width, *height, terrain).with_context(|| name.clone())?;
    Ok((name.clone(), cells))
}
