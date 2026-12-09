//! Which terrain tiles the tiny map leaves out: a tile is never drawn in a
//! cell one of a block's units occupies, authored or generated
//! (`hidden_tiles`, the game's own rule read off the block infos and fillers;
//! `stands_in_for_tile` is the older name rule that stands in when a mapping
//! carries no auto terrain), and `tmmaps shared-cells`, the census of cells a
//! block and a tile share.

use super::mapping::read_mapping;
use crate::map::{BlockRec, MapFile};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// World y the tiny transform keeps fixed by default, per collection: the
/// BlueBay sea surface (7: the land plane, block top y 10, halves to 8.5
/// above it — the verified Summer 01 mapping, spawn 16 -> 11.5); the Stadium
/// grass (10: the full-size floor the genealogy regenerates stays the floor).
/// A block that stands in for the terrain tile of its cell: the game draws
/// only the replacement. Two families: a block named after the zone it
/// replaces (`PlatformGrassOnLandHillSlopeBase`, `RoadTechStraightOnBeach` —
/// `On<zone>` with or without the zone's trailing digit, OnLandHill covers
/// LandHill1/2) and a GROUND-variant block (flags bit 12) whose family covers
/// its whole cell with a deck: platforms, roads, stands, deco platforms
/// (Summer 04's PlatformDirtCheckpoint shared its cell with a Grass tile whose
/// grass-blade shader poked tufts up through the dirt deck). Pillars,
/// DecoTerrainHD detail meshes and wall pillars do not cover the cell and keep
/// their tile.
pub fn stands_in_for_tile(name: &str, flags: u32, zones: &BTreeSet<String>) -> bool {
    if zones.contains(name) {
        return false;
    }
    let replaces = |zone: &str| {
        let stem = zone.trim_end_matches(|c: char| c.is_ascii_digit());
        name.contains(&format!("On{zone}")) || (!stem.is_empty() && name.contains(&format!("On{stem}")))
    };
    let covers_cell = flags & (1 << 12) != 0 && ["Platform", "Road", "OpenTechRoad", "DecoPlatform", "Stand"].iter().any(|p| name.starts_with(p));
    zones.iter().any(|z| replaces(z)) || covers_cell
}

/// The cells whose terrain tile is hidden by a stand-in block (see
/// `stands_in_for_tile`), keyed by the raw file cell: every unit cell of the
/// block's variant (`units`, in the block's frame, turned by its direction
/// the way `block_origin` turns footprints — dir 1 = yaw −π/2 maps local +x
/// onto world +z and local +z onto world −x), or the origin cell alone when
/// the mapping carries no units. The game replaces the terrain under EVERY
/// unit of a ground deck; hiding only the origin cell's tile left a Curve5's
/// twelve other Grass tiles at deck height — the wheels read Grass on the
/// road and the car was capped at grass speed (Summer 01, 2026-09-07).
pub fn replaced_cells(source: &MapFile, zones: &BTreeSet<String>, units_of: &dyn Fn(&BlockRec) -> Vec<[i32; 3]>) -> BTreeSet<[u8; 3]> {
    let mut out = BTreeSet::new();
    for b in source.blocks.iter().filter(|b| stands_in_for_tile(&b.name, b.flags, zones)) {
        out.insert(b.file_cell);
        if b.free_pos.is_some() {
            continue; // a free block has no cell footprint to turn
        }
        let units = units_of(b);
        if units.len() <= 1 {
            continue;
        }
        let fp = footprint_of(&units);
        for u in &units {
            if let Some(c) = turned_cell(b, fp, *u) {
                out.insert(c);
            }
        }
    }
    out
}

/// The footprint (sx, sz) a variant's unit cells span — the pivot the game
/// turns the block about.
fn footprint_of(units: &[[i32; 3]]) -> (i32, i32) {
    units.iter().fold((1i32, 1i32), |(sx, sz), u| (sx.max(u[0] + 1), sz.max(u[2] + 1)))
}

/// The raw file cell an offset in a block's own frame lands on, turned by the
/// block's direction about its footprint (the way `block_origin` turns it);
/// `None` off the 256³ grid.
fn turned_cell(b: &BlockRec, (sx, sz): (i32, i32), u: [i32; 3]) -> Option<[u8; 3]> {
    let [cx, cy, cz] = b.file_cell.map(|c| c as i32);
    let (x, z) = match b.dir & 3 {
        0 => (cx + u[0], cz + u[2]),
        1 => (cx + sz - 1 - u[2], cz + u[0]),
        2 => (cx + sx - 1 - u[0], cz + sz - 1 - u[2]),
        _ => (cx + u[2], cz + sx - 1 - u[0]),
    };
    let y = cy + u[1];
    ((0..=255).contains(&x) && (0..=255).contains(&y) && (0..=255).contains(&z)).then(|| [x as u8, y as u8, z as u8])
}

