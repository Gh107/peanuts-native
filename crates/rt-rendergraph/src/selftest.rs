// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Device self-test command streams. Texture and program handles stay opaque.
use rt_ir::*;
use std::mem::MaybeUninit;

struct Commands<'a>(&'a mut [MaybeUninit<u8>]);
impl Commands<'_> {
    fn emit<T: Copy>(&mut self, op: u32, payload: T) {
        let size = (size_of::<T>() + 15) & !7;
        let (dst, tail) = std::mem::take(&mut self.0).split_at_mut(size);
        dst.fill(MaybeUninit::new(0));
        dst[..4].copy_from_slice(&op.to_ne_bytes().map(MaybeUninit::new));
        dst[4..8].copy_from_slice(&(size as u32).to_ne_bytes().map(MaybeUninit::new));
        // SAFETY: the record reserves size_of::<T>() bytes after the header.
        // Only the generated payload fields are consumed by the replay.
        unsafe { dst.as_mut_ptr().add(8).cast::<T>().write_unaligned(payload) };
        self.0 = tail;
    }
    fn target(&mut self, tex: u64, mip: Option<u16>) {
        // SAFETY: generated IR payloads are plain numeric data.
        let mut rt: PSetRt = unsafe { std::mem::zeroed() };
        rt.n = 1;
        rt.color[0] = tex;
        if let Some(m) = mip {
            rt.has_cview[0] = 1;
            rt.cview[0] = view(m);
        }
        self.emit(OP_SET_RT, rt);
    }
    fn clear(&mut self, rgba: [f32; 4]) {
        self.emit(
            OP_CLEAR_COLOR,
            PClearColor {
                index: 0,
                mask: 15,
                rgba,
            },
        );
    }
    fn mask(&mut self, bits: u32) {
        self.emit(OP_BIND_STATE, [2, bits]);
    }
    fn pixel(&mut self, tex: u64, src: u64, x: i32, y: i32, mip: bool) {
        self.emit(
            OP_COPY_T2B,
            PCopyB2t {
                src,
                tex,
                view: if mip { view(1) } else { [0; 8] },
                has_view: mip as u8,
                r: [x, y, 0, 1, 1, 1],
                flags: 0,
            },
        );
    }
}
// view_t: set_levels, target 0, base level, one level.
fn view(mip: u16) -> [u16; 8] {
    [1, 256 | mip, 0, 0, 0, 0, 0, 0]
}

#[repr(C)]
pub struct PnTestFrame {
    pub target: u64,
    pub graphics: u64,
    pub compute: u64,
    pub vertices: u64,
    pub uniform: u64,
    pub storage: u64,
    pub event: u64,
    pub readback: u64,
    pub frame: u32,
    pub draws: u32,
    pub instances: u32,
    pub green: bool,
}

fn frame(c: &mut Commands, f: PnTestFrame) {
    let all = [0i32, 0, 65536, 65536];
    c.target(f.target, None);
    c.emit(OP_SCISSOR, all);
    c.clear(if f.green {
        [0., 1., 0., 1.]
    } else {
        hue(f.frame)
    });
    c.emit(OP_SCISSOR, [64i32, 64, 128, 128]);
    c.clear([1.; 4]);
    c.emit(OP_SCISSOR, all);
    c.emit(
        OP_BIND_PROGRAM,
        PBindProgram {
            prog: f.graphics,
            stages: 3,
        },
    );
    let mut va = PBindVattr {
        first: 0,
        n: 2,
        st: [0; 16],
    };
    va.st[..2].copy_from_slice(&[0x16, 0x816]); // RG32F, offsets 0 and 8
    c.emit(OP_BIND_VATTR, va);
    let mut vs = PBindVstream {
        first: 0,
        n: 1,
        st: [[0; 2]; 16],
    };
    vs.st[0] = [16, 0];
    c.emit(OP_BIND_VSTREAM, vs);
    let mut vb = PBindVbuf {
        first: 0,
        n: 1,
        r: [[0; 2]; 16],
    };
    vb.r[0] = [f.vertices, 48];
    c.emit(OP_BIND_VBUF, vb);
    c.emit(OP_BIND_STATE, [1u32, 0x5300]); // COPY, alpha GREATER
    c.emit(OP_ALPHA_REF, 0.5f32);
    c.emit(
        OP_BIND_UBO,
        PBindBuf {
            stage: 0,
            index: 0,
            addr: f.uniform,
            size: 256,
        },
    );
    let handle = 300u64 | (5 << 20);
    let mut th = PBindHandles {
        stage: 1,
        first: 0,
        n: 1,
        defer: 0,
        src: 0,
        h: [0; 32],
    };
    th.h[0] = handle;
    c.emit(OP_BIND_TEX, th);
    let mut vp = PViewports {
        first: 0,
        n: 1,
        v: [[0.; 6]; 16],
    };
    vp.v[0] = [0., 0., 1280., 720., 0., 1.];
    c.emit(OP_VIEWPORTS, vp);
    for _ in 0..f.draws.max(1) {
        c.emit(
            OP_DRAW,
            PDraw {
                prim: 4,
                first: 0,
                count: 3,
                instances: f.instances.max(1) as i32,
                base_instance: 0,
                ind: 0,
                mdi_cnt: 0,
                mdi_i: 0,
                mdi_n: 0,
                mdi_stride: 0,
            },
        );
    }
    if f.frame == 0 {
        c.emit(OP_SCISSOR, [72i32, 72, 24, 24]);
        c.mask(2);
        c.emit(
            OP_DRAW_TEX,
            PDrawTex {
                h: handle,
                d: [64., 64., 96., 96.],
                s: [4., 4., 36., 36.],
            },
        );
        c.mask(u32::MAX);
        c.emit(OP_SCISSOR, all);
        c.pixel(f.target, f.readback + 80, 75, 76, false);
        c.pixel(f.target, f.readback + 96, 71, 76, false);
        c.emit(
            OP_BIND_PROGRAM,
            PBindProgram {
                prog: f.compute,
                stages: 32,
            },
        );
        c.emit(
            OP_BIND_SSBO,
            PBindBuf {
                stage: 5,
                index: 0,
                addr: f.storage,
                size: 1024,
            },
        );
        c.emit(
            OP_DISPATCH,
            PDispatch {
                x: 4,
                y: 1,
                z: 1,
                caller: 0,
                ind: 0,
            },
        );
        for (i, (x, y)) in [(1200, 650), (100, 100), (640, 360), (685, 360), (661, 360)]
            .into_iter()
            .enumerate()
        {
            c.pixel(f.target, f.readback + i as u64 * 16, x, y, false);
        }
    }
    c.emit(
        OP_SIGNAL_EVENT,
        PSignalEvent {
            val: f.event,
            mode: 0,
            value: f.frame + 1,
        },
    );
}

