// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Resolution scale (`DM_RES_SCALE`): what a translated module does with it. The factor and the arithmetic of the images are
//! `crates/rt-texture/src/res_scale.rs`. Both were `vka_resscale.h`.

use crate::operands::instructions;
use crate::words::table;

pub const PN_PSO_RS_FETCH_MAX: usize = 24;

/// The set 0 bindings of the plain 2D textures a module fetches from or sizes by pixel, the ones whose scale the helpers
/// read. A texture it only samples by normalized coordinates reads right at any scale (#703: Digimon Story Time
/// Stranger's lighting pass samples a 512x512 asset beside its scaled G-buffer).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnPsoRsFetch {
    pub b: [u16; PN_PSO_RS_FETCH_MAX],
    pub n: u8,
    /// Such a fetch or query whose image comes from no variable with a binding, or more bindings than `b` holds: every 2D
    /// texture of the stage counts.
    pub all: u8,
}

impl PnPsoRsFetch {
    fn has(&self, binding: u32) -> bool {
        self.all != 0
            || self
                .b
                .iter()
                .take(self.n.into())
                .any(|&b| u32::from(b) == binding)
    }

    fn add(&mut self, binding: u32) {
        if self.has(binding) {
            return;
        }
        match self.b.get_mut(usize::from(self.n)) {
            Some(b) => {
                *b = binding as u16;
                self.n += 1;
            }
            None => self.all = 1,
        }
    }
}

/// Whether the module fetches from or sizes by pixel the texture at `binding`.
///
/// # Safety
/// `f` must be valid for reads.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_rs_fetches(f: *const PnPsoRsFetch, binding: u32) -> bool {
    // SAFETY: valid per contract.
    unsafe { &*f }.has(binding)
}

/// The module divides `gl_FragCoord` by `render_scale[0]`.
pub const PN_PSO_RS_FRAG_COORD: u32 = 1;
/// It reads `render_scale[1 + i]` (the helpers of a fetch by integer coordinates from, or a size query of, a plain 2D
/// texture).
pub const PN_PSO_RS_HELPER: u32 = 2;
/// It has a fetch, an image read or a size query of an image that is no buffer or 1D texture (with
/// [`PN_PSO_RS_HELPER`] unset: none of them goes through a helper, which is how the translator leaves texture arrays, pool
/// reads and other shapes).
pub const PN_PSO_RS_PIXEL: u32 = 4;

/// The support buffer's member `render_scale`.
const RENDER_SCALE_MEMBER: u32 = 5;

const OP_TYPE_IMAGE: u32 = 25;
const OP_TYPE_SAMPLED_IMAGE: u32 = 27;
const OP_TYPE_ARRAY: u32 = 28;
const OP_TYPE_RUNTIME_ARRAY: u32 = 29;
const OP_TYPE_POINTER: u32 = 32;
const OP_CONSTANT: u32 = 43;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const OP_DECORATE: u32 = 71;
const OP_COPY_OBJECT: u32 = 83;
const OP_SAMPLED_IMAGE: u32 = 86;
const OP_IMAGE_FETCH: u32 = 95;
const OP_IMAGE_READ: u32 = 98;
const OP_IMAGE: u32 = 100;
const OP_IMAGE_QUERY_SIZE_LOD: u32 = 103;
const OP_IMAGE_QUERY_SIZE: u32 = 104;
const DEC_BINDING: u32 = 33;
const DEC_DESCRIPTOR_SET: u32 = 34;

/// What the scan knows of an ID.
#[derive(Clone, Copy, Default)]
struct Id {
    /// A 32-bit constant's value.
    constant: Option<u32>,
    /// A variable's binding.
    binding: Option<u32>,
    /// The variable a value comes from + 1.
    src: u32,
    /// A variable's descriptor set (0 when it has none).
    set: u32,
    /// An image's `Dim` (types, pointers, values; 0, 1D, when it is no image).
    dim: u32,
}