/// A zone or tile name without its trailing digit(s): `LandHill2` -> `LandHill`
/// (a block info's auto terrain names the zone, the file's tile record the
/// zone's block — `PlatformGrassOnLandHillSlopeBase` brings `LandHill`, the
/// cell holds `LandHill1`); `Land` stays `Land`, a transition
/// `Grass0_Grass1_Grass2` stays distinct from the flat `Grass`.
fn zone_stem(name: &str) -> &str {
    name.trim_end_matches(|c: char| c.is_ascii_digit())
}

/// Which terrain tiles — authored or GENERATED — the tiny map leaves out
/// because a block stands in their cell.
///
/// The game's rule, read off Summer 04's file and block infos (2026-09-08):
/// a terrain tile is never drawn in a cell one of a block's UNITS occupies.
/// The editor still records the tile — every ground variant declares an
/// AUTO TERRAIN (`[0,0,0] Grass` on a RoadTechStart, a PlatformTechBase, a
/// StructurePillar on the flat; a Curve5 lists its 14 units) and places it,
/// so Summer 04's 633 flat Grass tiles are BAKED and 38 of them sit under
/// the start road, the finish plaza's platforms and its gates — but what the
/// game draws there is the block: its variant's prefab, made for the terrain
/// it stands on (`StructurePillarOnLake`, `…OnLakeShoreDeadend`,
/// `PlatformTechBaseOnGrassCliff2`, a DecoLakeCurve that IS the shore over
/// its 2×2 footprint), plus its `…FCBGround` fillers, full-footprint planes
/// at exactly the tile's height (`TrackToDeco…FCBGround` the apron round a
/// road, `StructurePillarFCBGround` the plate under a pillar,
/// `PlatformToDecoDiag1FCBGround` the half beside a diagonal deck). Drawn
/// together with the tile they would z-fight in Nadeo's own maps.
///
/// The tiny map drew both: a half-size Grass tile and a half-size deck at
/// the same height — vjeux, playing 04: "the road and grass are mixed
/// together and flash like crazy". Before this the tile was hidden only
/// under a short list of deck families (`stands_in_for_tile`), and only when
/// authored.
///
/// A block that maps to no geometry (`-`: an empty pillar variant, a wall
/// pillar whose faces are generated fillers) hides nothing — with no block
/// drawn there, the tile is the only ground the cell has. A free block sits
/// in no cell. The variant's declared auto terrain (the mapping's 7th
/// column) is kept as a cross-check: a tile hidden under a block that did
/// not declare its zone is counted (`undeclared`) — the place to look if a
/// hole ever shows.
pub struct HiddenTiles {
    /// the cells a block with geometry occupies, with the block's index
    occupied: BTreeMap<[u8; 3], usize>,
    /// the cells only GHOST-mode blocks (record flag bit 28) occupy — they hide an
    /// authored tile like any unit (`TINY_GHOST_TILES=keep` turns that off) but
    /// never a Sea record: the game draws the sea pond under Summer 11's ghost
    /// StructureBase foot at (38, 5, 26)
    ghost_only: BTreeSet<[u8; 3]>,
    ghost_hides_tiles: bool,
    /// (cell, zone stem) some block declares as its own auto terrain
    declared: BTreeSet<([u8; 3], String)>,
    /// the file cells of blocks with geometry (a rotated footprint's min corner may
    /// not be a unit — see `kept_at_file_cell`)
    file_cells: BTreeSet<[u8; 3]>,
    /// blocks whose footprint hides tiles / blocks that declare auto terrain
    pub blocks: usize,
    pub declaring: usize,
}

