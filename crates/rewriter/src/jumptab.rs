// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Jump tables of `br x18` (`patch_nso.py` "Take the instruction table per function, find the windows and jump tables").
//!
//! A faithful port of the Python recognizers, on the same disassembler (Capstone 5): each one matches the instruction
//! text (`mnemonic`, `op_str`) and the registers Capstone reports written (`cs_regs_access`) exactly as `patch_nso.py`
//! does, so a module rewrites to the same bytes. The forms are tried in the same order, and the tables found earlier in
//! the module (`jumps`, `tabjumps`) are visible to the later ones as they are in one Python process.
//! Only functions that hold a `br x18` are disassembled here, so Capstone costs nothing on the rest of the module.

use std::collections::{BTreeMap, HashMap};

use capstone::arch::arm64::{Arm64OperandType, ArchMode};
use capstone::arch::{BuildsCapstone, DetailsArchInsn};
use capstone::Capstone;
use regex::{Captures, Regex};

/// Capstone instruction groups (`CS_GRP_*`).
pub const GRP_JUMP: u8 = 1;
pub const GRP_CALL: u8 = 2;
pub const GRP_RET: u8 = 3;
pub const GRP_INT: u8 = 4;
pub const GRP_IRET: u8 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    Reg,
    Imm,
    Mem,
    Other,
}

/// One operand, as Capstone's Python binding shows it (`op.type`, `op.reg`, `op.imm`, `op.mem`).
#[derive(Debug, Clone)]
pub struct Op {
    pub kind: OpKind,
    /// `reg_name(op.reg)` of a register operand (Capstone names x29 `fp` and x30 `lr`).
    pub reg: Option<String>,
    /// `op.imm` of an immediate operand (absolute address for adr / adrp / branches).
    pub imm: i64,
    /// `reg_name(op.mem.base)`, `reg_name(op.mem.index)` (None for no register), `op.mem.disp`.
    pub base: Option<String>,
    pub index: Option<String>,
    pub disp: i64,
}

/// One instruction with the details the recognizers read.
#[derive(Debug, Clone)]
pub struct Ins {
    pub address: usize,
    pub mnemonic: String,
    pub op_str: String,
    /// `[ins.reg_name(r) for r in ins.regs_access()[1]]`: the registers written, by Capstone's names (`x18`, `w18`, `fp`, `lr`, `sp`, `nzcv`, ...).
    pub writes: Vec<Option<String>>,
    /// `regs_access()[0]`, by name.
    pub reads: Vec<Option<String>>,
    pub groups: Vec<u8>,
    pub ops: Vec<Op>,
    pub writeback: bool,
}

impl Ins {
    /// The names this instruction writes (`regs_access()[1]`), None for a register Capstone cannot name.
    pub fn written(&self) -> impl Iterator<Item = Option<&str>> {
        self.writes.iter().map(|w| w.as_deref())
    }
    /// Whether it writes the register named `name` (exactly that name).
    pub fn writes_name(&self, name: &str) -> bool {
        self.writes.iter().any(|w| w.as_deref() == Some(name))
    }
    /// `p.operands[-1].imm`
    pub fn last_imm(&self) -> i64 {
        self.ops.last().map(|o| o.imm).unwrap_or(0)
    }
    /// `p.mnemonic in ('b', 'cbz', 'cbnz', 'tbz', 'tbnz') or p.mnemonic.startswith('b.')`
    pub fn is_branch(&self) -> bool {
        matches!(self.mnemonic.as_str(), "b" | "cbz" | "cbnz" | "tbz" | "tbnz") || self.mnemonic.starts_with("b.")
    }
    /// The same with `bl`: the direct branches and calls whose last operand is a target.
    pub fn is_branch_or_bl(&self) -> bool {
        self.mnemonic == "bl" || self.is_branch()
    }
}

/// Disassembles with details (Capstone 5, AArch64), as `patch_nso.py`'s `md` does.
pub struct Dis {
    cs: Capstone,
    lite: Capstone,
}

