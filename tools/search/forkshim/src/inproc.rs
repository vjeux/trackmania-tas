//! IN-PROCESS SAVESTATES: a worker that saves and restores the engine inside
//! one process, so a branch costs a memcpy and not a fork.
//!
//! A fork child is single-threaded and, between two entries of the tick
//! function, everything the simulation is made of is the memory it wrote since
//! the fork, plus its stack. Measured: ~110 pages after 15 s of driving, against
//! 38 000 the fork has to duplicate.
//!
//! * All private writable memory is made read-only once. The first write to a
//!   page faults, the handler keeps a copy of the page as it was (its BASE) and
//!   opens it. A page is opened once per process, then never faults again.
//! * A state is: the open pages, the stack from the hook to its top, and rsp.
//! * Every worker is forked from the SAME stopped root, so addresses and base
//!   pages agree and a state saved by one worker restores in any other.
//! * The controller runs on a stack of its own and switches to the engine's.
//!   It never touches the libc heap, which is part of what it restores.

use super::*;
use std::sync::atomic::AtomicU32;

#[path = "../../forkoracle/src/inproc_wire.rs"]
pub mod wire;
use wire::*;

extern "C" {
    fn sigaltstack(ss: *const StackT, old: *mut StackT) -> c_int;
    fn syscall(n: i64, ...) -> i64;
    fn mallopt(p: c_int, v: c_int) -> c_int;
    fn malloc(n: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> c_int;
    fn dl_iterate_phdr(f: unsafe extern "C" fn(*const DlInfo, usize, *mut c_void) -> c_int, data: *mut c_void) -> c_int;
}

#[repr(C)]
struct DlInfo {
    addr: usize,
    name: *const c_char,
    phdr: *const [u64; 7],
    phnum: u16,
}

/// The writable segment `W` lives in: the shim's own data, bss included. The
/// kernel merges the bss with whatever anonymous memory sits next to it, so
/// leaving out "the region W is in" could leave out memory of the engine.
unsafe extern "C" fn my_data(i: *const DlInfo, _n: usize, out: *mut c_void) -> c_int {
    let me = &W as *const AtomicUsize as usize;
    for k in 0..(*i).phnum as usize {
        let p = &*(*i).phdr.add(k); // type|flags, off, vaddr, paddr, filesz, memsz, align
        if p[0] as u32 == 1 && (p[0] >> 32) & 2 != 0 {
            let a = (*i).addr + p[2] as usize;
            let b = a + p[5] as usize;
            if me >= a && me < b {
                *(out as *mut (usize, usize)) = (a & !(PAGE - 1), (b + PAGE - 1) & !(PAGE - 1));
                return 1;
            }
        }
    }
    0
}

/// The KERNEL writes to one page behind our back: the restartable-sequences
/// area in the thread block, on every preemption. Read-only, that write fails
/// on the way out of the kernel, and again while the SIGSEGV for it is being
/// delivered, so the process dies without a word. Hand the area back first.
unsafe fn drop_rseq() {
    let off = dlsym(std::ptr::null_mut(), b"__rseq_offset\0".as_ptr() as *const c_char) as *const isize;
    let size = dlsym(std::ptr::null_mut(), b"__rseq_size\0".as_ptr() as *const c_char) as *const u32;
    if off.is_null() || size.is_null() || *size == 0 {
        return;
    }
    let tp: usize;
    std::arch::asm!("mov {}, fs:0", out(reg) tp);
    let r = syscall(334, tp.wrapping_add_signed(*off), 32usize, 1usize, 0x5305_3053usize);
    if r != 0 {
        log(b"FKSHIM inproc: could not unregister rseq\n");
        _exit(93)
    }
}
#[repr(C)]
struct StackT {
    sp: *mut c_void,
    flags: c_int,
    size: usize,
}

const MAXU: usize = 4096;
const MAXR: usize = 128;

struct Worker {
    engine_rsp: usize,
    ctl_rsp: usize,
    left: u32,
    ran: u32,
    fell: bool,
    over: bool,
    trace: *mut Res,
    hdr: *mut Header,
    stack_top: usize,
    index: usize,
    nreg: usize,
    reg: [(usize, usize, usize); MAXR],
    /// dense page number -> index in the open list, plus one
    loc: *mut u32,
    n: usize,
    addr: [usize; MAXU],
    base: *mut u8,
    base_stack: *mut u8,
    base_rsp: usize,
}

static W: AtomicUsize = AtomicUsize::new(0);

#[inline]
unsafe fn w() -> &'static mut Worker {
    &mut *(W.load(Ordering::Relaxed) as *mut Worker)
}