impl HiddenTiles {
    /// THE RULE (2026-10-02, read off the game's own lightmaps — `lmtool tile-oracle`
    /// over the 25 Fall 2026 sources, 93 440 tile records): a tile is hidden iff a
    /// turned UNIT of a GROUND-variant block (record flag bit 12) covers its cell.
    /// Geometry does not matter (the Grass under a DecoWallBasePillar whose faces
    /// are generated fillers: 3 946 hidden, 0 drawn); GHOST mode matters only for
    /// AIR variants: an air block placed in ghost mode hides nothing (426 drawn, 0
    /// hidden — Fall 06's DirtCliff4 at (45,19,29) under a ghost DecoWallDiag1 was
    /// vjeux's "missing block on the floor next to the reactor"), a ground block in
    /// ghost mode hides like any other (177 hidden, 17 drawn — the game's lightmap
    /// is the exact answer where the rule is not: `--tiles-oracle`).
    ///
    /// History: 2026-09-08 "any unit with geometry" (the Summer 04 z-fights),
    /// 2026-09-11 minus the raw file cell (Summer 01's hole in the mountain: a
    /// rotated curve's empty corner), 2026-09-12 ghost units hide unless Sea (the
    /// pond under Summer 11's ghost pillar foot). Summer 12's Dirt at the TOP cell
    /// of a RoadDirtSlope2BaseCurve2 (unit (0,2,1)) and Summer 21's Land under the
    /// RoadIce start stay hidden: both blocks are ground variants.
    pub fn hides(&self, tile: &BlockRec) -> bool {
        if self.occupied.contains_key(&tile.file_cell) {
            return true;
        }
        // `TINY_GHOST_TILES=hide`: the pre-2026-10-02 behaviour (an air block in ghost
        // mode hides the tile too, Sea excepted) — the A/B knob, not the default
        self.ghost_only.contains(&tile.file_cell) && tile.name != "Sea" && self.ghost_hides_tiles
    }
    /// A tile kept in a cell that is some block's FILE cell without being one of its
    /// units (the min corner of a rotated footprint the block does not cover): the
    /// class the 2026-09-08 rule hid wrongly (Summer 01's hole). Listed for the log.
    pub fn kept_at_file_cell(&self, tile: &BlockRec) -> bool {
        !self.hides(tile) && self.file_cells.contains(&tile.file_cell)
    }
    /// Index of the block occupying the tile's cell.
    pub fn occupant(&self, tile: &BlockRec) -> Option<usize> {
        self.occupied.get(&tile.file_cell).copied()
    }
}

/// `info_of` gives a block's mapping data: its model (`-` = no geometry), its
/// variant's unit cells and, when the mapping carries the column, its auto
/// terrain (offsets, zone) + place type.
pub fn hidden_tiles(source: &MapFile, zones: &BTreeSet<String>, info_of: &dyn Fn(&BlockRec) -> Option<(String, Vec<[i32; 3]>, Option<(Vec<([i32; 3], String)>, i32)>)>) -> HiddenTiles {
    // `TINY_GHOST_TILES=hide`: the pre-2026-10-02 behaviour — an AIR block placed in
    // ghost mode hides the tiles under its units too (Sea excepted). Off by default:
    // the game's lightmaps chart (draw) every such tile (426 of 426 in Fall 2026).
    let ghost_hides_tiles = std::env::var("TINY_GHOST_TILES").map(|v| v == "hide").unwrap_or(false);
    // `TINY_TILES_GEOMLESS=keep`: the pre-2026-10-02 exemption — a ground block whose
    // picked variant maps to no geometry (`-`) hides nothing. Off by default: the game
    // hides the tile under a geometry-less ground block too (3 946 of 3 946 — the
    // Grass under a DecoWallBasePillar whose faces are generated fillers).
    let geomless_keeps = std::env::var("TINY_TILES_GEOMLESS").map(|v| v == "keep").unwrap_or(false);
    let mut out = HiddenTiles { occupied: BTreeMap::new(), ghost_only: BTreeSet::new(), ghost_hides_tiles, declared: BTreeSet::new(), file_cells: BTreeSet::new(), blocks: 0, declaring: 0 };
    for b in source.blocks.iter().filter(|b| !zones.contains(&b.name) && b.free_pos.is_none()) {
        let Some((model, units, auto)) = info_of(b) else { continue };
        if let Some((list, _place)) = &auto {
            out.declaring += 1;
            let fp = footprint_of(&units);
            for (off, zone) in list {
                if let Some(c) = turned_cell(b, fp, *off) {
                    out.declared.insert((c, zone_stem(zone).to_string()));
                }
            }
        }
        let ground = b.flags & (1 << 12) != 0;
        let ghost = b.flags & crate::fillers::FLAG_GHOST != 0;
        if model == "-" && geomless_keeps {
            continue;
        }
        // The game replaces the terrain under the units of a GROUND variant — ghost or
        // not, geometry or not. An AIR variant leaves it (only ghost mode puts an air
        // block in a tile's cell; `ghost_only` keeps those cells for the A/B knob).
        if !ground && !ghost {
            continue;
        }
        out.blocks += 1;
        out.file_cells.insert(b.file_cell);
        // The block's UNITS occupy cells — NOT the raw file cell: for a rotated multi-cell
        // block the file cell is the footprint's min corner, which for a RoadTechCurve4
        // turned 90° is one of the curve's EMPTY corners (local (0,3)/(3,0), not a unit):
        // inserting it hid the LandHill3 tile of Summer 01 at (30, 6, 32) — vjeux's "hole
        // in the mountain" (2026-09-11). The game draws the tile in a cell no unit covers.
        let fp = footprint_of(&units);
        for u in &units {
            if let Some(c) = turned_cell(b, fp, *u) {
                if ground {
                    out.occupied.entry(c).or_insert(b.index);
                } else {
                    out.ghost_only.insert(c);
                }
            }
        }
    }
    out
}