impl Dis {
    pub fn new() -> Self {
        let cs = Capstone::new().arm64().mode(ArchMode::Arm).detail(true).build().expect("capstone");
        let lite = Capstone::new().arm64().mode(ArchMode::Arm).build().expect("capstone");
        Dis { cs, lite }
    }

    fn convert(&self, i: &capstone::Insn) -> Ins {
        let detail = self.cs.insn_detail(i).expect("detail");
        let name = |r: capstone::RegId| -> Option<String> { if r.0 == 0 { None } else { self.cs.reg_name(r) } };
        let writes = detail.regs_write().iter().map(|&r| self.cs.reg_name(r)).collect();
        let reads = detail.regs_read().iter().map(|&r| self.cs.reg_name(r)).collect();
        let groups = detail.groups().iter().map(|g| g.0).collect();
        let arch = detail.arch_detail();
        let mut ops = Vec::new();
        let mut writeback = false;
        if let Some(a) = arch.arm64() {
            writeback = a.writeback();
            for o in a.operands() {
                let mut op = Op { kind: OpKind::Other, reg: None, imm: 0, base: None, index: None, disp: 0 };
                {
                    match o.op_type {
                        Arm64OperandType::Reg(r) => {
                            op.kind = OpKind::Reg;
                            op.reg = name(r);
                        }
                        Arm64OperandType::Imm(v) => {
                            op.kind = OpKind::Imm;
                            op.imm = v;
                        }
                        Arm64OperandType::Mem(m) => {
                            op.kind = OpKind::Mem;
                            op.base = name(m.base());
                            op.index = name(m.index());
                            op.disp = m.disp() as i64;
                        }
                        _ => {}
                    }
                }
                ops.push(op);
            }
        }
        Ins {
            address: i.address() as usize,
            mnemonic: i.mnemonic().unwrap_or("").to_string(),
            op_str: i.op_str().unwrap_or("").to_string(),
            writes,
            reads,
            groups,
            ops,
            writeback,
        }
    }

    /// `disasm_fn`: a function's instructions. Capstone stops at the first word it cannot decode, so go on after it.
    pub fn function(&self, img: &[u8], fa: usize, fb: usize) -> Vec<Ins> {
        let mut out: Vec<Ins> = Vec::new();
        let mut a = fa;
        // In batches: Capstone keeps a detail block (about 1.4 KB on AArch64) per decoded instruction until the batch is dropped
        const BATCH: usize = 1024;
        while a < fb {
            let insns = self.cs.disasm_count(&img[a..fb], a as u64, BATCH).expect("disasm");
            let mut last = None;
            let mut n = 0;
            for i in insns.iter() {
                last = Some(i.address() as usize);
                out.push(self.convert(i));
                n += 1;
            }
            match last {
                // a full batch: go on right after it
                Some(x) if n == BATCH => a = x + 4,
                // stopped early at a word Capstone cannot decode (or the end): go on after that word
                Some(x) => a = x + 8,
                None => a += 4,
            }
        }
        out
    }

    /// `dis(w, addr)`: one word, or None when Capstone cannot decode it.
    pub fn one(&self, w: u32, addr: usize) -> Option<Ins> {
        let insns = self.cs.disasm_all(&w.to_le_bytes(), addr as u64).ok()?;
        let i = insns.iter().next()?;
        Some(self.convert(i))
    }
}

impl Dis {
    /// `has18` of the word at addr without details (`x18_words`): Capstone decodes it and its operands name x18 / w18.
    pub fn has18_word(&self, w: u32, addr: usize) -> bool {
        match self.lite.disasm_count(&w.to_le_bytes(), addr as u64, 1) {
            Ok(i) => i.iter().next().map(|i| search(r"\b[xw]18\b", i.op_str().unwrap_or(""))).unwrap_or(false),
            Err(_) => false,
        }
    }
}

thread_local! {
    static DIS: Dis = Dis::new();
}

/// Runs f with this thread's disassembler (Capstone handles are not shared between threads).
pub fn with_dis<R>(f: impl FnOnce(&Dis) -> R) -> R {
    DIS.with(|d| f(d))
}