fn texture(c: &mut Commands, phase: u32, t: u64, scaled: u64, rb: u64) {
    let draw = PDrawTex {
        h: 301 | 6 << 20,
        d: [0., 0., 16., 16.],
        s: [0., 0., 32., 32.],
    };
    let blue = [0., 0., 1., 1.];
    let green = [0., 1., 0., 1.];
    let all = [0i32, 0, 32, 32];
    match phase {
        1 => {
            c.emit(OP_SCISSOR, all);
            c.target(t, Some(0));
            c.clear(green);
            c.target(t, Some(1));
            c.clear(blue);
            c.mask(u32::MAX);
            c.emit(OP_DRAW_TEX, draw);
            c.pixel(t, rb, 0, 0, true);
            if scaled != 0 {
                c.target(scaled, None);
                c.emit(OP_SCISSOR, [128i32, 0, 1, 16]);
                c.emit(
                    OP_DRAW_TEX,
                    PDrawTex {
                        d: [128., 0., 129., 16.],
                        ..draw
                    },
                );
                c.emit(OP_SCISSOR, all);
            }
            c.target(t, Some(0));
            c.clear([1., 0., 0., 1.]);
            c.target(t, Some(1));
            c.emit(OP_SCISSOR, [0i32, 0, 8, 8]);
            c.mask(0);
            c.emit(OP_RESET_COUNTER, 1u64);
            c.emit(OP_REPORT_COUNTER, [1, rb + 32]);
            c.emit(OP_DRAW_TEX, draw);
            c.emit(OP_REPORT_COUNTER, [1, rb + 48]);
            c.pixel(t, rb + 16, 0, 0, true);
        }
        2 => {
            c.target(scaled, None);
            c.emit(OP_SCISSOR, [0i32, 0, 129, 32]);
            c.mask(u32::MAX);
            c.clear(blue);
            c.emit(OP_SCISSOR, [128i32, 0, 1, 16]);
            c.clear(green);
            c.emit(OP_SCISSOR, [0i32, 0, 1, 16]);
            c.emit(
                OP_DRAW_TEX,
                PDrawTex {
                    d: [1., 0., 2., 16.],
                    ..draw
                },
            );
            c.pixel(scaled, rb + 64, 0, 0, false);
            c.pixel(scaled, rb + 80, 128, 0, false);
        }
        _ => {
            c.target(t, Some(1));
            c.emit(OP_SCISSOR, all);
            c.mask(u32::MAX);
            c.clear(blue);
            c.pixel(t, rb + 96, 0, 0, true);
            c.emit(
                OP_RENDER_COND,
                PRenderCond {
                    addr: rb + 128,
                    mode: 0,
                    pad: 0,
                },
            );
            c.emit(OP_DRAW_TEX, draw);
            c.emit(
                OP_RENDER_COND,
                PRenderCond {
                    addr: 0,
                    mode: 2,
                    pad: 0,
                },
            );
            c.pixel(t, rb + 112, 0, 0, true);
            c.emit(OP_DRAW_TEX, draw);
            c.pixel(t, rb + 160, 0, 0, true);
        }
    }
}

