//! Live engine states that ANY thread can drive.
//!
//! A node is a paused engine process on a socket of its own, so which thread
//! forks it does not matter. What does matter is which ROOT it descends from:
//! every process of one tree shares that tree's page-ownership locks in the
//! kernel, and 40 cores forking inside one tree queue on them. So there are
//! several roots, and a node can be MOVED to another one by re-simulating its
//! tape there. The move is checked bit for bit, which makes it a free
//! exactness control on every state the search keeps.

use forkoracle::car::{self, build128415 as b};
use forkoracle::forksrv::{parse_result, write_key, BranchReq, ForkServer, Rec};
use forkoracle::inputs::Inputs;
use forkoracle::layout::{Vis, VIS_LEN};
use forkoracle::procmem::Mem;
use forkoracle::tree::{Node, Tree};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// One tick of input.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Act {
    pub steer: i8,
    pub gas: bool,
    pub brake: bool,
}

impl Act {
    pub fn rec(self) -> Rec {
        Rec { steer: self.steer as f32 / 127.0, gas: self.gas as u8 as f32, brake: self.brake as u8 as f32 }
    }
}

/// The car at a tick boundary.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct State {
    pub q: [f32; 4], // w x y z
    pub p: [f32; 3],
    pub v: [f32; 3],
    pub w: [f32; 3],
    /// The engine's own count of credited gates, the finish included.
    pub cps: u32,
    pub rlvl: u8,
    pub rtype: u8,
    pub ground: bool,
    pub wheels: u8,
}

impl State {
    pub fn speed(&self) -> f32 {
        (self.v[0] * self.v[0] + self.v[1] * self.v[1] + self.v[2] * self.v[2]).sqrt()
    }
    /// A body axis in world coordinates: 0 = left, 1 = up, 2 = forward.
    pub fn axis(&self, k: usize) -> [f32; 3] {
        let [w, x, y, z] = self.q;
        match k {
            0 => [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + w * z), 2.0 * (x * z - w * y)],
            1 => [2.0 * (x * y - w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + w * x)],
            _ => [2.0 * (x * z + w * y), 2.0 * (y * z - w * x), 1.0 - 2.0 * (x * x + y * y)],
        }
    }
    fn body_bits(&self) -> Vec<u32> {
        self.q.iter().chain(&self.p).chain(&self.v).chain(&self.w).map(|f| f.to_bits()).collect()
    }
}

pub struct Root {
    srv: Mutex<ForkServer>,
    /// The first tick a tape may write here.
    pub from: usize,
    phy: u64,
    cps: u64,
    car: car::Car,
}

pub struct Engine {
    pub roots: Vec<Root>,
    pub start_offset_ms: i32,
    pub capacity: usize,
    work: PathBuf,
}

/// A paused engine holding `tape`.
pub struct Live {
    pub node: Node,
    pub root: usize,
    pub tape: Vec<Act>,
    pub st: State,
    /// Forks since the root. A fork copies its whole ancestry's page-ownership
    /// chain, so a deep node is a slow one; a move to a root resets it.
    pub depth: u32,
}

pub enum Out {
    Live(Live),
    /// The engine ended the run inside the macro: (time ms, gates).
    Ended(Option<i64>, Option<u32>),
}

/// A driver thread's own door. One branch in flight per door, so an arrival
/// never has to be matched to a request by order.
pub struct Door {
    tree: Tree,
    sock: String,
}