/// `x18_words`' field test: a general register field (bits 0, 5, 10 or 16) holding 18, or 17 (the second register of a pair such as casp's, printed but not encoded).
pub fn x18_candidate(w: u32) -> bool {
    [0u32, 5, 10, 16].iter().any(|&p| matches!((w >> p) & 31, 17 | 18))
}

/// `has18(ins)`
pub fn has18(ins: &Ins) -> bool {
    search(r"\b[xw]18\b", &ins.op_str)
}

/// `regs_in(ins)`: the x / w numbers in the operand text and those of the registers Capstone reports read or written, as a mask of x0..x31.
pub fn regs_in(ins: &Ins) -> u64 {
    let mut m = 0u64;
    RE_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let re = c.entry("regs_in".into()).or_insert_with(|| Regex::new(r"\b[xw](\d+)\b").unwrap());
        for g in re.captures_iter(&ins.op_str) {
            if let Ok(n) = g[1].parse::<u32>() {
                if n < 64 {
                    m |= 1u64 << n;
                }
            }
        }
    });
    for n in ins.reads.iter().chain(ins.writes.iter()).flatten() {
        if let Some(k) = num(n) {
            if (0..64).contains(&k) {
                m |= 1u64 << k;
            }
        }
    }
    m
}

/// `pick(avoid, n)`: the first n of x0..x15 not in avoid (x18 never).
pub fn pick(avoid: u64, n: usize) -> Option<Vec<u32>> {
    let out: Vec<u32> = (0..16u32).filter(|&r| avoid & (1u64 << r) == 0 && r != 18).take(n).collect();
    if out.len() == n { Some(out) } else { None }
}

/// `subst(ins, S)`: x18 / w18 → xS / wS by changing only register fields (bits 0, 5, 10, 16) that hold 18, the largest set first, verified against the disassembly text.
pub fn subst(dis: &Dis, ins: &Ins, w: u32, s: u32) -> Result<u32, String> {
    let want = RE_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let re = c.entry("subst".into()).or_insert_with(|| Regex::new(r"\b([xw])18\b").unwrap());
        re.replace_all(&ins.op_str, |g: &Captures| format!("{}{}", &g[1], s)).into_owned()
    });
    let pos: Vec<u32> = [0u32, 5, 10, 16].into_iter().filter(|&p| (w >> p) & 31 == 18).collect();
    for k in (1..=pos.len()).rev() {
        for c in combinations(&pos, k) {
            let mut nw = w;
            for p in &c {
                nw = (nw & !(31 << p)) | (s << p);
            }
            if let Some(dd) = dis.one(nw, ins.address) {
                if dd.mnemonic == ins.mnemonic && dd.op_str == want {
                    return Ok(nw);
                }
            }
        }
    }
    Err(format!("subst fail {:x} {} {}", ins.address, ins.mnemonic, ins.op_str))
}

/// itertools.combinations(v, k), in its order (lexicographic by position).
fn combinations(v: &[u32], k: usize) -> Vec<Vec<u32>> {
    fn go(v: &[u32], k: usize, start: usize, cur: &mut Vec<u32>, out: &mut Vec<Vec<u32>>) {
        if cur.len() == k {
            out.push(cur.clone());
            return;
        }
        for i in start..v.len() {
            cur.push(v[i]);
            go(v, k, i + 1, cur, out);
            cur.pop();
        }
    }
    let mut out = Vec::new();
    go(v, k, 0, &mut Vec::new(), &mut out);
    out
}

/// `sp_delta(ins)`: the amount written back to sp (pre-index [sp, #i]! / post-index [sp], #i), 0 if none; an error for any other write of sp.
pub fn sp_delta(ins: &Ins) -> Result<i64, String> {
    if let Some(g) = first_match(r"\[sp, #(-?(?:0x)?[0-9a-f]+)\]!", &ins.op_str) {
        return Ok(int0(&g));
    }
    if let Some(g) = first_match(r"\[sp\], #(-?(?:0x)?[0-9a-f]+)$", &ins.op_str) {
        return Ok(int0(&g));
    }
    if starts_sp(&ins.op_str) {
        return Err(format!("writes sp: {:x} {}", ins.address, ins.op_str));
    }
    Ok(0)
}