/// The game's own verdict per tile record, read off the source's editor lightmap by
/// `lmtool tile-oracle SRC --out FILE` (a tile the game draws has a chart; one it hides
/// has none): `U<idx>` / `B<idx>` → hidden. Exact where the rule is a model
/// (`HiddenTiles::hides`); `tmmaps tiny --tiles-oracle FILE` takes it first and falls
/// back to the rule for records the file does not name.
pub struct TileOracle {
    authored: BTreeMap<usize, bool>,
    baked: BTreeMap<usize, bool>,
    pub path: String,
}

impl TileOracle {
    pub fn read(path: &Path) -> Result<TileOracle, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut o = TileOracle { authored: BTreeMap::new(), baked: BTreeMap::new(), path: path.display().to_string() };
        for line in text.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 5 || (f[0] != "U" && f[0] != "B") {
                continue;
            }
            let Ok(idx) = f[1].trim().parse::<usize>() else { continue };
            let hidden = match f[4].trim() {
                "hidden" => true,
                "drawn" => false,
                other => return Err(format!("{}: verdict {other:?} on {line:?} (hidden|drawn)", path.display())),
            };
            if f[0] == "U" {
                o.authored.insert(idx, hidden);
            } else {
                o.baked.insert(idx, hidden);
            }
        }
        if o.authored.is_empty() && o.baked.is_empty() {
            return Err(format!("{}: no U/B tile rows", path.display()));
        }
        Ok(o)
    }
    /// The game's verdict for an authored tile record, when the file names it.
    pub fn authored(&self, idx: usize) -> Option<bool> {
        self.authored.get(&idx).copied()
    }
    /// The game's verdict for a baked (generated) tile record, when the file names it.
    pub fn baked(&self, idx: usize) -> Option<bool> {
        self.baked.get(&idx).copied()
    }
    pub fn len(&self) -> usize {
        self.authored.len() + self.baked.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Every cell → the authored non-tile, non-free blocks whose turned UNITS cover
/// it (ghost-mode and geometry-less blocks included — the census behind the
/// 2026-10-02 rule: `lmtool tile-oracle` classes the game's verdict per tile by
/// the covering blocks' record flags). A block the mapping does not know counts
/// as its file cell alone.
pub fn covering_blocks(source: &MapFile, zones: &BTreeSet<String>, units_of: &dyn Fn(&BlockRec) -> Vec<[i32; 3]>) -> BTreeMap<[u8; 3], Vec<usize>> {
    let mut out: BTreeMap<[u8; 3], Vec<usize>> = BTreeMap::new();
    for b in source.blocks.iter().filter(|b| !zones.contains(&b.name) && b.free_pos.is_none()) {
        let units = units_of(b);
        if units.is_empty() {
            out.entry(b.file_cell).or_default().push(b.index);
            continue;
        }
        let fp = footprint_of(&units);
        for u in &units {
            if let Some(c) = turned_cell(b, fp, *u) {
                out.entry(c).or_default().push(b.index);
            }
        }
    }
    out
}

/// The map's PONDS: the cells of `Sea` records (baked or authored) that are not
/// part of the open sea — not connected, cell edge to cell edge through other Sea
/// cells of the same row, to the outer ring of the sea's own extent. The game
/// draws every Sea cell from the `Zone\Sea\Base.Prefab`: a Water quad at +7 over a
/// Sand `SeaFloor` at +4, so the original's water is 3 m deep everywhere. The tiny
/// map keeps the open sea as the collection's regenerated decoration (BlueBay's
/// genealogy is cleared: plain sea under the island) and never placed a floor —
/// fine on the open water, but a one-cell pond enclosed by Beach tiles became
/// bottomless: its water showed the sky/fog where the original shows 1.5 m of
/// water over sand (Summer 11 (38, 5, 26), under the ghost pillar foot). These are
/// the cells `tmmaps tiny` gives a half-size Sea item (the floor; the Water visual
/// is dropped as on every shore tile).
pub fn pond_cells(source: &MapFile) -> BTreeSet<[u8; 3]> {
    let sea: BTreeSet<[u8; 3]> = source.blocks.iter().chain(source.baked.iter()).filter(|b| b.name == "Sea" && b.free_pos.is_none()).map(|b| b.file_cell).collect();
    if sea.is_empty() {
        return BTreeSet::new();
    }
    let (mut lo, mut hi) = ([u8::MAX; 3], [u8::MIN; 3]);
    for c in &sea {
        for k in 0..3 {
            lo[k] = lo[k].min(c[k]);
            hi[k] = hi[k].max(c[k]);
        }
    }
    let mut open: BTreeSet<[u8; 3]> = BTreeSet::new();
    let mut queue: Vec<[u8; 3]> = sea.iter().filter(|c| c[0] == lo[0] || c[0] == hi[0] || c[2] == lo[2] || c[2] == hi[2]).copied().collect();
    open.extend(queue.iter().copied());
    while let Some([x, y, z]) = queue.pop() {
        for (dx, dz) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
            let (nx, nz) = (x as i32 + dx, z as i32 + dz);
            if !(0..=255).contains(&nx) || !(0..=255).contains(&nz) {
                continue;
            }
            let n = [nx as u8, y, nz as u8];
            if sea.contains(&n) && open.insert(n) {
                queue.push(n);
            }
        }
    }
    sea.difference(&open).copied().collect()
}