pub fn active() -> bool {
    W.load(Ordering::Relaxed) != 0
}

#[unsafe(naked)]
unsafe extern "C" fn swtch(_from: *mut usize, _to: usize) {
    core::arch::naked_asm!(
        "push rbp", "push rbx", "push r12", "push r13", "push r14", "push r15",
        "sub rsp, 8", "stmxcsr [rsp]", "fnstcw [rsp + 4]",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        "ldmxcsr [rsp]", "fldcw [rsp + 4]", "add rsp, 8",
        "pop r15", "pop r14", "pop r13", "pop r12", "pop rbx", "pop rbp",
        "ret",
    )
}

unsafe fn page_id(w: &Worker, a: usize) -> Option<usize> {
    for r in &w.reg[..w.nreg] {
        if a >= r.0 && a < r.1 {
            return Some(r.2 + (a - r.0) / PAGE);
        }
    }
    None
}

/// Open a page for writing, keeping its base copy. Idempotent.
unsafe fn open_page(w: &mut Worker, pg: usize) -> usize {
    let id = match page_id(w, pg) {
        Some(i) => i,
        None => {
            log(b"FKSHIM inproc: a write outside the managed memory\n");
            _exit(93)
        }
    };
    let l = w.loc.add(id);
    if *l != 0 {
        return *l as usize - 1;
    }
    let i = w.n;
    if i >= MAXU {
        log(b"FKSHIM inproc: too many open pages\n");
        _exit(93)
    }
    std::ptr::copy_nonoverlapping(pg as *const u8, w.base.add(i * PAGE), PAGE);
    if mprotect(pg as *mut c_void, PAGE, PROT_RW) != 0 {
        log(b"FKSHIM inproc: mprotect failed\n");
        _exit(93)
    }
    w.addr[i] = pg;
    *l = i as u32 + 1;
    w.n = i + 1;
    i
}

unsafe extern "C" fn on_segv(_sig: c_int, info: *const u8, _ctx: *mut c_void) {
    let a = *(info.add(16) as *const usize);
    let w = w();
    let known = match page_id(w, a) {
        Some(i) => *w.loc.add(i) == 0,
        None => false,
    };
    if !known {
        logn(b"FKSHIM inproc: the engine faulted at ", a as u64);
        _exit(93)
    }
    open_page(w, a & !(PAGE - 1));
}

unsafe fn slot(w: &Worker, i: u32) -> *mut u8 {
    (w.hdr as *mut u8).add((*w.hdr).slots as usize + i as usize * SLOT_BYTES)
}

#[inline]
unsafe fn same_line(a: *const u8, b: *const u8) -> bool {
    use std::arch::x86_64::*;
    let mut acc = _mm_setzero_si128();
    for k in 0..4 {
        let (x, y) = (_mm_loadu_si128(a.add(16 * k) as *const __m128i), _mm_loadu_si128(b.add(16 * k) as *const __m128i));
        acc = _mm_or_si128(acc, _mm_xor_si128(x, y));
    }
    _mm_movemask_epi8(_mm_cmpeq_epi8(acc, _mm_setzero_si128())) == 0xffff
}

