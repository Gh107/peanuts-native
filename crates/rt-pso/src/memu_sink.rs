// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Intra-block sinking of lookup-helper calls in compute-form task/mesh modules.
//!
//! Guest global loads whose address came from memory call a lookup helper that keeps its last
//! pool-table match in `Private` words and may return extra words through a `Private` return slot.
//! Moving each call together with its immediate return-slot reads and conversions down to just
//! before its first use drastically cuts register pressure and spills while keeping the exact same
//! instruction words and block structure.

use crate::spv::*;

const SC_TASK_PAYLOAD: u32 = 5402;
const SK_H: u8 = 1;
const SK_D: u8 = 2;
const SK_WMAX: usize = 16;

/// Statistics from a [`memu_sink`] pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemuSinkStats {
    pub helpers: usize,
    pub units: usize,
    pub moved: usize,
    pub refused: Option<&'static str>,
}

#[derive(Clone)]
struct FnInfo {
    wv: [u32; SK_WMAX],
    nwv: usize,
    rv: [u32; SK_WMAX],
    nrv: usize,
    s: usize,
    body: usize,
    e: usize,
    helper: bool,
    cross: Option<bool>,
}

impl Default for FnInfo {
    fn default() -> Self {
        Self {
            wv: [0; SK_WMAX],
            nwv: 0,
            rv: [0; SK_WMAX],
            nrv: 0,
            s: 0,
            body: 0,
            e: 0,
            helper: false,
            cross: None,
        }
    }
}

struct Mod<'a> {
    w: &'a [u32],
    first_fn: usize,
    bound: u32,
    glsl: u32,
    ty: Vec<u32>,
    psc: Vec<u32>,
    vsc: Vec<u32>,
    root: Vec<u32>,
    cval: Vec<u32>,
    fid: Vec<usize>,
    mark: Vec<u32>,
    isc: Vec<bool>,
    flag: Vec<u8>,
    ulen: Vec<u16>,
    def: Vec<usize>,
    fns: Vec<FnInfo>,
    ord: Vec<usize>,
    inunit: Vec<bool>,
}