/// `tmmaps ponds MAP [--trace LAP.csv --anchor sx,sy,sz:tx,ty,tz [--scale 0.5]]`: the
/// enclosed sea cells (`pond_cells`) with what else stands in each — the census
/// behind the pond floors of 2026-09-12. With `--trace` (a `tmtraj export --csv`
/// of a tiny-map lap) every pond cell the car passes over is listed with the
/// sample time and the car's height over the new floor, for the lap project: a
/// lap that used to fall through a bottomless pond now lands on sand.
pub fn ponds_cmd(args: &[String]) {
    let source = MapFile::load(Path::new(&args[2]));
    let ponds = pond_cells(&source);
    let sea_total = source.blocks.iter().chain(source.baked.iter()).filter(|b| b.name == "Sea").count();
    println!("cell\tother blocks in the cell (flags)");
    for c in &ponds {
        let others: Vec<String> = source
            .blocks
            .iter()
            .chain(source.baked.iter())
            .filter(|b| b.file_cell == *c && b.name != "Sea" && b.free_pos.is_none())
            .map(|b| format!("{} ({:08X}{})", b.name, b.flags, if b.flags & crate::fillers::FLAG_GHOST != 0 { " ghost" } else { "" }))
            .collect();
        println!("{},{},{}\t{}", c[0], c[1], c[2], if others.is_empty() { "-".to_string() } else { others.join(", ") });
    }
    eprintln!("{} pond cells of {} Sea cells", ponds.len(), sea_total);
    let unc = uncovered_sea_cells(&source, crate::cli::flag(args, "--scale").and_then(|s| s.parse().ok()).unwrap_or(0.5));
    let zones = source.genealogy_zones();
    let floor = genealogy_water_cells(&source);
    eprintln!(
        "genealogy: {} records, {} water-zone cells (floor regenerated there){}",
        zones.len(),
        floor.len(),
        if zones.is_empty() { " — CLEARED: nothing regenerated under the island" } else { "" }
    );
    eprintln!("{} uncovered cells of {} Sea cells (tiny water over a full-size cell that is neither Sea nor a water-zone genealogy cell — bottomless without a floor item)", unc.len(), sea_total);
    if args.iter().any(|a| a == "--list-uncovered") {
        for c in &unc {
            println!("uncovered\t{},{},{}", c[0], c[1], c[2]);
        }
    }
    print_trace(args, &ponds, "pond");
}