/// What a translated module does with the resolution scale (the Ryujinx translator's own scale code, read from its support
/// buffer: SupportBuffer.cs, member 5 `render_scale`; InstEmitAttribute.cs, TexturePass.cs, HelperFunctionManager.cs):
/// `PN_PSO_RS_*` bits, 0 for words that are no module (`fetch` then stays as it was). `support`: the support buffer's
/// binding in set 0 (`u32::MAX`: the module has none). `fetch`: the 2D textures it fetches from or sizes.   (#734)
fn scan(w: &[u32], support: u32, mut fetch: Option<&mut PnPsoRsFetch>) -> u32 {
    if w.len() < 5 || w[0] != 0x0723_0203 {
        return 0;
    }
    let bound = w[3];
    if bound == 0 || bound > 1 << 22 {
        return 0;
    }
    let Some(mut id) = table::<Id>(bound as usize) else {
        return 0;
    };
    let ok = |x: u32| x < bound;
    let mut out = 0;
    if let Some(f) = fetch.as_deref_mut() {
        (f.n, f.all) = (0, 0);
    }
    for ins in instructions(&w[5..]) {
        let Some((&head, a)) = ins.split_first() else {
            break;
        };
        let (op, n) = (head & 0xffff, ins.len());
        match op {
            OP_DECORATE if n >= 4 && ok(a[0]) => match a[1] {
                DEC_BINDING => id[a[0] as usize].binding = Some(a[2]),
                DEC_DESCRIPTOR_SET => id[a[0] as usize].set = a[2],
                _ => {}
            },
            OP_CONSTANT if n == 4 && ok(a[1]) => id[a[1] as usize].constant = Some(a[2]),
            OP_TYPE_IMAGE if n >= 4 && ok(a[0]) => id[a[0] as usize].dim = a[2],
            OP_TYPE_SAMPLED_IMAGE | OP_TYPE_ARRAY | OP_TYPE_RUNTIME_ARRAY
                if n >= 3 && ok(a[0]) && ok(a[1]) =>
            {
                id[a[0] as usize].dim = id[a[1] as usize].dim;
            }
            OP_TYPE_POINTER if n >= 4 && ok(a[0]) && ok(a[2]) => {
                id[a[0] as usize].dim = id[a[2] as usize].dim;
            }
            // Their type's Dim; the variable itself, or the operand's
            OP_VARIABLE | OP_LOAD | OP_COPY_OBJECT | OP_SAMPLED_IMAGE | OP_IMAGE
                if n >= 3 && ok(a[1]) =>
            {
                if ok(a[0]) {
                    id[a[1] as usize].dim = id[a[0] as usize].dim;
                }
                id[a[1] as usize].src = if op == OP_VARIABLE {
                    a[1] + 1
                } else if n >= 4 && ok(a[2]) {
                    id[a[2] as usize].src
                } else {
                    0
                };
            }
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN if n >= 4 => {
                if ok(a[0]) && ok(a[1]) {
                    id[a[1] as usize].dim = id[a[0] as usize].dim;
                }
                if !ok(a[2]) {
                    continue;
                }
                let base = id[a[2] as usize];
                if ok(a[1]) {
                    id[a[1] as usize].src = base.src;
                }
                let constant = |k: usize| {
                    a.get(k)
                        .filter(|&&x| ok(x))
                        .and_then(|&x| id[x as usize].constant)
                };
                if base.binding == Some(support)
                    && base.set == 0
                    && constant(3) == Some(RENDER_SCALE_MEMBER)
                {
                    out |= if constant(4) == Some(0) {
                        PN_PSO_RS_FRAG_COORD
                    } else {
                        PN_PSO_RS_HELPER
                    };
                }
            }
            OP_IMAGE_FETCH | OP_IMAGE_READ | OP_IMAGE_QUERY_SIZE_LOD | OP_IMAGE_QUERY_SIZE
                if n >= 4 && ok(a[2]) =>
            {
                let image = id[a[2] as usize];
                // Dim 2D, 3D, Cube, Rect
                if (1..=4).contains(&image.dim) {
                    out |= PN_PSO_RS_PIXEL;
                }
                // A fetch or size query of a 2D image: its binding (the helpers' texture)
                if op != OP_IMAGE_READ && image.dim == 1 {
                    if let Some(f) = fetch.as_deref_mut() {
                        // (src 0, no variable, wraps to no ID)
                        match id.get(image.src.wrapping_sub(1) as usize) {
                            Some(&Id {
                                binding: Some(b),
                                set: 0,
                                ..
                            }) => f.add(b),
                            _ => f.all = 1,
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// What a module does with the resolution scale: `PN_PSO_RS_*` bits, 0 for words that are no module, a null `w` or a panic.
/// `support`: the support buffer's binding in set 0 (`UINT32_MAX`: the module has none). `fetch` (may be null): the 2D textures it fetches from or sizes.
///
/// # Safety
/// `w` must be null or point to `nw` readable words, `fetch` null or valid for reads and writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_rs_scan(
    w: *const u32,
    nw: usize,
    support: u32,
    fetch: *mut PnPsoRsFetch,
) -> u32 {
    if w.is_null() {
        return 0;
    }
    // SAFETY: non-null, and valid per contract.
    let (words, fetch) = unsafe { (core::slice::from_raw_parts(w, nw), fetch.as_mut()) };
    std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| {
        scan(words, support, fetch)
    }))
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLOAT: u32 = 1;
    const INT: u32 = 2;
    const IMG_2D: u32 = 3;
    const SAMPLED_2D: u32 = 4;
    const PTR_2D: u32 = 5;
    const TEX: u32 = 6; // binding 7
    const C5: u32 = 7;
    const C0: u32 = 8;
    const C1: u32 = 9;
    const PTR_FLOAT: u32 = 10;
    const SUPPORT: u32 = 11;
    const IMG_BUF: u32 = 12;
    const SAMPLED_BUF: u32 = 13;
    const PTR_BUF: u32 = 14;
    const TEX_BUF: u32 = 15;
    const ARR: u32 = 16;
    const PTR_ARR: u32 = 17;
    const TEX_ARR: u32 = 18; // no binding
    const C4: u32 = 19;
    const IMG_3D: u32 = 20;
    const PTR_3D: u32 = 21;
    const TEX_3D: u32 = 22;
    const NEW: u32 = 23;
    const BOUND: usize = 3;

    fn op(m: &mut Vec<u32>, opcode: u32, args: &[u32]) {
        m.push((args.len() as u32 + 1) << 16 | opcode);
        m.extend(args);
    }

    /// A module with a support buffer at binding 130 of `support_set`, a 2D texture, a buffer texture, an array of 2D
    /// textures and a 3D storage image; the caller adds the function's instructions.
    fn module(support_set: u32) -> Vec<u32> {
        let mut m = vec![0x0723_0203, 0x0001_0500, 0, 200, 0];
        let ops: &[(u32, &[u32])] = &[
            (OP_DECORATE, &[SUPPORT, DEC_BINDING, 130]),
            (OP_DECORATE, &[SUPPORT, DEC_DESCRIPTOR_SET, support_set]),
            (OP_DECORATE, &[TEX, DEC_BINDING, 7]),
            (OP_DECORATE, &[TEX, DEC_DESCRIPTOR_SET, 0]),
            (22, &[FLOAT, 32]),
            (21, &[INT, 32, 1]),
            (OP_TYPE_IMAGE, &[IMG_2D, FLOAT, 1, 0, 0, 0, 1, 0]),
            (OP_TYPE_SAMPLED_IMAGE, &[SAMPLED_2D, IMG_2D]),
            (OP_TYPE_POINTER, &[PTR_2D, 0, SAMPLED_2D]),
            (OP_TYPE_IMAGE, &[IMG_BUF, FLOAT, 5, 0, 0, 0, 1, 0]),
            (OP_TYPE_SAMPLED_IMAGE, &[SAMPLED_BUF, IMG_BUF]),
            (OP_TYPE_POINTER, &[PTR_BUF, 0, SAMPLED_BUF]),
            (OP_CONSTANT, &[INT, C5, 5]),
            (OP_CONSTANT, &[INT, C0, 0]),
            (OP_CONSTANT, &[INT, C1, 1]),
            (OP_CONSTANT, &[INT, C4, 4]),
            (OP_TYPE_ARRAY, &[ARR, SAMPLED_2D, C4]),
            (OP_TYPE_POINTER, &[PTR_ARR, 0, ARR]),
            (OP_TYPE_IMAGE, &[IMG_3D, FLOAT, 2, 0, 0, 0, 2, 0]),
            (OP_TYPE_POINTER, &[PTR_3D, 0, IMG_3D]),
            (OP_TYPE_POINTER, &[PTR_FLOAT, 2, FLOAT]),
            (OP_VARIABLE, &[PTR_2D, TEX, 0]),
            (OP_VARIABLE, &[PTR_BUF, TEX_BUF, 0]),
            (OP_VARIABLE, &[PTR_ARR, TEX_ARR, 0]),
            (OP_VARIABLE, &[PTR_3D, TEX_3D, 0]),
            (OP_VARIABLE, &[PTR_FLOAT, SUPPORT, 2]),
        ];
        for (opcode, args) in ops {
            op(&mut m, *opcode, args);
        }
        m
    }

    /// `module(0)` with `ops` after it.
    fn with(ops: &[(u32, &[u32])]) -> Vec<u32> {
        let mut m = module(0);
        for (opcode, args) in ops {
            op(&mut m, *opcode, args);
        }
        m
    }

    /// Load, OpImage, OpImageFetch, to the IDs from `id`.
    fn fetch(m: &mut Vec<u32>, var: u32, sampled: u32, image: u32, id: u32) {
        op(m, OP_LOAD, &[sampled, id, var]);
        op(m, OP_IMAGE, &[image, id + 1, id]);
        op(m, OP_IMAGE_FETCH, &[FLOAT, id + 2, id + 1, C0]);
    }

    fn fetched(m: &[u32]) -> PnPsoRsFetch {
        let mut f = PnPsoRsFetch {
            n: 9,
            all: 1,
            ..Default::default()
        };
        scan(m, 130, Some(&mut f));
        f
    }

    #[test]
    fn the_support_buffers_scale_is_seen() {
        assert_eq!(scan(&[], 0, None), 0);
        assert_eq!(scan(&[1, 2, 3, 4, 5, 6], 0, None), 0, "no module");
        assert_eq!(scan(&module(0), 130, None), 0, "reads nothing");

        let frag: (u32, &[u32]) = (OP_ACCESS_CHAIN, &[PTR_FLOAT, NEW, SUPPORT, C5, C0]);
        assert_eq!(scan(&with(&[frag]), 130, None), PN_PSO_RS_FRAG_COORD);
        assert_eq!(scan(&with(&[frag]), 131, None), 0, "another binding");
        let mut m = module(1);
        op(&mut m, frag.0, frag.1);
        assert_eq!(scan(&m, 130, None), 0, "the pools' set");

        let helper = |args: &[u32]| scan(&with(&[(OP_IN_BOUNDS_ACCESS_CHAIN, args)]), 130, None);
        assert_eq!(helper(&[PTR_FLOAT, NEW, SUPPORT, C5, C1]), PN_PSO_RS_HELPER);
        // A computed index (the helper's 1 + samplerIndex)
        assert_eq!(
            helper(&[PTR_FLOAT, NEW, SUPPORT, C5, NEW + 50]),
            PN_PSO_RS_HELPER
        );
        assert_eq!(helper(&[PTR_FLOAT, NEW, SUPPORT, C5]), PN_PSO_RS_HELPER);
        // Another member (the alpha test's reference)
        assert_eq!(helper(&[PTR_FLOAT, NEW, SUPPORT, C0, C1]), 0);
    }

    #[test]
    fn reads_by_pixel_are_seen() {
        let mut m = module(0);
        fetch(&mut m, TEX, SAMPLED_2D, IMG_2D, NEW);
        assert_eq!(scan(&m, 130, None), PN_PSO_RS_PIXEL, "no helper");
        op(
            &mut m,
            OP_ACCESS_CHAIN,
            &[PTR_FLOAT, NEW + 9, SUPPORT, C5, NEW + 50],
        );
        assert_eq!(scan(&m, 130, None), PN_PSO_RS_PIXEL | PN_PSO_RS_HELPER);

        let mut m = module(0);
        fetch(&mut m, TEX_BUF, SAMPLED_BUF, IMG_BUF, NEW);
        assert_eq!(scan(&m, 130, None), 0, "a buffer texture");

        let mut m = with(&[(OP_ACCESS_CHAIN, &[PTR_2D, NEW, TEX_ARR, C1])]);
        fetch(&mut m, NEW, SAMPLED_2D, IMG_2D, NEW + 1);
        assert_eq!(scan(&m, 130, None), PN_PSO_RS_PIXEL, "an array of textures");

        let m = with(&[
            (OP_LOAD, &[IMG_3D, NEW, TEX_3D]),
            (OP_IMAGE_READ, &[FLOAT, NEW + 1, NEW, C0]),
        ]);
        assert_eq!(scan(&m, 130, None), PN_PSO_RS_PIXEL, "a 3D image read");
    }

    #[test]
    fn a_malformed_module_is_read_as_far_as_it_goes() {
        let mut whole = module(0);
        fetch(&mut whole, TEX, SAMPLED_2D, IMG_2D, NEW);
        op(
            &mut whole,
            OP_ACCESS_CHAIN,
            &[PTR_FLOAT, NEW + 9, SUPPORT, C5, C0],
        );
        let mut m = whole.clone();
        let at = m.len() - 11;
        assert_eq!(m[at], 5 << 16 | OP_IMAGE_FETCH);
        m[at] = 0xffff << 16 | OP_IMAGE_FETCH;
        assert_eq!(scan(&m, 130, None), 0, "a length past the end");
        m[at] = OP_IMAGE_FETCH;
        assert_eq!(scan(&m, 130, None), 0, "a length of 0");

        for bound in [0, (1 << 22) + 1, u32::MAX] {
            m = whole.clone();
            m[BOUND] = bound;
            let mut f = PnPsoRsFetch {
                n: 3,
                ..Default::default()
            };
            assert_eq!((scan(&m, 130, Some(&mut f)), f.n), (0, 3), "bound {bound}");
        }
        m = whole.clone();
        m[BOUND] = 4;
        assert_eq!(scan(&m, 130, None), 0, "IDs past the bound");

        // Every cut, every length and every ID out of range: no panic (the C ABI would hide one as 0)
        for i in 0..whole.len() {
            scan(&whole[..i], 130, Some(&mut PnPsoRsFetch::default()));
            for v in [0, 1, 199, 200, 254, 255, u32::MAX] {
                m = whole.clone();
                m[i] = v;
                scan(&m, 130, Some(&mut PnPsoRsFetch::default()));
                m[i] = whole[i] & 0xffff | v << 16;
                scan(&m, 130, Some(&mut PnPsoRsFetch::default()));
            }
        }
        let c = unsafe { pn_pso_rs_scan(core::ptr::null(), 9, 130, core::ptr::null_mut()) };
        assert_eq!(c, 0);
        let c = unsafe { pn_pso_rs_scan(whole.as_ptr(), whole.len(), 130, core::ptr::null_mut()) };
        assert_eq!(c, PN_PSO_RS_PIXEL | PN_PSO_RS_FRAG_COORD);
    }

    /// #703: a texture a module only samples is not among them, so its scale does not have to match.
    #[test]
    fn the_textures_read_by_pixel_are_named() {
        let mut m = module(0);
        fetch(&mut m, TEX, SAMPLED_2D, IMG_2D, NEW);
        let f = fetched(&m);
        assert_eq!((f.all, f.n, f.b[0]), (0, 1, 7));
        assert!(unsafe { pn_pso_rs_fetches(&f, 7) && !pn_pso_rs_fetches(&f, 8) });
        fetch(&mut m, TEX, SAMPLED_2D, IMG_2D, NEW + 3);
        assert_eq!(fetched(&m), f, "named once");

        // OpImageSampleImplicitLod: by normalized coordinates
        let m = with(&[
            (OP_LOAD, &[SAMPLED_2D, NEW, TEX]),
            (87, &[FLOAT, NEW + 1, NEW, C0]),
        ]);
        let none = fetched(&m);
        assert!((none.all, none.n) == (0, 0) && !none.has(7));

        let m = with(&[
            (OP_LOAD, &[SAMPLED_2D, NEW, TEX]),
            (OP_IMAGE, &[IMG_2D, NEW + 1, NEW]),
            (OP_IMAGE_QUERY_SIZE_LOD, &[INT, NEW + 2, NEW + 1, C0]),
        ]);
        assert_eq!(scan(&m, 130, None), PN_PSO_RS_PIXEL, "a size query");
        assert_eq!(fetched(&m), f);

        let m = with(&[
            (OP_LOAD, &[SAMPLED_2D, NEW, TEX]),
            (OP_COPY_OBJECT, &[SAMPLED_2D, NEW + 1, NEW]),
            (OP_SAMPLED_IMAGE, &[SAMPLED_2D, NEW + 2, NEW + 1, C0]),
            (OP_IMAGE, &[IMG_2D, NEW + 3, NEW + 2]),
            (OP_IMAGE_FETCH, &[FLOAT, NEW + 4, NEW + 3, C0]),
        ]);
        assert_eq!(fetched(&m), f, "through OpCopyObject and OpSampledImage");

        let mut m = with(&[
            (OP_DECORATE, &[TEX_ARR, DEC_BINDING, 7]),
            (OP_ACCESS_CHAIN, &[PTR_2D, NEW, TEX_ARR, C1]),
        ]);
        fetch(&mut m, NEW, SAMPLED_2D, IMG_2D, NEW + 1);
        assert_eq!(fetched(&m), f, "an array with a binding");

        let second = NEW + 20;
        let mut m = with(&[
            (OP_DECORATE, &[second, DEC_BINDING, 9]),
            (OP_VARIABLE, &[PTR_2D, second, 0]),
        ]);
        fetch(&mut m, TEX, SAMPLED_2D, IMG_2D, NEW);
        fetch(&mut m, second, SAMPLED_2D, IMG_2D, NEW + 3);
        let two = fetched(&m);
        assert!((two.all, two.n) == (0, 2) && two.has(7) && two.has(9));

        let mut m = module(0);
        fetch(&mut m, TEX_BUF, SAMPLED_BUF, IMG_BUF, NEW);
        op(&mut m, OP_LOAD, &[IMG_3D, NEW + 3, TEX_3D]);
        op(&mut m, OP_IMAGE_READ, &[FLOAT, NEW + 4, NEW + 3, C0]);
        let none = fetched(&m);
        assert_eq!(
            (none.all, none.n),
            (0, 0),
            "a buffer texture, a 3D image read"
        );
    }

    #[test]
    fn a_texture_that_cannot_be_named_makes_all_count() {
        let var = NEW + 20;
        let mut m = with(&[
            (OP_DECORATE, &[var, DEC_BINDING, 9]),
            (OP_DECORATE, &[var, DEC_DESCRIPTOR_SET, 1]),
            (OP_VARIABLE, &[PTR_2D, var, 0]),
        ]);
        fetch(&mut m, var, SAMPLED_2D, IMG_2D, NEW);
        assert_eq!(fetched(&m).all, 1, "of another set");

        let mut m = with(&[(OP_ACCESS_CHAIN, &[PTR_2D, NEW, TEX_ARR, C1])]);
        fetch(&mut m, NEW, SAMPLED_2D, IMG_2D, NEW + 1);
        assert_eq!(fetched(&m).all, 1, "a variable with no binding");

        let m = with(&[
            (OP_IMAGE, &[IMG_2D, NEW, NEW + 90]),
            (OP_IMAGE_FETCH, &[FLOAT, NEW + 1, NEW, C0]),
        ]);
        let f = fetched(&m);
        assert!(f.all == 1 && f.has(12345), "a function parameter");

        let mut m = module(0);
        m[BOUND] = 400;
        for k in 0..=PN_PSO_RS_FETCH_MAX as u32 {
            assert_eq!(fetched(&m).all, 0);
            let var = NEW + 100 + k * 4;
            op(&mut m, OP_DECORATE, &[var, DEC_BINDING, 20 + k]);
            op(&mut m, OP_VARIABLE, &[PTR_2D, var, 0]);
            fetch(&mut m, var, SAMPLED_2D, IMG_2D, var + 1);
        }
        let f = fetched(&m);
        assert_eq!((f.all, usize::from(f.n)), (1, PN_PSO_RS_FETCH_MAX));
    }
}