/// `re.match(r'(sp|wsp),', op_str)`
pub fn starts_sp(op_str: &str) -> bool {
    op_str.starts_with("sp,") || op_str.starts_with("wsp,")
}

/// Group 1 of the first `re.search(pat, s)` match.
pub fn first_match(pat: &str, s: &str) -> Option<String> {
    RE_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let key = format!("search:{pat}");
        let re = c.entry(key).or_insert_with(|| Regex::new(pat).expect("regex"));
        re.captures(s).and_then(|g| g.get(1).map(|m| m.as_str().to_string()))
    })
}

impl Default for Dis {
    fn default() -> Self {
        Self::new()
    }
}

thread_local! {
    static RE_CACHE: std::cell::RefCell<HashMap<String, Regex>> = std::cell::RefCell::new(HashMap::new());
}

/// `re.fullmatch(pat, s)`. `pat` is Python's pattern text; register names spliced in with `format!` contain no metacharacters.
pub fn fm(pat: &str, s: &str) -> Option<Vec<Option<String>>> {
    RE_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let re = c.entry(pat.to_string()).or_insert_with(|| Regex::new(&format!("^(?:{pat})$")).expect("regex"));
        re.captures(s).map(|m: Captures| m.iter().map(|g| g.map(|g| g.as_str().to_string())).collect())
    })
}

/// `re.search(pat, s) is not None`
pub fn search(pat: &str, s: &str) -> bool {
    RE_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let key = format!("search:{pat}");
        let re = c.entry(key).or_insert_with(|| Regex::new(pat).expect("regex"));
        re.is_match(s)
    })
}

/// `int(s, 0)` for the immediates Capstone prints (`0x1f`, `31`, `-0x10`, `#` already stripped).
pub fn int0(s: &str) -> i64 {
    let (neg, t) = match s.strip_prefix('-') {
        Some(t) => (true, t),
        None => (false, s),
    };
    let v = if let Some(h) = t.strip_prefix("0x") { i64::from_str_radix(h, 16).unwrap_or(0) } else { t.parse::<i64>().unwrap_or(0) };
    if neg {
        -v
    } else {
        v
    }
}

/// `num(name)`: N of xN / wN, None otherwise.
pub fn num(name: &str) -> Option<i64> {
    fm(r"[xw](\d+)", name).and_then(|g| g[1].as_ref().and_then(|d| d.parse().ok()))
}

/// `'w' + r[1:]`
pub fn wname(r: &str) -> String {
    format!("w{}", &r[1..])
}

/// `{'lr': 'x30', 'fp': 'x29'}.get(name, name)`
pub fn canon(name: &str) -> &str {
    match name {
        "lr" => "x30",
        "fp" => "x29",
        _ => name,
    }
}

/// `struct.unpack_from('<i', IMG, at)[0]`, None outside the image.
pub fn rd_i32(img: &[u8], at: i64) -> Option<i64> {
    if at < 0 || at as usize + 4 > img.len() {
        return None;
    }
    let a = at as usize;
    Some(i32::from_le_bytes([img[a], img[a + 1], img[a + 2], img[a + 3]]) as i64)
}

/// `struct.unpack_from('<H', IMG, at)[0]`
pub fn rd_u16(img: &[u8], at: i64) -> Option<i64> {
    if at < 0 || at as usize + 2 > img.len() {
        return None;
    }
    let a = at as usize;
    Some(u16::from_le_bytes([img[a], img[a + 1]]) as i64)
}