impl Engine {
    pub fn start(
        work: &Path,
        server: &Path,
        map: &Path,
        template: &Path,
        shim: &Path,
        reference: &Inputs,
        start_offset_ms: i32,
        n_roots: usize,
    ) -> Result<Engine, String> {
        std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
        let key = work.join("key.bin");
        write_key(&key, &reference.steer_u8());
        let ckpt = forkoracle::clock::ckpt_for_tick(0, start_offset_ms);
        let made: Vec<Result<Root, String>> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..n_roots)
                .map(|i| {
                    let (key, dir) = (&key, work.join(format!("r{i}")));
                    s.spawn(move || -> Result<Root, String> {
                        let mut srv = ForkServer::start(&dir, server, map, template, key, shim, ckpt)?;
                        let from = srv.boundary_tick(start_offset_ms)?;
                        let gas: Vec<u8> = reference.gas.iter().map(|&v| v as u8).collect();
                        forkoracle::layout::verify_tape(srv.pid(), srv.base, &reference.steer_u8(), &gas, &reference.brake_u8())?;
                        let c = car::locate(&srv)?;
                        Ok(Root { srv: Mutex::new(srv), from, phy: c.phy, cps: c.participant + car::CP_COUNT_IN_PARTICIPANT, car: c })
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("root thread panicked".into()))).collect()
        });
        let mut roots = Vec::new();
        for r in made {
            match r {
                Ok(r) => roots.push(r),
                Err(e) => eprintln!("root failed: {e}"),
            }
        }
        if roots.is_empty() {
            return Err("no root came up".into());
        }
        if roots.iter().any(|r| r.from != roots[0].from) {
            return Err("the roots stopped at different ticks".into());
        }
        Ok(Engine { roots, start_offset_ms, capacity: reference.len(), work: work.to_path_buf() })
    }

    pub fn from(&self) -> usize {
        self.roots[0].from
    }

    pub fn participant(&self, i: usize) -> u64 {
        self.roots[i].cps - car::CP_COUNT_IN_PARTICIPANT
    }

    pub fn car(&self, i: usize) -> &car::Car {
        &self.roots[i].car
    }

    pub fn root_pid(&self, i: usize) -> i32 {
        self.roots[i].srv.lock().unwrap().pid()
    }

    pub fn door(&self, i: usize) -> Result<Door, String> {
        let tree = Tree::new(&self.work.join(format!("d{i}")))?;
        let sock = tree.sock_path();
        Ok(Door { tree, sock })
    }

    fn read(&self, pid: i32, root: usize) -> Result<State, String> {
        let r = &self.roots[root];
        let mut m = Mem::open(pid).ok_or("cannot open the node's memory")?;
        let mut get = |a: u64, n: usize| m.read(a, n).ok_or_else(|| format!("cannot read {n} bytes at {a:#x}"));
        let c = get(r.phy + b::QUAT_IN_PHY, 0x34)?;
        let vis = Vis::decode(&get(r.phy + b::VIS_POST_IN_PHY, VIS_LEN)?, 0, 0);
        let cps = u32::from_le_bytes(get(r.cps, 4)?.try_into().unwrap());
        let f = |o: usize| f32::from_le_bytes(c[o..o + 4].try_into().unwrap());
        Ok(State {
            q: [f(0), f(4), f(8), f(12)],
            p: [f(16), f(20), f(24)],
            v: [f(28), f(32), f(36)],
            w: [f(40), f(44), f(48)],
            cps,
            rlvl: vis.reactor_lvl,
            rtype: vis.reactor_type,
            ground: vis.ground_contact,
            wheels: vis.wheel_contact.iter().enumerate().map(|(i, &c)| (c as u8) << i).sum(),
        })
    }

    /// Fork, append `add` after `prefix`, run it, pause. `parent` = None forks
    /// the root, and then `prefix` is part of what is simulated.
    fn branch(&self, door: &mut Door, root: usize, parent: Option<&mut Node>, prefix: &[Act], add: &[Act]) -> Result<Out, String> {
        let from0 = self.from();
        let depth = 1;
        let (from, recs): (usize, Vec<Rec>) = match parent {
            Some(_) => (from0 + prefix.len(), add.iter().map(|a| a.rec()).collect()),
            None => (from0, prefix.iter().chain(add).map(|a| a.rec()).collect()),
        };
        let req = BranchReq {
            from,
            recs: &recs,
            stop_after: recs.len() as u64,
            sock: &door.sock,
            trace_path: "",
            segs: &[],
            sample_stride: 1,
            sample_max: 0,
            key: (0, 1),
            watched: false,
        };
        let mut parent = parent;
        let pid = match parent.as_deref_mut() {
            Some(n) => n.branch(&req)?,
            None => self.roots[root].srv.lock().unwrap().branch(&req)?,
        };
        let t0 = std::time::Instant::now();
        let node = loop {
            match door.tree.accept_any(5)? {
                Some(n) if n.pid == pid => break Some(n),
                Some(mut n) => {
                    door.tree.reaped(n.pid);
                    n.destroy(); // a late arrival nobody is waiting for
                }
                None => {
                    if !Path::new(&format!("/proc/{pid}")).exists() {
                        break door.tree.accept_any(0)?;
                    }
                    if t0.elapsed().as_secs() > 60 {
                        return Err(format!("node {pid} neither arrived nor exited in 60 s"));
                    }
                }
            }
        };
        let Some(mut node) = node else {
            // The engine ended the run inside the macro. Ask for its verdict.
            let json = match parent {
                Some(n) => n.run(from, &recs)?,
                None => self.roots[root].srv.lock().unwrap().run(from, &recs),
            };
            let (t, c) = parse_result(&json);
            return Ok(Out::Ended(t, c));
        };
        // The Node owns its process from here: a list of pids that outlives
        // them is a list of somebody else's processes once pids wrap.
        door.tree.reaped(pid);
        node.adopt_clock_boundary(self.start_offset_ms);
        let st = self.read(pid, root)?;
        let mut tape = Vec::with_capacity(prefix.len() + add.len());
        tape.extend_from_slice(prefix);
        tape.extend_from_slice(add);
        Ok(Out::Live(Live { node, root, tape, st, depth }))
    }

    pub fn extend(&self, door: &mut Door, live: &mut Live, add: &[Act]) -> Result<Out, String> {
        let d = live.depth + 1;
        Ok(match self.branch(door, live.root, Some(&mut live.node), &live.tape, add)? {
            Out::Live(l) => Out::Live(Live { depth: d, ..l }),
            e => e,
        })
    }

    /// A state from its tape alone, in the tree of `root`.
    pub fn replay(&self, door: &mut Door, root: usize, tape: &[Act]) -> Result<Out, String> {
        self.branch(door, root, None, tape, &[])
    }

    /// Move a state to another root, and prove it is the same state.
    pub fn migrate(&self, door: &mut Door, live: Live, root: usize) -> Result<Live, String> {
        match self.replay(door, root, &live.tape)? {
            Out::Live(n) if n.st.body_bits() == live.st.body_bits() => Ok(n),
            Out::Live(n) => Err(format!(
                "MOVED STATE DIFFERS after {} ticks: {:?} vs {:?}",
                live.tape.len(), n.st.p, live.st.p
            )),
            Out::Ended(t, c) => Err(format!("moved state ended: {t:?} {c:?}")),
        }
    }
}
