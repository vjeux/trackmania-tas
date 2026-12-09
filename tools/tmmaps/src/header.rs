//! `tmmaps header` — what a `.Map.Gbx` DECLARES about itself, before any block
//! is read.
//!
//! Written for one question: *this map loads and simulates in the dedicated
//! server and never opens in the in-game editor — is there anything structural
//! that only this map has?* (146612 "Spaghetti Nights 2", `CANNOT-OPEN.md`.)
//! The engine reads the body; the **editor** additionally needs everything the
//! header declares — the title, the exe build, the external references, the
//! embedded object zip. Those are exactly the fields nothing else here printed.
//!
//! Every number is read off the file. Nothing is inferred, and a field the file
//! does not carry prints as `-` rather than as a default that reads like a
//! measurement.
//!
//! ```text
//! tmmaps header MAP [MAP ...]        one block per map
//! tmmaps header MAP ... --tsv        one ROW per map: the corpus comparison
//! tmmaps header MAP ... --names      uid / name / author: the identity audit
//! tmmaps header MAP --xml            the community XML chunk, verbatim
//! ```
//!
//! A difference only one map has is a lead; a difference several maps share is
//! not — which is why `--tsv` exists and why the summary counts distinct
//! values per column when given more than one map.

use crate::gbx::Gbx;

const HEAVY: u32 = 0x8000_0000;

/// One header (`user_data`) chunk: id, heavy flag, bytes.
pub struct HChunk {
    pub id: u32,
    pub heavy: bool,
    pub data: Vec<u8>,
}

/// Split `user_data` into its chunks. `None` when the table does not account
/// for every byte — a partial parse would be indistinguishable from a whole one.
pub fn user_chunks(ud: &[u8]) -> Option<Vec<HChunk>> {
    if ud.len() < 4 {
        return None;
    }
    let n = u32::from_le_bytes(ud[0..4].try_into().ok()?) as usize;
    if n == 0 || n > 64 || ud.len() < 4 + 8 * n {
        return None;
    }
    let mut spec = Vec::with_capacity(n);
    let mut total = 0usize;
    for i in 0..n {
        let o = 4 + 8 * i;
        let id = u32::from_le_bytes(ud[o..o + 4].try_into().ok()?);
        let sz = u32::from_le_bytes(ud[o + 4..o + 8].try_into().ok()?);
        total += (sz & !HEAVY) as usize;
        spec.push((id, sz & HEAVY != 0, (sz & !HEAVY) as usize));
    }
    if 4 + 8 * n + total != ud.len() {
        return None;
    }
    let mut out = Vec::with_capacity(n);
    let mut o = 4 + 8 * n;
    for (id, heavy, size) in spec {
        out.push(HChunk { id, heavy, data: ud[o..o + size].to_vec() });
        o += size;
    }
    Some(out)
}

/// The community XML chunk (`0x03043005`), which is a single GBX string.
pub fn header_xml(chunks: &[HChunk]) -> Option<String> {
    let c = chunks.iter().find(|c| c.id == 0x0304_3005)?;
    if c.data.len() < 4 {
        return None;
    }
    let n = u32::from_le_bytes(c.data[0..4].try_into().ok()?) as usize;
    if 4 + n > c.data.len() {
        return None;
    }
    Some(String::from_utf8_lossy(&c.data[4..4 + n]).into_owned())
}


/// Strip ManiaPlanet markup from a name. The decoder lives in the format
/// crate — see `gbx::name` for why there is exactly one of it.
pub use gbx::name::strip_fmt;

/// An attribute out of the header XML: `name="value"` inside `<tag ...>`.
///
/// The value is XML-UNESCAPED here, at the one place it is read. 208024's
/// header holds `Miru&apos;s Hell 2` and 285268's `Pain ft Mango &amp;
/// Teuflum`; handing those out raw made both look like names this repo had got
/// wrong in the 2026-08-25 audit, which is the false positive that buries the
/// real ones.
fn attr(xml: &str, tag: &str, name: &str) -> Option<String> {
    let t = xml.find(&format!("<{tag} "))?;
    let end = xml[t..].find('>')? + t;
    let seg = &xml[t..end];
    let k = format!("{name}=\"");
    let a = seg.find(&k)? + k.len();
    let b = seg[a..].find('"')? + a;
    Some(gbx::name::unescape_xml(&seg[a..b]))
}

/// Every `<dep file="…"/>` in the XML: the external files the map declares it
/// needs. A missing dependency is invisible to a simulation and is exactly the
/// kind of thing an editor open would have to resolve.
fn deps(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while let Some(p) = xml[i..].find("<dep ") {
        let s = i + p;
        let Some(e) = xml[s..].find('>') else { break };
        let seg = &xml[s..s + e];
        if let Some(a) = seg.find("file=\"") {
            let a = a + 6;
            if let Some(b) = seg[a..].find('"') {
                out.push(seg[a..a + b].to_string());
            }
        }
        i = s + e;
    }
    out
}

/// The reference table's EXTERNAL entries, by name. These are files outside the
/// map that the container itself points at.
pub fn ref_entries(g: &Gbx) -> (u32, Vec<String>) {
    let b = &g.ref_table;
    if b.len() < 4 {
        return (0, Vec::new());
    }
    let mut r = crate::gbx::Reader::new(b);
    let n = r.u32();
    if n == 0 {
        return (0, Vec::new());
    }
    r.u32(); // ancestorLevel
    let nfolders = r.u32();
    fn folders(r: &mut crate::gbx::Reader, cnt: u32) {
        for _ in 0..cnt {
            r.string();
            let sub = r.u32();
            folders(r, sub);
        }
    }
    folders(&mut r, nfolders);
    let mut names = Vec::new();
    for _ in 0..n {
        let flags = r.u32();
        if flags & 4 == 0 {
            names.push(r.string());
        } else {
            names.push(format!("resource#{}", r.u32()));
        }
        r.u32(); // nodeIndex
        if g.version >= 5 {
            r.u32(); // useFile
        }
        if flags & 4 == 0 {
            r.u32(); // folderIndex
        }
    }
    (n, names)
}

/// The names inside a zip blob, read from its central directory.
fn zip_names(z: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 46 <= z.len() {
        if &z[i..i + 4] == b"PK\x01\x02" {
            let nlen = u16::from_le_bytes([z[i + 28], z[i + 29]]) as usize;
            let elen = u16::from_le_bytes([z[i + 30], z[i + 31]]) as usize;
            let clen = u16::from_le_bytes([z[i + 32], z[i + 33]]) as usize;
            if i + 46 + nlen <= z.len() {
                out.push(String::from_utf8_lossy(&z[i + 46..i + 46 + nlen]).into_owned());
            }
            i += 46 + nlen + elen + clen;
        } else {
            i += 1;
        }
    }
    out
}