/// The lap samples of a `tmtraj export --csv` trace (a TINY-map lap) over the
/// given file cells: cell -> (first sample ms, lowest car y, highest car y,
/// samples). `anchor` is `sx,sy,sz:tx,ty,tz` (ANCHORS.tsv), the tiny transform
/// the map was built with; a sample is mapped back to the source world and its
/// game cell (file cell = game cell + (1, 0, 1)).
pub fn trace_over_cells(trace: &str, anchor: &str, scale: f32, cells: &BTreeSet<[u8; 3]>) -> (usize, BTreeMap<[u8; 3], (u32, f32, f32, usize)>) {
    let v3 = |s: &str| -> [f32; 3] {
        let f: Vec<f32> = s.split(',').map(|x| x.trim().parse().unwrap_or_else(|_| panic!("bad number in {s}"))).collect();
        assert_eq!(f.len(), 3, "{s}: three numbers");
        [f[0], f[1], f[2]]
    };
    let (src, dst) = anchor.split_once(':').unwrap_or_else(|| panic!("--anchor sx,sy,sz:tx,ty,tz"));
    let (src, dst) = (v3(src), v3(dst));
    let text = std::fs::read_to_string(trace).unwrap_or_else(|e| panic!("{trace}: {e}"));
    let mut hits: BTreeMap<[u8; 3], (u32, f32, f32, usize)> = BTreeMap::new();
    let mut samples = 0usize;
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split(',').collect();
        if f.len() < 4 {
            continue;
        }
        let (Ok(t), Ok(x), Ok(y), Ok(z)) = (f[0].parse::<u32>(), f[1].parse::<f32>(), f[2].parse::<f32>(), f[3].parse::<f32>()) else { continue };
        samples += 1;
        let sx = src[0] + (x - dst[0]) / scale;
        let sz = src[2] + (z - dst[2]) / scale;
        let (cx, cz) = ((sx / 32.0).floor() as i32 + 1, (sz / 32.0).floor() as i32 + 1);
        for c in cells {
            if c[0] as i32 == cx && c[2] as i32 == cz {
                let e = hits.entry(*c).or_insert((t, y, y, 0));
                e.1 = e.1.min(y);
                e.2 = e.2.max(y);
                e.3 += 1;
            }
        }
    }
    (samples, hits)
}

/// `--trace LAP.csv --anchor …` on a census command: print the cells of `cells`
/// the lap crosses, with the car's height range there.
fn print_trace(args: &[String], cells: &BTreeSet<[u8; 3]>, what: &str) {
    let Some(trace) = crate::cli::flag(args, "--trace") else { return };
    let anchor = crate::cli::flag(args, "--anchor").unwrap_or_else(|| panic!("--trace needs --anchor sx,sy,sz:tx,ty,tz (ANCHORS.tsv)"));
    let scale: f32 = crate::cli::flag(args, "--scale").and_then(|s| s.parse().ok()).unwrap_or(0.5);
    let (samples, hits) = trace_over_cells(trace, anchor, scale, cells);
    if hits.is_empty() {
        eprintln!("trace {trace}: {samples} samples, none over a {what} cell");
    } else {
        println!("\n{what} cells the lap crosses (cell, first sample ms, lowest car y, highest car y, samples):");
        for (c, (t, lo, hi, n)) in &hits {
            println!("{},{},{}\t{}\t{:.2}\t{:.2}\t{}", c[0], c[1], c[2], t, lo, hi, n);
        }
    }
}