unsafe fn save(w: &mut Worker, i: u32) -> bool {
    let s = slot(w, i);
    let lo = w.engine_rsp & !(LINE - 1);
    if w.stack_top - lo > SLOT_STACK {
        return false;
    }
    let mut m = 0usize;
    let put = |m: &mut usize, a: usize| {
        let r = s.add(16 + *m * LINE_REC);
        *(r as *mut u64) = a as u64;
        std::ptr::copy_nonoverlapping(a as *const u8, r.add(8), LINE);
        *m += 1;
    };
    // Only what differs from the base: the open list is every page ANY state
    // of this worker ever wrote.
    for k in 0..w.n {
        let (pg, b) = (w.addr[k], w.base.add(k * PAGE));
        if memcmp(pg as *const c_void, b as *const c_void, PAGE) == 0 {
            continue;
        }
        if m + PAGE / LINE > SLOT_LINES {
            return false;
        }
        for o in (0..PAGE).step_by(LINE) {
            if !same_line((pg + o) as *const u8, b.add(o)) {
                put(&mut m, pg + o);
            }
        }
    }
    let base_lo = w.base_rsp & !(LINE - 1);
    for a in (lo..w.stack_top).step_by(LINE) {
        if a < base_lo || !same_line(a as *const u8, w.base_stack.add(a - base_lo)) {
            if m == SLOT_LINES {
                return false;
            }
            put(&mut m, a);
        }
    }
    *(s as *mut u64) = m as u64;
    *(s as *mut u64).add(1) = w.engine_rsp as u64;
    true
}

unsafe fn restore(w: &mut Worker, i: u32) {
    let base_lo = w.base_rsp & !(LINE - 1);
    if i != NONE {
        // Open what the state touches first, so that the base of each page is
        // known; then everything back to the base; then the lines.
        let s = slot(w, i);
        let n = *(s as *const u64) as usize;
        let mut last = 0;
        for k in 0..n {
            let a = *(s.add(16 + k * LINE_REC) as *const u64) as usize;
            let pg = a & !(PAGE - 1);
            if pg != last && (a < w.stack_top - SLOT_STACK || a >= w.stack_top) {
                open_page(w, pg);
                last = pg;
            }
        }
        base(w, base_lo);
        for k in 0..n {
            let r = s.add(16 + k * LINE_REC);
            std::ptr::copy_nonoverlapping(r.add(8), *(r as *const u64) as usize as *mut u8, LINE);
        }
        w.engine_rsp = *(s as *const u64).add(1) as usize;
    } else {
        base(w, base_lo);
        w.engine_rsp = w.base_rsp;
    }
}

unsafe fn base(w: &mut Worker, base_lo: usize) {
    std::ptr::copy_nonoverlapping(w.base_stack, base_lo as *mut u8, w.stack_top - base_lo);
    for k in 0..w.n {
        std::ptr::copy_nonoverlapping(w.base.add(k * PAGE), w.addr[k] as *mut u8, PAGE);
    }
}

unsafe fn read_state(w: &Worker) -> Res {
    let h = &*w.hdr;
    let mut r = Res::default();
    std::ptr::copy_nonoverlapping(h.body as *const u8, &mut r as *mut Res as *mut u8, 13 * 4);
    r.cps = *(h.cps as *const u32);
    r.finish = if h.total != 0 && r.cps >= h.total { w.ran } else { u32::MAX };
    r.ticks = w.ran;
    let v = |o: usize| *((h.vis as usize + o) as *const u32);
    r.air = [f32::from_bits(v(0x180)), f32::from_bits(v(0x184)), f32::from_bits(v(0x188))];
    let car = |o: usize| *((h.car as usize + o) as *const u32);
    (r.felt, r.until, r.deaf) = (car(0x13c8), car(0x13c0).wrapping_add(car(0x13cc)), car(0x13b0));
    let wet = (*((h.car as usize + 0x139c) as *const u32) != 0) as u32;
    let mut f = ((v(0x88) >> 20) & 1) << 4 | ((v(0x88) >> 19) & 1) << 5 | ((v(0x88) >> 18) & 1) << 6 | wet << 7 | (v(0x174) & 3) << 8 | (v(0x178) & 3) << 10;
    for k in 0..4 {
        f |= ((*((h.wheels as usize + 0xb8 * k + 0x30) as *const u32) != 0) as u32) << k;
    }
    r.flags = f | OK;
    r
}