/// # Safety
/// cmd points to 8192 writable bytes reserved for one self-test submission.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_test_commands(
    cmd: *mut u8,
    phase: u32,
    f: PnTestFrame,
    scaled: u64,
) -> bool {
    if cmd.is_null() || phase > 3 {
        return false;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: exclusive buffer supplied by the self-test.
        let mut c = Commands(unsafe { std::slice::from_raw_parts_mut(cmd.cast(), 8192) });
        if phase == 0 {
            frame(&mut c, f)
        } else {
            texture(&mut c, phase, f.target, scaled, f.readback)
        }
        c.emit(OP_END, ());
    })
    .is_ok()
}

fn hue(frame: u32) -> [f32; 4] {
    let channel = |x: f64| {
        let k = (x + frame as f64 / 360. * 6.) % 6.;
        (1. - k.min(4. - k).clamp(0., 1.)) as f32
    };
    [channel(5.), channel(3.), channel(1.), 1.]
}

/// Returns a mask of failed readbacks: window, checker, filter, scissor,
/// mip, samples, scaled edge and conditional rendering respectively.
/// # Safety
/// rb is the completed self-test readback, 112 bytes for frame zero or
/// 176 bytes for the texture tests. Only bytes written by the GPU are read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_test_failures(
    rb: *const u8,
    texture: bool,
    scale: u32,
    queries: bool,
    precise: bool,
) -> u32 {
    if rb.is_null() {
        return u32::MAX;
    }
    // SAFETY: all offsets below are inside the corresponding readback.
    let pixel = |i: usize| unsafe { rb.add(i * 16).cast::<u32>().read_unaligned() };
    let count = |i: usize| unsafe { rb.add(i * 16).cast::<u64>().read_unaligned() };
    if !texture {
        let red = 0xff0000ff;
        let magenta = 0xffff00ff;
        return u32::from(pixel(0) != red || pixel(1) != u32::MAX)
            | u32::from(pixel(2) != magenta || pixel(3) != red) << 1
            | u32::from(!(171..=175).contains(&(pixel(4) & 255))) << 2
            | u32::from(pixel(5) != magenta || pixel(6) != u32::MAX) << 3;
    }
    let samples = if queries {
        count(2) == 0
            && if precise {
                count(3) == 64
            } else {
                count(3) > 0
            }
    } else {
        count(2) == 1 && count(3) == 1
    };
    let blue = 0xffff0000;
    u32::from(pixel(0) != 0xff00ff00 || pixel(1) != pixel(0)) << 4
        | u32::from(!samples) << 5
        | u32::from(scale != 0 && (pixel(4) != blue || scale < 4 && pixel(5) != blue)) << 6
        | u32::from(pixel(6) != blue || pixel(7) != blue || pixel(10) != 0xff0000ff) << 7
}

#[test]
fn device_streams_fit_and_decode() {
    for (phase, frame) in [(0, 0), (0, 1), (1, 0), (2, 0), (3, 0)] {
        let mut buf = [MaybeUninit::uninit(); 8192];
        let mut c = Commands(&mut buf);
        // SAFETY: numeric frame parameters, no addresses dereferenced while recording.
        let mut f: PnTestFrame = unsafe { std::mem::zeroed() };
        f.frame = frame;
        if frame == 1 {
            f.draws = 64;
        }
        if phase == 0 {
            self::frame(&mut c, f)
        } else {
            texture(&mut c, phase, 1, 2, 3)
        }
        c.emit(OP_END, ());
        let used = 8192 - c.0.len();
        let mut cursor = 0;
        let mut has_texture = false;
        loop {
            // SAFETY: emit always writes both header words. Payload padding may be uninitialized.
            let header = &buf[cursor..cursor + 8];
            let [op, size] = unsafe { header.as_ptr().cast::<[u32; 2]>().read_unaligned() };
            assert!(size >= 8 && size % 8 == 0);
            cursor += size as usize;
            has_texture |= op == OP_DRAW_TEX;
            if op == OP_END {
                break;
            }
        }
        assert_eq!(cursor, used);
        assert_eq!(has_texture, frame == 0);
    }
    assert_eq!(hue(0), [1., 0., 0., 1.]);
}

#[test]
fn texture_readback_checks_query_mode_and_scaled_edge() {
    let mut rb = [0u64; 22];
    rb[0] = 0xff00ff00;
    rb[2] = rb[0];
    rb[6] = 64;
    for i in [4, 5, 6, 7] {
        rb[2 * i] = 0xffff0000;
    }
    rb[20] = 0xff0000ff;
    let check = |rb: &[u64; 22], scale, queries, precise| {
        // SAFETY: the array contains all 176 bytes of the texture test readback.
        unsafe { pn_rg_test_failures(rb.as_ptr().cast(), true, scale, queries, precise) }
    };
    assert_eq!(check(&rb, 2, true, true), 0);
    rb[6] = 1;
    assert_eq!(check(&rb, 2, true, true), 1 << 5);
    assert_eq!(check(&rb, 2, true, false), 0);
    rb[4] = 1;
    rb[10] = 0;
    assert_eq!(check(&rb, 2, false, false), 1 << 6);
    assert_eq!(check(&rb, 4, false, false), 0);
}