impl<'a> Mod<'a> {
    fn instr(&self, off: usize) -> &'a [u32] {
        let len = (self.w[off] >> 16) as usize;
        &self.w[off..off + len]
    }

    fn is_pure(&self, x: &[u32]) -> bool {
        let op = x[0] & 0xffff;
        if op == OP_EXT_INST {
            return x.len() >= 5 && self.glsl != 0 && x[3] == self.glsl && x[4] != 35 && x[4] != 51;
        }
        op == OP_UNDEF
            || (65..=70).contains(&op)
            || (77..=84).contains(&op)
            || (86..=98).contains(&op)
            || (100..=107).contains(&op)
            || (109..=124).contains(&op)
            || (126..=152).contains(&op)
            || (154..=191).contains(&op)
            || (194..=205).contains(&op)
            || (207..=215).contains(&op)
            || (333..=366).contains(&op)
            || (400..=403).contains(&op)
    }

    fn has_res(&self, x: &[u32]) -> bool {
        let op = x[0] & 0xffff;
        op == OP_UNDEF
            || op == OP_EXT_INST
            || op == OP_FUNCTION_PARAMETER
            || op == OP_FUNCTION_CALL
            || op == OP_VARIABLE
            || op == OP_LOAD
            || op == OP_PHI
            || op == OP_ATOMIC_LOAD
            || (229..=242).contains(&op)
            || self.is_pure(x)
    }

    fn sc(&self, p: u32) -> u32 {
        let t = if p < self.bound {
            self.ty[p as usize]
        } else {
            0
        };
        if t != 0 && t < self.bound && self.psc[t as usize] != 0 {
            self.psc[t as usize] - 1
        } else {
            u32::MAX
        }
    }

    fn var(&self, p: u32) -> u32 {
        if p >= self.bound {
            0
        } else if self.vsc[p as usize] != 0 {
            p
        } else {
            self.root[p as usize]
        }
    }

    fn read(w: &'a [u32]) -> Option<Self> {
        let nw = w.len();
        if nw < 5 || w[0] != SPV_MAGIC || w[3] > (1 << 22) {
            return None;
        }
        let bound = w[3];
        let b = bound as usize;
        let mut s = Self {
            w,
            first_fn: 0,
            bound,
            glsl: 0,
            ty: crate::words::table(b)?,
            psc: crate::words::table(b)?,
            vsc: crate::words::table(b)?,
            root: crate::words::table(b)?,
            cval: crate::words::table(b)?,
            fid: crate::words::table(b)?,
            mark: crate::words::table(b)?,
            isc: crate::words::table(b)?,
            flag: crate::words::table(b)?,
            ulen: crate::words::table(b)?,
            def: crate::words::table(b)?,
            fns: Vec::new(),
            ord: Vec::new(),
            inunit: Vec::new(),
        };

        let mut cur_fn: Option<usize> = None;
        let mut i = 5;
        while i < nw {
            let len = (w[i] >> 16) as usize;
            if len == 0 || len > nw - i {
                return None;
            }
            let x = &w[i..i + len];
            let op = x[0] & 0xffff;
            if op == OP_FUNCTION {
                if cur_fn.is_some() || len < 5 || x[2] >= bound || s.fns.len() > nw / 8 {
                    return None;
                }
                if s.first_fn == 0 {
                    s.first_fn = i;
                }
                let idx = s.fns.len();
                s.fns.push(FnInfo {
                    s: i,
                    ..FnInfo::default()
                });
                s.fid[x[2] as usize] = idx + 1;
                cur_fn = Some(idx);
            }
            if s.first_fn != 0 {
                cur_fn?;
                s.ord.push(i);
            }
            if op == OP_EXT_INST_IMPORT && len >= 3 && x[1] < bound && is_glsl_std_450(&x[2..]) {
                s.glsl = x[1];
            } else if op == OP_TYPE_POINTER && len >= 4 && x[1] < bound {
                s.psc[x[1] as usize] = x[2] + 1;
            } else if op == OP_CONSTANT && len == 4 && x[2] < bound {
                s.cval[x[2] as usize] = x[3];
                s.isc[x[2] as usize] = true;
            } else if op == OP_VARIABLE && cur_fn.is_none() && len >= 4 && x[2] < bound {
                s.vsc[x[2] as usize] = x[3] + 1;
                s.ty[x[2] as usize] = x[1];
            } else if op == OP_FUNCTION_END {
                let idx = cur_fn.take()?;
                s.fns[idx].e = i;
                if s.fns[idx].body == 0 {
                    s.fns[idx].body = i;
                }
            } else if let Some(idx) = cur_fn {
                if op != OP_FUNCTION && op != OP_FUNCTION_PARAMETER && s.fns[idx].body == 0 {
                    s.fns[idx].body = i;
                }
                if s.has_res(x) && len >= 3 && x[2] < bound {
                    s.ty[x[2] as usize] = x[1];
                    s.def[x[2] as usize] = i;
                }
                if matches!(
                    op,
                    OP_ACCESS_CHAIN
                        | OP_IN_BOUNDS_ACCESS_CHAIN
                        | OP_PTR_ACCESS_CHAIN
                        | OP_IN_BOUNDS_PTR_ACCESS_CHAIN
                ) && len >= 4
                    && x[2] < bound
                    && x[3] < bound
                {
                    s.root[x[2] as usize] = if s.vsc[x[3] as usize] != 0 {
                        x[3]
                    } else {
                        s.root[x[3] as usize]
                    };
                }
            }
            i += len;
        }
        if cur_fn.is_some() {
            return None;
        }
        s.inunit.resize(s.ord.len(), false);
        Some(s)
    }

    fn is_helper(&mut self, idx: usize) -> bool {
        let f_s = self.fns[idx].s;
        let f_body = self.fns[idx].body;
        let f_e = self.fns[idx].e;
        let mut p = f_s + ((self.w[f_s] >> 16) as usize);
        while p < f_body {
            let x = self.instr(p);
            if x.len() < 3 || self.sc(x[2]) != u32::MAX {
                return false;
            }
            p += x.len();
        }
        let mut cu = false;
        let mut wv = [0u32; SK_WMAX];
        let mut nwv = 0usize;
        let mut rv = [0u32; SK_WMAX];
        let mut nrv = 0usize;
        let mut i = f_body;
        while i < f_e {
            let x = self.instr(i);
            let op = x[0] & 0xffff;
            if op == OP_CONVERT_U_TO_PTR {
                cu = true;
                i += x.len();
                continue;
            }
            if self.is_pure(x)
                || is_flow(op)
                || op == OP_VARIABLE
                || op == 0
                || op == OP_LINE
                || op == OP_NO_LINE
            {
                i += x.len();
                continue;
            }
            if op != OP_LOAD && op != OP_STORE {
                return false;
            }
            let ptr = if op == OP_LOAD {
                if x.len() < 4 {
                    return false;
                }
                x[3]
            } else {
                if x.len() < 2 {
                    return false;
                }
                x[1]
            };
            let sc = self.sc(ptr);
            let v = self.var(ptr);
            if op == OP_LOAD
                && rd_ok(sc)
                && (sc != SC_PRIVATE || (v != 0 && add_unique(&mut rv, &mut nrv, v)))
            {
                i += x.len();
                continue;
            }
            if op == OP_STORE
                && (sc == SC_FUNCTION
                    || (sc == SC_PRIVATE && v != 0 && add_unique(&mut wv, &mut nwv, v)))
            {
                i += x.len();
                continue;
            }
            return false;
        }
        let f = &mut self.fns[idx];
        f.wv = wv;
        f.nwv = nwv;
        f.rv = rv;
        f.nrv = nrv;
        cu
    }

    fn can_cross_fn(&mut self, idx: usize) -> bool {
        if let Some(c) = self.fns[idx].cross {
            return c;
        }
        self.fns[idx].cross = Some(false);
        let (mut i, f_e) = (self.fns[idx].body, self.fns[idx].e);
        while i < f_e {
            let x = self.instr(i);
            let op = x[0] & 0xffff;
            if !is_flow(op) && op != OP_VARIABLE && !self.can_cross(x) {
                return false;
            }
            i += x.len();
        }
        self.fns[idx].cross = Some(true);
        true
    }

    fn can_cross(&mut self, x: &[u32]) -> bool {
        let op = x[0] & 0xffff;
        if self.is_pure(x) || op == OP_LOAD || op == 0 || op == OP_LINE || op == OP_NO_LINE {
            return true;
        }
        if op == OP_STORE {
            if x.len() < 2 {
                return false;
            }
            let sc = self.sc(x[1]);
            return matches!(
                sc,
                SC_FUNCTION | SC_PRIVATE | SC_WORKGROUP | SC_TASK_PAYLOAD
            );
        }
        if op == OP_FUNCTION_CALL && x.len() >= 4 && x[3] < self.bound {
            let fi = self.fid[x[3] as usize];
            if fi != 0 {
                return self.can_cross_fn(fi - 1);
            }
        }
        false
    }

    fn elem_matches(&self, p: u32, v: u32, c: u32) -> bool {
        if p == v {
            return true;
        }
        if p >= self.bound || self.def[p as usize] == 0 {
            return false;
        }
        let d = self.instr(self.def[p as usize]);
        let op = d[0] & 0xffff;
        (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
            && d.len() == 5
            && d[3] == v
            && d[4] < self.bound
            && self.isc[d[4] as usize]
            && self.cval[d[4] as usize] == c
    }

    fn is_return_slot(&self, f_idx: usize, v: u32, idx_id: u32) -> bool {
        let f = &self.fns[f_idx];
        if !f.wv[..f.nwv].contains(&v) || idx_id >= self.bound || !self.isc[idx_id as usize] {
            return false;
        }
        let c = self.cval[idx_id as usize];
        let mut got = false;
        let mut ret = false;
        let mut i = f.body;
        while i < f.e {
            let x = self.instr(i);
            let op = x[0] & 0xffff;
            if op == OP_LABEL {
                got = false;
            } else if op == OP_STORE && x.len() >= 2 && self.elem_matches(x[1], v, c) {
                got = true;
            } else if op == OP_RETURN || op == OP_RETURN_VALUE {
                if !got {
                    return false;
                }
                ret = true;
            }
            i += x.len();
        }
        ret
    }

    fn is_hcall(&self, x: &[u32]) -> bool {
        (x[0] & 0xffff) == OP_FUNCTION_CALL
            && x.len() >= 4
            && x[2] < self.bound
            && x[3] < self.bound
            && self.fid[x[3] as usize] != 0
            && self.fns[self.fid[x[3] as usize] - 1].helper
    }

    fn build_unit(&mut self, k: usize, serial: u32) -> usize {
        let c = self.instr(self.ord[k]);
        let h_idx = self.fid[c[3] as usize] - 1;
        let c_res = c[2];
        self.mark[c_res as usize] = serial;
        let mut j = k + 1;
        while j < self.ord.len() && j - k < 0xffff {
            let x = self.instr(self.ord[j]);
            let op = x[0] & 0xffff;
            if x.len() < 4 || x[2] >= self.bound || x[3] >= self.bound {
                break;
            }
            let a = x[3];
            let da = if self.def[a as usize] != 0 {
                self.w[self.def[a as usize]] & 0xffff
            } else {
                0
            };
            let ok = if op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN {
                x.len() == 5 && self.is_return_slot(h_idx, a, x[4])
            } else if op == OP_LOAD {
                self.mark[a as usize] == serial
                    && (da == OP_ACCESS_CHAIN || da == OP_IN_BOUNDS_ACCESS_CHAIN)
            } else {
                ((op == OP_BITCAST && x.len() == 4) || op == OP_COMPOSITE_EXTRACT)
                    && self.mark[a as usize] == serial
            };
            if !ok {
                break;
            }
            self.mark[x[2] as usize] = serial;
            self.inunit[j] = true;
            j += 1;
        }
        let ulen = j - k;
        self.ulen[c_res as usize] = ulen as u16;
        ulen
    }

    fn uses_unit(&self, x: &[u32], serial: u32) -> bool {
        let op = x[0] & 0xffff;
        for (t, &id) in x.iter().enumerate().skip(1) {
            if !is_lit(op, t) && id < self.bound && self.mark[id as usize] == serial {
                return true;
            }
        }
        false
    }

    fn private_ok(&mut self) -> bool {
        for f in &self.fns {
            if f.helper {
                for &v in &f.wv[..f.nwv] {
                    self.flag[v as usize] |= SK_H;
                }
                for &v in &f.rv[..f.nrv] {
                    self.flag[v as usize] |= SK_H;
                }
            }
        }
        let mut cur_fn = 0usize;
        for j in 0..self.ord.len() {
            let x = self.instr(self.ord[j]);
            let op = x[0] & 0xffff;
            if op == OP_FUNCTION {
                cur_fn = self.fid[x[2] as usize] - 1;
            }
            if self.fns[cur_fn].helper {
                continue;
            }
            for (t, &id) in x.iter().enumerate().skip(1) {
                if !is_lit(op, t)
                    && id < self.bound
                    && (self.flag[id as usize] & (SK_H | SK_D)) != 0
                    && !self.inunit[j]
                {
                    return false;
                }
            }
            if self.inunit[j] && (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) {
                self.flag[x[2] as usize] |= SK_D;
            }
        }
        true
    }

    fn move_unit(&mut self, a: usize, b: usize, serial: u32) -> bool {
        let mut k = b;
        while k < self.ord.len() {
            let x = self.instr(self.ord[k]);
            let n = if self.is_hcall(x) && self.ulen[x[2] as usize] != 0 {
                self.ulen[x[2] as usize] as usize
            } else {
                1
            };
            let mut t = 0;
            while t < n && k + t < self.ord.len() {
                let y = self.instr(self.ord[k + t]);
                if self.uses_unit(y, serial) || !self.can_cross(y) {
                    break;
                }
                t += 1;
            }
            if t < n {
                break;
            }
            k += n;
        }
        if k == b {
            return false;
        }
        self.ord[a..k].rotate_left(b - a);
        true
    }
}