/// The embedded-objects chunk (`0x03043054`): the zip of custom items a map
/// carries inside itself. Returns (zip bytes, entry names).
pub fn embedded_zip(body: &[u8]) -> Option<(usize, Vec<String>)> {
    let (_, _, payload, size) = crate::gbx::all_skip_chunks(body)
        .into_iter()
        .find(|(cid, _, _, _)| *cid == 0x0304_3054)?;
    let seg = &body[payload..(payload + size).min(body.len())];
    let z = seg.windows(4).position(|w| w == b"PK\x03\x04")?;
    Some((seg.len() - z, zip_names(&seg[z..])))
}

/// One map's declared facts, in the order they are read out of the file.
pub struct MapHeader {
    pub path: String,
    pub bytes: u64,
    pub gbxver: u16,
    pub class: u32,
    pub nodes: u32,
    pub extrefs: u32,
    pub ref_names: Vec<String>,
    pub chunks: Vec<(u32, usize)>,
    pub uid: String,
    /// `authortime` from the header XML, in MILLISECONDS. The author time is a
    /// number IN THE MAP FILE — which is what makes it a legitimate yardstick
    /// for a project that may not consult a human ghost for anything. Print it
    /// as seconds with a decimal.
    pub authortime: String,
    pub gold: String,
    pub silver: String,
    pub bronze: String,
    pub title: String,
    pub exever: String,
    pub exebuild: String,
    pub author: String,
    pub name: String,
    pub envir: String,
    pub mood: String,
    pub maptype: String,
    pub mapstyle: String,
    pub validated: String,
    pub nblocks_declared: String,
    /// `lightmap="N"` — the baked-lighting version the CLIENT must load. The
    /// dedicated server never reads it, so it is exactly the kind of field that
    /// can separate a map that simulates from a map that will not open.
    pub lightmap: String,
    /// `hasghostblocks="1"` — drive-through blocks.
    pub ghostblocks: String,
    pub displaycost: String,
    pub deps: Vec<String>,
    pub blocks_u: usize,
    pub blocks_b: usize,
    pub items: usize,
    pub models: usize,
    pub zip_bytes: usize,
    pub zip_entries: Vec<String>,
    pub thumb_bytes: usize,
}

impl MapHeader {
    /// How many entries of the embedded zip are custom **BLOCKS** rather than
    /// items. A `.Block.Gbx` is a different thing from a `.Item.Gbx` to the
    /// editor, which is why it is counted separately.
    pub fn zip_blocks(&self) -> usize {
        self.zip_entries.iter().filter(|z| z.ends_with(".Block.Gbx")).count()
    }
}

/// `attr`, for the self-test: the selftest asserts WHICH TAG the name comes
/// off, which is the thing the audit's bug was in.
pub fn attr_pub(xml: &str, tag: &str, name: &str) -> Option<String> {
    attr(xml, tag, name)
}

/// A map's LAP fields, from all three places the game keeps them (2026-12-09, the first multilap map of
/// the Altered BIG Cup sync — BTC 2026 - 05 "Darude Sandworm", a RoadDirtMultilap start/finish):
/// the header chunk 0x03043002 (v13+: isLapRace at +25, nbCheckpoints at +49, nbLaps at +53), the body
/// chunk 0x03043018 (isLapRace u32, nbLaps u32) and the header XML's `nblaps`. A conversion must carry
/// every one of them unchanged (`same_laps`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Laps {
    pub header_lap_race: Option<bool>,
    pub header_laps: Option<u32>,
    pub header_checkpoints: Option<u32>,
    pub body_lap_race: Option<bool>,
    pub body_laps: Option<u32>,
    pub xml_laps: Option<String>,
}

impl Laps {
    /// "lap race yes · 1 lap(s)" style, every source shown when they disagree.
    pub fn describe(&self) -> String {
        let yn = |b: Option<bool>| b.map(|b| if b { "yes" } else { "no" }).unwrap_or("-");
        let n = |v: Option<u32>| v.map(|v| v.to_string()).unwrap_or_else(|| "-".into());
        format!("lap race {} (body {})  laps {} (body {}, xml {})  checkpoints {}", yn(self.header_lap_race), yn(self.body_lap_race), n(self.header_laps), n(self.body_laps), self.xml_laps.clone().unwrap_or_else(|| "-".into()), n(self.header_checkpoints))
    }
    /// The fields a conversion must keep: lap race + lap count everywhere (the checkpoint count of the
    /// header is the game's own bookkeeping and is left out).
    pub fn same_laps(&self, other: &Laps) -> bool {
        self.header_lap_race == other.header_lap_race && self.header_laps == other.header_laps && self.body_lap_race == other.body_lap_race && self.body_laps == other.body_laps && self.xml_laps == other.xml_laps
    }
}

pub fn laps(path: &str) -> Result<Laps, String> {
    let g = Gbx::load(std::path::Path::new(path)).map_err(|e| format!("{path}: {e}"))?;
    let chunks = user_chunks(&g.user_data).unwrap_or_default();
    let u32_at = |d: &[u8], o: usize| d.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let (mut header_lap_race, mut header_laps, mut header_checkpoints) = (None, None, None);
    if let Some(c) = chunks.iter().find(|c| c.id == 0x0304_3002) {
        if c.data.first().copied().unwrap_or(0) >= 13 {
            header_lap_race = u32_at(&c.data, 25).map(|v| v != 0);
            header_checkpoints = u32_at(&c.data, 49);
            header_laps = u32_at(&c.data, 53);
        }
    }
    let (mut body_lap_race, mut body_laps) = (None, None);
    if let Some(&(_, _, payload, size)) = crate::gbx::all_skip_chunks(&g.body).iter().find(|(cid, ..)| *cid == 0x0304_3018) {
        if size >= 8 {
            body_lap_race = u32_at(&g.body, payload).map(|v| v != 0);
            body_laps = u32_at(&g.body, payload + 4);
        }
    }
    let xml = header_xml(&chunks).unwrap_or_default();
    Ok(Laps { header_lap_race, header_laps, header_checkpoints, body_lap_race, body_laps, xml_laps: attr(&xml, "desc", "nblaps") })
}