/// `tmmaps shared-cells MAP [--all]`: every cell where a terrain tile shares
/// its cell with another authored block, and whether the tile survives the
/// tiny transform. The tiles that survive beside a block are the coplanar
/// pairs the terrain drop was invented for (2026-09-06: Land plane and road
/// deck both at +2 z-fought as two items); once every deck hides its tile the
/// remaining pairs decide whether the drop is still needed at all. Without
/// `--all` only the surviving pairs are listed.
pub fn shared_cells_cmd(args: &[String]) {
    let source = MapFile::load(Path::new(&args[2]));
    let all = args.iter().any(|a| a == "--all");
    let zones: BTreeSet<String> = source.genealogy_zones().into_iter().collect();
    // `--mapping placements.tsv`: the model, units and auto terrain per block —
    // every block with geometry hides the tiles of the cells its units occupy.
    // Without a mapping every non-tile block counts as one cell of geometry.
    let mapping = crate::cli::flag(args, "--mapping").map(|p| read_mapping(Path::new(p)));
    let info_of = |b: &BlockRec| -> Option<(String, Vec<[i32; 3]>, Option<(Vec<([i32; 3], String)>, i32)>)> {
        match mapping.as_ref() {
            Some(m) => m.by_index.get(&b.index).or_else(|| m.by_name.get(&b.name)).map(|m| (m.model.clone(), m.units.clone(), m.auto_terrain.clone())),
            None => Some((b.name.clone(), Vec::new(), None)),
        }
    };
    let hidden = hidden_tiles(&source, &zones, &info_of);
    eprintln!("{} blocks with geometry occupy tile cells; {} declare their auto terrain", hidden.blocks, hidden.declaring);
    let mut by_cell: BTreeMap<[u8; 3], (Vec<&BlockRec>, Vec<&BlockRec>)> = BTreeMap::new();
    for b in &source.blocks {
        let e = by_cell.entry(b.file_cell).or_default();
        if zones.contains(&b.name) {
            e.0.push(b);
        } else {
            e.1.push(b);
        }
    }
    // The GENERATED tiles count too: GreenCoast's flat base Grass is baked, not
    // authored (Summer 04: 633 baked Grass, 38 of them under the start road, the
    // finish plaza's platforms and gates — emitted as items they were coplanar
    // with the decks, the Z-fight of 2026-09-08). Listed with a `b` prefix.
    for b in source.baked.iter().filter(|b| zones.contains(&b.name)) {
        by_cell.entry(b.file_cell).or_default().0.push(b);
    }
    let mut pairs: BTreeMap<(String, String, &str), usize> = BTreeMap::new();
    let mut listed = 0usize;
    // the KEPT tiles' cells, for `--trace` (a lap over a kept tile is the class the 18d/18e rule broke: a lid on a driven road)
    let mut kept_cells: BTreeSet<[u8; 3]> = BTreeSet::new();
    // a generated tile prints as `b:<zone>` (the same tile, but from the baked chunk)
    let is_baked = |t: &BlockRec| source.baked.iter().any(|x| std::ptr::eq(x, t));
    let tile_label = |t: &BlockRec| if is_baked(t) { format!("b:{}", t.name) } else { t.name.clone() };
    println!("cell\ttile\tstatus\tother blocks (flags)");
    for (_cell, (tiles, others)) in &by_cell {
        if tiles.is_empty() || others.is_empty() {
            continue;
        }
        // hidden = a block with geometry occupies the cell; `hidden?` = the same,
        // but no block declared this zone as its auto terrain (look there first
        // if a hole ever shows)
        let status = if tiles.iter().all(|t| hidden.hides(t)) {
            if tiles.iter().any(|t| hidden.kept_at_file_cell(t)) { "kept (file cell, no unit)" } else { "hidden" }
        } else {
            "kept"
        };
        if !all && status == "hidden" {
            for t in tiles {
                for o in others {
                    *pairs.entry((tile_label(t), o.name.clone(), status)).or_default() += 1;
                }
            }
            continue;
        }
        listed += 1;
        if status.starts_with("kept") {
            kept_cells.insert(tiles[0].file_cell);
        }
        let (x, y, z) = tiles[0].coords();
        let tile_names: Vec<String> = tiles.iter().map(|t| tile_label(t)).collect();
        let other_names: Vec<String> = others.iter().map(|o| format!("{} ({:08X}{})", o.name, o.flags, if o.flags & (1 << 12) != 0 { " ground" } else { "" })).collect();
        println!("{x},{y},{z}\t{}\t{status}\t{}", tile_names.join("+"), other_names.join(", "));
        for t in tiles {
            for o in others {
                *pairs.entry((tile_label(t), o.name.clone(), status)).or_default() += 1;
            }
        }
    }
    eprintln!("{listed} cells listed; tile/block pairs:");
    for ((t, o, status), n) in &pairs {
        eprintln!("  {n:4} × {t} + {o}  [{status}]");
    }
    print_trace(args, &kept_cells, "kept tile");
}


/// The tiny-map anchor `tmmaps tiny` scales about: the start block's cell centre (or the start item's
/// position), x/z kept. The start is the Spawn — or, on a MULTILAP map (no Spawn), the StartFinish line
/// (`map::START_TAGS`; BTC 2026 - 05's RoadDirtMultilap, 2026-12-09). `tiny::cmd` takes its anchor from
/// here too, so the conversion and the pond census can never disagree.
pub fn spawn_anchor(source: &MapFile) -> Option<[f32; 3]> {
    let spawns = source.waypoints();
    for tag in crate::map::START_TAGS {
        if let Some(w) = spawns.iter().find(|w| w.kind == crate::map::Kind::Block && w.tag == tag) {
            return Some(super::block_pos(&source.blocks[w.index]));
        }
        if let Some(w) = spawns.iter().find(|w| w.kind == crate::map::Kind::Item && w.tag == tag) {
            return Some(source.items[w.index].pos);
        }
    }
    None
}