fn is_glsl_std_450(words: &[u32]) -> bool {
    const TARGET: &[u8] = b"GLSL.std.450";
    let mut bytes = Vec::with_capacity(words.len() * 4);
    for &w in words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    let nul = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    &bytes[..nul] == TARGET
}

fn is_flow(op: u32) -> bool {
    op == OP_PHI
        || (246..=251).contains(&op)
        || op == OP_RETURN
        || op == OP_RETURN_VALUE
        || op == OP_UNREACHABLE
}

fn is_lit(op: u32, t: usize) -> bool {
    match op {
        OP_LINE | OP_FUNCTION | OP_NO_LINE => true,
        OP_EXT_INST | 342 | OP_IMAGE_WRITE => t == 4,
        OP_LOAD | OP_COMPOSITE_EXTRACT => t >= 4,
        OP_STORE | OP_COPY_MEMORY | OP_LOOP_MERGE => t >= 3,
        OP_SELECTION_MERGE => t >= 2,
        OP_VECTOR_SHUFFLE | 82 => t >= 5,
        OP_BRANCH_CONDITIONAL => t >= 4,
        OP_SWITCH => t >= 3 && (t & 1) != 0,
        87 | 88 | 91 | 92 | 95 | 98 => t == 5,
        89 | 90 | 93 | 94 | 96 | 97 => t == 6,
        349..=364 => t == 4,
        _ => false,
    }
}