pub fn read(path: &str) -> Result<MapHeader, String> {
    let g = Gbx::load(std::path::Path::new(path)).map_err(|e| format!("{path}: {e}"))?;
    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let chunks = user_chunks(&g.user_data).unwrap_or_default();
    let xml = header_xml(&chunks).unwrap_or_default();
    let (extrefs, ref_names) = ref_entries(&g);
    let m = crate::map::MapFile::load(std::path::Path::new(path));
    let mut models: Vec<&str> = m.items.iter().map(|i| i.model.as_str()).collect();
    models.sort_unstable();
    models.dedup();
    let (zip_bytes, zip_entries) = embedded_zip(&g.body).unwrap_or((0, Vec::new()));
    let thumb = chunks.iter().find(|c| c.id == 0x0304_3007).map(|c| c.data.len()).unwrap_or(0);
    let get = |t: &str, a: &str| attr(&xml, t, a).unwrap_or_else(|| "-".into());
    Ok(MapHeader {
        path: path.to_string(),
        bytes,
        gbxver: g.version,
        class: g.class_id,
        nodes: g.num_nodes,
        extrefs,
        ref_names,
        chunks: chunks.iter().map(|c| (c.id, c.data.len())).collect(),
        uid: get("ident", "uid"),
        authortime: get("times", "authortime"),
        gold: get("times", "gold"),
        silver: get("times", "silver"),
        bronze: get("times", "bronze"),
        title: get("header", "title"),
        exever: get("header", "exever"),
        exebuild: get("header", "exebuild"),
        author: get("ident", "author"),
        // The map's own declared NAME lives on `<ident>`, beside the uid and
        // the author — NOT on `<desc>`. This read said `desc` until the
        // 2026-08-25 name audit, so every map printed `name -` and nothing in
        // this repo was ever checked against the name the file declares. That
        // is how "The Magnet Trial" — a title we invented from 186935's skin
        // dependencies — got published for a map whose header says
        // `[object Object]`.
        name: get("ident", "name"),
        envir: get("desc", "envir"),
        mood: get("desc", "mood"),
        maptype: get("desc", "maptype"),
        mapstyle: get("desc", "mapstyle"),
        validated: get("desc", "validated"),
        nblocks_declared: get("desc", "nblocks"),
        lightmap: get("header", "lightmap"),
        ghostblocks: get("desc", "hasghostblocks"),
        displaycost: get("desc", "displaycost"),
        deps: deps(&xml),
        blocks_u: m.blocks.len(),
        blocks_b: m.baked.len(),
        items: m.items.len(),
        models: models.len(),
        zip_bytes,
        zip_entries,
        thumb_bytes: thumb,
    })
}

/// `tmmaps header MAP --set-flag NAME=V --out F`: flip a ONE-CHARACTER attribute in
/// the header XML in place (same length, so nothing moves). Written for the
/// 2026-09-13 bisect of "a map the editor saved after importing a MediaTracker
/// ghost will not enter a playground": `hasghostblocks="1"` is the flag the save
/// sets, and the question is whether the GAME reads it.
pub fn set_flag(args: &[String]) {
    let path = std::path::Path::new(&args[2]);
    let spec = crate::cli::flag(args, "--set-flag").unwrap_or_else(|| crate::cli::die("tmmaps header MAP --set-flag NAME=V --out F"));
    let out = crate::cli::flag(args, "--out").unwrap_or_else(|| crate::cli::die("--out F"));
    let (name, val) = spec.split_once('=').unwrap_or_else(|| crate::cli::die("--set-flag NAME=V"));
    if val.len() != 1 {
        crate::cli::die("--set-flag takes a ONE-character value (the edit must not resize the header)");
    }
    let mut m = crate::map::MapFile::load(path);
    let pat = format!("{name}=\"");
    let hay = m.gbx.user_data.clone();
    let at = hay.windows(pat.len()).position(|w| w == pat.as_bytes()).unwrap_or_else(|| crate::cli::die(&format!("{}: no {name}=\"…\" in the header XML", path.display())));
    let vat = at + pat.len();
    let old = hay[vat] as char;
    if hay[vat + 1] != b'"' {
        crate::cli::die(&format!("{name} is not a one-character attribute in this header"));
    }
    m.gbx.user_data[vat] = val.as_bytes()[0];
    m.write_to(std::path::Path::new(out)).unwrap_or_else(|e| crate::cli::die(&format!("{out}: {e}")));
    let back = crate::map::MapFile::load(std::path::Path::new(out));
    let now = back.gbx.user_data[vat] as char;
    if now != val.chars().next().unwrap() {
        crate::cli::die(&format!("{out}: the flag reads back as {now:?}, not {val:?}"));
    }
    println!("wrote {out}: header {name} {old:?} -> {now:?}");
}