/// What the recognizers share: the image, the tables found so far in the module (in the order found), the RO segment
/// `(offset, size)`, the function bounds of the unwind entries (`nso_code.fde_ranges`) and `func_of`.
pub struct Ctx<'a> {
    pub img: &'a [u8],
    /// `jumps`: br address → (base, width), adr + add x18,x18,xI,lsl #2 tables, in the order found.
    pub jumps: Vec<(usize, (usize, usize))>,
    /// `tabjumps`: br address → targets, offset tables, in the order found.
    pub tabjumps: Vec<(usize, Vec<usize>)>,
    pub ro: (usize, usize),
    pub fde: &'a BTreeMap<usize, usize>,
    pub func_of: &'a (dyn Fn(usize) -> (usize, usize) + Sync),
    /// `scheduled_dispatches`: br address → head of its guarded run.
    pub scheduled: BTreeMap<usize, usize>,
}

/// Result of one function (`analyse_fn`'s jump part): tail call br addresses, and the tables found in it in order.
#[derive(Debug, Default)]
pub struct FnTables {
    pub tails: Vec<usize>,
    pub jumps: Vec<(usize, (usize, usize))>,
    pub tabjumps: Vec<(usize, Vec<usize>)>,
}



// ---- Spin waits on Capstone's view of a word (spin_kind, spin_rw, spin_store, SPIN_LOCK0) ----

use crate::asm::RegSet;

/// `spin_kind`: 1 'br' direct branch, 2 'pc' adr / adrp, 3 'ok' a load or register / flag arithmetic, 0 anything else.
#[derive(Clone)]
pub struct SpinWord {
    pub kind: u8,
    /// a direct branch's target
    pub target: i64,
    /// an unconditional b
    pub is_b: bool,
    /// `spin_store`: the registers it uses (value and base), or None
    pub store: Option<RegSet>,
    /// the mnemonic starts with ld
    pub ld: bool,
    /// `SPIN_LOCK0` of the mnemonic
    pub lock0: u8,
    /// `spin_rw`: registers read and written (w / x and vector views merged)
    pub uses: RegSet,
    pub defs: RegSet,
}

const SPIN_LSE: [&str; 8] = ["ldadd", "ldclr", "ldeor", "ldset", "ldsmax", "ldsmin", "ldumax", "ldumin"];
const SPIN_BAD: [&str; 39] = [
    "bl", "blr", "br", "ret", "eret", "svc", "hvc", "smc", "brk", "hlt", "udf", "mrs", "msr", "sys", "sysl", "wfe", "wfi", "sev", "sevl", "clrex", "dc", "ic", "at",
    "tlbi", "drps", "dcps1", "dcps2", "dcps3", "blraa", "blrab", "blraaz", "blrabz", "braa", "brab", "braaz", "brabz", "retaa", "retab", "eretaa",
];

static SPIN_NAMES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// `spin_norm(name)` as a register bit: x0..x30 0..30, sp 31, v0..v31 32..63, nzcv 64, any other name a bit of its own from 65 on; None for zr.
fn spin_bit(name: &str) -> Option<RegSet> {
    let n = match name {
        "fp" => "x29",
        "lr" => "x30",
        "wsp" => "sp",
        x => x,
    };
    if n == "wzr" || n == "xzr" {
        return None;
    }
    if let Some(g) = fm(r"[wx](\d+)", n) {
        return g[1].as_deref().and_then(|d| d.parse::<u32>().ok()).map(RegSet::gx);
    }
    if let Some(g) = fm(r"[bhsdqv](\d+)", n) {
        return g[1].as_deref().and_then(|d| d.parse::<u32>().ok()).map(RegSet::vr);
    }
    if n == "sp" {
        return Some(RegSet::gs(31));
    }
    if n == "nzcv" {
        return Some(RegSet::bit(RegSet::NZCV_BIT));
    }
    let mut t = SPIN_NAMES.lock().unwrap();
    let i = match t.iter().position(|x| x == n) {
        Some(i) => i,
        None => {
            t.push(n.to_string());
            t.len() - 1
        }
    };
    Some(RegSet::bit(65 + i as u32))
}

fn spin_set<'a>(names: impl Iterator<Item = &'a str>) -> RegSet {
    names.filter_map(spin_bit).fold(RegSet::EMPTY, |a, b| a.or(b))
}

