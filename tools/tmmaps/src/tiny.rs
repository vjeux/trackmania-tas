//! Build miniature maps by replacing authored blocks with Item.Gbx models and
//! scaling every authored item. Baked decoration/terrain is deliberately left
//! alone: it is the map's foundation, just as the U10S Tiny reference maps keep
//! their baked Grass floor at full size.

use crate::{
    census, cli,
    map::{BlockRec, MapFile, FREE_BLOCK_FLAG},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

pub mod lineup;
pub mod mapping;
pub mod tiles;

pub use lineup::{catalog_cmd, lineup_cmd};
pub use mapping::{read_mapping, Mapping, Mappings};
pub use tiles::{floored_sea_cells, hidden_tiles, pond_cells, ponds_cmd, replaced_cells, shared_cells_cmd, spawn_anchor, stands_in_for_tile, uncovered_sea_cells, HiddenTiles};

#[derive(Clone, Debug)]
struct Spec {
    model: String,
    pos: [f32; 3],
    yaw: f32,
    /// Placement colour (chunk 0x03043062: 0 Default, 1 White, 2 Green, 3 Blue,
    /// 4 Red, 5 Black). Carried over from the source block or item: Default
    /// on a BlueBay item paints the colourisable parts (TrackBorders shoulders)
    /// green where the source blocks, all White, show white (2026-09-06).
    color: u8,
    /// `Some` re-bases the whole placement frame (yaw, pitch, roll, pivot).
    /// Original items keep their own frame and use `None`.
    frame: Option<([f32; 3], [f32; 3])>,
    scale: f32,
    tag: Option<String>,
    /// The waypoint ORDER carried from the source placement (0 on a block-
    /// derived waypoint: a block record has no order field).
    order: u32,
}

fn vec3(s: &str, label: &str) -> [f32; 3] {
    let v: Vec<f32> = s
        .split(',')
        .map(|x| {
            x.trim()
                .parse()
                .unwrap_or_else(|_| panic!("{label} wants x,y,z"))
        })
        .collect();
    assert_eq!(v.len(), 3, "{label} wants x,y,z");
    [v[0], v[1], v[2]]
}


pub fn fixed_plane(collection: u32) -> f32 {
    match collection {
        0x1c => 7.0,
        0x10 => -0.5, // RedIsland lake surface (Water prefab local +7.5 at cell 14)
        // WhiteShore sea surface: `Zone\Water\Base.Prefab` water quad at local
        // +7 (its bottom at +2), the Water zone at cell 14 -> 14*8 - 120 + 7
        0x1d => -1.0,
        // GreenCoast lake surface: `Zone\Lake\Base.Prefab` water quad at local
        // +7.2 (bottom +2), the Lake zone at cell 4 -> 4*8 - 40 + 7.2
        0xf => -0.8,
        _ => 10.0,
    }
}

thread_local! {
    /// World y of cell row 0 for the map being converted (see `map::ground_y`).
    static GROUND_Y: std::cell::Cell<f32> = const { std::cell::Cell::new(-62.0) };
}
pub fn set_ground(collection: u32) {
    GROUND_Y.with(|g| g.set(crate::map::ground_y(collection)));
    println!("  ground: cell row 0 at y {} (collection {collection:#x})", crate::map::ground_y(collection));
}
fn ground() -> f32 {
    GROUND_Y.with(|g| g.get())
}

pub fn block_pos(b: &crate::map::BlockRec) -> [f32; 3] {
    b.free_pos.unwrap_or_else(|| {
        let mut p = census::cell_world(b);
        p[1] = p[1] + 62.0 + ground();
        p
    })
}

/// The world point a block's prefab geometry is authored from: the cell's
/// low corner, shifted by the footprint so a quarter-turned block still covers
/// its own cells (the pairing measured in `mapgeom::place::grid_block`).
pub fn block_origin(b: &crate::map::BlockRec, footprint: (u32, u32)) -> [f32; 3] {
    if let Some(p) = b.free_pos {
        return p;
    }
    let (cx, cy, cz) = b.coords();
    let sx = footprint.0 as f32 * crate::map::CELL_XZ;
    let sz = footprint.1 as f32 * crate::map::CELL_XZ;
    let shift = match b.dir & 3 {
        0 => [0.0, 0.0],
        1 => [sz, 0.0],
        2 => [sx, sz],
        _ => [0.0, sx],
    };
    [
        cx as f32 * crate::map::CELL_XZ + shift[0],
        cy as f32 * crate::map::CELL_Y + ground(),
        cz as f32 * crate::map::CELL_XZ + shift[1],
    ]
}

pub fn block_yaw(b: &crate::map::BlockRec) -> f32 {
    if let Some(rot) = b.free_rot {
        return rot[0];
    }
    match b.dir & 3 {
        0 => 0.0,
        1 => -std::f32::consts::FRAC_PI_2,
        2 => std::f32::consts::PI,
        _ => std::f32::consts::FRAC_PI_2,
    }
}

/// The stock vegetation items a block's prefab carried (`v@ALIAS` rows),
/// placed with the block: the row's position is in the item's scaled frame,
/// so it turns with the block's yaw the way `block_origin` turns footprints
/// (dir 1 = yaw -pi/2 maps local +x onto world +z, local +z onto world -x).
/// Returns how many were added.
/// `skip`: the tree indices of this placement the clearance dropped (the
/// `xv@`/`xvb@`/`xvi@` rows); returns (placed, skipped).
fn push_veget(specs: &mut Vec<Spec>, mapping: &Mappings, alias: &str, origin: [f32; 3], yaw: f32, color: u8, skip: Option<&BTreeSet<usize>>) -> (usize, usize) {
    let Some(rows) = mapping.veget_by_alias.get(alias) else { return (0, 0) };
    let (s, c) = yaw.sin_cos();
    let mut skipped = 0usize;
    for (k, (item, local, tree_yaw, pitch)) in rows.iter().enumerate() {
        if skip.map(|set| set.contains(&k)).unwrap_or(false) {
            skipped += 1;
            continue;
        }
        let pos = [origin[0] + local[0] * c + local[2] * s, origin[1] + local[1], origin[2] - local[0] * s + local[2] * c];
        let y = yaw + tree_yaw;
        specs.push(Spec { model: item.clone(), pos, yaw: y, frame: Some(([y, *pitch, 0.0], [0.0, 0.0, 0.0])), scale: 1.0, tag: None, order: 0, color });
    }
    (rows.len() - skipped, skipped)
}

fn transform(
    p: [f32; 3],
    source_anchor: [f32; 3],
    target_anchor: [f32; 3],
    scale: f32,
) -> [f32; 3] {
    [
        target_anchor[0] + (p[0] - source_anchor[0]) * scale,
        target_anchor[1] + (p[1] - source_anchor[1]) * scale,
        target_anchor[2] + (p[2] - source_anchor[2]) * scale,
    ]
}

/// One MediaTracker trigger cell of the source (the trigger grid divides a
/// block cell into `ts` = 3×1×3 boxes of 32/3 × 8 × 32/3 m; row 0 at the
/// collection's ground) -> the trigger cells of the target its transformed
/// box covers. The box comes out half-size, so per axis it lies in one target
/// cell or straddles two; a straddled cell counts when the box covers at
/// least a fifth of it. Covering every cell merely TOUCHED (a sliver of a
/// metre) would double the volume's footprint — a 16 m tiny road would fire
/// its camera 8 m off each side, onto a neighbouring road — while the cell
/// centre alone can leave a one-row-tall trigger a row below the car; the
/// fifth keeps the car's band (deck +1..+3 m) inside on every collection's
/// row phase (Stadium boxes sit at row offsets 1..5 / 5..9, BlueBay's at
/// 3.5..7.5 / 7.5..11.5).
fn trigger_cells(c: [i32; 3], ts: [i32; 3], point: &dyn Fn([f32; 3]) -> [f32; 3]) -> Vec<[i32; 3]> {
    let unit = [32.0 / ts[0].max(1) as f32, 8.0 / ts[1].max(1) as f32, 32.0 / ts[2].max(1) as f32];
    let origin = [0.0, ground(), 0.0];
    let lo = [origin[0] + c[0] as f32 * unit[0], origin[1] + c[1] as f32 * unit[1], origin[2] + c[2] as f32 * unit[2]];
    let hi = [lo[0] + unit[0], lo[1] + unit[1], lo[2] + unit[2]];
    let a = point(lo);
    let b = point(hi);
    let cells_on = |k: usize| -> Vec<i32> {
        let (x0, x1) = (a[k].min(b[k]), a[k].max(b[k]));
        let first = ((x0 - origin[k]) / unit[k]).floor() as i32;
        let last = ((x1 - origin[k]) / unit[k]).floor() as i32;
        let mut out = Vec::new();
        for i in first.max(0)..=last.max(0) {
            let (c0, c1) = (origin[k] + i as f32 * unit[k], origin[k] + (i + 1) as f32 * unit[k]);
            let overlap = x1.min(c1) - x0.max(c0);
            if overlap >= 0.2 * unit[k] - 1e-4 {
                out.push(i);
            }
        }
        if out.is_empty() {
            // a degenerate box (scale ~0): the cell under its centre
            out.push((((x0 + x1) * 0.5 - origin[k]) / unit[k]).floor().max(0.0) as i32);
        }
        out
    };
    let (xs, ys, zs) = (cells_on(0), cells_on(1), cells_on(2));
    let mut out = Vec::with_capacity(xs.len() * ys.len() * zs.len());
    for x in &xs {
        for y in &ys {
            for z in &zs {
                out.push([*x, *y, *z]);
            }
        }
    }
    out
}

/// `cell_for` for other commands (the straight showcase map).
pub fn cell_for_pub(p: [f32; 3]) -> (i32, i32, i32) {
    cell_for(p)
}

fn cell_for(p: [f32; 3]) -> (i32, i32, i32) {
    let c = |v: f32, divisor: f32| (v / divisor).floor().clamp(0.0, 255.0) as i32;
    (
        c(p[0], 32.0).min(254),
        c(p[1] - ground(), 8.0),
        c(p[2], 32.0).min(254),
    )
}

/// The world box (source coordinates) everything that becomes an item lies in:
/// a GRID block covers its footprint cells (the variant's units, turned with
/// the block's direction), a FREE block or an item counts by its position.
/// Blocks without geometry (`-` rows) and terrain tiles under blocks are left
/// out like the placer leaves them out. Used by `--anchor fit`.
fn source_extent(source: &MapFile, mapping: &Mappings) -> ([f32; 3], [f32; 3]) {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    let mut add = |p: [f32; 3]| {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    };
    let mut block = |b: &BlockRec, m: &Mapping| {
        if m.model == "-" {
            return;
        }
        match b.free_pos {
            Some(p) => add(p),
            None => {
                let (cx, cy, cz) = b.coords();
                let mut ext = [1i32, 1, 1];
                for u in &m.units {
                    ext[0] = ext[0].max(u[0] + 1);
                    ext[1] = ext[1].max(u[1] + 1);
                    ext[2] = ext[2].max(u[2] + 1);
                }
                if let Some((sx, sz)) = m.footprint {
                    ext[0] = ext[0].max(sx as i32);
                    ext[2] = ext[2].max(sz as i32);
                }
                // a quarter turn swaps the x and z extents
                let (fx, fz) = if b.dir & 1 == 1 { (ext[2], ext[0]) } else { (ext[0], ext[2]) };
                let corner = [cx as f32 * crate::map::CELL_XZ, cy as f32 * crate::map::CELL_Y + ground(), cz as f32 * crate::map::CELL_XZ];
                add(corner);
                add([corner[0] + fx as f32 * crate::map::CELL_XZ, corner[1] + ext[1] as f32 * crate::map::CELL_Y, corner[2] + fz as f32 * crate::map::CELL_XZ]);
            }
        }
    };
    for b in &source.blocks {
        if let Some(m) = mapping.by_index.get(&b.index).or_else(|| mapping.by_name.get(&b.name)) {
            block(b, m);
        }
    }
    for b in &source.baked {
        if let Some(m) = mapping.baked_by_index.get(&b.index) {
            block(b, m);
        }
    }
    for it in &source.items {
        if mapping.drop_items.contains(&it.index) || mapping.items_by_index.get(&it.index).map(|m| m.model == "-").unwrap_or(false) {
            continue;
        }
        add(it.pos);
    }
    if lo[0].is_infinite() {
        (source.items.first().map(|i| i.pos).unwrap_or([0.0; 3]), source.items.first().map(|i| i.pos).unwrap_or([0.0; 3]))
    } else {
        (lo, hi)
    }
}

pub fn cmd_batch(args: &[String]) {
    let input = PathBuf::from(&args[2]);
    let output = PathBuf::from(cli::flag(args, "--out").expect("tiny-batch needs --out DIR"));
    std::fs::create_dir_all(&output).expect("create output directory");
    let mut maps: Vec<PathBuf> = std::fs::read_dir(&input)
        .unwrap_or_else(|e| panic!("{}: {e}", input.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".Map.Gbx"))
        })
        .collect();
    maps.sort();
    assert!(
        !maps.is_empty(),
        "{} contains no .Map.Gbx files",
        input.display()
    );
    // --mapgeom BIN --paks "--pak A:HASH --pak B:HASH": build EVERY map its own
    // item library first (`mapgeom tiny-library`, a subprocess: the mapping is
    // indexed by the map's own block indices, so one library cannot serve
    // two maps); the TINY_* variables of the environment are passed on. Without it the
    // old form applies: one --mapping/--library shared by every map.
    let mapgeom = cli::flag(args, "--mapgeom").map(PathBuf::from);
    let paks: Vec<String> = cli::flag(args, "--paks").map(|p| p.split_whitespace().map(str::to_string).collect()).unwrap_or_default();
    // The CLI's panic hook exits the process on the first refusal; a batch
    // wants the refusal printed and the next map tried.
    std::panic::set_hook(Box::new(|info| {
        let msg = info.payload().downcast_ref::<String>().cloned().or_else(|| info.payload().downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_else(|| "internal error".to_string());
        eprintln!("tmmaps: {msg}");
    }));
    let mut failed: Vec<String> = Vec::new();
    for source in maps {
        let name = source.file_name().unwrap().to_string_lossy().to_string();
        let stem = name.trim_end_matches(".Map.Gbx").to_string();
        let target = output.join(&name);
        let mut one = vec![
            "tmmaps".to_string(),
            "tiny".to_string(),
            source.display().to_string(),
            "--out".to_string(),
            target.display().to_string(),
        ];
        if let Some(bin) = &mapgeom {
            let lib = output.join(format!("{stem}.lib.zip"));
            let mapping = output.join(format!("{stem}.placements.tsv"));
            let report = output.join(format!("{stem}.report.tsv"));
            println!("== {name}: library");
            let status = std::process::Command::new(bin)
                .args(&paks)
                .arg("tiny-library")
                .arg(&source)
                .arg("--library-out").arg(&lib)
                .arg("--mapping-out").arg(&mapping)
                .arg("--report").arg(&report)
                .status()
                .unwrap_or_else(|e| panic!("{}: {e}", bin.display()));
            if !status.success() {
                eprintln!("== {name}: tiny-library failed ({status}); skipped");
                failed.push(name);
                continue;
            }
            one.extend(["--mapping".to_string(), mapping.display().to_string(), "--library".to_string(), lib.display().to_string()]);
        }
        for flag in ["--mapping", "--library", "--scale", "--anchor", "--uid-prefix", "--name-prefix"] {
            if let Some(value) = cli::flag(args, flag) {
                one.push(flag.to_string());
                one.push(value.to_string());
            }
        }
        println!("== {name}: tiny");
        match std::panic::catch_unwind(|| cmd(&one)) {
            Ok(()) => {}
            Err(_) => {
                eprintln!("== {name}: tiny failed; skipped");
                failed.push(name);
            }
        }
    }
    if !failed.is_empty() {
        eprintln!("tiny-batch: {} map(s) failed: {}", failed.len(), failed.join(", "));
        std::process::exit(1);
    }
}