pub fn cmd(args: &[String]) {
    if crate::cli::flag(args, "--set-flag").is_some() {
        return set_flag(args);
    }
    if crate::cli::has(args, "--strip-deps") {
        return strip_deps(args);
    }
    let mut paths: Vec<String> = Vec::new();
    let mut tsv = false;
    let mut want_xml = false;
    let mut names = false;
    for a in &args[2..] {
        match a.as_str() {
            "--tsv" => tsv = true,
            "--xml" => want_xml = true,
            "--names" => names = true,
            "--set-flag" | "--out" => {}
            s if s.starts_with("--set-flag=") || s.starts_with("--out=") => {}
            s if s.starts_with("--") => {
                eprintln!("tmmaps header: unknown option `{s}`");
                std::process::exit(2);
            }
            s => paths.push(s.to_string()),
        }
    }
    if paths.is_empty() {
        eprintln!("usage: tmmaps header MAP [MAP ...] [--tsv] [--xml] [--names]");
        std::process::exit(2);
    }

    if want_xml {
        for p in &paths {
            let g = match Gbx::load(std::path::Path::new(p)) {
                Ok(g) => g,
                Err(e) => {
                    eprintln!("{p}: {e}");
                    std::process::exit(1);
                }
            };
            let chunks = user_chunks(&g.user_data).unwrap_or_default();
            println!("=== {p}");
            println!("{}", header_xml(&chunks).unwrap_or_else(|| "(no XML chunk)".into()));
        }
        return;
    }

    if names {
        // The identity audit view: what the FILE says it is. One row per map,
        // uid first so it can be joined against trackmania.io — which is the
        // only independent check on a name, since every other document in this
        // repo is one we wrote ourselves.
        //
        // A map that fails to parse is a LOUD row here, not a skipped one: an
        // absent artefact must never read as agreement.
        println!("path\tuid\tname\trawname\tauthorid\tauthortime");
        let mut bad = 0;
        for p in &paths {
            match read(p) {
                Ok(h) => println!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    h.path, h.uid, strip_fmt(&h.name), h.name, h.author,
                    crate::secs::secs_str(&h.authortime)
                ),
                Err(e) => {
                    bad += 1;
                    println!("{p}\tERROR\tERROR\tERROR\tERROR\t-");
                    eprintln!("{e}");
                }
            }
        }
        if bad > 0 {
            std::process::exit(1);
        }
        return;
    }

    let mut hs = Vec::new();
    for p in &paths {
        match read(p) {
            Ok(h) => hs.push(h),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }

    if tsv {
        // Label each row by its PARENT directory as well as its file name: the
        // corpus stores most maps as `<id>/map.Map.Gbx`, so a bare base name
        // collapses every row to the same string.
        let label = |p: &str| -> String {
            let mut it = p.rsplit('/');
            let base = it.next().unwrap_or(p);
            match it.next() {
                Some(dir) => format!("{dir}/{base}"),
                None => base.to_string(),
            }
        };
        println!(
            "map\tbytes\tauthortime\tgbxver\tnodes\textrefs\thdrchunks\ttitle\texever\texebuild\tenvir\tmood\tmaptype\tmapstyle\tvalidated\tlightmap\tghostblocks\tdisplaycost\tblocks_u\tblocks_b\titems\tmodels\tdeps\tzip_bytes\tzip_files\tzip_blocks\tthumb"
        );
        for h in &hs {
            println!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                label(&h.path), h.bytes, crate::secs::secs_str(&h.authortime), h.gbxver, h.nodes, h.extrefs, h.chunks.len(),
                h.title, h.exever, h.exebuild, h.envir, h.mood, h.maptype, h.mapstyle,
                h.validated, h.lightmap, h.ghostblocks, h.displaycost, h.blocks_u, h.blocks_b, h.items, h.models,
                h.deps.len(), h.zip_bytes, h.zip_entries.len(), h.zip_blocks(), h.thumb_bytes
            );
        }
        if hs.len() > 1 {
            // A difference only one map has is a lead; one several share is not.
            let col = |f: &dyn Fn(&MapHeader) -> String| {
                let mut v: Vec<String> = hs.iter().map(f).collect();
                v.sort();
                v.dedup();
                v
            };
            println!();
            println!("# distinct values across {} maps", hs.len());
            for (name, f) in [
                ("gbxver", &(|h: &MapHeader| h.gbxver.to_string()) as &dyn Fn(&MapHeader) -> String),
                ("extrefs", &|h: &MapHeader| h.extrefs.to_string()),
                ("hdrchunks", &|h: &MapHeader| h.chunks.len().to_string()),
                ("title", &|h: &MapHeader| h.title.clone()),
                ("exever", &|h: &MapHeader| h.exever.clone()),
                ("exebuild", &|h: &MapHeader| h.exebuild.clone()),
                ("envir", &|h: &MapHeader| h.envir.clone()),
                ("maptype", &|h: &MapHeader| h.maptype.clone()),
                ("mapstyle", &|h: &MapHeader| h.mapstyle.clone()),
                ("validated", &|h: &MapHeader| h.validated.clone()),
                ("lightmap", &|h: &MapHeader| h.lightmap.clone()),
                ("ghostblocks", &|h: &MapHeader| h.ghostblocks.clone()),
                ("deps", &|h: &MapHeader| h.deps.len().to_string()),
                ("zip_files", &|h: &MapHeader| h.zip_entries.len().to_string()),
                ("zip_blocks", &|h: &MapHeader| h.zip_blocks().to_string()),
            ] {
                let v = col(f);
                println!("{name}\t{}", v.join(" | "));
            }
        }
        return;
    }

    for h in &hs {
        println!("=== {}  {} bytes", h.path, h.bytes);
        println!(
            "  container   gbx v{}  class 0x{:08X}  nodes {}  extrefs {}",
            h.gbxver, h.class, h.nodes, h.extrefs
        );
        for n in &h.ref_names {
            println!("              extref: {n}");
        }
        print!("  hdr chunks ");
        for (id, sz) in &h.chunks {
            print!(" 0x{id:08X}:{sz}");
        }
        println!();
        let plain = strip_fmt(&h.name);
        println!("  ident       uid {}  author {}  name {}", h.uid, h.author, plain);
        if plain != h.name {
            println!("              name (raw, with markup) {}", h.name);
        }
        println!(
            "  times       author {}  gold {}  silver {}  bronze {}",
            crate::secs::secs_str(&h.authortime),
            crate::secs::secs_str(&h.gold),
            crate::secs::secs_str(&h.silver),
            crate::secs::secs_str(&h.bronze)
        );
        println!(
            "  title       {}  exever {}  exebuild {}",
            h.title, h.exever, h.exebuild
        );
        println!(
            "  desc        envir {}  mood {}  maptype {}  mapstyle {}  validated {}  nblocks(declared) {}",
            h.envir, h.mood, h.maptype, h.mapstyle, h.validated, h.nblocks_declared
        );
        if let Ok(l) = laps(&h.path) {
            println!("  laps        {}", l.describe());
        }
        println!(
            "  body        blocks {} unbaked + {} baked  items {} ({} distinct models)",
            h.blocks_u, h.blocks_b, h.items, h.models
        );
        println!(
            "  embedded    zip {} bytes, {} file(s)   thumbnail {} bytes",
            h.zip_bytes,
            h.zip_entries.len(),
            h.thumb_bytes
        );
        for z in h.zip_entries.iter().take(40) {
            println!("              {z}");
        }
        if h.zip_entries.len() > 40 {
            println!("              … {} more", h.zip_entries.len() - 40);
        }
        if h.deps.is_empty() {
            println!("  deps        none declared");
        } else {
            println!("  deps        {}", h.deps.len());
            for d in &h.deps {
                println!("              {d}");
            }
        }
    }
}