fn rd_ok(sc: u32) -> bool {
    matches!(
        sc,
        SC_FUNCTION
            | SC_PRIVATE
            | SC_STORAGE_BUFFER
            | SC_PHYSICAL_STORAGE_BUFFER
            | SC_UNIFORM
            | SC_UNIFORM_CONSTANT
            | SC_PUSH_CONSTANT
            | SC_INPUT
    )
}

fn add_unique(v: &mut [u32; SK_WMAX], n: &mut usize, id: u32) -> bool {
    if v[..*n].contains(&id) {
        return true;
    }
    if *n == SK_WMAX {
        return false;
    }
    v[*n] = id;
    *n += 1;
    true
}

/// Reorders lookup-helper call units within basic blocks down to their first use.
///
/// Returns `Ok((None, stats))` when nothing moved or the module was refused (`stats.refused`
/// explains why), or `Ok((Some(words), stats))` with the reordered module of identical length.
pub fn memu_sink(w: &[u32]) -> Result<(Option<Vec<u32>>, MemuSinkStats), String> {
    let mut st = MemuSinkStats::default();
    let Some(mut s) = Mod::read(w) else {
        st.refused = Some("not a module it can read");
        return Ok((None, st));
    };

    for idx in 0..s.fns.len() {
        let h = s.is_helper(idx);
        s.fns[idx].helper = h;
        if h {
            st.helpers += 1;
        }
    }
    if st.helpers == 0 {
        return Ok((None, st));
    }

    let mut at = Vec::new();
    let mut j = 0;
    while j < s.ord.len() {
        if s.is_hcall(s.instr(s.ord[j])) {
            at.push(j);
            st.units += 1;
            let ulen = s.build_unit(j, st.units as u32);
            j += ulen;
        } else {
            j += 1;
        }
    }
    if st.units == 0 {
        return Ok((None, st));
    }

    if !s.private_ok() {
        st.refused = Some("a helper's Private word is used outside a unit");
        return Ok((None, st));
    }

    for u in (0..st.units).rev() {
        let start = at[u];
        let c = s.instr(s.ord[start]);
        let ulen = s.ulen[c[2] as usize] as usize;
        if s.move_unit(start, start + ulen, (u as u32) + 1) {
            st.moved += 1;
        }
    }
    if st.moved == 0 {
        return Ok((None, st));
    }

    let mut out = Vec::with_capacity(w.len());
    out.extend_from_slice(&w[..s.first_fn]);
    for &off in &s.ord {
        let len = (w[off] >> 16) as usize;
        out.extend_from_slice(&w[off..off + len]);
    }
    if out.len() != w.len() {
        st.refused = Some("words lost in the reordering");
        st.moved = 0;
        return Ok((None, st));
    }
    Ok((Some(out), st))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(opcode: u32, args: &[u32]) -> Vec<u32> {
        let mut v = Vec::with_capacity(args.len() + 1);
        v.push((((args.len() + 1) as u32) << 16) | opcode);
        v.extend_from_slice(args);
        v
    }

    #[derive(Clone, Copy)]
    enum Obstacle {
        WorkgroupStore,
        StorageStore,
        Barrier,
        Atomic,
        SafeHelperCall,
        UnsafeHelperCall,
    }

    fn build_sink_module(obstacle: Obstacle, escape_private: bool) -> Vec<u32> {
        let t_void = 1;
        let t_u32 = 2;
        let t_u64 = 3;
        let t_fn_void = 4;
        let t_fn_u32 = 5;
        let t_arr4_u32 = 6;
        let t_ptr_priv_arr = 7;
        let t_ptr_priv_u32 = 8;
        let t_ptr_wg_u32 = 9;
        let t_struct_ssbo = 10;
        let t_ptr_ssbo_struct = 11;
        let t_ptr_ssbo_u32 = 12;
        let t_ptr_phys_u32 = 13;
        let c_4 = 14;
        let c_0 = 15;
        let c_1 = 16;
        let c_addr = 17;
        let c_scope = 18;
        let c_sem = 19;
        let v_slot = 20;
        let v_wg = 21;
        let v_ssbo = 22;
        let fn_helper = 23;
        let fn_side = 24;
        let fn_main = 25;
        let lbl_h = 26;
        let lbl_s = 27;
        let lbl_m = 28;
        let h_ptr = 29;
        let h_val = 30;
        let h_ac = 31;
        let s_ac = 32;
        let m_call = 33;
        let m_ac = 34;
        let m_slot = 35;
        let m_sum = 36;
        let m_wg_val = 37;
        let m_ac_esc = 38;
        let m_load_esc = 39;
        let m_ssbo_ac = 40;
        let m_atom = 41;
        let m_dummy_call = 42;
        let m_use_sum = 43;
        let bound = 44;

        let mut w = vec![SPV_MAGIC, SPV_VERSION_1_3, 0, bound, 0];
        w.extend(op(OP_CAPABILITY, &[1])); // Shader
        w.extend(op(OP_CAPABILITY, &[11])); // Int64
        w.extend(op(OP_CAPABILITY, &[5347])); // PhysicalStorageBufferAddresses
        let mut ext = Vec::new();
        for chunk in b"SPV_KHR_physical_storage_buffer\0".chunks(4) {
            let mut b = [0u8; 4];
            b[..chunk.len()].copy_from_slice(chunk);
            ext.push(u32::from_le_bytes(b));
        }
        w.extend(op(OP_EXTENSION, &ext));
        w.extend(op(OP_MEMORY_MODEL, &[5348, 1])); // PhysicalStorageBuffer64 GLSL450
        w.extend(op(
            OP_ENTRY_POINT,
            &[MODEL_COMPUTE, fn_main, 0x6e69_616d, 0],
        ));
        w.extend(op(OP_EXECUTION_MODE, &[fn_main, 17, 1, 1, 1]));

        w.extend(op(OP_DECORATE, &[t_arr4_u32, DEC_ARRAY_STRIDE, 4]));
        w.extend(op(OP_DECORATE, &[t_struct_ssbo, DEC_BLOCK]));
        w.extend(op(OP_MEMBER_DECORATE, &[t_struct_ssbo, 0, DEC_OFFSET, 0]));
        w.extend(op(OP_DECORATE, &[v_ssbo, DEC_DESCRIPTOR_SET, 0]));
        w.extend(op(OP_DECORATE, &[v_ssbo, DEC_BINDING, 0]));

        w.extend(op(OP_TYPE_VOID, &[t_void]));
        w.extend(op(OP_TYPE_INT, &[t_u32, 32, 0]));
        w.extend(op(OP_TYPE_INT, &[t_u64, 64, 0]));
        w.extend(op(OP_TYPE_FUNCTION, &[t_fn_void, t_void]));
        w.extend(op(OP_TYPE_FUNCTION, &[t_fn_u32, t_u32]));
        w.extend(op(OP_CONSTANT, &[t_u32, c_4, 4]));
        w.extend(op(OP_CONSTANT, &[t_u32, c_0, 0]));
        w.extend(op(OP_CONSTANT, &[t_u32, c_1, 1]));
        w.extend(op(OP_TYPE_ARRAY, &[t_arr4_u32, t_u32, c_4]));
        w.extend(op(
            OP_TYPE_POINTER,
            &[t_ptr_priv_arr, SC_PRIVATE, t_arr4_u32],
        ));
        w.extend(op(OP_TYPE_POINTER, &[t_ptr_priv_u32, SC_PRIVATE, t_u32]));
        w.extend(op(OP_TYPE_POINTER, &[t_ptr_wg_u32, SC_WORKGROUP, t_u32]));
        w.extend(op(OP_TYPE_STRUCT, &[t_struct_ssbo, t_u32]));
        w.extend(op(
            OP_TYPE_POINTER,
            &[t_ptr_ssbo_struct, SC_STORAGE_BUFFER, t_struct_ssbo],
        ));
        w.extend(op(
            OP_TYPE_POINTER,
            &[t_ptr_ssbo_u32, SC_STORAGE_BUFFER, t_u32],
        ));
        w.extend(op(
            OP_TYPE_POINTER,
            &[t_ptr_phys_u32, SC_PHYSICAL_STORAGE_BUFFER, t_u32],
        ));
        w.extend(op(OP_CONSTANT, &[t_u64, c_addr, 0, 0]));
        w.extend(op(OP_CONSTANT, &[t_u32, c_scope, 2])); // Workgroup scope
        w.extend(op(OP_CONSTANT, &[t_u32, c_sem, 0]));
        w.extend(op(OP_VARIABLE, &[t_ptr_priv_arr, v_slot, SC_PRIVATE]));
        w.extend(op(OP_VARIABLE, &[t_ptr_wg_u32, v_wg, SC_WORKGROUP]));
        w.extend(op(
            OP_VARIABLE,
            &[t_ptr_ssbo_struct, v_ssbo, SC_STORAGE_BUFFER],
        ));

        // Helper function: converts u64 to physical pointer, loads, writes return slot v_slot[1], returns value.
        w.extend(op(OP_FUNCTION, &[t_u32, fn_helper, 0, t_fn_u32]));
        w.extend(op(OP_LABEL, &[lbl_h]));
        w.extend(op(OP_CONVERT_U_TO_PTR, &[t_ptr_phys_u32, h_ptr, c_addr]));
        w.extend(op(OP_LOAD, &[t_u32, h_val, h_ptr, 2, 4])); // Aligned 4
        w.extend(op(OP_ACCESS_CHAIN, &[t_ptr_priv_u32, h_ac, v_slot, c_1]));
        w.extend(op(OP_STORE, &[h_ac, h_val]));
        w.extend(op(OP_RETURN_VALUE, &[h_val]));
        w.extend(op(OP_FUNCTION_END, &[]));

        // Optional side function (safe writes workgroup, unsafe writes SSBO).
        if matches!(
            obstacle,
            Obstacle::SafeHelperCall | Obstacle::UnsafeHelperCall
        ) {
            w.extend(op(OP_FUNCTION, &[t_void, fn_side, 0, t_fn_void]));
            w.extend(op(OP_LABEL, &[lbl_s]));
            if matches!(obstacle, Obstacle::SafeHelperCall) {
                w.extend(op(OP_STORE, &[v_wg, c_1]));
            } else {
                w.extend(op(OP_ACCESS_CHAIN, &[t_ptr_ssbo_u32, s_ac, v_ssbo, c_0]));
                w.extend(op(OP_STORE, &[s_ac, c_1]));
            }
            w.extend(op(OP_RETURN, &[]));
            w.extend(op(OP_FUNCTION_END, &[]));
        }

        // Main: helper call + return slot load (the unit), then obstacle(s), then pure op, then first use.
        w.extend(op(OP_FUNCTION, &[t_void, fn_main, 0, t_fn_void]));
        w.extend(op(OP_LABEL, &[lbl_m]));
        w.extend(op(OP_FUNCTION_CALL, &[t_u32, m_call, fn_helper]));
        w.extend(op(OP_ACCESS_CHAIN, &[t_ptr_priv_u32, m_ac, v_slot, c_1]));
        w.extend(op(OP_LOAD, &[t_u32, m_slot, m_ac]));
        w.extend(op(OP_IADD, &[t_u32, m_sum, c_1, c_1]));
        match obstacle {
            Obstacle::WorkgroupStore => {
                w.extend(op(OP_STORE, &[v_wg, m_sum]));
                w.extend(op(OP_LOAD, &[t_u32, m_wg_val, v_wg]));
            }
            Obstacle::StorageStore => {
                w.extend(op(
                    OP_ACCESS_CHAIN,
                    &[t_ptr_ssbo_u32, m_ssbo_ac, v_ssbo, c_0],
                ));
                w.extend(op(OP_STORE, &[m_ssbo_ac, m_sum]));
            }
            Obstacle::Barrier => {
                w.extend(op(224, &[c_scope, c_scope, c_sem])); // OpControlBarrier
            }
            Obstacle::Atomic => {
                w.extend(op(
                    OP_ACCESS_CHAIN,
                    &[t_ptr_ssbo_u32, m_ssbo_ac, v_ssbo, c_0],
                ));
                w.extend(op(
                    OP_ATOMIC_I_ADD,
                    &[t_u32, m_atom, m_ssbo_ac, c_scope, c_sem, c_1],
                ));
            }
            Obstacle::SafeHelperCall | Obstacle::UnsafeHelperCall => {
                w.extend(op(OP_FUNCTION_CALL, &[t_void, m_dummy_call, fn_side]));
            }
        }
        if escape_private {
            w.extend(op(
                OP_ACCESS_CHAIN,
                &[t_ptr_priv_u32, m_ac_esc, v_slot, c_1],
            ));
            w.extend(op(OP_LOAD, &[t_u32, m_load_esc, m_ac_esc]));
        }
        w.extend(op(OP_IADD, &[t_u32, m_use_sum, m_call, m_slot]));
        w.extend(op(OP_RETURN, &[]));
        w.extend(op(OP_FUNCTION_END, &[]));
        w
    }

    fn fn_main_opcodes(w: &[u32]) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        let mut in_main = false;
        let mut i = 5;
        while i < w.len() {
            let len = (w[i] >> 16) as usize;
            let opc = w[i] & 0xffff;
            if opc == OP_FUNCTION && w[i + 2] == 25 {
                in_main = true;
            }
            if in_main {
                let res = if len >= 3
                    && matches!(opc, OP_FUNCTION_CALL | OP_LOAD | OP_IADD | OP_ATOMIC_I_ADD)
                {
                    w[i + 2]
                } else {
                    0
                };
                out.push((opc, res));
            }
            if opc == OP_FUNCTION_END {
                in_main = false;
            }
            i += len;
        }
        out
    }

    #[test]
    fn sinks_unit_past_pure_and_workgroup_store_to_first_use() {
        let src = build_sink_module(Obstacle::WorkgroupStore, false);
        let (out, st) = memu_sink(&src).unwrap();
        assert_eq!(st.helpers, 1);
        assert_eq!(st.units, 1);
        assert_eq!(st.moved, 1);
        assert!(st.refused.is_none());
        let out = out.expect("expected reordered module");
        assert_eq!(out.len(), src.len());
        crate::modules::validate(&src, "vulkan1.2");
        crate::modules::validate(&out, "vulkan1.2");
        crate::modules::validate(&out, "vulkan1.3");

        let ops = fn_main_opcodes(&out);
        let call_pos = ops
            .iter()
            .position(|&(o, r)| o == OP_FUNCTION_CALL && r == 33)
            .unwrap();
        let wg_pos = ops.iter().position(|&(o, _)| o == OP_STORE).unwrap();
        let use_pos = ops
            .iter()
            .position(|&(o, r)| o == OP_IADD && r == 43)
            .unwrap();
        assert!(wg_pos < call_pos, "unit must sink past workgroup store");
        assert_eq!(
            use_pos,
            call_pos + 3,
            "unit must land right before first use"
        );
    }

    #[test]
    fn sinks_past_safe_helper_call() {
        let src = build_sink_module(Obstacle::SafeHelperCall, false);
        let (out, st) = memu_sink(&src).unwrap();
        assert_eq!(st.moved, 1);
        let out = out.expect("expected sink past safe call");
        let ops = fn_main_opcodes(&out);
        let hcall_pos = ops
            .iter()
            .position(|&(o, r)| o == OP_FUNCTION_CALL && r == 33)
            .unwrap();
        let side_pos = ops
            .iter()
            .position(|&(o, r)| o == OP_FUNCTION_CALL && r == 42)
            .unwrap();
        assert!(side_pos < hcall_pos);
    }

    #[test]
    fn stops_at_storage_store_barrier_atomic_and_unsafe_call() {
        for obs in [
            Obstacle::StorageStore,
            Obstacle::Barrier,
            Obstacle::Atomic,
            Obstacle::UnsafeHelperCall,
        ] {
            let src = build_sink_module(obs, false);
            let (out, st) = memu_sink(&src).unwrap();
            assert_eq!(st.helpers, 1);
            assert_eq!(st.units, 1);
            if matches!(
                obs,
                Obstacle::StorageStore | Obstacle::Atomic | Obstacle::UnsafeHelperCall
            ) {
                assert_eq!(
                    st.moved, 1,
                    "unit should still sink past m_sum before obstacle"
                );
                let out = out.unwrap();
                let ops = fn_main_opcodes(&out);
                let hcall_pos = ops
                    .iter()
                    .position(|&(o, r)| o == OP_FUNCTION_CALL && r == 33)
                    .unwrap();
                let sum_pos = ops
                    .iter()
                    .position(|&(o, r)| o == OP_IADD && r == 36)
                    .unwrap();
                let stop_pos = ops
                    .iter()
                    .position(|&(o, r)| {
                        o == OP_STORE || o == OP_ATOMIC_I_ADD || (o == OP_FUNCTION_CALL && r == 42)
                    })
                    .unwrap();
                assert!(sum_pos < hcall_pos);
                assert!(hcall_pos < stop_pos, "unit must stop before obstacle");
            } else {
                // For Barrier, unit still sinks past m_sum (pure) and stops right before OpControlBarrier.
                let out = out.unwrap();
                let ops = fn_main_opcodes(&out);
                let hcall_pos = ops
                    .iter()
                    .position(|&(o, r)| o == OP_FUNCTION_CALL && r == 33)
                    .unwrap();
                let bar_pos = ops.iter().position(|&(o, _)| o == 224).unwrap();
                assert!(hcall_pos < bar_pos, "unit must stop before barrier");
            }
        }
    }

    #[test]
    fn refuses_when_helper_private_word_escapes() {
        let src = build_sink_module(Obstacle::WorkgroupStore, true);
        let (out, st) = memu_sink(&src).unwrap();
        assert!(out.is_none());
        assert_eq!(st.moved, 0);
        assert!(st.refused.is_some());
    }

    #[test]
    fn refuses_malformed_module_without_panicking() {
        let (out, st) = memu_sink(&[0, 1, 2]).unwrap();
        assert!(out.is_none());
        assert!(st.refused.is_some());
    }
}
