// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Transform feedback for library vertex shaders. Capture variants are created at replay time.

/// Also stored verbatim in PNSWTF01. Unused slots must be zero for byte comparisons.
#[repr(C)]
#[derive(Default)]
pub struct PnTfLayout {
    pub stride: [u16; 4],
    pub n: [u8; 4],
    pub loc: [[u8; 32]; 4],
    pub comp: [[u8; 32]; 4],
}

impl PnTfLayout {
    fn valid(&self) -> bool {
        self.stride != [0; 4]
            && (0..4).all(|b| {
                let n = self.n[b] as usize;
                let mut bytes = 0;
                if n > 32 {
                    return false;
                }
                for i in 0..32 {
                    let (l, c) = (self.loc[b][i], self.comp[b][i]);
                    if i < n {
                        if l >= 32 || !(1..=4).contains(&c) {
                            return false;
                        }
                        bytes += 4 * u16::from(c);
                    } else if l != 0 || c != 0 {
                        return false;
                    }
                }
                self.stride[b] == bytes
            })
    }

    fn read(&mut self, ctl: &[u8]) -> i32 {
        // NVN2 has no Maxwell capture fields.
        if ctl.len() < 0x6ec || ctl.starts_with(&[0x34, 0x12, 0x76, 0x98, 0xc9, 0, 0, 0]) {
            return 0;
        }
        for b in 0..4 {
            let p = 0x6dc + 2 * b;
            self.stride[b] = u16::from_le_bytes([ctl[p], ctl[p + 1]]);
            if self.stride[b] == 0 {
                continue;
            }
            let n = ctl[0x6e8 + b];
            if n > 32 {
                return -1;
            }
            self.n[b] = n;
            for i in 0..n as usize {
                let j = 0x80 * b + i;
                self.loc[b][i] = ctl[0xdc + j].wrapping_sub(0x20);
                self.comp[b][i] = ctl[0x4dc + j];
            }
        }
        if self.stride == [0; 4] {
            0
        } else if self.valid() {
            1
        } else {
            -1
        }
    }
}

/// 1 for a capture, 0 for none, -1 for an unsupported layout.
/// # Safety
/// ctl is null or readable for n bytes. out is writable and disjoint from ctl.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_tf_layout_read(
    ctl: *const u8,
    n: usize,
    out: *mut PnTfLayout,
) -> i32 {
    if out.is_null() {
        return 0;
    }
    let mut layout = PnTfLayout::default();
    // SAFETY: the caller supplies the control section and a separate output.
    unsafe {
        let status = if ctl.is_null() {
            0
        } else {
            layout.read(std::slice::from_raw_parts(ctl, n))
        };
        out.write(layout);
        status
    }
}

/// # Safety
/// layout points to a readable capture layout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_tf_layout_valid(layout: *const PnTfLayout) -> bool {
    if layout.is_null() {
        return false;
    }
    // SAFETY: per contract.
    unsafe { (*layout).valid() }
}

struct Output {
    var: u32,
    ty: u32,
    zero: u32,
    loc: u32,
    count: usize,
    src: u32,
    buf: usize,
    offset: u32,
}