/// The (ident, author) an item file declares in its header chunk 0x2E001003
/// (collector ident: lookback id version, id string, collection, author).
/// Read as the first two lookback strings of the user data after the ids
/// version word -- enough for the items we embed (fresh lookback table).
pub fn item_ident_author(bytes: &[u8]) -> Option<(String, String)> {
    let g = Gbx::parse(bytes);
    let ud = &g.user_data;
    let n = u32::from_le_bytes(ud[0..4].try_into().ok()?) as usize;
    let mut data = 4 + n * 8;
    for i in 0..n {
        let o = 4 + i * 8;
        let id = u32::from_le_bytes(ud[o..o + 4].try_into().ok()?);
        let size = (u32::from_le_bytes(ud[o + 4..o + 8].try_into().ok()?) & 0x7fff_ffff) as usize;
        if id == 0x2E00_1003 {
            let mut r = data;
            let _ver = u32::from_le_bytes(ud[r..r + 4].try_into().ok()?); r += 4;
            // ident / author are lookback ids: 0x40000000 + inline string
            // pushes to the table, 0x40000001+ back-refs it. The old code
            // only accepted inline strings, so our own files (author ==
            // ident, written as back-ref 0x40000001 by Wr::id) came back as
            // the literal "#40000001" -- which the catalog then wrote into
            // the manifest/placement author, and the game instantiates such
            // items but never renders them (quads, grafts, T1-T4, 2026-09-05).
            // Resolve back-refs through the table like Rd::id does.
            let mut table: Vec<String> = Vec::new();
            let mut strings = Vec::new();
            // ident: id (lookback), collection (u32 id), author (lookback)
            for k in 0..3 {
                let w = u32::from_le_bytes(ud[r..r + 4].try_into().ok()?); r += 4;
                if k == 1 { continue; } // collection: plain id
                if w == 0xFFFF_FFFF {
                    strings.push(String::new());
                } else if (w >> 30) == 0 {
                    strings.push(format!("#{w:x}"));
                } else {
                    let idx = (w & 0x3FFF_FFFF) as usize;
                    if idx == 0 {
                        let l = u32::from_le_bytes(ud[r..r + 4].try_into().ok()?) as usize; r += 4;
                        let s = String::from_utf8_lossy(&ud[r..r + l]).to_string(); r += l;
                        table.push(s.clone());
                        strings.push(s);
                    } else if idx == 0x3FFF_FFFF {
                        strings.push(format!("#{w:x}"));
                    } else if let Some(s) = table.get(idx - 1) {
                        strings.push(s.clone());
                    } else {
                        strings.push(format!("#{w:x}"));
                    }
                }
            }
            return Some((strings[0].clone(), strings[1].clone()));
        }
        data += size;
    }
    None
}

/// A stored (uncompressed) zip with one more file appended.
/// Every entry of a zip (stored or deflated): (name, bytes).
pub fn zip_entries(zip: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut i = 0usize;
    while i + 30 <= zip.len() && &zip[i..i + 4] == b"PK\x03\x04" {
        let method = u16::from_le_bytes(zip[i + 8..i + 10].try_into().unwrap());
        let csize = u32::from_le_bytes(zip[i + 18..i + 22].try_into().unwrap()) as usize;
        let nlen = u16::from_le_bytes(zip[i + 26..i + 28].try_into().unwrap()) as usize;
        let xlen = u16::from_le_bytes(zip[i + 28..i + 30].try_into().unwrap()) as usize;
        let fname = String::from_utf8_lossy(&zip[i + 30..i + 30 + nlen]).to_string();
        let start = i + 30 + nlen + xlen;
        if start + csize > zip.len() {
            break;
        }
        let data = match method {
            0 => zip[start..start + csize].to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec(&zip[start..start + csize]).unwrap_or_default(),
            _ => Vec::new(),
        };
        files.push((fname, data));
        i = start + csize;
    }
    files
}

pub fn zip_add(zip: &[u8], name: &str, bytes: &[u8]) -> Vec<u8> {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    // parse local headers
    let mut i = 0usize;
    while i + 30 <= zip.len() && &zip[i..i + 4] == b"PK\x03\x04" {
        let method = u16::from_le_bytes(zip[i + 8..i + 10].try_into().unwrap());
        let csize = u32::from_le_bytes(zip[i + 18..i + 22].try_into().unwrap()) as usize;
        let nlen = u16::from_le_bytes(zip[i + 26..i + 28].try_into().unwrap()) as usize;
        let xlen = u16::from_le_bytes(zip[i + 28..i + 30].try_into().unwrap()) as usize;
        let fname = String::from_utf8_lossy(&zip[i + 30..i + 30 + nlen]).to_string();
        let start = i + 30 + nlen + xlen;
        let data = match method {
            0 => zip[start..start + csize].to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec(&zip[start..start + csize]).expect("inflate"),
            _ => panic!("zip method {method}"),
        };
        files.push((fname, data));
        i = start + csize;
    }
    files.push((name.to_string(), bytes.to_vec()));
    let map: std::collections::BTreeMap<String, Vec<u8>> = files.into_iter().collect();
    deflated_zip(&map)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// A zip with every entry deflated (method 8), as the game writes its own
/// embedded-item archives. The entries are compressed on every core (they
/// are independent; the archive is assembled in name order afterwards, so
/// the bytes are the same whatever the thread count): a 30 MB library took
/// 1.8 s of one core here, the longest phase of a `tiny-library` build once
/// the bakes ran in parallel (2026-09-22).
pub fn deflated_zip(files: &std::collections::BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let entries: Vec<(&String, &Vec<u8>)> = files.iter().collect();
    // (crc, deflate stream) per entry, in entry order
    let compressed: Vec<(u32, Vec<u8>)> = {
        let n = entries.len();
        let workers = std::thread::available_parallelism().map(|w| w.get()).unwrap_or(1).min(32).min(n.max(1));
        if workers <= 1 {
            entries.iter().map(|(_, data)| (crc32(data), miniz_oxide::deflate::compress_to_vec(data, deflate_level()))).collect()
        } else {
            let next = std::sync::atomic::AtomicUsize::new(0);
            let slots: Vec<std::sync::Mutex<Option<(u32, Vec<u8>)>>> = (0..n).map(|_| std::sync::Mutex::new(None)).collect();
            std::thread::scope(|s| {
                for _ in 0..workers {
                    s.spawn(|| loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= n {
                            break;
                        }
                        let data = entries[i].1;
                        let r = (crc32(data), miniz_oxide::deflate::compress_to_vec(data, deflate_level()));
                        *slots[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                    });
                }
            });
            slots.into_iter().map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()).expect("every entry compressed")).collect()
        }
    };
    let mut out = Vec::new();
    let mut central = Vec::new();
    for ((name, data), (crc, comp)) in entries.iter().zip(&compressed) {
        let off = out.len() as u32;
        let n = name.as_bytes();
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&[20, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(n.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(n);
        out.extend_from_slice(comp);
        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(n.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0u8; 8]);
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&off.to_le_bytes());
        central.extend_from_slice(n);
    }
    let cd_off = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// `base` (an existing zip) with `added` entries APPENDED, stored: every pre-existing local