pub fn cmd(args: &[String]) {
    let src = PathBuf::from(&args[2]);
    let out = PathBuf::from(cli::flag(args, "--out").expect("tiny needs --out MAP"));
    let mapping_path =
        PathBuf::from(cli::flag(args, "--mapping").expect("tiny needs --mapping FILE.tsv"));
    let library =
        PathBuf::from(cli::flag(args, "--library").expect("tiny needs --library ITEMS.zip"));
    let scale: f32 = cli::flag(args, "--scale")
        .unwrap_or("0.5")
        .parse()
        .expect("--scale number");
    assert!(
        scale.is_finite() && scale > 0.0,
        "--scale must be positive and finite"
    );
    // --anchor x,y,z: the target anchor outright; --anchor fit: the default
    // (spawn keeps x,z) shifted so the transformed geometry sits CENTRED in the
    // map's grid — the giant (×2) builds, whose spread about the spawn would
    // otherwise leave the arena on one side (2026-09-13)
    // --anchor fit-origin[:N]: the same fit, but the transformed extent's min x/z
    // corner lands on cell N (default 1; the lattice snap may move it a cell) instead of the grid centre — every
    // grid cell of the build is then non-negative (the cell bytes hold 0..254),
    // the form the out-of-grid water probe wants (2026-09-22, giant Summer)
    let anchor_raw = cli::flag(args, "--anchor");
    let fit_origin: Option<i32> = anchor_raw.filter(|a| a.starts_with("fit-origin")).map(|a| a.strip_prefix("fit-origin").and_then(|r| r.strip_prefix(':')).map(|n| n.parse().expect("--anchor fit-origin:N wants a cell number")).unwrap_or(1));
    // --anchor fit-water: the centred fit shifted by whole cells so that the most
    // pool tiles land inside the map grid (the engine's water is grid-bound)
    let fit_water = anchor_raw == Some("fit-water");
    // --anchor fit-grid[:S]: the map GRID grows to hold the whole build — the
    // size words become S x S x S (S = the smallest of 64, 96, 128, … 254 that
    // holds the transformed extent with a 2-cell margin, or the given S), the
    // genealogy is refilled with the ambient zone at S x S records, and the
    // extent is centred in that grid. Measured 2026-09-22 (TMX 117600, a 128³
    // Stadium map, then giant Summer 15 x2 at 128³): the engine keeps grid
    // blocks and water volumes anywhere inside the size words as long as the
    // zone table matches them (a 48x48 table under a 72-cell size crashes the
    // client at load). --decoration NAME swaps the decoration (a giant Stadium
    // build takes NoStadium48x48<mood>: the stadium mesh would stand inside it).
    let fit_grid: Option<Option<i32>> = anchor_raw.filter(|a| a.starts_with("fit-grid")).map(|a| a.strip_prefix("fit-grid").and_then(|r| r.strip_prefix(':')).map(|n| n.parse().expect("--anchor fit-grid:S wants a cell count")));
    let decoration_flag: Option<String> = cli::flag(args, "--decoration").map(String::from);
    let anchor_fit = anchor_raw == Some("fit") || fit_water || fit_origin.is_some() || fit_grid.is_some();
    let anchor_flag = anchor_raw.filter(|a| *a != "fit" && *a != "fit-water" && !a.starts_with("fit-origin") && !a.starts_with("fit-grid")).map(|a| vec3(a, "--anchor"));
    let mut grid_size: Option<i32> = None;
    let mut grid_size_y: i32 = 0;
    // --uid-prefix PPPP (default `Tin2`): the 4 bytes that replace the source
    // uid's head (`Gia2` for the giant builds); --name-prefix S (default
    // "Tiny "): what goes before the source name when --name is not given
    let uid_prefix = cli::flag(args, "--uid-prefix").unwrap_or("Tin2").to_string();
    assert!(uid_prefix.len() == 4 && uid_prefix.is_ascii(), "--uid-prefix must be 4 ASCII characters (Tin2, Gia2), got `{uid_prefix}`");
    let name_prefix = cli::flag(args, "--name-prefix").unwrap_or("Tiny ").to_string();
    let mapping = read_mapping(&mapping_path);
    // the DISCARD REPORT of the placement stage (crate::discard): hidden tiles,
    // parked items, records skipped, the MediaTracker, the ghost, the genealogy
    if let Some(p) = cli::flag(args, "--discard-report") {
        std::env::set_var("TINY_DISCARD_REPORT", p);
    }
    let mut dis = crate::discard::Discards::new(&src, scale, "place");
    // --host HOST.Map.Gbx: build the copy INTO another map (e.g. an empty
    // Stadium map, where real Stadium materials are accepted) instead of into
    // the parked source. Placements still come from the source.
    let host: Option<PathBuf> = cli::flag(args, "--host").map(PathBuf::from);
    // --keep-zone-block: one authored block survives the deletion (the editor's
    // lightmap pass crashes on a map with none; `tinyctl lightmap`)
    let keep_zone_flag = args.iter().any(|a| a == "--keep-zone-block");
    // --tiles-oracle FILE: the game's own verdict per terrain tile (drawn / hidden),
    // read off the SOURCE's editor lightmap by `lmtool tile-oracle` — a tile the
    // game draws has a chart, one it hides has none. Takes precedence over the
    // unit rule (`tiles::HiddenTiles::hides`) for every record it names
    // (2026-10-02, Fall 06's hole beside the reactor gate: a DirtCliff4 under a
    // ghost-mode DecoWallDiag1 the rule hid and the game draws).
    let tiles_oracle: Option<tiles::TileOracle> = cli::flag(args, "--tiles-oracle").map(|p| tiles::TileOracle::read(std::path::Path::new(p)).unwrap_or_else(|e| panic!("--tiles-oracle: {e}")));
    // --name NAME sets the map's name outright; --keep-name leaves the source's
    // (default: "Tiny " + the source name)
    let name_flag: Option<String> = cli::flag(args, "--name").map(String::from);
    let keep_name = args.iter().any(|a| a == "--keep-name");

    let source = MapFile::load(&src);
    let colors = source.colors().unwrap_or(crate::map::Colors { bytes: Vec::new(), n_blocks: 0, n_baked: 0 });
    set_ground(source.items.first().map(|it| it.collection_raw).unwrap_or(26));
    // the file cell of an item (game cell + (1, 0, 1) in x/z, see BlockRec::file_cell), for the discard rows
    let it_cell = |it: &crate::map::ItemRec| -> [u8; 3] {
        let c = |v: f32| ((v / 32.0).floor() as i64 + 1).clamp(0, 255) as u8;
        [c(it.pos[0]), (((it.pos[1] - ground()) / 8.0).floor() as i64).clamp(0, 255) as u8, c(it.pos[2])]
    };
    // The source anchor is the start: a start block's cell corner, or (the Stadium maps 15/20/25:
    // GateStart items) the start item's position; a MULTILAP map (no Spawn) starts at its StartFinish
    // block or item (`tiles::spawn_anchor`, the one rule; BTC 2026 - 05, 2026-12-09).
    let source_anchor = tiles::spawn_anchor(&source).expect("map needs a start: a Spawn or a StartFinish waypoint (block or item)");
    // Default target anchor: the start keeps its x,z and the sea surface
    // stays where it is, so y' = 7 + (y - 7) * scale. Summer 01: spawn 1584,16,784 -> 1584,11.5,784.
    let collection = source.items.first().map(|it| it.collection_raw).unwrap_or(26);
    let plane = fixed_plane(collection);
    let mut target_anchor = anchor_flag.unwrap_or([source_anchor[0], plane + (source_anchor[1] - plane) * scale, source_anchor[2]]);
    if anchor_fit {
        // The transformed extent of everything that becomes an item (grid
        // blocks by their footprint cells, free blocks and items by their
        // position), centred in the map's x/z grid by a whole number of cells
        // (the cell alignment of the transform is kept: a 32 m corner stays
        // on a 32 m multiple). y keeps the plane rule — the ground stays the
        // ground — and an overflow above the grid's top row is reported, not
        // fixed: what the engine does with objects outside the volume is the
        // test map's question (TINY.md "Giant maps").
        let (lo, hi) = source_extent(&source, &mapping);
        let base = target_anchor;
        let t0 = |p: [f32; 3]| transform(p, source_anchor, base, scale);
        let (tlo, thi) = (t0(lo), t0(hi));
        let grid = [source.size[0] as f32 * crate::map::CELL_XZ, source.size[1] as f32 * crate::map::CELL_Y, source.size[2] as f32 * crate::map::CELL_XZ];
        let mut shift = [0.0f32; 3];
        for k in [0usize, 2] {
            let span = thi[k] - tlo[k];
            let want = match fit_origin {
                // the min corner onto cell N
                Some(n) => (n as f32 * crate::map::CELL_XZ - tlo[k]) / crate::map::CELL_XZ,
                None => ((grid[k] - span) / 2.0 - tlo[k]) / crate::map::CELL_XZ,
            };
            shift[k] = want.round() * crate::map::CELL_XZ;
            target_anchor[k] += shift[k];
        }
        // A WHOLE scale keeps the cell lattice — every source cell corner lands
        // on a corner of the target grid (t ≡ s·source_anchor mod the cell, per
        // axis; the anchor is a cell CENTRE, so doubling about it alone puts the
        // corners on half-cells), so the engine's own grid blocks can stand in
        // the transformed cells (the giant maps' native water, `mapgeom
        // giantwater`, 2026-09-13). Nearest such value to the centring shift;
        // for y the rows (ty ≡ s·sy − (s−1)·ground mod 8) — on Stadium at ×2
        // the one that puts the source's grass floor (y 8) back on the grass.
        if (scale - scale.round()).abs() < 1e-6 && scale >= 1.0 {
            for (k, cell) in [(0usize, crate::map::CELL_XZ), (1, crate::map::CELL_Y), (2, crate::map::CELL_XZ)] {
                let want = if k == 1 { scale * source_anchor[1] - (scale - 1.0) * ground() } else { scale * source_anchor[k] };
                let ty = target_anchor[k];
                let snapped = want + ((ty - want) / cell).round() * cell;
                shift[k] += snapped - ty;
                target_anchor[k] = snapped;
            }
        }
        // --anchor fit-water: of the whole-cell x/z shifts about the centred
        // placement, the one that puts the MOST pool tiles (WaterBase /
        // DecoWallWaterBase, the blocks whose engine water needs a grid cell)
        // inside the map grid — a grid block outside it is dropped at load and
        // a free one there carries no water volume (measured 2026-09-22 on
        // giant Summer 15). Ties go to the placement nearest the centre.
        if fit_water && (scale - scale.round()).abs() < 1e-6 && scale >= 1.0 {
            let k = scale.round() as i32;
            let pools: Vec<(i32, i32, i32)> = source.blocks.iter().filter(|b| b.free_pos.is_none() && (b.name == "WaterBase" || b.name == "DecoWallWaterBase")).map(|b| b.coords()).collect();
            if !pools.is_empty() {
                let count = |anchor: [f32; 3]| -> usize {
                    let mut n = 0usize;
                    for &(cx, cy, cz) in &pools {
                        let corner = [cx as f32 * crate::map::CELL_XZ, cy as f32 * crate::map::CELL_Y + ground(), cz as f32 * crate::map::CELL_XZ];
                        let g = transform(corner, source_anchor, anchor, scale);
                        let (gx, gy, gz) = ((g[0] / crate::map::CELL_XZ).round() as i32, ((g[1] - ground()) / crate::map::CELL_Y).round() as i32, (g[2] / crate::map::CELL_XZ).round() as i32);
                        for i in 0..k {
                            for j in 0..k {
                                for l in 0..k {
                                    let (x, y, z) = (gx + i, gy + j, gz + l);
                                    if x >= 0 && z >= 0 && y >= 0 && x < source.size[0] && y < source.size[1] && z < source.size[2] {
                                        n += 1;
                                    }
                                }
                            }
                        }
                    }
                    n
                };
                let total = pools.len() * (k * k * k) as usize;
                let base = target_anchor;
                let centred = count(base);
                let mut best = (centred, 0i32, 0i32);
                // The shifts tried keep the map inside the decoration SCENE when any
                // do (the stadium decoration is 16 x 12 cells of 256 m about the grid:
                // x -1280..2816, z -768..2304 — an item past that hangs over the void);
                // a map wider than the scene is searched over the whole range.
                let t0 = |p: [f32; 3]| transform(p, source_anchor, base, scale);
                let (clo, chi) = (t0(lo), t0(hi));
                let range = |k: usize, scene_lo: f32, scene_hi: f32| -> (i32, i32) {
                    let smin = ((scene_lo - clo[k]) / crate::map::CELL_XZ).ceil() as i32;
                    let smax = ((scene_hi - chi[k]) / crate::map::CELL_XZ).floor() as i32;
                    if smin <= smax { (smin.max(-64), smax.min(64)) } else { (-64, 64) }
                };
                let (xr, zr) = (range(0, -1280.0, 2816.0), range(2, -768.0, 2304.0));
                for dx in xr.0..=xr.1 {
                    for dz in zr.0..=zr.1 {
                        let a = [base[0] + dx as f32 * crate::map::CELL_XZ, base[1], base[2] + dz as f32 * crate::map::CELL_XZ];
                        let n = count(a);
                        let better = n > best.0 || (n == best.0 && dx * dx + dz * dz < best.1 * best.1 + best.2 * best.2);
                        if better {
                            best = (n, dx, dz);
                        }
                    }
                }
                target_anchor[0] += best.1 as f32 * crate::map::CELL_XZ;
                target_anchor[2] += best.2 as f32 * crate::map::CELL_XZ;
                shift[0] += best.1 as f32 * crate::map::CELL_XZ;
                shift[2] += best.2 as f32 * crate::map::CELL_XZ;
                println!("  fit-water: {} of {total} pool tiles in the grid when centred; {} with the map shifted by {},{} cells ({} pool blocks; shifts searched x {}..{}, z {}..{})", centred, best.0, best.1, best.2, pools.len(), xr.0, xr.1, zr.0, zr.1);
            }
        }
        let t = |p: [f32; 3]| transform(p, source_anchor, target_anchor, scale);
        // fit-grid: the grid that holds the transformed extent, the extent centred in it
        let mut grid = grid;
        if let Some(given) = fit_grid {
            let (tlo, thi) = (t(lo), t(hi));
            let span_cells = |k: usize| ((thi[k] - tlo[k]) / crate::map::CELL_XZ).ceil() as i32;
            let need = span_cells(0).max(span_cells(2)) + 4; // two cells of margin a side
            let s = match given {
                Some(s) => s,
                None => {
                    let mut s = 64;
                    while s < need && s < 254 {
                        s += 32;
                    }
                    s.min(254)
                }
            };
            // THE LATTICE RULE (A08 v4, 2026-10-03; lost with its branch, re-applied 2026-11-24):
            // on an OVERHANG at a whole scale k, a source tile's scaled footprint is k × k cells
            // and must lie wholly inside or wholly outside the grid, so the grid is a multiple of
            // k cells (x4: 252, not 254 — 254 ends mid-tile) and the source cell lattice is put
            // on the k-cell lattice from the grid origin (below)
            let whole_k = scale >= 2.0 && (scale - scale.round()).abs() < 1e-6;
            let s = if given.is_none() && need > s && whole_k { s - s % (scale.round() as i32) } else { s };
            // a build wider than the cell bytes allow (a 64-grid collection at x4:
            // BlueBay 16 spans 260 cells) takes the 254 grid and overhangs it
            // symmetrically — the overhang is items only (they need no cell), the
            // regenerated terrain stops at the grid edge
            if need > s {
                println!("  fit-grid: the build spans {need} cells (margin included), more than the 254-cell grid the cell bytes allow: it OVERHANGS the grid by {} cells a side", (need - s + 1) / 2);
            }
            let rows_need = ((thi[1] - ground()) / crate::map::CELL_Y).ceil() as i32 + 2;
            let sy = s.max(rows_need.min(254));
            grid = [s as f32 * crate::map::CELL_XZ, sy as f32 * crate::map::CELL_Y, s as f32 * crate::map::CELL_XZ];
            // centre by whole cells; the lattice snap above is kept (whole cells only). On an
            // OVERHANG the shift is a multiple of `scale` cells: a source tile's scaled footprint
            // (scale × scale cells) then never straddles the grid edge, so the floor items beyond
            // the grid (TINY_FLOOR_ITEMS) butt against the regenerated floor inside it.
            let unit = if need > s && whole_k { scale.round() } else { 1.0 };
            for k in [0usize, 2] {
                let span = thi[k] - tlo[k];
                let centre = (grid[k] - span) / 2.0 - tlo[k];
                let want = if unit > 1.0 {
                    // the k-cell lattice: (target − k·source anchor) ≡ 0 mod k cells, so every
                    // source cell corner lands on a multiple of k cells from the grid origin; of
                    // those shifts, the one nearest the centring shift
                    let m = unit * crate::map::CELL_XZ;
                    let base = -(target_anchor[k] - scale * source_anchor[k]).rem_euclid(m);
                    base + ((centre - base) / m).round() * m
                } else {
                    (centre / crate::map::CELL_XZ).round() * crate::map::CELL_XZ
                };
                shift[k] += want;
                target_anchor[k] += want;
            }
            grid_size = Some(s);
            grid_size_y = sy;
            println!("  fit-grid: the build spans {} x {} cells (rows to {}), the grid becomes {s} x {sy} x {s} cells; the extent centred in it", span_cells(0), span_cells(2), rows_need - 2);
        }
        let t = |p: [f32; 3]| transform(p, source_anchor, target_anchor, scale);
        let (flo, fhi) = (t(lo), t(hi));
        let mut notes: Vec<String> = Vec::new();
        for (k, name) in [(0usize, "x"), (2usize, "z")] {
            if flo[k] < 0.0 || fhi[k] > grid[k] {
                notes.push(format!("{name} {:.0}..{:.0} m OVERFLOWS the 0..{:.0} m grid", flo[k], fhi[k], grid[k]));
            }
        }
        let top = ground() + grid[1];
        if fhi[1] > top {
            notes.push(format!("y top {:.0} m is {:.0} m ABOVE the grid's top row ({:.0} m)", fhi[1], fhi[1] - top, top));
        }
        if flo[1] < ground() {
            notes.push(format!("y bottom {:.0} m is under the grid's row 0 ({:.0} m)", flo[1], ground()));
        }
        println!(
            "  fit: source extent [{:.0}, {:.0}, {:.0}]..[{:.0}, {:.0}, {:.0}] -> [{:.0}, {:.0}, {:.0}]..[{:.0}, {:.0}, {:.0}] in the {}x{}x{}-cell grid ({:.0}x{:.0}x{:.0} m), shifted by {:.0},{:.0} m {}, y by {:+.0} m onto the row lattice{}",
            lo[0], lo[1], lo[2], hi[0], hi[1], hi[2], flo[0], flo[1], flo[2], fhi[0], fhi[1], fhi[2], source.size[0], source.size[1], source.size[2], grid[0], grid[1], grid[2], shift[0], shift[2], match fit_origin { Some(n) => format!("to put its min corner on cell {n}"), None => "to centre it".to_string() }, shift[1],
            if notes.is_empty() { "; fits".to_string() } else { format!("; {}", notes.join("; ")) }
        );
    }
    println!("  anchor: spawn {:?} -> {:?} (scale {scale})", source_anchor, target_anchor);

    // ALL authored blocks are required. A missing model is a refusal, never a
    // silently omitted decoration that makes the output look "mostly tiny".
    let missing: BTreeSet<&str> = source
        .blocks
        .iter()
        .filter(|b| {
            !mapping.by_index.contains_key(&b.index) && !mapping.by_name.contains_key(&b.name)
        })
        .map(|b| b.name.as_str())
        .collect();
    assert!(
        missing.is_empty(),
        "mapping is missing {} authored block model(s): {}",
        missing.len(),
        missing.into_iter().collect::<Vec<_>>().join(", ")
    );

    let mut specs = Vec::with_capacity(source.blocks.len() + source.items.len());
    // Preserve original item records and their lookback IDs in place. They only
    // need fixed-size placement edits.
    let mut prefab_trees = 0usize;
    // Trees of dropped vegetation-cluster items, appended AFTER the original
    // item slots (spec i is item slot i up to original_items).
    let mut cluster_trees: Vec<Spec> = Vec::new();
    // the other strips of a kinematic strip flag (`sf@` rows): specs appended
    // after the originals, each with its phase byte and the placement's skin
    // (set in stage 3, where the variable-length fields are written)
    let mut strip_specs: Vec<Spec> = Vec::new();
    let mut strip_extras: Vec<(usize, u8, Option<crate::header::FileRef>)> = Vec::new();
    let mut strip_items = 0usize;
    let mut repointed_items = 0usize;
    let mut dropped_items = 0usize;
    let mut sunk_items = 0usize;
    // the tree clearance: trees left out (tree_clear verdicts in the mapping)
    let mut cleared_trees = 0usize;
    for it in &source.items {
        // a stock tree standing in for the map's own vegetation item, dropped
        // by the clearance: the slot is parked like a dropped item
        if mapping.drop_items.contains(&it.index) {
            cleared_trees += 1;
            specs.push(Spec { model: it.model.clone(), pos: [8.0, -900.0, 8.0], yaw: 0.0, frame: None, scale: 1.0, tag: None, order: 0, color: 0 });
            continue;
        }
        match mapping.items_by_index.get(&it.index) {
            // "-": intentionally gone (procedural vegetation the tiny map
            // cannot shrink); the slot is parked far below the map. A
            // vegetation CLUSTER item leaves its trees behind as stock items
            // (`v@<model>` rows) at the placement's position and yaw.
            Some(map) if map.model == "-" => {
                dropped_items += 1;
                dis.push("ITEM_PARKED", &it.model, &crate::discard::cell_str(it_cell(it)), 1, &format!("item {} {} mapped to `-`: the slot is parked at (8,-900,8) (its trees, if a cluster, are re-emitted)", it.index, it.model));
                specs.push(Spec { model: it.model.clone(), pos: [8.0, -900.0, 8.0], yaw: 0.0, frame: None, scale: 1.0, tag: None, order: 0, color: 0 });
                let (placed, skipped) = push_veget(&mut cluster_trees, &mapping, &it.model, transform(it.pos, source_anchor, target_anchor, scale), it.yaw, colors.item(it.index), mapping.skip_item_trees.get(&it.index));
                prefab_trees += placed;
                cleared_trees += skipped;
            }
            // Re-pointed at an embedded copy whose geometry already carries
            // the scale: the placement stays where it is at scale 1. Its PIVOT
            // is in model metres and must shrink with the model: the game puts
            // the pivot point at `pos` and rotates about it, so a full-size
            // pivot on a half-size copy shifts the piece by half the pivot
            // (Summer 15's inflatable loop — 4 m mats with pivot (-4,0,-4)
            // rotated by pitch/roll — fell apart into a straight tube).
            Some(map) => {
                repointed_items += 1;
                // a stock half-size variant (RaceScreen6x1Small) is a scaled
                // copy too: its mapping row says model_scale 0.5
                let scaled_copy = (map.model_scale - 1.0).abs() > 1e-6;
                let frame = if scaled_copy && it.pivot.iter().any(|v| v.abs() > 1e-6) {
                    Some(([it.yaw, it.pitch, it.roll], [it.pivot[0] * map.model_scale, it.pivot[1] * map.model_scale, it.pivot[2] * map.model_scale]))
                } else {
                    None
                };
                // a vegetation stand-in is sunk (`y@` row): its crown top
                // where the original's would be at the tiny scale
                let mut pos = transform(it.pos, source_anchor, target_anchor, scale);
                if let Some(dy) = mapping.sink_by_index.get(&it.index) {
                    pos[1] -= dy;
                    // A parked placement (the club's custom items: re-pointed
                    // at the first block item and "sunk 1 000 m") stays INSIDE
                    // the map's volume, 4 m above the lowest cell row like the
                    // flag driver. Summer 24 (2026-09-08): the tiny map showed
                    // one red DecoPlatformBase slab — the stand-in — floating
                    // at the water surface at the exact CENTRE of the map,
                    // cell (32,32), where nothing is placed; the 15 stand-ins
                    // at y ≈ −990 are the only placements outside the volume
                    // with that model, and an out-of-volume embedded item is
                    // apparently put back at the map's centre by the game.
                    // (The parked stock trees at (8,−900,8) showed no such
                    // pile — stock items seem exempt — and are left alone.)
                    let floor = crate::map::ground_y(collection) + 4.0;
                    if pos[1] < floor {
                        pos[1] = floor;
                    }
                    sunk_items += 1;
                }
                specs.push(Spec {
                    model: map.model.clone(),
                    pos,
                    yaw: it.yaw,
                    frame,
                    scale: it.scale * scale / map.model_scale,
                    tag: it.waypoint_tag.clone(), order: it.waypoint_order,
                    color: colors.item(it.index),
                });
                // strips 1..N of a kinematic strip flag: the same pose, no
                // waypoint, the phase byte and the placement's skin remembered
                if let Some(rows) = mapping.strips_by_index.get(&it.index) {
                    let skin = it.skin(&source.gbx.body);
                    for (ident, phase8) in rows {
                        strip_specs.push(Spec { model: ident.clone(), pos, yaw: it.yaw, frame, scale: it.scale * scale / map.model_scale, tag: None, order: 0, color: colors.item(it.index) });
                        strip_extras.push((strip_specs.len() - 1, *phase8, skin.clone()));
                        strip_items += 1;
                    }
                }
            }
            None => specs.push(Spec {
                model: it.model.clone(),
                pos: transform(it.pos, source_anchor, target_anchor, scale),
                yaw: it.yaw,
                frame: None,
                scale: it.scale * scale,
                tag: it.waypoint_tag.clone(), order: it.waypoint_order,
                color: colors.item(it.index),
            }),
        }
    }
    let original_items = specs.len();
    specs.extend(cluster_trees);
    // the strip items follow the cluster trees; their extras address final spec slots
    let strip_base = specs.len();
    specs.extend(strip_specs);
    let strip_extras: Vec<(usize, u8, Option<crate::header::FileRef>)> = strip_extras.into_iter().map(|(k, p, s)| (strip_base + k, p, s)).collect();
    // The flag cloth (Flag16m / Flag8m re-pointed at our vertex-tween copies)
    // draws only while a STOCK flag item is DRAWN in the same view: our tween
    // draw borrows the per-material frame state the stock's draw fills each
    // frame, and reads it right only at the SAME detail level (the state is a
    // vertex base into the level's frame table). So (2026-09-08, anim thread,
    // lineups an9–an13 on tiny 18): our cloth keeps the PACK detail ladder
    // (`TINY_FLAG_LADDER=pack`, the builder's default for the tween part) and a
    // stock flag of the same kind hangs UPSIDE DOWN at every converted flag
    // placement — the same distance from the camera as the cloth it drives, so
    // both switch level together; its pole and cloth point into the ground.
    // Measured: proper waving cloth in the placement's own colour at 10–200 m
    // with the driver in view (colour is not borrowed: green/blue/default
    // cloths over red drivers). No stock drawn → bare pole; stock in the map
    // but out of view → nothing or shards. `TINY_FLAG_DRIVER` picks the form:
    //   `twins` (default): the upside-down stock flag at each placement, except
    //     the placements the library marked `xf@` (nothing below to hide it in:
    //     a deck over open air — those cloths stay at frame 0);
    //   `twins:DEPTH`: upright, DEPTH metres under the placement (the 2026-09-08
    //     morning probe form);
    //   `anchor`: one stock flag per kind under the spawn (drives nothing
    //     beyond ~100 m; kept for A/B); `0`: none.
    // ⚠ HACK, named in TINY.md "Animated items" and in the build report: the
    // proper form is a self-contained embedded tween, not found yet.
    let driver = std::env::var("TINY_FLAG_DRIVER").unwrap_or_else(|_| "twins".into());
    let tween_on = std::env::var("TINY_FLAG_TWEEN").as_deref() == Ok("1");
    if driver != "0" && tween_on {
        let is_converted_flag = |it: &crate::map::ItemRec| matches!(it.model.as_str(), "Flag16m" | "Flag8m") && mapping.items_by_index.get(&it.index).map(|m| m.model.ends_with(".Item.Gbx")).unwrap_or(false);
        if driver == "anchor" {
            let converted: BTreeSet<&str> = source.items.iter().filter(|it| is_converted_flag(it)).map(|it| it.model.as_str()).collect();
            for name in converted {
                let pos = [target_anchor[0], crate::map::ground_y(collection) + 4.0, target_anchor[2]];
                specs.push(Spec { model: name.to_string(), pos, yaw: 0.0, frame: None, scale: 1.0, tag: None, order: 0, color: 0 });
                println!("  flag driver: one stock {name} parked at {:.0},{:.0},{:.0} (keeps the tween cloths animating)", pos[0], pos[1], pos[2]);
            }
        } else {
            let depth: Option<f32> = driver.strip_prefix("twins").and_then(|s| s.strip_prefix(':')).and_then(|s| s.parse().ok());
            let (mut n, mut skipped) = (0usize, 0usize);
            for it in source.items.iter().filter(|it| is_converted_flag(it)) {
                if mapping.no_driver.contains(&it.index) {
                    skipped += 1;
                    continue;
                }
                let mut pos = transform(it.pos, source_anchor, target_anchor, scale);
                let frame = match depth {
                    Some(d) => {
                        pos[1] -= d;
                        None
                    }
                    // upside down about the placement point: the pole goes down.
                    // Raised by TINY_FLAG_DRIVER_LIFT metres (default 0.5): a driver
                    // wholly under the ground is occlusion-culled on and off, and
                    // every culled frame is a frame our cloth has no state — the
                    // cloths flickered on tiny 13 (drv13, 2026-09-08). With the
                    // stub of its pole base above the ground its box passes the
                    // test and it is drawn every frame.
                    None => {
                        let lift: f32 = std::env::var("TINY_FLAG_DRIVER_LIFT").ok().and_then(|s| s.parse().ok()).unwrap_or(0.5);
                        pos[1] += lift;
                        Some(([it.yaw, std::f32::consts::PI, 0.0], [0.0, 0.0, 0.0]))
                    }
                };
                specs.push(Spec { model: it.model.clone(), pos, yaw: it.yaw, frame, scale: 1.0, tag: None, order: 0, color: colors.item(it.index) });
                n += 1;
            }
            if n + skipped > 0 {
                match depth {
                    Some(d) => println!("  ⚠ HACK flag driver: {n} stock flag twins {d} m under the converted flags (each drives the tween cloth above it); {skipped} placements without one (xf@ rows)"),
                    None => println!("  ⚠ HACK flag driver: {n} stock flags hung upside down under the converted flag placements (each drives the tween cloth above it, TINY.md \"Animated items\"); {skipped} placements without one (deck over open air — still cloth)"),
                }
            }
        }
    }
    let mut empty_blocks = 0usize;
    // Terrain (zone) tiles under blocks are left out — authored or generated
    // (`hidden_tiles`: the game draws the block and its fillers there, never
    // the tile; drawn as items both were coplanar). Zone names come from the
    // genealogy chunk. The special case this began as (2026-09-06): a
    // `PlatformGrassOnLandHillSlopeBase` sharing its cell with the LandHill1
    // Deadend it stands in for (Summer 03, cells (37,17,22) and (38,17,22)) —
    // both as items, the hill's bumps poked through the deck as a snow blob.
    let zones: BTreeSet<String> = source.genealogy_zones().into_iter().collect();
    let info_of = |b: &BlockRec| -> Option<(String, Vec<[i32; 3]>, Option<(Vec<([i32; 3], String)>, i32)>)> {
        mapping.by_index.get(&b.index).or_else(|| mapping.by_name.get(&b.name)).map(|m| (m.model.clone(), m.units.clone(), m.auto_terrain.clone()))
    };
    let hidden = hidden_tiles(&source, &zones, &info_of);
    // the oracle first, the rule for the records it does not name; the
    // disagreements are counted for the log (the rule's remaining error)
    let (mut oracle_hidden, mut oracle_drawn, mut oracle_vs_rule) = (0usize, 0usize, 0usize);
    let mut tile_hidden = |b: &BlockRec, baked: bool| -> bool {
        let rule = hidden.hides(b);
        let game = tiles_oracle.as_ref().and_then(|o| if baked { o.baked(b.index) } else { o.authored(b.index) });
        match game {
            Some(h) => {
                if h { oracle_hidden += 1 } else { oracle_drawn += 1 }
                if h != rule { oracle_vs_rule += 1 }
                h
            }
            None => rule,
        }
    };
    let undeclared: Vec<String> = source
        .blocks
        .iter()
        .chain(source.baked.iter())
        .filter(|t| zones.contains(&t.name) && hidden.kept_at_file_cell(t))
        .map(|t| format!("{} at {:?} under {}", t.name, t.coords(), hidden.occupant(t).and_then(|i| source.blocks.get(i)).map(|b| b.name.as_str()).unwrap_or("?")))
        .collect();
    println!("  terrain tiles under blocks: {} GROUND-variant blocks (ghost or not, geometry or not) occupy tile cells, {} declare their auto terrain; {} tiles KEPT at a block's file cell that is not one of its units (drawn, as the game does){}", hidden.blocks, hidden.declaring, undeclared.len(), if undeclared.is_empty() { String::new() } else { format!(" ({})", undeclared.iter().take(12).cloned().collect::<Vec<_>>().join("; ")) });
    let mut replaced_terrain = 0usize;
    let mut replaced_baked_terrain = 0usize;
    let mut floor_regenerated = 0usize; // zone tiles inside the fit grid: the genealogy's floor
    let mut floor_items = 0usize; // zone tiles beyond the grid placed as items (TINY_FLOOR_ITEMS)
    let mut floor_big_items = 0usize; // … of which K×K groups as one big tile
    let mut floor_covered = 0usize; // … members covered by a big tile
    #[derive(Clone, Copy, PartialEq)]
    enum FloorGroup { Big, Small }
    let mut floor_groups: BTreeMap<(i32, i32, i32), FloorGroup> = BTreeMap::new();
    // a zone tile whose scaled footprint lies inside the fit grid (the genealogy's floor)
    let floor_inside = |b: &BlockRec, sg: i32| -> bool {
        // the tile's scaled footprint from its cell's MIN corner (block_pos is the cell CENTRE:
        // measured from it, a tile straddling the grid edge read as inside and was dropped — the
        // 32-m void band across A08 #11's far end, 2026-10-02 — and a tile inside the high edge
        // read as outside and was placed over the regenerated floor)
        let mut corner = block_pos(b);
        corner[0] -= crate::map::CELL_XZ / 2.0;
        corner[2] -= crate::map::CELL_XZ / 2.0;
        let o = transform(corner, source_anchor, target_anchor, scale);
        let ext = crate::map::CELL_XZ * scale;
        let lim = sg as f32 * crate::map::CELL_XZ;
        o[0] >= -0.5 && o[2] >= -0.5 && o[0] + ext <= lim + 0.5 && o[2] + ext <= lim + 0.5
    };
    // the OPEN floor tiles beyond the grid (mapped to an item, drawn by the game, outside the fit
    // grid), by file cell — the K×K group test reads it
    let floor_open: BTreeSet<(i32, i32, i32)> = match grid_size {
        Some(sg) if !mapping.floor_big.is_empty() => source
            .baked
            .iter()
            .filter(|b| zones.contains(&b.name) && b.free_pos.is_none())
            .filter(|b| mapping.baked_by_index.get(&b.index).map(|m| m.model != "-").unwrap_or(false))
            .filter(|b| !tiles_oracle.as_ref().and_then(|o| o.baked(b.index)).unwrap_or_else(|| hidden.hides(b)))
            .filter(|b| !floor_inside(b, sg))
            .map(|b| (b.file_cell[0] as i32, b.file_cell[1] as i32, b.file_cell[2] as i32))
            .collect(),
        _ => BTreeSet::new(),
    };
    // Authored blocks occupy appended clones.
    for b in &source.blocks {
        let map = mapping
            .by_index
            .get(&b.index)
            .or_else(|| mapping.by_name.get(&b.name))
            .expect("mapping checked above");
        // "-": the picked variant has no geometry (an intentionally empty
        // pillar mobil): no item, on purpose.
        if map.model == "-" {
            empty_blocks += 1;
            continue;
        }
        if zones.contains(&b.name) && tile_hidden(b, false) {
            replaced_terrain += 1;
            dis.push("TILE_HIDDEN_UNDER_BLOCK", &b.name, &crate::discard::cell_str(b.file_cell), 1, &format!("authored terrain tile {} under {}: the game draws the block there, never the tile (hidden_tiles)", b.name, hidden.occupant(b).and_then(|i| source.blocks.get(i)).map(|o| o.name.as_str()).unwrap_or("a ghost-mode unit")));
            continue;
        }
        let rot = b.free_rot.unwrap_or([block_yaw(b), 0.0, 0.0]);
        let origin = match map.footprint {
            Some(fp) => block_origin(b, fp),
            None => block_pos(b),
        };
        let pos = transform(origin, source_anchor, target_anchor, scale);
        specs.push(Spec {
            model: map.model.clone(),
            pos,
            yaw: rot[0],
            frame: Some((rot, [0.0, 0.0, 0.0])),
            scale: scale / map.model_scale,
            tag: b.waypoint_tag.clone(), order: b.waypoint_order,
            color: colors.block(b.index),
        });
        let (placed, skipped) = push_veget(&mut specs, &mapping, &map.model, pos, rot[0], colors.block(b.index), mapping.skip_block_trees.get(&b.index));
        prefab_trees += placed;
        cleared_trees += skipped;
    }
    // Baked (generated) non-Sea blocks -- the FC clip fillers that finish the
    // authored structures (pillar feet, screen caps, wall faces) -- become
    // items too; the baked chunk itself is rewritten to all-Sea below.
    let mut baked_items = 0usize;
    let mut sunk_baked = 0usize;
    // the filler colour rule (see the `color` block below): `owner` is what
    // the game draws; `default`, `file` and `inherit` (the behaviour until
    // 2026-09-08) stay for A/Bs
    let filler_color_rule = std::env::var("TINY_FILLER_COLOR").unwrap_or_else(|_| "file".to_string());
    if !matches!(filler_color_rule.as_str(), "owner" | "default" | "file" | "inherit") {
        panic!("TINY_FILLER_COLOR={filler_color_rule}: want owner | default | file | inherit");
    }
    println!("  filler colour rule: {filler_color_rule}");
    // the authored grid blocks per cell, for the `owner` rule
    let occupants = crate::fillers::occupants(&source);
    let mut pillar_fillers = 0usize;
    // cell -> colour of the authored (non-free) block there, for the fillers
    let cell_colors: BTreeMap<(i32, i32, i32), u8> = source
        .blocks
        .iter()
        .filter(|b| b.free_rot.is_none() && colors.block(b.index) != 0)
        .map(|b| ((b.file_cell[0] as i32, b.file_cell[1] as i32, b.file_cell[2] as i32), colors.block(b.index)))
        .collect();
    for b in &source.baked {
        let Some(map) = mapping.baked_by_index.get(&b.index) else {
            // a GENERATED record with no mapping row at all: nothing is placed and
            // nothing was refused — the silent class behind Fall 2026 08/13's FCLeft
            if b.name != "Sea" {
                dis.push("BAKED_NO_MAPPING_SKIPPED", &b.name, &crate::discard::cell_str(b.file_cell), 1, &format!("generated record {} {} {:08X} has no mapping row: skipped SILENTLY by the placer", b.index, b.name, b.flags));
            }
            continue;
        };
        if map.model == "-" {
            continue;
        }
        // A GENERATED terrain tile under a block that declares it as its own
        // ground is not drawn by the game either (Summer 04's flat Grass is
        // baked: the start road, the finish platforms and gates stood on 38 of
        // them — see `hidden_tiles`).
        if zones.contains(&b.name) && tile_hidden(b, true) {
            replaced_baked_terrain += 1;
            dis.push("TILE_HIDDEN_UNDER_BAKED", &b.name, &crate::discard::cell_str(b.file_cell), 1, &format!("generated terrain tile {} under {}: the game draws the block there, never the tile (hidden_tiles)", b.name, hidden.occupant(b).and_then(|i| source.blocks.get(i)).map(|o| o.name.as_str()).unwrap_or("a ghost-mode unit")));
            continue;
        }
        // THE OVERHANG FLOOR (TINY_FLOOR_ITEMS=overhang, 2026-10-02): a zone tile mapped to an item
        // is placed only where its scaled footprint lies BEYOND the fit grid — inside it the
        // genealogy regenerates the floor full size (an item there would z-fight the floor).
        // A whole K×K group of open tiles beyond the grid is ONE big tile (`floor@` row: the
        // K-times-scaled twin); a group with a hidden, missing or in-grid member falls back to
        // the small tiles of its open members.
        let mut floor_model: Option<&str> = None;
        if zones.contains(&b.name) && b.free_pos.is_none() {
            if let Some(sg) = grid_size {
                if floor_inside(b, sg) {
                    floor_regenerated += 1;
                    continue;
                }
                if let Some((big, k)) = mapping.floor_big.get(&map.model) {
                    let k = *k as i32;
                    let (cx, cy, cz) = (b.file_cell[0] as i32, b.file_cell[1] as i32, b.file_cell[2] as i32);
                    let gkey = (cx.div_euclid(k), cy, cz.div_euclid(k));
                    let verdict = *floor_groups.entry(gkey).or_insert_with(|| {
                        let (gx, gz) = (gkey.0 * k, gkey.2 * k);
                        let whole = (0..k).all(|dx| (0..k).all(|dz| floor_open.contains(&(gx + dx, cy, gz + dz))));
                        if whole { FloorGroup::Big } else { FloorGroup::Small }
                    });
                    match verdict {
                        FloorGroup::Big => {
                            // the group's min-corner member carries the big tile; the others are covered
                            if cx == gkey.0 * k && cz == gkey.2 * k {
                                floor_model = Some(big.as_str());
                                floor_big_items += 1;
                            } else {
                                floor_covered += 1;
                                continue;
                            }
                        }
                        FloorGroup::Small => {}
                    }
                }
                floor_items += 1;
            }
        }
        // A generated filler of a FREE block is free too, with the parent's
        // full rotation (Summer 11's inverted ramp: 57 TrackWallSlopeStraightFCB
        // bottom plates pitched by 178° under upside-down roads; yaw alone
        // stood them up as thin bars and the ramp vanished).
        // TINY_SIDECLIP_OWNER=1 (experiment, 2026-09-09): a generated SIDE clip is
        // hung on its OWNER's face — the cell across the record's side, turned
        // half round — instead of standing in the record's cell facing the owner.
        // The two coincide on the shared plane for a symmetric panel and differ
        // by a mirror for anything else (Summer 20's PlatformSlope2Curve3InHFCI
        // inner border lying across the grass bowl, the SnowRoadFCSlope2Down cap
        // hanging over cp3; `mapgeom bake`'s reading of 0x140f37110).
        // modes: 1 = owner cell + half turn, 2 = record cell + half turn, 3 = owner cell, same yaw
        let mode: u8 = if map.side_clip && b.free_pos.is_none() { std::env::var("TINY_SIDECLIP_OWNER").ok().and_then(|v| v.parse().ok()).unwrap_or(0) } else { 0 };
        let turned: crate::map::BlockRec;
        let bp: &crate::map::BlockRec = if mode > 0 {
            let mut t = b.clone();
            if mode == 1 || mode == 3 {
                let (vx, vz) = [(0i32, 1i32), (-1, 0), (0, -1), (1, 0)][(b.dir & 3) as usize];
                let (fx, fz) = (b.file_cell[0] as i32 + vx, b.file_cell[2] as i32 + vz);
                if (0..=255).contains(&fx) && (0..=255).contains(&fz) {
                    t.file_cell = [fx as u8, b.file_cell[1], fz as u8];
                }
            }
            if mode == 1 || mode == 2 {
                t.dir = (b.dir + 2) & 3;
            }
            turned = t;
            &turned
        } else {
            b
        };
        let rot = bp.free_rot.unwrap_or([block_yaw(bp), 0.0, 0.0]);
        let origin = match map.footprint {
            Some(fp) => block_origin(bp, fp),
            None => block_pos(bp),
        };
        baked_items += 1;
        let mut pos = transform(origin, source_anchor, target_anchor, scale);
        // `yb@INDEX` rows: a coplanar free clip goes down under the deck it
        // lies in (mapping.rs `sink_baked_by_index`)
        if let Some(dy) = mapping.sink_baked_by_index.get(&b.index) {
            pos[1] -= dy;
            sunk_baked += 1;
        }
        // The colour byte of a GENERATED filler: the byte the file records for
        // it — the generating block's colour, written by the editor (Summer 20:
        // 4956 of 7287 baked are Red like the 1966 Red blocks; the editor holds
        // the same bytes, /mapblocks2 on the original) — EXCEPT for the walls of
        // a PILLAR, which the game draws untinted. Same-camera frames of the
        // originals (2026-09-08, `tinyctl shoot` own10/col20/col15): a
        // DecoWallBaseVFC panel owned by a colour-2 DecoWallBaseGrass or a
        // PlatformPlasticSlope2LoopStart is GREEN (TrackWall's hue mask covers
        // the whole wall: TrackWallPxz_D_HueMask is (0,f6,06) alpha 0.95
        // everywhere), a VFC between two empty cells too; but every panel of a
        // generated pillar (DecoWallBasePillar, WaterWallPillar — flag 0x4000,
        // byte 4/2/3 in the file) is the untinted TrackWall tan: 20 cp3's tall
        // wall, 10's start pillar and pool walls, 15's pool wall. Recorded in
        // the cell the panel is drawn in, a vertical clip belongs to the block
        // ACROSS its side (fillers.rs); with nothing across, to the block of its
        // own cell. A pillar there -> Default. Until 2026-09-08 a colourless
        // filler even INHERITED a colour from its cell's authored block, else
        // its vertical, else its horizontal neighbours (`inherit`, the wrong
        // way round for the pillars). `TINY_FILLER_COLOR`: `owner` (the rule),
        // `default` (every filler 0), `file` (the byte), `inherit` — A/Bs.
        let color = match filler_color_rule.as_str() {
            "owner" => {
                let own_byte = colors.baked(b.index);
                if b.free_rot.is_some() {
                    own_byte
                } else {
                    let pillar_only = |cell: Option<&Vec<&BlockRec>>| -> bool { cell.map(|v| !v.is_empty() && v.iter().all(|x| x.flags & crate::fillers::FLAG_PILLAR != 0)).unwrap_or(false) };
                    let own = occupants.get(&b.file_cell);
                    let acr = crate::fillers::across(b.file_cell, b.dir).and_then(|k| occupants.get(&k));
                    let owner_is_pillar = match acr {
                        Some(_) => pillar_only(acr),
                        None => pillar_only(own),
                    };
                    if owner_is_pillar {
                        pillar_fillers += 1;
                        0
                    } else {
                        own_byte
                    }
                }
            }
            "default" => 0,
            "file" => colors.baked(b.index),
            _ => {
                let own = colors.baked(b.index);
                let c = (b.file_cell[0] as i32, b.file_cell[1] as i32, b.file_cell[2] as i32);
                let at = |dx: i32, dy: i32, dz: i32| -> Option<u8> { cell_colors.get(&(c.0 + dx, c.1 + dy, c.2 + dz)).copied() };
                let vote = |offsets: &[(i32, i32, i32)]| -> Option<u8> {
                    let mut votes: BTreeMap<u8, usize> = BTreeMap::new();
                    for &(dx, dy, dz) in offsets {
                        if let Some(col) = at(dx, dy, dz) {
                            *votes.entry(col).or_insert(0) += 1;
                        }
                    }
                    votes.into_iter().max_by_key(|(_, n)| *n).map(|(col, _)| col)
                };
                if own != 0 || b.free_rot.is_some() {
                    own
                } else {
                    at(0, 0, 0).or_else(|| vote(&[(0, 1, 0), (0, -1, 0)])).or_else(|| vote(&[(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)])).unwrap_or(0)
                }
            }
        };
        specs.push(Spec {
            // the overhang floor's big K×K tile stands in for the small one at the group's corner
            // (baked at K times the scale: the placement scale stays the small tile's)
            model: floor_model.map(String::from).unwrap_or_else(|| map.model.clone()),
            pos,
            yaw: rot[0],
            frame: Some((rot, [0.0, 0.0, 0.0])),
            color,
            scale: scale / map.model_scale,
            tag: None,
            order: 0,
        });
        let (placed, skipped) = push_veget(&mut specs, &mapping, &map.model, pos, rot[0], color, mapping.skip_baked_trees.get(&b.index));
        prefab_trees += placed;
        cleared_trees += skipped;
    }
    // the start and the finish survive (a multilap map: one StartFinish item is both)
    assert!(specs.iter().any(|s| s.tag.as_deref().map(|t| crate::map::START_TAGS.contains(&t)).unwrap_or(false)), "the converted map has no start (Spawn / StartFinish) placement");
    assert!(specs.iter().any(|s| s.tag.as_deref().map(|t| crate::map::FINISH_TAGS.contains(&t)).unwrap_or(false)), "the converted map has no finish (Goal / StartFinish) placement");
    // (The engine's START is a fixed item slot per map — a validation record
    // names the start waypoint by index, see collhash — not the last non-Goal
    // record: the record-order rule of 2026-09-07 was refuted within the hour.)

    let tmp0 = out.with_extension(format!("tiny-{}.slots.Map.Gbx", std::process::id()));
    let tmp1 = out.with_extension(format!("tiny-{}.models.Map.Gbx", std::process::id()));
    let tmp2 = out.with_extension(format!("tiny-{}.waypoints.Map.Gbx", std::process::id()));

    // Stage 0: grow the item array before any saved offsets are used.
    let mut base = host.clone().unwrap_or_else(|| src.clone());
    // A source with NO items (U10S_113) gets one template record first — the
    // clone donor every later placement is copied from (`seed_item_record`).
    if MapFile::load(&base).items.is_empty() {
        let seeded = out.with_extension(format!("tiny-{}.seeded.Map.Gbx", std::process::id()));
        let g = crate::gbx::Gbx::parse(&std::fs::read(&base).expect("read source"));
        let body = crate::map::seed_item_record(&g.body, 26).expect("seed an item record into a 0-item map");
        std::fs::write(&seeded, g.write_body_recompressed(&body)).expect("write seeded stage");
        println!("  0 items in the source: one template item record seeded (the clone donor)");
        base = seeded;
    }
    let mut m = MapFile::load(&base);
    m.append_item_clones(specs.len());
    m.write_to(&tmp0).expect("write item-slot stage");

    // Stage 1: the source's blocks go. DELETED: the authored records and the
    // generated non-foundation fillers are cut out of the block chunks
    // (`remove_blocks` rewrites everything that lists blocks — counts, free
    // positions, colours, lightmap quality, macroblock refs, the items'
    // snapped-on tables), the way the reference tiny maps have ZERO authored
    // blocks. The deletion is variable-length and needs its own reload so the
    // item and block regions cannot shift each other's saved offsets.
    //
    // The old alternative — PARKING: every record kept, moved to cell (0,0,0)
    // and renamed to a stand-in block — is gone (2026-09-07). It was the whole
    // cause of Summer 05's 5.6-minute load: the profile showed the game's
    // lightmapper (`NHmsLightMap::RenderLightBall`) spending 91 % of the load
    // on the 2 116 stand-ins stacked in one cell (05 has no RoadTechStraight,
    // so they were RoadDirtCheckpoint arches — lit blocks). Deleted: 10 s.
    let mut m = MapFile::load(&tmp0);
    let old_uid = m
        .body_ids
        .first()
        .and_then(|f| f.name.clone())
        .expect("map uid");
    // Same byte length as the source's (the header is patched in place):
    // Nadeo uids are 27 characters — or 26 (U10S_21 `6UeZdl25tShCAUHzEqz4Pxxljs`,
    // 2026-09-12), so the prefix eats the first 4 whatever the length.
    assert!(old_uid.len() > 4, "source uid `{old_uid}` is too short to re-uid");
    let new_uid = format!("{uid_prefix}{}", &old_uid[..old_uid.len() - 4]);
    {
        // The foundation records stay: `Sea` (BlueBay's water).
        let keep_baked: BTreeSet<String> = ["Sea".to_string()].into_iter().collect();
        let n_blocks = m.blocks.len();
        let n_baked = m.baked.len();
        // --keep-zone-block: ONE authored block stays — the first one named
        // after the map's ambient terrain zone (GreenCoast `Lake`, RedIsland /
        // WhiteShore `Water`, Stadium `Grass`), in place, full size. The game
        // regenerates exactly that tile from the genealogy at load anyway (a
        // 0-block 09 re-saved by the editor holds 4096 Lake tiles at −30 m), so
        // it is invisible — but the editor's ComputeShadows pass crashes with a
        // STACK_OVERFLOW on a map with NO authored block (3 of 3 on 09, 2026-09-07)
        // and works with one, so `tinyctl lightmap` needs this. Off by default:
        // the published form has zero authored blocks like the reference maps.
        let keep_zone_block: Option<usize> = if keep_zone_flag {
            let zone = source.ambient_zone();
            // ONLY a block named after the zone: the old fallback to the FIRST authored block kept
            // Ludde A08 #11's RoadTechStart full size at its unscaled cell — a second start in the
            // giant (2026-10-02). A map without an authored zone block keeps nothing (its big grid
            // bakes in the editor without one; the 48x48 case has its tiles).
            let pick = m.blocks.iter().find(|b| zone.as_deref() == Some(b.name.as_str())).map(|b| b.index);
            match pick {
                Some(i) => {
                    let b = &m.blocks[i];
                    println!("  kept authored block {} `{}` at cell {:?} (--keep-zone-block; zone {:?})", b.index, b.name, b.coords(), zone);
                }
                None => println!("  --keep-zone-block: no authored block named after the zone {:?} — none kept (a start/road block is never a stand-in)", zone),
            }
            pick
        } else {
            None
        };
        let r = m.remove_blocks(|b| Some(b.index) != keep_zone_block, |b| !keep_baked.contains(&b.name));
        println!(
            "  deleted {} of {} authored blocks and {} of {} generated (baked) blocks (kept: {}); {} free-block entries, {} snapped-on groups ({} items un-snapped); lookback table {} -> {} strings",
            r.blocks, n_blocks, r.baked, n_baked, keep_baked.iter().cloned().collect::<Vec<_>>().join(","), r.free_entries, r.snap_groups, r.snapped_items_cleared, r.table_before, r.table_after
        );
        m.write_to(&tmp1).expect("write block-deletion stage");
        m = MapFile::load(&tmp1);
        assert_eq!(m.blocks.len(), usize::from(keep_zone_block.is_some()), "{} authored blocks survived the deletion", m.blocks.len());
        assert!(m.baked.iter().all(|b| keep_baked.contains(&b.name)), "a generated block outside the keep set survived the deletion");
    }
    m.set_map_uid(&new_uid);
    m.write_to(&tmp1).expect("write block stage");

    // Stage 2: append new model slots while preserving every original slot.
    let mut m = MapFile::load(&tmp1);
    for (i, s) in specs.iter().enumerate() {
        if host.is_some() || i >= original_items || mapping.items_by_index.contains_key(&i) {
            // Embedded items carry their ident as their author too (their
            // body ident has no room for a second string, see mapgeom
            // `set_body_ident_nameless`); the placement must say the same.
            m.set_item_model(i, &s.model);
            // Nadeo models kept as-is (vegetation, gates) keep author Nadeo.
            // an embedded library item (any *.Item.Gbx) is its own author; a
            // stock model (vegetation substitute) is Nadeo's
            m.set_item_author(i, if s.model.ends_with(".Item.Gbx") { &s.model } else { "Nadeo" });
            // … and the map's collection, which is what the manifest row
            // says: a source placement of a club item (a Stadium-collection
            // ident inside a BlueBay map, Summer 21's TME items) keeps its
            // Stadium word through the re-pointing otherwise, and the game,
            // resolving the FULL ident, finds no (AC00000000, Stadium,
            // AC00000000) → "Missing Items" on every load (2026-09-08).
            if s.model.ends_with(".Item.Gbx") {
                m.set_item_collection(i, collection);
            }
        }
        m.move_item(i, s.pos, s.yaw, cell_for(s.pos));
        if let Some((rot, pivot)) = s.frame {
            m.set_item_frame(i, rot, pivot);
        }
        m.set_item_scale(i, s.scale);
        // The variant byte indexes the SOURCE model's variant list: an
        // embedded copy is built for one variant (always 0); a stock stand-in
        // keeps the byte unless the mapping says otherwise (`iv@` row —
        // `Show` variant 28, the fogger rig, re-pointed at `ShowFogger8M`,
        // whose only variant is 0; 2026-09-08).
        if s.model.ends_with(".Item.Gbx") {
            m.clear_item_variant(i);
        } else if let Some(v) = mapping.variant_by_index.get(&i) {
            m.set_item_variant(i, *v);
        }
        // TINY_TREE_PLACEMENT_COLOR=N: every BAKED TREE (the library's `AV…`
        // vegetation snapshots) placed with colour byte N instead of the source
        // item's (the vegetation items carry Green, 2). Probe knob of the
        // 2026-09-09 trees thread: before the lightmap-uv1 fix the placement
        // colour scaled the broken lightmap term on custom materials (White was
        // the neutral one); whether it still matters after f9039561 is untested.
        let color = match std::env::var("TINY_TREE_PLACEMENT_COLOR").ok().and_then(|v| v.parse::<u8>().ok()) {
            Some(c) if s.model.starts_with("AV") && s.model.ends_with(".Item.Gbx") => c,
            _ => s.color,
        };
        m.set_item_color(i, color);
    }
    m.write_to(&tmp2).expect("write model stage");

    // Stage 3: variable-length waypoint nodes.
    let mut m = MapFile::load(&tmp2);
    for (i, s) in specs.iter().enumerate() {
        m.set_item_waypoint(i, s.tag.as_deref(), s.order);
    }
    // the strips of a kinematic strip flag: their phase byte (eighths of the
    // period — the wave) and the placement's skin (the custom image)
    for (i, phase8, skin) in &strip_extras {
        m.set_item_phase8(*i, *phase8);
        if let Some(f) = skin {
            m.set_item_skin(*i, Some(f));
        }
    }
    if strip_items > 0 {
        println!("  {strip_items} strip items of kinematic strip flags placed (phase bytes + skins carried)");
    }
    m.write_to(&tmp2).expect("write waypoint stage");

    // Stage 4: embed the converted block models. The source's own archive
    // (custom items: the TME nation items) is replaced; a custom item still
    // placed after the mapping keeps its ORIGINAL file, carried over into the new
    // archive, so the game finds every model the map names (a dangling name is
    // "Missing Items" on load). Anything still placed whose file the source does
    // not carry is a refusal.
    let mut carried: Vec<(String, Vec<u8>)> = Vec::new();
    if let Some((src_zip, names)) = crate::header::embedded_zip_bytes(&source.gbx.body) {
        let files: Vec<String> = names.iter().map(|n| n.replace('/', "\\").to_ascii_lowercase()).collect();
        // an entry is `Items\<model>`, or an ABSOLUTE path ending in `\Items\<model>` (BTC 2026 - 07,
        // 2026-12-09: `C:/Users/GRANADY-PC/Documents/Trackmania/Items/BIG_TM_Cup/…`)
        let is_entry_of = |f: &str, m: &str| {
            let want = format!("items\\{}", m.to_ascii_lowercase());
            f == want || f.ends_with(&format!("\\{want}"))
        };
        let still: Vec<String> = specs
            .iter()
            .map(|s| s.model.clone())
            .filter(|m| files.iter().any(|f| is_entry_of(f, m)))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if !still.is_empty() {
            let entries = crate::header::zip_entries(&src_zip);
            for model in &still {
                let want = format!("items\\{}", model.to_ascii_lowercase());
                let exact = entries.iter().find(|(n, _)| n.replace('/', "\\").to_ascii_lowercase() == want);
                match exact.or_else(|| entries.iter().find(|(n, _)| is_entry_of(&n.replace('/', "\\").to_ascii_lowercase(), model))) {
                    // carried under the RELATIVE name the manifest uses (`Items/<model>`)
                    Some((_, bytes)) if !bytes.is_empty() => carried.push((format!("Items/{}", model.replace('\\', "/")), bytes.clone())),
                    _ => panic!("source map embeds custom object {model} still placed after the mapping, and its file cannot be read from the source archive"),
                }
                let n = specs.iter().filter(|s| &s.model == model).count();
                dis.push("ITEM_CARRIED_ORIGINAL", model, "", n, &format!("custom item {model}: its ORIGINAL embedded file is carried over (no scaled copy came out of the library); placed at placement scale {scale}, which the game ignores for most item kinds — UNSCALED"));
            }
            println!("  source archive ({} files) replaced; {} custom items still placed keep their original files ({})", names.len(), carried.len(), still.join(", "));
        } else {
            println!("  source archive ({} files) replaced: every custom item is re-pointed at a scaled copy", names.len());
        }
    }
    let mut m = MapFile::load(&tmp2);
    m.remove_password();
    // The map's own NAME: "Summer 2026 - 15" becomes "Tiny Summer 2026 - 15",
    // so the editor title bar, the map list and the playground HUD say which
    // one you are looking at (the Nadeo record has said "Tiny …" since map 01;
    // the file kept the original's name, so every screenshot of a tiny map was
    // labelled like the original — vjeux, 2026-09-07). `--name NAME` sets it
    // outright, `--keep-name` leaves the source name.
    if !keep_name {
        let old = crate::header::read(&src.display().to_string()).ok().map(|h| h.name).unwrap_or_default();
        if old.is_empty() || old == "-" {
            println!("  map name: the source declares none; left alone");
        } else {
            let new = name_flag.clone().unwrap_or_else(|| format!("{name_prefix}{old}"));
            let (h, b) = m.set_map_name(&old, &new);
            println!("  map name: {old:?} -> {new:?} ({h} in the header, {b} in the body)");
        }
    }
    // The source's stored lightmap STAYS. It
    // was computed for the full-size layout and the game applies it BY OBJECT
    // INDEX — in PLAY mode a build that kept its blocks (Summer 15, 2026-09-07)
    // drew every converted-block item BLACK, the appended items falling
    // outside the lightmap's tables — but with the blocks DELETED the game
    // rejects a stale lightmap whose block count is 0 on its own (delete-blocks thread: deleted builds render the same with or
    // without it, in play AND in the editor — verified on 09's start deck and
    // cp5 tunnel, 2026-09-07 14:11), while a 0-block map WITHOUT a lightmap
    // makes the EDITOR crash with a STACK_OVERFLOW during or right after the
    // load (3 of 4 opens of the tiny 09; Trackmania.exe+0x96d7e0 recursing
    // under an Openplanet frame — the editor's automatic lightmap pass over a
    // map with no blocks, presumably), which kills every shootset comparison.
    // The game recomputes a default-settings lightmap at every load anyway
    // (0.4 s on a 0-block map, measured 2026-09-07).
    println!("  stored lightmap kept (0 blocks: the game rejects it; without one the editor crashes)");
    dis.push("LIGHTMAP_STALE_KEPT", "lightmap 0x0304305B", "", 1, "the source's lightmap chunk stays in the file (rejected by the game at 0 blocks; the editor crashes without one); the shipped file gets an editor bake transplanted later");
    // The MediaTracker (chunk 0x03043049, `mediatracker.rs`): the intro, the
    // in-game and the end-race clips fly cameras over FULL-SIZE coordinates
    // and fire from full-size trigger cells; both go through the items'
    // transform (times, angles and fields of view stay: the clip lasts the
    // same seconds over a half-size map). Blocks whose layout the reader does
    // not know are copied verbatim and listed.
    match m.mediatracker() {
        None => {
            println!("  MediaTracker: no chunk 0x03043049 in this map");
        }
        Some(Err(e)) => {
            eprintln!("  WARNING: MediaTracker left untouched, its cameras fly over the full-size layout: {e}");
            dis.push("MT_UNTOUCHED", "MediaTracker 0x03043049", "", 1, &format!("MediaTracker left untouched, its cameras fly over the full-size layout: {e}"));
        }
        Some(Ok(mut mt)) => {
            {
                    // The trigger grid is doubled first (3x1x3 -> 6x2x6 cells per
                    // block, every source cell re-expressed as its 2x2x2 finer
                    // cells, exactly): a half-size volume then lands on cells of
                    // its own size instead of the coarse ones, and the tiny
                    // trigger is as tight as the original's (Summer 15's spawn-
                    // ahead test trigger: 10.7 m deep instead of 21.3 m). The game
                    // honours the chunk's trigger size — measured 2026-09-07: the
                    // same clip fired at the same car position with the 3x1x3 and
                    // the 6x2x6 encoding (camera jump 12.96 s / 13.01 s into the
                    // logs, entry 12.97 / 13.03). A GROWING build (giant, ×2) keeps
                    // the source grid: its volumes cover whole source-size cells.
                    if let Some(t0) = mt.trigger_size.filter(|_| scale < 1.0) {
                        if let Err(e) = mt.set_trigger_size([t0[0] * 2, t0[1] * 2, t0[2] * 2]) {
                            eprintln!("  WARNING: trigger grid kept at {t0:?}: {e}");
                            dis.push("MT_TRIGGER_GRID", "MediaTracker triggers", "", 1, &format!("trigger grid kept at {t0:?}: {e} (half-size volumes land on coarse cells)"));
                        }
                    }
                    let ts = mt.trigger_size.unwrap_or([3, 1, 3]);
                    let point = |p: [f32; 3]| transform(p, source_anchor, target_anchor, scale);
                    let cell = |c: [i32; 3]| trigger_cells(c, ts, &point);
                    let (keys, verts, (c0, c1), left) = mt.transform(&point, scale, &cell);
                    let opaque = mt.opaque_blocks();
                    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
                    for (class, _) in &opaque {
                        *kinds.entry(crate::mediatracker::class_name(*class)).or_default() += 1;
                    }
                    for (k, v) in &kinds {
                        dis.push("MT_BLOCK_VERBATIM", k, "", *v, &format!("MediaTracker block class {k}: layout unknown to the reader, copied verbatim (its coordinates, if any, stay full-size)"));
                    }
                    // ENTITY clips (the author's cameo ghost, a recording of the SOURCE
                    // geometry) are DROPPED by default (2026-10-01, decided on the box: Fall
                    // 2026 map 22's in-game entity clip hung the client's PlayMap on every
                    // conversion; the clip removed → loads and passes). TINY_MT_ENTITY=keep
                    // keeps them (vjeux's call if he wants the cameos back).
                    if std::env::var("TINY_MT_ENTITY").map(|v| v != "keep").unwrap_or(true) {
                        for line in mt.drop_entity_clips() {
                            println!("  MediaTracker: {line}");
                            dis.push("MT_ENTITY_CLIP_DROPPED", "Entity", "", 1, &format!("MediaTracker {line} (a recording of the source map cannot play on a scaled map; map 22's hang; TINY_MT_ENTITY=keep keeps it)"));
                        }
                    }
                    println!(
                        "  MediaTracker: {} clips; {keys} camera keys and {verts} triangle vertices moved through the transform, trigger cells {c0} -> {c1} (grid {}x{}x{} per block), {left} blocks left alone ({} kept verbatim: {})",
                        mt.clips().len(),
                        ts[0], ts[1], ts[2],
                        opaque.len(),
                        kinds.iter().map(|(k, v)| format!("{k}×{v}")).collect::<Vec<_>>().join(" ")
                    );
            }
            m.set_mediatracker(&mt);
        }
    }
    if library.as_os_str() != "-" {
        let mut zip = std::fs::read(&library).unwrap_or_else(|e| panic!("{}: {e}", library.display()));
        assert!(
            zip.starts_with(b"PK\x03\x04"),
            "{} is not a ZIP archive",
            library.display()
        );
        for (name, bytes) in &carried {
            zip = crate::header::zip_add(&zip, name, bytes);
        }
        let mut embedded_names: Vec<String> = specs
            .iter()
            .enumerate()
            .filter(|(i, _)| *i >= original_items || mapping.items_by_index.contains_key(i))
            .filter(|(_, s)| s.model.ends_with(".Item.Gbx"))
            .map(|(_, s)| s.model.clone())
            .collect();
        // the carried custom items are embedded too (their original files)
        for (name, _) in &carried {
            embedded_names.push(name.trim_start_matches("Items/").to_string());
        }
        embedded_names.sort();
        embedded_names.dedup();
        // The archive carries ONLY what the manifest names (plus the non-item
        // support files — the sign-logo DDS). The library builds one item per
        // block recipe and per item variant, and a model whose every placement
        // was dropped (a tree over the track, a parked custom item) used to
        // travel along unlisted: 40 dead entries in 21, 114 in 25
        // (2026-09-08). Every entry counts against the loader's flakiness
        // band (≥ ~757 entries flaky) and the upload cap, so the dead ones go.
        {
            let listed: std::collections::BTreeSet<&str> = embedded_names.iter().map(|s| s.as_str()).collect();
            let entries = crate::header::zip_entries(&zip);
            let before = entries.len();
            let kept: std::collections::BTreeMap<String, Vec<u8>> = entries
                .into_iter()
                .filter(|(name, _)| {
                    let base = name.trim_start_matches("Items/");
                    !name.ends_with(".Item.Gbx") || listed.contains(base)
                })
                .collect();
            if kept.len() != before {
                println!("  archive: {} of {} entries kept ({} unplaced item models pruned)", kept.len(), before, before - kept.len());
                dis.push("ARCHIVE_PRUNED", "library entries", "", before - kept.len(), &format!("{} library item models with no placement left pruned from the archive (every entry counts against the loader's flakiness band)", before - kept.len()));
                zip = crate::header::deflated_zip(&kept);
            }
        }
        let manifest: Vec<(&str, &str)> = embedded_names
            .iter()
            .map(|name| (name.as_str(), name.as_str()))
            .collect();
        m.replace_embedded_objects(&manifest, &zip);
    }
    // The source's VALIDATION GHOST (chunk 0x0305B00F) is the original's
    // full-size author run: kept, the game replays it over the half-size
    // track as a car driving in the air (vjeux, 2026-09-08: "why is there a
    // car driving on top of me" — every map published before this carried
    // it). The chunk is REMOVED and the header goes unvalidated.
    //
    // Not the dummy form (2026-09-09): the "dummy real ghost" was Summer 01's
    // own validation ghost, so on tiny 01 it replayed the ORIGINAL 01 lap
    // straight over the track ("Map 01. The original ghost still appears at
    // the top of the player. I thought we removed it") — and on every other
    // map it was a foreign full-size lap flying somewhere off-track. The
    // player project's `authorghost embed` inserts its own real ghost; a
    // map without the chunk is the verified-in-game form (tiny 02 loaded and
    // passed startcheck without it). `--dummy-ghost` restores the old form
    // for the embed experiments, `--keep-ghost` keeps the source's.
    if !args.iter().any(|a| a == "--keep-ghost") {
        let form = if args.iter().any(|a| a == "--dummy-ghost") { crate::map::GhostForm::Dummy } else { crate::map::GhostForm::Remove };
        let removed = m.strip_validation_ghost_to(form);
        if removed > 0 {
            println!("  validation ghost: the source's ({removed} bytes) {}, header validated=\"0\"", if matches!(form, crate::map::GhostForm::Dummy) { "replaced by the dummy ghost" } else { "removed" });
            dis.push("GHOST_REMOVED", "validation ghost 0x0305B00F", "", 1, &format!("the source's validation ghost ({removed} bytes, the full-size author run) {}; the header goes unvalidated (a scaled ghost is re-embedded by the player project's authorghost)", if matches!(form, crate::map::GhostForm::Dummy) { "replaced by the dummy ghost" } else { "removed" }));
        } else {
            println!("  validation ghost: none in the source (the header goes unvalidated)");
        }
    }
    m.write_to(&out).expect("write output");
    let seeded_tmp = out.with_extension(format!("tiny-{}.seeded.Map.Gbx", std::process::id()));
    // TMMAPS_KEEP_STAGES=1 keeps the intermediate maps (bisecting a load failure)
    if std::env::var("TMMAPS_KEEP_STAGES").is_err() {
        for p in [&tmp0, &tmp1, &tmp2, &seeded_tmp] {
            let _ = std::fs::remove_file(p);
        }
    }
    // Genealogies (chunk 0x03043043) are the per-cell terrain zones the game
    // regenerates Land/Beach/Hill/Cliff blocks from at load: with the authored
    // terrain gone they rebuilt the full-size island under the tiny one
    // (2026-09-06). Cleared, the floor cells without a block are plain sea.
    // (Rewriting the baked chunk to one Sea record per cell is NOT needed —
    // fabricated records make the game refuse the map: "Couldn't load map!";
    // that writer is gone.)
    // Stadium keeps it: its zones are the grass floor, full size under the
    // tiny map like the reference maps (and there is no sea to fall into).
    // BlueBay FILLS too (default since 2026-10-01; the Summer 2026 lagoon fix
    // of 2026-09-22 was `TINY_GENEALOGY=fill` by hand on every BlueBay map and
    // the Fall 2026 tinies 04 09 14 19 24 shipped `clear` again): the tiny
    // keeps the source's Sea records full size in place and scales the island
    // about the spawn, so a tiny water cell over a cleared cell beneath — a
    // land cell of the source — has no floor and renders as a flat
    // sky-coloured polygon. A zone table of `Sea` x grid regenerates water +
    // sand floor under the whole island, the form the other three terrain
    // collections already shipped with.
    // TINY_GENEALOGY=clear|fill|keep overrides the per-collection policy (a
    // diagnostic: what the game regenerates under the island is only visible
    // in the game). TINY_KEEP_GENEALOGY is the old spelling of `keep`.
    let policy: Option<String> = std::env::var("TINY_GENEALOGY").ok().or_else(|| std::env::var_os("TINY_KEEP_GENEALOGY").map(|_| "keep".to_string()));
    let policy = policy.as_deref().unwrap_or(match collection {
        0x1c | 0x10 | 0x1d | 0xf => "fill",
        _ => "keep",
    });
    // A grown grid (fit-grid) wants its size words and a zone table of ITS size
    // first: the game indexes the genealogy by the grid (a smaller table crashes
    // the client at load), so the policy is a fill at S x S whatever the
    // collection's own would be.
    let policy = if let Some(s) = grid_size {
        {
            let mut m = MapFile::load(&out);
            let off = m.blocks_count_off - 20;
            let words: Vec<u32> = (0..3).map(|k| u32::from_le_bytes(m.gbx.body[off + 4 * k..off + 4 * k + 4].try_into().unwrap())).collect();
            assert!(words == m.size.iter().map(|x| *x as u32).collect::<Vec<u32>>(), "size words at {off:#x} read {words:?}, the parser has {:?}", m.size);
            let mut bytes = Vec::new();
            for w in [s as u32, grid_size_y as u32, s as u32] {
                bytes.extend_from_slice(&w.to_le_bytes());
            }
            m.raw_patches.push((off, bytes));
            m.write_to(&out).expect("write the size words");
            let back = MapFile::load(&out);
            assert!(back.size == [s, grid_size_y, s], "size words readback {:?}", back.size);
            println!("  grid: size words {:?} -> {:?}", words, back.size);
        }
        if policy != "fill" {
            println!("  genealogy policy {policy} -> fill (a grown grid wants a zone table of its own size)");
        }
        "fill"
    } else {
        policy
    };
    let fill_count: Option<usize> = grid_size.map(|s| (s as usize) * (s as usize));
    match policy {
        // `TINY_GENEALOGY=clear` only (the BlueBay default until 2026-10-01):
        // no zone at all — plain sea under the tiny map, bottomless where the
        // tiny water lies over a land cell of the source.
        "clear" => {
            let zones = MapFile::clear_genealogy_file(&out).expect("clear genealogies");
            println!("  genealogy chunk cleared: {zones} terrain zone records dropped");
            dis.push("GENEALOGY_CLEAR", "genealogy 0x03043043", "", zones, &format!("{zones} terrain zone records CLEARED: the game regenerates no terrain under the map — plain sea; a kept full-size Sea record over a cleared land cell is a bottomless lagoon (BlueBay, Fall 2026 - 09)"));
        }
        // RedIsland: the ambient terrain is a zone BLOCK (Water, 2568 of
        // the 4096 cells of Summer 02); every cell gets it, so the game
        // regenerates the lake full size around and under the tiny
        // island, whose water items sit on the same surface (-0.5).
        // WhiteShore likewise: Water is a zone block (3148 of the 4096
        // cells of Summer 03), the sea the island sits in, surface -1.
        // GreenCoast: Lake (2418 of 4096 cells of Summer 04), the same way.
        // BlueBay: Sea (water + sand floor regenerated under the whole island;
        // the fill picks the collection's water zone whatever the source's
        // first or most common zone is — Fall 2026 - 09 is Beach-first under
        // a Land majority with 546 Sea cells).
        "fill" => {
            let (zone, n) = MapFile::fill_genealogy_file_n(&out, fill_count).expect("fill genealogies");
            println!("  genealogy chunk filled: {n} cells of {zone}");
            dis.push("GENEALOGY_FILL", "genealogy 0x03043043", "", n, &format!("genealogy FILLED with {n} cells of {zone}: the game regenerates that zone full size under and around the map (the source's per-cell zones are replaced)"));
        }
        "keep" => {
            println!("  genealogy chunk kept as the source's");
            dis.push("GENEALOGY_KEEP", "genealogy 0x03043043", "", 1, "genealogy kept as the source's: the full-size terrain zones regenerate under the map (Stadium grass floor)");
        }
        other => panic!("TINY_GENEALOGY={other}: clear, fill or keep"),
    }
    // --decoration NAME: the decoration ident (body + header), the mood kept by
    // the caller's choice of name (48x48Screen155Day -> NoStadium48x48Day)
    if let Some(new) = &decoration_flag {
        let mut m = MapFile::load(&out);
        let old = m.decoration_id.clone();
        if &old != new {
            m.set_decoration(new);
            let h = m.set_header_decoration(&old, new);
            m.write_to(&out).expect("write the decoration");
            let back = MapFile::load(&out);
            assert!(back.decoration_id == *new && h, "decoration {old:?} -> {new:?}: readback {:?}, header {}", back.decoration_id, if h { "rewritten" } else { "NOT FOUND" });
            println!("  decoration: {old:?} -> {new:?}");
        }
    }

    let check = MapFile::load(&out);
    assert!(
        !crate::map::skip_chunks(&check.gbx.body)
            .iter()
            .any(|(cid, ..)| *cid == 0x0304_3029),
        "generated map retained its editor password"
    );
    assert_eq!(check.items.len(), specs.len(), "item count changed");
    for (i, s) in specs.iter().enumerate() {
        let got = &check.items[i];
        assert_eq!(got.model, s.model, "item#{i} model");
        assert_eq!(got.waypoint_tag, s.tag, "item#{i} waypoint tag");
        // the waypoint ORDER too: a LinkedCheckpoint's group number (multilap maps, 2026-12-09)
        if s.tag.is_some() {
            assert_eq!(got.waypoint_order, s.order, "item#{i} waypoint order");
        }
        assert!(
            (0..3).all(|k| (got.pos[k] - s.pos[k]).abs() < 0.001),
            "item#{i} position"
        );
        assert!((got.scale - s.scale).abs() < 0.0001, "item#{i} scale");
        if let Some((rot, pivot)) = s.frame {
            assert!((got.pitch - rot[1]).abs() < 0.0001, "item#{i} pitch");
            assert!((got.roll - rot[2]).abs() < 0.0001, "item#{i} roll");
            assert!(
                (0..3).all(|k| (got.pivot[k] - pivot[k]).abs() < 0.0001),
                "item#{i} pivot"
            );
        }
    }
    println!("wrote {}", out.display());
    println!("  uid: {}", new_uid);
    if let Some(p) = dis.write_env() {
        println!("  discard report: {} rows -> {}", dis.rows.len(), p.display());
    }
    if floor_items + floor_regenerated + floor_covered > 0 {
        println!("  overhang floor (TINY_FLOOR_ITEMS): {} items beyond the fit grid ({} big K×K tiles covering {} open tiles + {} small tiles); {} tiles inside the grid left to the genealogy", floor_items, floor_big_items, floor_covered + floor_big_items, floor_items - floor_big_items, floor_regenerated);
    }
    println!("  {} existing items re-pointed at scaled copies ({} vegetation stand-ins sunk to half-tree crown height); {} dropped (procedural vegetation); {} blocks intentionally without an item (empty variants); {} terrain tiles replaced by the block standing in for them ({} authored + {} generated); {} prefab trees placed as stock items; {} trees left out by the clearance (overlapping a deck)", repointed_items, sunk_items, dropped_items, empty_blocks, replaced_terrain + replaced_baked_terrain, replaced_terrain, replaced_baked_terrain, prefab_trees, cleared_trees);
    match &tiles_oracle {
        Some(o) => println!("  tiles oracle {}: {} tile records decided by the game's lightmap ({} hidden, {} drawn); the unit rule disagreed on {}", o.path, oracle_hidden + oracle_drawn, oracle_hidden, oracle_drawn, oracle_vs_rule),
        None => println!("  tiles oracle: none (--tiles-oracle FILE from `lmtool tile-oracle SRC`); the unit rule decided every tile"),
    }
    println!(
        "  scaled every authored object: {} blocks + {} items = {} item placements",
        source.blocks.len(),
        source.items.len(),
        specs.len()
    );
    println!(
        "  baked foundation: {} generated blocks in the source ({} re-emitted as items, {} of them pillar walls placed Default, {} coplanar free clips sunk under their deck)",
        source.baked.len(),
        baked_items,
        pillar_fillers,
        sunk_baked
    );
    println!(
        "  anchor: source {:?} -> target {:?}; scale {:.3}",
        source_anchor, target_anchor, scale
    );
}