pub fn xfb(w: &[u32], layout: &PnTfLayout, max_loc: u32) -> Result<Vec<u32>, String> {
    if w.len() < 5 || w[0] != 0x07230203 {
        return Err("not a SPIR-V module".into());
    }
    let bound = w[3];
    if !(1..=1 << 22).contains(&bound) {
        return Err(format!("id bound {bound}"));
    }
    // Low bits hold Location + 1. Bit 7 marks Output pointers to float vec4.
    let mut loc = crate::words::table::<u8>(bound as usize).ok_or("no memory")?;
    let mut src = [0; 32];
    let mut used = 0u32;
    let mut ty = [0; 5]; // float and its vectors indexed by component count
    let (mut ep, mut types, mut funcs, mut main, mut returns) = (0, 0, 0, 0, 0usize);
    let mut in_main = false;
    let mut i = 5;
    while i < w.len() {
        let n = (w[i] >> 16) as usize;
        if n == 0 || n > w.len() - i {
            return Err(format!("a cut instruction at word {i}"));
        }
        let op = w[i] & 0xffff;
        match (op, &w[i + 1..i + n]) {
            (17, [53, ..]) => {
                return Err("the module already has the TransformFeedback capability".into());
            }
            (15, [0, id, _, ..]) if ep == 0 => {
                ep = i;
                main = *id;
            }
            (71, [id, 30, l, ..]) if *id < bound && *l < 32 => loc[*id as usize] = (*l + 1) as u8,
            (72, [_, _, 30, _, ..]) => {
                return Err("an interface block with member locations".into());
            }
            (22, [id, 32, ..]) if *id != 0 => ty[1] = *id,
            (23, [id, t, c, ..]) if *id != 0 && ty[1] != 0 && *t == ty[1] && (2..=4).contains(c) => {
                ty[*c as usize] = *id
            }
            (32, [id, 3, t, ..]) if ty[4] != 0 && *t == ty[4] && *id < bound => {
                loc[*id as usize] |= 128
            }
            (59, [ptr, id, 3, ..]) if funcs == 0 && *id < bound && *ptr < bound => {
                let l = loc[*id as usize] & 127;
                if l != 0 {
                    used |= 1 << (l - 1);
                    if loc[*ptr as usize] & 128 != 0 {
                        src[(l - 1) as usize] = *id;
                    }
                }
            }
            (54, args) => {
                if funcs == 0 {
                    funcs = i;
                }
                in_main = args.len() >= 4 && args[1] == main;
            }
            (56, _) => in_main = false,
            (253, _) if in_main => returns += 1,
            _ => {}
        }
        if types == 0 && funcs == 0 && (19..=39).contains(&op) {
            types = i;
        }
        i += n;
    }
    if ep == 0 || main == 0 {
        return Err("no vertex entry point".into());
    }
    if types == 0 || funcs == 0 || ep > types || returns == 0 {
        return Err("a module layout this does not know".into());
    }
    if !layout.valid() {
        return Err("nothing to capture".into());
    }
    let mut id = bound;
    let mut alloc = || {
        let x = id;
        id += 1;
        x
    };
    let old = ty;
    if ty[1] == 0 {
        ty[1] = alloc();
    }
    let mut ptr = [0; 5];
    let mut outputs = Vec::with_capacity(32);
    let original = used;
    let max_loc = max_loc.min(32);
    for b in 0..4 {
        let mut offset = 0;
        for k in 0..layout.n[b] as usize {
            let l = layout.loc[b][k] as usize;
            let count = layout.comp[b][k] as usize;
            let source = src[l];
            if original & (1 << l) != 0 && source == 0 {
                return Err(format!("the output at location {l} is not a float vec4"));
            }
            let free = used.trailing_ones();
            if free >= max_loc {
                return Err(format!(
                    "no free output location below {max_loc} for the captured outputs"
                ));
            }
            used |= 1 << free;
            if source != 0 && ty[4] == 0 {
                return Err("no float vec4 type".into());
            }
            if ty[count] == 0 {
                ty[count] = alloc();
            }
            if ptr[count] == 0 {
                ptr[count] = alloc();
            }
            outputs.push(Output {
                var: alloc(),
                ty: ty[count],
                zero: if source == 0 { alloc() } else { 0 },
                loc: free,
                count,
                src: source,
                buf: b,
                offset,
            });
            offset += 4 * count as u32;
        }
    }
    let epn = (w[ep] >> 16) as usize;
    if epn + outputs.len() > 65535 {
        return Err("the entry point's interface is full".into());
    }
    let mut o = Vec::new();
    o.try_reserve_exact(w.len() + 64 + outputs.len() * (29 + returns * 16))
        .map_err(|_| "no memory")?;
    o.extend_from_slice(&w[..5]);
    o.extend([2 << 16 | 17, 53]);
    o.extend_from_slice(&w[5..ep]);
    o.push(w[ep] + ((outputs.len() as u32) << 16));
    o.extend_from_slice(&w[ep + 1..ep + epn]);
    o.extend(outputs.iter().map(|v| v.var));
    o.extend([3 << 16 | 16, main, 11]); // OpExecutionMode Xfb
    o.extend_from_slice(&w[ep + epn..types]);
    for v in &outputs {
        for (dec, x) in [
            (30, v.loc),
            (36, v.buf as u32),
            (37, u32::from(layout.stride[v.buf])),
            (35, v.offset),
        ] {
            o.extend([4 << 16 | 71, v.var, dec, x]);
        }
    }
    o.extend_from_slice(&w[types..funcs]);
    if old[1] == 0 {
        o.extend([3 << 16 | 22, ty[1], 32]);
    }
    for c in 2..=4 {
        if old[c] != ty[c] {
            o.extend([4 << 16 | 23, ty[c], ty[1], c as u32]);
        }
    }
    for c in 1..=4 {
        if ptr[c] != 0 {
            o.extend([4 << 16 | 32, ptr[c], 3, ty[c]]);
        }
    }
    for v in &outputs {
        o.extend([4 << 16 | 59, ptr[v.count], v.var, 3]);
        if v.zero != 0 {
            o.extend([3 << 16 | 46, v.ty, v.zero]);
        }
    }
    i = funcs;
    in_main = false;
    while i < w.len() {
        let n = (w[i] >> 16) as usize;
        match w[i] & 0xffff {
            54 => in_main = n >= 5 && w[i + 2] == main,
            56 => in_main = false,
            253 if in_main => {
                for v in &outputs {
                    let mut value = v.zero;
                    if v.src != 0 {
                        let t = alloc();
                        o.extend([4 << 16 | 61, ty[4], t, v.src]);
                        value = t;
                        if v.count == 1 {
                            value = alloc();
                            o.extend([5 << 16 | 81, ty[1], value, t, 0]);
                        } else if v.count < 4 {
                            value = alloc();
                            o.extend([(5 + v.count as u32) << 16 | 79, v.ty, value, t, t]);
                            o.extend(0..v.count as u32);
                        }
                    }
                    o.extend([3 << 16 | 62, v.var, value]);
                }
            }
            _ => {}
        }
        o.extend_from_slice(&w[i..i + n]);
        i += n;
    }
    o[3] = id;
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_layout() {
        let mut ctl = [0u8; 0x6ec];
        let parse = |c: &[u8]| PnTfLayout::default().read(c);
        assert_eq!(parse(&ctl), 0);
        ctl[..4].copy_from_slice(&0x98761234u32.to_le_bytes());
        ctl[0x6dc] = 12;
        ctl[0x6e8] = 1;
        ctl[0xdc] = 0x23;
        ctl[0x4dc] = 3;
        ctl[0x6e0] = 28;
        ctl[0x6ea] = 3;
        ctl[0x1dc..0x1df].copy_from_slice(&[0x20, 0x27, 0x3f]);
        ctl[0x5dc..0x5df].copy_from_slice(&[4, 1, 2]);
        assert_eq!(parse(&ctl[..0x6eb]), 0);
        let mut l = PnTfLayout::default();
        // SAFETY: null denotes an absent control section and l is writable.
        assert_eq!(
            unsafe { pn_pso_tf_layout_read(std::ptr::null(), 0, &mut l) },
            0
        );
        assert_eq!(l.read(&ctl), 1);
        assert_eq!(l.stride, [12, 0, 28, 0]);
        assert_eq!(l.n, [1, 0, 3, 0]);
        assert_eq!((l.loc[0][0], l.comp[0][0]), (3, 3));
        assert_eq!(&l.loc[2][..3], &[0, 7, 31]);
        assert_eq!(&l.comp[2][..3], &[4, 1, 2]);
        for (offset, bad) in [(0x6dc, 16), (0xdc, 7), (0xdc, 0x40), (0x4dc, 5), (0x6e8, 0)] {
            let mut invalid = ctl;
            invalid[offset] = bad;
            assert_eq!(parse(&invalid), -1);
        }
        ctl[4] = 0xc9;
        assert_eq!(parse(&ctl), 0);
        ctl[4] = 0;
        ctl[0x6dc] = 128;
        ctl[0x6e8] = 32;
        ctl[0xdc..0xfc].fill(0x20);
        ctl[0x4dc..0x4fc].fill(1);
        assert_eq!(parse(&ctl), 1);
        ctl[0x6e8] = 33;
        assert_eq!(parse(&ctl), -1);
    }
}