/// Every entry of the tick function, on the engine's stack.
pub unsafe fn on_tick() {
    let w = w();
    w.ran += 1;
    let h = &*w.hdr;
    let y = *((h.body + 20) as *const f32);
    w.fell = !(y >= h.floor);
    if !w.trace.is_null() {
        *w.trace = read_state(w);
        w.trace = w.trace.add(1);
    }
    if w.ran >= w.left || w.fell || (h.total != 0 && *(h.cps as *const u32) >= h.total) {
        swtch(&mut w.engine_rsp, w.ctl_rsp);
    }
}

/// The END of a tick, for one question: did it credit the last gate? After the
/// finish the engine can leave the race without entering another tick, and what
/// it does then (unmapping, printing) is kernel state a memcpy cannot put back.
/// Here the tick is done and nothing else has happened yet.
unsafe extern "C" fn on_tail() {
    let w = w();
    let h = &*w.hdr;
    if h.total == 0 || *(h.cps as *const u32) < h.total {
        return;
    }
    w.ran += 1;
    w.over = true;
    if !w.trace.is_null() {
        *w.trace = read_state(w);
        w.trace = w.trace.add(1);
    }
    swtch(&mut w.engine_rsp, w.ctl_rsp);
}

/// Hook the last block of the tick loop: `mov ebx,[rbp-0x30]; mov [r14+0x48],
/// ebx; lea rdi,[rip+x]`, 14 bytes, nothing jumps into the middle of them.
unsafe fn install_tail() {
    let at = MODULE_BASE.load(Ordering::SeqCst) + TICK_CLOCK_WRITE_OFF;
    let b = std::slice::from_raw_parts(at as *const u8, 14).to_vec();
    if b[..7] != TICK_CLOCK_WRITE_SIGNATURE[..] || b[7..10] != [0x48, 0x8d, 0x3d] {
        log(b"FKSHIM inproc: the loop tail is not the code this was written for\n");
        _exit(93)
    }
    let lea = (at + 14).wrapping_add_signed(i32::from_le_bytes(b[10..14].try_into().unwrap()) as isize);
    let mut t: Vec<u8> = Vec::with_capacity(256);
    t.extend_from_slice(&[0x50, 0x51, 0x52, 0x56, 0x57, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53]);
    t.extend_from_slice(&[0x48, 0x81, 0xec, 0x88, 0x00, 0x00, 0x00]);
    t.extend_from_slice(&[0x48, 0xb8]);
    t.extend_from_slice(&(on_tail as *const () as u64).to_le_bytes());
    t.extend_from_slice(&[0xff, 0xd0]);
    t.extend_from_slice(&[0x48, 0x81, 0xc4, 0x88, 0x00, 0x00, 0x00]);
    t.extend_from_slice(&[0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58, 0x5f, 0x5e, 0x5a, 0x59, 0x58]);
    t.extend_from_slice(&b[..7]);
    t.extend_from_slice(&[0x48, 0xbf]); // the lea, as an absolute
    t.extend_from_slice(&(lea as u64).to_le_bytes());
    t.extend_from_slice(&[0xff, 0x25, 0x00, 0x00, 0x00, 0x00]);
    t.extend_from_slice(&((at + 14) as u64).to_le_bytes());
    let page = mmap(std::ptr::null_mut(), PAGE, 7, 0x22, -1, 0);
    let lo = at & !(PAGE - 1);
    if page as isize == -1 || mprotect(lo as *mut c_void, PAGE, 7) != 0 {
        log(b"FKSHIM inproc: cannot hook the loop tail\n");
        _exit(93)
    }
    std::ptr::copy_nonoverlapping(t.as_ptr(), page as *mut u8, t.len());
    let mut patch = [0xffu8, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    patch[6..].copy_from_slice(&(page as u64).to_le_bytes());
    std::ptr::copy_nonoverlapping(patch.as_ptr(), at as *mut u8, 14);
    mprotect(lo as *mut c_void, PAGE, PROT_READ_EXEC);
}

unsafe fn job(w: &mut Worker, j: usize) {
    let hp = w.hdr as *mut u8;
    let h = &*w.hdr;
    let jb = *(hp.add(h.jobs as usize) as *const Job).add(j);
    restore(w, jb.parent);
    let acts = (hp.add(h.acts as usize) as *const u32).add(jb.acts as usize);
    for i in 0..jb.n as usize {
        let r = h.input as usize + (jb.from as usize + i) * 32;
        open_page(w, r & !(PAGE - 1));
        let a = *acts.add(i);
        *((r + 4) as *mut f32) = (a as u8 as i8) as f32 / 127.0;
        *((r + 8) as *mut f32) = ((a >> 8) & 1) as f32;
        *((r + 12) as *mut f32) = ((a >> 9) & 1) as f32;
    }
    if jb.pose != NONE {
        let src = hp.add(h.poses as usize + jb.pose as usize * POSE_BYTES);
        for (to, from, n) in [(h.bodyrec as usize, 0usize, 88usize), (h.body as usize, 88, 52)] {
            open_page(w, to & !(PAGE - 1));
            open_page(w, (to + n - 1) & !(PAGE - 1));
            std::ptr::copy_nonoverlapping(src.add(from), to as *mut u8, n);
        }
    }
    let car = h.car as usize;
    if jb.patch != NONE {
        let src = hp.add(h.patches as usize + jb.patch as usize * PATCH_BYTES);
        for k in 0..CAR_BYTES / 4 {
            if *src.add(CAR_BYTES + k / 8) >> (k % 8) & 1 != 0 {
                open_page(w, (car + 4 * k) & !(PAGE - 1));
                *((car + 4 * k) as *mut u32) = *(src.add(4 * k) as *const u32);
            }
        }
    }
    w.left = jb.n;
    w.ran = 0;
    w.fell = false;
    w.trace = if jb.trace == NONE { std::ptr::null_mut() } else { (hp.add(h.trace as usize) as *mut Res).add(jb.trace as usize) };
    if jb.n > 0 {
        w.over = false;
        swtch(&mut w.ctl_rsp, w.engine_rsp);
    }
    let mut r = read_state(w);
    if w.fell {
        r.flags |= FELL;
    }
    if jb.n > 0 && w.over {
        r.flags |= ENDED;
    } else if jb.out != NONE && !save(w, jb.out) {
        r.flags = (r.flags & !OK) | TOO_BIG;
    }
    if jb.dump != NONE {
        std::ptr::copy_nonoverlapping(car as *const u8, hp.add(h.patches as usize + jb.dump as usize * PATCH_BYTES), CAR_BYTES);
    }
    *(hp.add(h.results as usize) as *mut Res).add(j) = r;
}

unsafe extern "C" fn controller() -> ! {
    let w = w();
    // The engine is parked in `start`: that is the base state.
    w.base_rsp = w.engine_rsp;
    if w.stack_top - w.base_rsp + LINE > SLOT_STACK {
        log(b"FKSHIM inproc: the engine's stack is too deep\n");
        _exit(93)
    }
    let base_lo = w.base_rsp & !(LINE - 1);
    std::ptr::copy_nonoverlapping(base_lo as *const u8, w.base_stack, w.stack_top - base_lo);
    for r in &w.reg[..w.nreg] {
        if mprotect(r.0 as *mut c_void, r.1 - r.0, 1) != 0 {
            log(b"FKSHIM inproc: cannot protect a region\n");
            _exit(93)
        }
    }
    // EVERY WORKER IS A COPY OF THIS ONE PROCESS, taken at this instruction. A
    // state is saved as its difference from the base, so the base has to be the
    // same in all of them. Forking each worker from the root did not give that:
    // the root allocates while it serves commands, so its heap differs from one
    // fork to the next, and a state moved between two such workers was a mix.
    let h = &*w.hdr;
    let count = w.index;
    let mut pids = [0i64; MAX_WORKERS];
    for i in 0..count {
        pids[i] = syscall(57 /* fork */);
        if pids[i] == 0 {
            w.index = i;
            work(w);
        }
    }
    loop {
        let mut st = 0i32;
        let p = syscall(61 /* wait4 */, -1i64, &mut st as *mut i32, 0i64, 0usize);
        if p <= 0 || h.quit.load(Ordering::SeqCst) != 0 {
            _exit(0)
        }
        let Some(i) = pids[..count].iter().position(|&x| x == p) else { continue };
        h.deaths.fetch_add(1, Ordering::SeqCst);
        // It takes its chunk with it: mark those jobs, count them done.
        let a = h.holds[i].swap(0, Ordering::AcqRel);
        if a > 0 {
            let n = h.njobs.load(Ordering::Acquire);
            let (a, b) = (a - 1, (a - 1 + h.chunk).min(n));
            for j in a..b {
                let r = &mut *((w.hdr as *mut u8).add(h.results as usize) as *mut Res).add(j as usize);
                if r.flags == 0 {
                    r.flags = DEAD;
                }
            }
            if h.done.fetch_add(b - a, Ordering::AcqRel) + (b - a) == n {
                h.finished.store(h.gen.load(Ordering::SeqCst), Ordering::Release);
                syscall(202, &h.finished as *const AtomicU32, 1, 64, 0usize, 0usize, 0u32);
            }
        }
        pids[i] = syscall(57);
        if pids[i] == 0 {
            w.index = i;
            work(w);
        }
    }
}

unsafe fn work(w: &mut Worker) -> ! {
    syscall(157 /* prctl */, 1 /* PDEATHSIG */, 9usize, 0usize, 0usize, 0usize);
    let h = &*w.hdr;
    // One BEHIND the current batch: a worker that replaces a dead one has to
    // join the batch in progress, or nobody is left to finish it.
    let mut gen = h.gen.load(Ordering::SeqCst).wrapping_sub(1);
    h.ready.fetch_add(1, Ordering::SeqCst);
    loop {
        let mut spin = 0u32;
        loop {
            let g = h.gen.load(Ordering::Acquire);
            if h.quit.load(Ordering::Relaxed) != 0 {
                _exit(0)
            }
            if g != gen {
                gen = g;
                break;
            }
            spin += 1;
            if spin > 2000 {
                let ts = [1i64, 0];
                syscall(202, &h.gen as *const AtomicU32, 0 /* FUTEX_WAIT, shared */, gen, ts.as_ptr(), 0usize, 0u32);
            } else {
                std::hint::spin_loop();
            }
        }
        loop {
            // The batch number travels with the job counter: a worker late from
            // the last batch must never take an index of the next one.
            let x = h.next.load(Ordering::Acquire);
            let n = h.njobs.load(Ordering::Acquire);
            let a = x & 0xffff_ffff;
            if (x >> 32) as u32 != gen || a >= n {
                break;
            }
            if h.next.compare_exchange_weak(x, x + h.chunk, Ordering::AcqRel, Ordering::Relaxed).is_err() {
                continue;
            }
            h.holds[w.index].store(a + 1, Ordering::Release);
            let b = (a + h.chunk).min(n);
            for j in a..b {
                job(w, j as usize);
            }
            h.holds[w.index].store(0, Ordering::Release);
            if h.done.fetch_add(b - a, Ordering::AcqRel) + (b - a) == n {
                h.finished.store(gen, Ordering::Release);
                syscall(202, &h.finished as *const AtomicU32, 1 /* FUTEX_WAKE */, 64, 0usize, 0usize, 0u32);
            }
        }
    }
}

unsafe fn map(n: usize) -> *mut u8 {
    let p = mmap(std::ptr::null_mut(), n, PROT_RW, 0x4022 /* PRIVATE|ANON|NORESERVE */, -1, 0);
    if p as isize == -1 {
        log(b"FKSHIM inproc: mmap failed\n");
        _exit(93)
    }
    p as *mut u8
}

/// In a fresh fork child, inside the hook: become a worker. Returns every time
/// a state is resumed from the base.
pub unsafe fn start(path: &[u8], index: usize) {
    // No heap growth, trimming or mmapped allocation inside a race: those are
    // kernel state, which a memcpy does not put back.
    drop_rseq();
    install_tail();
    mallopt(-1, i32::MAX);
    mallopt(-3, 32 << 20);
    let ps: [*mut c_void; 16] = std::array::from_fn(|_| malloc(2 << 20));
    for p in ps {
        free(p);
    }
    let mut cpath = path.to_vec();
    cpath.push(0);
    let fd = open(cpath.as_ptr() as *const c_char, 2, 0);
    let mut st = [0u64; 32];
    extern "C" {
        fn fstat(fd: c_int, st: *mut u64) -> c_int;
    }
    if fd < 0 || fstat(fd, st.as_mut_ptr()) != 0 {
        log(b"FKSHIM inproc: cannot open the shared file\n");
        _exit(93)
    }
    let shared = mmap(std::ptr::null_mut(), st[6] as usize, PROT_RW, MAP_SHARED, fd, 0);
    close(fd);
    if shared as isize == -1 || *(shared as *const u64) != MAGIC {
        log(b"FKSHIM inproc: bad shared file\n");
        _exit(93)
    }
    let mut mine = (0usize, 0usize);
    if dl_iterate_phdr(my_data, &mut mine as *mut (usize, usize) as *mut c_void) != 1 {
        log(b"FKSHIM inproc: cannot find my own data\n");
        _exit(93)
    }
    signal(SIGCHLD, 0); // the mother waits for her workers
    syscall(157, 1, 9usize, 0usize, 0usize, 0usize);
    let mut reg = [(0usize, 0usize, 0usize); MAXR];
    let (mut n, mut pages, mut stack_top) = (0, 0, 0);
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    for l in maps.lines() {
        let mut it = l.split_whitespace();
        let (Some(range), Some(perms)) = (it.next(), it.next()) else { continue };
        let path = it.nth(3).unwrap_or("");
        let Some((a, b)) = range.split_once('-') else { continue };
        let (a, b) = (usize::from_str_radix(a, 16).unwrap_or(0), usize::from_str_radix(b, 16).unwrap_or(0));
        if path == "[stack]" {
            stack_top = b;
        }
        if perms != "rw-p" || path.starts_with("[s") || path.starts_with("[v") {
            continue;
        }
        for (a, b) in [(a, b.min(mine.0)), (a.max(mine.1), b)] {
            if a >= b || (a == a.max(mine.1) && b <= mine.0 && mine.0 != 0 && a >= mine.1) {
                continue;
            }
            if n == MAXR {
                log(b"FKSHIM inproc: too many regions\n");
                _exit(93)
            }
            if n > 0 && reg[n - 1].0 == a {
                continue; // the whole region lies on one side of my data
            }
            reg[n] = (a, b, pages);
            pages += (b - a) / PAGE;
            n += 1;
        }
    }
    let tp: usize;
    std::arch::asm!("mov {}, fs:0", out(reg) tp);
    if !reg[..n].iter().any(|r| tp >= r.0 && tp < r.1) {
        log(b"FKSHIM inproc: the thread block is not managed\n");
        _exit(93)
    }
    drop(maps);
    drop(cpath);
    let p = map(std::mem::size_of::<Worker>()) as *mut Worker;
    let ww = &mut *p;
    ww.hdr = shared as *mut Header;
    ww.index = index;
    ww.reg = reg;
    ww.nreg = n;
    ww.stack_top = stack_top;
    ww.loc = map(pages * 4) as *mut u32;
    ww.base = map(MAXU * PAGE);
    ww.base_stack = map(SLOT_STACK);
    let alt = StackT { sp: map(256 << 10) as *mut c_void, flags: 0, size: 256 << 10 };
    sigaltstack(&alt, std::ptr::null_mut());
    let act = SigactionT { handler: on_segv as *const () as usize, mask: [0; 16], flags: SA_SIGINFO | 0x0800_0000 /* ONSTACK */, restorer: 0 };
    if sigaction(11, &act, std::ptr::null_mut()) != 0 {
        log(b"FKSHIM inproc: sigaction failed\n");
        _exit(93)
    }
    // The controller's stack, laid out as `swtch` expects to pop it.
    let sz = 1 << 20;
    let top = map(sz) as usize + sz - 64 + 8;
    let sp = top - 8 * 8;
    let q = sp as *mut usize;
    std::arch::asm!("stmxcsr [{0}]", "fnstcw [{0} + 4]", in(reg) sp);
    *q.add(7) = controller as *const () as usize;
    W.store(p as usize, Ordering::SeqCst);
    swtch(&mut ww.engine_rsp, sp);
}