/// header + data byte-identical and in its original order (the game maps manifest row i to
/// zip entry i — Hugo's country Flags maps crashed inside Nadeo's own TME item loader after a
/// BTreeMap re-sort put our carriers first, 2026-10-08), the central directory rebuilt from the
/// base's own central records (verbatim) plus ours. `added` is written in the given order.
pub fn append_stored_zip(base: &[u8], added: &[(String, Vec<u8>)]) -> Vec<u8> {
    if base.is_empty() {
        let m: std::collections::BTreeMap<String, Vec<u8>> = added.iter().cloned().collect();
        // a fresh archive keeps the caller's order too
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in added {
            push_stored(&mut out, &mut central, name, data);
        }
        let _ = m;
        return finish_zip(out, central, added.len());
    }
    // the base's end-of-central-directory record
    let eocd = (0..base.len().saturating_sub(21)).rev().find(|&i| &base[i..i + 4] == b"PK\x05\x06").expect("zip: no end-of-central-directory record");
    let n = u16::from_le_bytes([base[eocd + 10], base[eocd + 11]]) as usize;
    let cd_size = u32::from_le_bytes(base[eocd + 12..eocd + 16].try_into().unwrap()) as usize;
    let cd_off = u32::from_le_bytes(base[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
    let mut out = base[..cd_off].to_vec(); // every local entry, verbatim
    let mut central = base[cd_off..cd_off + cd_size].to_vec(); // the base's central records, verbatim
    for (name, data) in added {
        push_stored(&mut out, &mut central, name, data);
    }
    finish_zip(out, central, n + added.len())
}

fn push_stored(out: &mut Vec<u8>, central: &mut Vec<u8>, name: &str, data: &[u8]) {
    let off = out.len() as u32;
    let crc = crc32(data);
    let nb = name.as_bytes();
    out.extend_from_slice(b"PK\x03\x04");
    out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(nb);
    out.extend_from_slice(data);
    central.extend_from_slice(b"PK\x01\x02");
    central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    central.extend_from_slice(&crc.to_le_bytes());
    central.extend_from_slice(&(data.len() as u32).to_le_bytes());
    central.extend_from_slice(&(data.len() as u32).to_le_bytes());
    central.extend_from_slice(&(nb.len() as u16).to_le_bytes());
    central.extend_from_slice(&[0u8; 8]);
    central.extend_from_slice(&0u32.to_le_bytes());
    central.extend_from_slice(&off.to_le_bytes());
    central.extend_from_slice(nb);
}

fn finish_zip(mut out: Vec<u8>, central: Vec<u8>, n: usize) -> Vec<u8> {
    let cd_off = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(n as u16).to_le_bytes());
    out.extend_from_slice(&(n as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

pub fn stored_zip(files: &std::collections::BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    // DEFLATE entries with a valid DOS timestamp. Despite the name this writer no longer
    // stores: the client crashes importing a ghost whose skin zip has Store (method 0)
    // entries, and renders the same files Deflated (2026-09-14: QJ store+date -> crash,
    // QK deflate -> hill on screen). Every skin zip that ever rendered was Deflate.
    const DOS_TIME: [u8; 2] = 0x1000u16.to_le_bytes(); // 02:00:00
    const DOS_DATE: [u8; 2] = 0x5D2Eu16.to_le_bytes(); // 2026-09-14
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let off = out.len() as u32;
        let crc = crc32(data);
        let n = name.as_bytes();
        let packed = miniz_oxide::deflate::compress_to_vec(data, 6);
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&[20, 0, 0, 0, 8, 0]);
        out.extend_from_slice(&DOS_TIME);
        out.extend_from_slice(&DOS_DATE);
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(n.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(n);
        out.extend_from_slice(&packed);
        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 8, 0]);
        central.extend_from_slice(&DOS_TIME);
        central.extend_from_slice(&DOS_DATE);
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(n.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0u8; 8]);
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&off.to_le_bytes());
        central.extend_from_slice(n);
    }
    let cd_off = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// Rewrite an item's collection id in BOTH ident chunks (header 0x2E001003
/// and body 0x2E00100B). A map silently drops an embedded item whose ident
/// collection differs from its own (BlueBay maps are 0x1C, Stadium 0x1A):
/// "found but dropped", no dialog. Every item embedded into a map must go
/// through this with the map's collection.
pub fn set_ident_collection(bytes: &[u8], collection: u32) -> Vec<u8> {
    use crate::gbx::Reader;
    let mut g = Gbx::parse(bytes);
    let ud = g.user_data.clone();
    let n = u32::from_le_bytes(ud[0..4].try_into().unwrap()) as usize;
    let mut off = 4 + n * 8;
    let mut new_ud = ud.clone();
    for i in 0..n {
        let id = u32::from_le_bytes(ud[4 + i * 8..8 + i * 8].try_into().unwrap());
        let size = (u32::from_le_bytes(ud[8 + i * 8..12 + i * 8].try_into().unwrap()) & 0x7FFF_FFFF) as usize;
        if id == 0x2E001003 {
            let mut r = Reader::new(&ud[off..off + size]);
            r.u32(); // lookback version
            let w = r.u32();
            if (w & 0x3FFF_FFFF) == 0 && w != 0xFFFF_FFFF {
                r.string();
            }
            let at = off + r.o;
            new_ud[at..at + 4].copy_from_slice(&collection.to_le_bytes());
        }
        off += size;
    }
    g.user_data = new_ud;
    let mut body = g.body.clone();
    let pos = body.windows(4).position(|w| w == 0x2E00100Bu32.to_le_bytes()).expect("body ident chunk");
    let mut o = pos + 4;
    let w = u32::from_le_bytes(body[o..o + 4].try_into().unwrap());
    o += 4;
    if (w & 0x3FFF_FFFF) == 0 && w != 0xFFFF_FFFF {
        let l = u32::from_le_bytes(body[o..o + 4].try_into().unwrap()) as usize;
        o += 4 + l;
    }
    body[o..o + 4].copy_from_slice(&collection.to_le_bytes());
    g.body = body.clone();
    g.write_body_recompressed(&body)
}

// ---------------------------------------------------------------- game skins

/// The class id of `CPlugGameSkin`, and the id of the HEADER chunk a skinnable
/// model carries (items AND block infos: `RaceScreen6x1.Item.Gbx` declares
/// `Any\Advertisement6x1\`, the `TechnicsScreen155Straight` blockinfo
/// `Any\Advertisement16x9\`). This header chunk is the ONLY place the
/// declaration lives — the body's `SkinDirectory` fields (0x2E001010,
/// 0x2E00201E) stay empty in every Nadeo screen item — and it is what makes
/// the game feed the model's `Image` texture with the current in-game
/// advertisement (the campaign artwork) or with a placement's own skin file.
/// A model without it draws the material's default texture: the yellow
/// `RaceAd6x1.dds` "NADEO / TRACKMANIA" panel every tiny screen showed.
pub const GAME_SKIN_CHUNK: u32 = 0x090F_4000;