/// The Sea cells whose TINY footprint has nothing under it: the tiny map keeps
/// the source's `Sea` records full size, in place (the open sea as decoration),
/// and scales the island about the spawn — so a tiny sea cell shows water over a
/// floor only where the FULL-SIZE cell beneath it is one of those kept Sea
/// records, or a cell whose GENEALOGY zone is the collection's water (the game
/// regenerates water + floor there at load: a zone table filled with `Sea`
/// floors the whole island — `tmmaps tiny`'s BlueBay default since 2026-10-01,
/// `tmmaps genealogy-fill` on an older file). Where the cell beneath was land
/// (an authored block, deleted) over a cleared or land genealogy, the tiny water
/// hangs with no floor: a bottomless plane that renders as the flat sky-coloured
/// polygons of Summer 01's lagoon ("holes where there should be water",
/// 2026-09-21) and of Fall 09's lagoon beside the track (2026-10-01). On a SOURCE
/// map this is the census of what its conversion needs; on a BUILT tiny it is the
/// verdict on the file as it stands (0 with a filled zone table). `scale` is the
/// tiny scale (0.5).
pub fn uncovered_sea_cells(source: &MapFile, scale: f32) -> BTreeSet<[u8; 3]> {
    let sea: BTreeSet<[u8; 3]> = source.blocks.iter().chain(source.baked.iter()).filter(|b| b.name == "Sea" && b.free_pos.is_none()).map(|b| b.file_cell).collect();
    let Some(anchor) = spawn_anchor(source) else { return BTreeSet::new() };
    // a zone table that is water everywhere floors the whole grid — nothing
    // the island (which the grid was grown to fit) can hang over (the giants:
    // scaled about the grid's centre, not the spawn, so the per-cell mapping
    // below would not even apply to them)
    let zones = source.genealogy_zones();
    if !zones.is_empty() && zones.iter().all(|z| WATER_ZONES.contains(&z.as_str())) {
        return BTreeSet::new();
    }
    let water_floor = genealogy_water_cells(source);
    let cell = crate::map::CELL_XZ;
    let mut out = BTreeSet::new();
    for c in &sea {
        // the source cell's centre (game cell = file cell - 1), scaled about the anchor
        let cx = (c[0] as f32 - 1.0) * cell + cell / 2.0;
        let cz = (c[2] as f32 - 1.0) * cell + cell / 2.0;
        let tx = anchor[0] + (cx - anchor[0]) * scale;
        let tz = anchor[2] + (cz - anchor[2]) * scale;
        // the full-size cell under that point, as a file cell
        let ux = (tx / cell).floor() as i32 + 1;
        let uz = (tz / cell).floor() as i32 + 1;
        if !(0..=255).contains(&ux) || !(0..=255).contains(&uz) {
            continue;
        }
        if !sea.contains(&[ux as u8, c[1], uz as u8]) && !water_floor.contains(&(ux as u8, uz as u8)) {
            out.insert(*c);
        }
    }
    out
}

/// The zone names the game regenerates a water floor from (the terrain
/// collections' ambient water: BlueBay `Sea`, RedIsland/WhiteShore `Water`,
/// GreenCoast `Lake`) — what `MapFile::fill_genealogy_file_from` spreads.
pub const WATER_ZONES: [&str; 3] = ["Sea", "Water", "Lake"];

/// The FILE cells (x, z) whose genealogy record is a water zone: the cells the
/// game floors at load whatever blocks the file carries there. Record order is
/// x * side + z over game cells (`tmmaps genealogy-cells`), side = sqrt(count);
/// file cell = game cell + 1. Empty for a cleared chunk.
pub fn genealogy_water_cells(map: &MapFile) -> BTreeSet<(u8, u8)> {
    let zones = map.genealogy_zones();
    let side = (zones.len() as f64).sqrt().round() as usize;
    if side == 0 || side * side != zones.len() {
        return BTreeSet::new();
    }
    let mut out = BTreeSet::new();
    for (i, z) in zones.iter().enumerate() {
        if WATER_ZONES.contains(&z.as_str()) {
            let (x, zc) = (i / side + 1, i % side + 1);
            if x <= 255 && zc <= 255 {
                out.insert((x as u8, zc as u8));
            }
        }
    }
    out
}

/// Every Sea cell that needs its own half-size floor in the tiny map: the ponds
/// plus the uncovered cells. What `tiny_library` emits and `tmmaps tiny` places.
pub fn floored_sea_cells(source: &MapFile, scale: f32) -> BTreeSet<[u8; 3]> {
    let mut s = pond_cells(source);
    s.extend(uncovered_sea_cells(source, scale));
    s
}