/// `spin_word` and `spin_rw_at` of the word at a (decoded with details); None when Capstone cannot decode it (spin_kind None).
pub fn spin_word(img: &[u8], a: usize) -> Option<SpinWord> {
    if a + 4 > img.len() {
        return None;
    }
    let w = u32::from_le_bytes(img[a..a + 4].try_into().unwrap());
    let ins = with_dis(|d| d.one(w, a))?;
    let m = ins.mnemonic.as_str();
    let mem = ins.ops.iter().any(|o| o.kind == OpKind::Mem);
    let starts = |p: &[&str]| p.iter().any(|x| m.starts_with(x));
    let kind = if matches!(m, "b" | "cbz" | "cbnz" | "tbz" | "tbnz") || m.starts_with("b.") {
        1
    } else if matches!(m, "adr" | "adrp") {
        2
    } else if SPIN_BAD.contains(&m) || starts(&["st", "cas", "swp"]) || starts(&SPIN_LSE) {
        0
    } else if starts(&["ld", "prfm", "prfum"]) {
        if mem { 3 } else { 0 }
    } else if mem {
        0
    } else {
        3
    };
    // spin_store
    let store = if matches!(m, "str" | "strb" | "strh" | "stur" | "sturb" | "sturh") && !ins.writeback && ins.ops.len() == 2 {
        let (v, o) = (&ins.ops[0], &ins.ops[1]);
        if v.kind == OpKind::Reg && o.kind == OpKind::Mem && o.index.is_none() {
            let vn = v.reg.clone().unwrap_or_default();
            if vn.starts_with('w') || vn == "xzr" {
                let base = o.base.as_deref().and_then(spin_bit).unwrap_or(RegSet::EMPTY);
                Some(base.or(spin_bit(&vn).unwrap_or(RegSet::EMPTY)))
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    // spin_rw
    let regs: Vec<Option<RegSet>> = ins.ops.iter().filter(|o| o.kind == OpKind::Reg).map(|o| o.reg.as_deref().and_then(spin_bit)).collect();
    let ops = regs.iter().flatten().fold(RegSet::EMPTY, |a, b| a.or(*b));
    let (uses, defs) = if matches!(m, "cbz" | "cbnz" | "tbz" | "tbnz") {
        (ops, RegSet::EMPTY)
    } else if m.starts_with("b.") {
        (RegSet::bit(RegSet::NZCV_BIT), RegSet::EMPTY)
    } else if m == "b" {
        (RegSet::EMPTY, RegSet::EMPTY)
    } else if matches!(m, "cmp" | "cmn" | "tst" | "fcmp" | "fcmpe") {
        (ops, RegSet::bit(RegSet::NZCV_BIT))
    } else if matches!(m, "ccmp" | "ccmn" | "fccmp" | "fccmpe") {
        (ops.or(RegSet::bit(RegSet::NZCV_BIT)), RegSet::bit(RegSet::NZCV_BIT))
    } else {
        let r = spin_set(ins.reads.iter().filter_map(|x| x.as_deref()));
        let wr = spin_set(ins.writes.iter().filter_map(|x| x.as_deref()));
        if starts(&["ld", "prfm", "prfum"]) {
            (r, wr.or(ops))
        } else {
            let rest = regs.iter().skip(1).flatten().fold(RegSet::EMPTY, |a, b| a.or(*b));
            let first = regs.first().copied().flatten().unwrap_or(RegSet::EMPTY);
            (r.or(rest), wr.or(first))
        }
    };
    let lock0 = match m {
        "ldxr" | "ldaxr" | "stlr" => 1,
        "ldr" | "ldrb" | "ldrh" => 2,
        _ => 0,
    };
    Some(SpinWord {
        kind,
        target: if kind == 1 { ins.last_imm() } else { 0 },
        is_b: m == "b",
        store,
        ld: m.starts_with("ld"),
        lock0,
        uses,
        defs,
    })
}