/// One texture slot of a game skin: `*Image` → `Stadium\Media\Texture\Image\
/// RaceAd6x1.dds` on the 6x1 screen (`*` = every material's `Image` sampler,
/// the file = the default texture the skin replaces).
#[derive(Clone, Debug, PartialEq)]
pub struct SkinFid {
    pub class: u32,
    pub name: String,
    pub file: String,
    pub flag: u32,
}

/// Header chunk 0x090F4000, read as: `u8 version` (8), `string dir` (the skin
/// folder under `Skins\`), `string parent`, `string u03`, `u8 count`, `count`
/// × `SkinFid`, then 16 trailing bytes (four words; items `0,0,0,1`, the
/// screen blockinfo `0,1,0,1`). Measured on every skinned Stadium item and
/// blockinfo (`mapgeom skins`), which all decode to the exact byte count.
#[derive(Clone, Debug, PartialEq)]
pub struct GameSkin {
    pub version: u8,
    pub dir: String,
    pub parent: String,
    pub u03: String,
    pub fids: Vec<SkinFid>,
    pub tail: Vec<u8>,
}

impl GameSkin {
    pub fn decode(payload: &[u8]) -> Option<GameSkin> {
        if payload.len() < 1 + 4 + 4 + 4 + 1 {
            return None;
        }
        let mut r = crate::gbx::Reader::new(payload);
        let version = r.u8();
        let mut string = |r: &mut crate::gbx::Reader| -> Option<String> {
            if r.o + 4 > payload.len() {
                return None;
            }
            let n = r.u32() as usize;
            if r.o + n > payload.len() {
                return None;
            }
            Some(String::from_utf8_lossy(r.bytes(n)).into_owned())
        };
        let dir = string(&mut r)?;
        let parent = string(&mut r)?;
        let u03 = string(&mut r)?;
        if r.o >= payload.len() {
            return None;
        }
        let count = r.u8() as usize;
        let mut fids = Vec::with_capacity(count);
        for _ in 0..count {
            if r.o + 4 > payload.len() {
                return None;
            }
            let class = r.u32();
            let name = string(&mut r)?;
            let file = string(&mut r)?;
            if r.o + 4 > payload.len() {
                return None;
            }
            let flag = r.u32();
            fids.push(SkinFid { class, name, file, flag });
        }
        let tail = payload[r.o..].to_vec();
        Some(GameSkin { version, dir, parent, u03, fids, tail })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut b = vec![self.version];
        let put = |b: &mut Vec<u8>, s: &str| {
            b.extend_from_slice(&(s.len() as u32).to_le_bytes());
            b.extend_from_slice(s.as_bytes());
        };
        put(&mut b, &self.dir);
        put(&mut b, &self.parent);
        put(&mut b, &self.u03);
        b.push(self.fids.len() as u8);
        for f in &self.fids {
            b.extend_from_slice(&f.class.to_le_bytes());
            put(&mut b, &f.name);
            put(&mut b, &f.file);
            b.extend_from_slice(&f.flag.to_le_bytes());
        }
        b.extend_from_slice(&self.tail);
        b
    }

    /// One line: `dir | fids | tail`.
    pub fn summary(&self) -> String {
        let fids: Vec<String> = self.fids.iter().map(|f| format!("{:08X}:{}={}", f.class, f.name, f.file)).collect();
        let tail: Vec<String> = self.tail.chunks(4).map(|c| c.iter().map(|b| format!("{b:02x}")).collect::<String>()).collect();
        format!("v{} dir={} parent={:?} u03={:?} fids=[{}] tail={}", self.version, self.dir, self.parent, self.u03, fids.join(", "), tail.join(" "))
    }
}

/// The raw 0x090F4000 header chunk of any GBX file (item, blockinfo), if it
/// has one.
pub fn game_skin_chunk(bytes: &[u8]) -> Option<Vec<u8>> {
    let g = Gbx::parse(bytes);
    let chunks = user_chunks(&g.user_data)?;
    chunks.into_iter().find(|c| c.id == GAME_SKIN_CHUNK).map(|c| c.data)
}

/// The decoded skin declaration of a GBX file, if it has one.
pub fn game_skin(bytes: &[u8]) -> Option<GameSkin> {
    GameSkin::decode(&game_skin_chunk(bytes)?)
}

/// The file with its 0x090F4000 header chunk replaced (or inserted right
/// after the collector-description chunk 0x2E001003 and the icon 0x2E001004,
/// where Nadeo's items carry it). The body is untouched; the header table is
/// rebuilt. Uncompressed and compressed bodies both come back as they were.
pub fn set_game_skin_chunk(bytes: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut g = Gbx::parse(bytes);
    let mut chunks = user_chunks(&g.user_data).expect("header chunk table");
    if let Some(c) = chunks.iter_mut().find(|c| c.id == GAME_SKIN_CHUNK) {
        c.data = payload.to_vec();
    } else {
        let at = chunks
            .iter()
            .rposition(|c| c.id == 0x2E00_1003 || c.id == 0x2E00_1004)
            .map(|i| i + 1)
            .unwrap_or(0);
        chunks.insert(at, HChunk { id: GAME_SKIN_CHUNK, heavy: false, data: payload.to_vec() });
    }
    let mut ud = Vec::new();
    ud.extend_from_slice(&(chunks.len() as u32).to_le_bytes());
    for c in &chunks {
        ud.extend_from_slice(&c.id.to_le_bytes());
        ud.extend_from_slice(&((c.data.len() as u32) | if c.heavy { HEAVY } else { 0 }).to_le_bytes());
    }
    for c in &chunks {
        ud.extend_from_slice(&c.data);
    }
    g.user_data = ud;
    let body = g.body.clone();
    if g.comp.is_some() {
        g.write_body_recompressed(&body)
    } else {
        g.write_body_uncompressed(&body)
    }
}

// ---------------------------------------------------------------- file refs

/// A `FileRef` (a placement's skin `packDesc`, flags bit 2 of the v8 anchored
/// object tail): `u8 version`, then (v ≥ 3) a 32-byte checksum, `string path`
/// (`Skins\Stadium\LightColors\WhiteCold.dds` on Summer 15's 462 skinned
/// lights), `string url` (empty unless the skin was downloaded).
#[derive(Clone, Debug, PartialEq)]
pub struct FileRef {
    pub version: u8,
    pub checksum: [u8; 32],
    pub path: String,
    pub url: String,
}

impl FileRef {
    /// Decode at the start of `b`; returns the value and the bytes consumed.
    pub fn decode(b: &[u8]) -> Option<(FileRef, usize)> {
        let mut r = crate::gbx::Reader::new(b);
        if b.is_empty() {
            return None;
        }
        let version = r.u8();
        let mut checksum = [0u8; 32];
        if version >= 3 {
            if r.o + 32 > b.len() {
                return None;
            }
            checksum.copy_from_slice(r.bytes(32));
        }
        let mut string = |r: &mut crate::gbx::Reader| -> Option<String> {
            if r.o + 4 > b.len() {
                return None;
            }
            let n = r.u32() as usize;
            if r.o + n > b.len() {
                return None;
            }
            Some(String::from_utf8_lossy(r.bytes(n)).into_owned())
        };
        let path = string(&mut r)?;
        let url = if version >= 3 || !path.is_empty() { string(&mut r)? } else { String::new() };
        Some((FileRef { version, checksum, path, url }, r.o))
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut b = vec![self.version];
        if self.version >= 3 {
            b.extend_from_slice(&self.checksum);
        }
        b.extend_from_slice(&(self.path.len() as u32).to_le_bytes());
        b.extend_from_slice(self.path.as_bytes());
        b.extend_from_slice(&(self.url.len() as u32).to_le_bytes());
        b.extend_from_slice(self.url.as_bytes());
        b
    }
}

/// The embedded-objects zip itself (bytes) and its entry names, for a map that
/// is to be given MORE embedded items (`tmmaps lineup` on a tiny map: the
/// library must survive).
pub fn embedded_zip_bytes(body: &[u8]) -> Option<(Vec<u8>, Vec<String>)> {
    let (_, _, payload, size) = crate::gbx::all_skip_chunks(body)
        .into_iter()
        .find(|(cid, _, _, _)| *cid == 0x0304_3054)?;
    let seg = &body[payload..(payload + size).min(body.len())];
    let z = seg.windows(4).position(|w| w == b"PK\x03\x04")?;
    // the zip runs to the end of the inner block: 4 bytes of trailer follow
    // (the chunk's own tail); zip_add re-parses local headers, so a few
    // trailing bytes are harmless
    let zip = seg[z..].to_vec();
    let names = zip_names(&zip);
    Some((zip, names))
}

/// The deflate level of the embedded archive's entries: 6 (miniz_oxide's 10 is
/// an exhaustive search, ~2 % smaller at several times the compression time —
/// not what moves a map off the upload cap; the detail-level pick is).
pub const DEFLATE_LEVEL: u8 = 6;

/// `TINY_DEFLATE_LEVEL=N` (0..=10) over DEFLATE_LEVEL: the last 2 % for a map at the cap
/// (Giant Fall 2026 x4 map 21, 2026-11-24: 22.9 MB of items).
pub fn deflate_level() -> u8 {
    std::env::var("TINY_DEFLATE_LEVEL").ok().and_then(|v| v.parse::<u8>().ok()).map(|v| v.min(10)).unwrap_or(DEFLATE_LEVEL)
}

/// Every SUPPORT entry (not an `.Item.Gbx`: the .dds cut-out masks and diffuse maps, materials, prefabs) of `full`'s
/// embedded zip that `reduced` lacks, added to `reduced`'s zip; the manifest (item idents) is kept — support files need no
/// row. The editor's SaveMap rebuilds the archive with only the item files it uses, so a reduced scene it saved bakes with
/// OPAQUE alpha-tested cards on our side (g23: 566 items / 0 .dds vs 627 + 5; G2 + baker-5, 2026-09-28). `with_items` also
/// restores missing item files. Returns the names added; writes `out` only when something was added (else Ok(empty)).
pub fn restore_support_files(reduced: &std::path::Path, full: &std::path::Path, out: &std::path::Path, with_items: bool) -> Result<Vec<String>, String> {
    let mut m = crate::map::MapFile::load(reduced);
    let (mut zip, have) = embedded_zip_bytes(&m.gbx.body).ok_or_else(|| format!("{}: no embedded-objects zip", reduced.display()))?;
    let src = crate::map::MapFile::load(full);
    let (full_zip, _) = embedded_zip_bytes(&src.gbx.body).ok_or_else(|| format!("{}: no embedded-objects zip", full.display()))?;
    let have_lc: std::collections::BTreeSet<String> = have.iter().map(|n| n.replace('\\', "/").to_ascii_lowercase()).collect();
    let mut added: Vec<String> = Vec::new();
    for (name, bytes) in zip_entries(&full_zip) {
        let lc = name.replace('\\', "/").to_ascii_lowercase();
        if have_lc.contains(&lc) || bytes.is_empty() { continue; }
        if lc.ends_with(".item.gbx") && !with_items { continue; }
        zip = zip_add(&zip, &name, &bytes);
        added.push(name);
    }
    if added.is_empty() { return Ok(added); }
    let n_items = m.items.len();
    m.replace_embedded_zip_keep_manifest(&zip);
    m.write_to(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let m2 = crate::map::MapFile::load(out);
    if m2.items.len() != n_items { return Err(format!("{}: {} items after the restore, {} before", out.display(), m2.items.len(), n_items)); }
    Ok(added)
}

/// `tmmaps header MAP --strip-deps --out F`: blank the header XML's `<deps>…</deps>`
/// entries (same length, spaces — the header must not resize). A map whose sunk or
/// deleted items still advertise skin dependencies makes the client sit in an
/// "Updating data…" modal on load instead of opening the editor (2026-09-14, the
/// straight showcase map built from Summer 2025 - 02's Screen items).
pub fn strip_deps_in(m: &mut crate::map::MapFile) -> usize {
    let hay = m.gbx.user_data.clone();
    let find = |pat: &[u8], from: usize| hay[from..].windows(pat.len()).position(|w| w == pat).map(|p| p + from);
    let (Some(a), ) = (find(b"<deps>", 0),) else { return 0 };
    let Some(b) = find(b"</deps>", a) else { return 0 };
    let inner = a + "<deps>".len()..b;
    let n = inner.len();
    for i in inner {
        m.gbx.user_data[i] = b' ';
    }
    n
}

pub fn strip_deps(args: &[String]) {
    let path = std::path::Path::new(&args[2]);
    let out = crate::cli::flag(args, "--out").unwrap_or_else(|| crate::cli::die("--out F"));
    let mut m = crate::map::MapFile::load(path);
    let n = strip_deps_in(&mut m);
    m.write_to(std::path::Path::new(out)).unwrap_or_else(|e| crate::cli::die(&format!("{out}: {e}")));
    let back = crate::map::MapFile::load(std::path::Path::new(out));
    let xml = String::from_utf8_lossy(&back.gbx.user_data).to_string();
    if xml.contains("<dep ") {
        crate::cli::die(&format!("{out}: a <dep> survived"));
    }
    println!("wrote {out}: {n} bytes of <deps> blanked");
}
