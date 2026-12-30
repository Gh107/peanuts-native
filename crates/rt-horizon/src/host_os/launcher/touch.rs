// SPDX-License-Identifier: GPL-3.0-only
//! The on-screen controls ([`crate::touch_controls`]) and the touch screen's fingers. The launcher draws the controls; the host decides what each touch drives. Their buttons go to the
//! path of the keyboard's state in `hid.rs`, with the shake of the phone.

use super::super::hid::dm_input_set;
use super::super::touch::dm_touch_set;
use super::devices::inverted;
use super::{input, log, now_ns, pn_sched_latency_on, pn_sched_latency_pad};
use crate::gamepad::pn_hz_gamepad_button_name;
use crate::touch::PnTouch;
use crate::touch_controls::{
    CANCEL, Changed, Feel, PN_TOUCH_CONTROLS, PN_TOUCH_DPAD, PN_TOUCH_STICK, PnTouchControl,
    TouchControls,
};
use rt_config::env_store;
use rt_config::log::Hex;
use std::ffi::{CStr, c_int};

/// `PN_LATENCY_TOUCH_PAD` of pn_scheduler.h.
const LATENCY_TOUCH_PAD: u32 = 8;
/// The controller is shaken.
const SHAKE: u64 = 1 << 63;

pub struct Touches {
    pub controls: TouchControls,
    /// The phone is.
    shaking: bool,
    /// The launcher lays the controls out and sends the feel before the host's environment and log exist: both are logged with the next touch.
    feel_told: bool,
    layout_told: bool,
    /// `DM_TOUCH_LOG=1`: the layout's controls and each change of what they hold, up to 500 lines. Not read at all until the launcher has set the game's environment: a touch before that
    /// (the controls exist during the GPU check) is not logged, and reading it on the UI thread could race the readiness thread that sets it. `None` until then.
    told: Option<Told>,
}
struct Told {
    on: bool,
    lines: u32,
    last: u64,
}

impl Touches {
    pub fn new() -> Self {
        Self {
            controls: TouchControls::new(),
            shaking: false,
            feel_told: false,
            layout_told: false,
            told: None,
        }
    }

    pub fn environment_set(&mut self) {
        let (lines, last) = self.told.as_ref().map_or((0, 0), |t| (t.lines, t.last));
        self.told = Some(Told {
            on: env_store::touch_controls_log(),
            lines,
            last,
        });
        self.layout_told = false;
    }

    fn publish(&self, changed: Changed) {
        if changed.pad {
            let (buttons, [lx, ly, rx, ry]) = self.controls.pad();
            let shake = if self.shaking { SHAKE } else { 0 };
            dm_input_set(buttons | shake, lx, ly, rx, ry);
            if pn_sched_latency_on() {
                pn_sched_latency_pad(LATENCY_TOUCH_PAD, buttons, lx, ly, rx, ry, now_ns());
            }
        }
        if changed.fingers {
            let mut touches = [const {
                PnTouch {
                    id: 0,
                    x: 0.0,
                    y: 0.0,
                }
            }; 16];
            let mut n = 0;
            for ((id, x, y), to) in self.controls.fingers().zip(&mut touches) {
                *to = PnTouch { id, x, y };
                n += 1;
            }
            // SAFETY: that many.
            unsafe { dm_touch_set(touches.as_ptr(), n) };
        }
    }

    /// Every touch is let go.
    pub fn release(&mut self) {
        self.controls.event(CANCEL, 0, 0.0, 0.0, 0.0);
        self.publish(Changed {
            pad: true,
            fingers: true,
        });
    }

    pub fn shake(&mut self, on: bool) {
        if self.shaking != on {
            self.shaking = on;
            self.publish(Changed {
                pad: true,
                fingers: false,
            });
        }
    }

    fn tell(&mut self) {
        let controls = &self.controls;
        if !self.feel_told {
            let feel = &controls.feel;
            log(format_args!(
                "input: on-screen controls feel: two buttons at once {} %, D-pad diagonals {} %, D-pad slide {}, {}, contact size {} %{}",
                feel.pair,
                feel.diagonal,
                if feel.dpad_slide { "on" } else { "off" },
                ["finger point", "contact area", "both"][feel.method as usize],
                feel.contact,
                inverted(controls.invert)
            ));
            self.feel_told = true;
        }
        if self.layout_told || !self.told.as_ref().is_some_and(|told| told.on) {
            return;
        }
        self.layout_told = true;
        // centres in the view (0 to 1), radius in view heights
        for (i, c) in controls.controls().iter().enumerate() {
            let kind = match c.kind {
                PN_TOUCH_STICK => "stick",
                PN_TOUCH_DPAD => "D-pad",
                _ => "button",
            };
            log(format_args!(
                "input: on-screen control {i}: {kind} {} at {:.4} {:.4} radius {:.4}",
                Hex(c.buttons),
                c.x,
                c.y,
                c.r
            ));
            if let Some((wide, tall, centre)) = controls.shape(i) {
                log(format_args!(
                    "input: on-screen control {i}: reaches {wide:.2} across, {tall:.2} up and down, centre {}",
                    if centre { "presses" } else { "dead" }
                ));
            }
        }
    }

    fn tell_held(&mut self) {
        let Some(told) = self.told.as_mut().filter(|told| told.on) else {
            return;
        };
        let (buttons, _) = self.controls.pad();
        if buttons == told.last || told.lines >= 500 {
            return;
        }
        told.last = buttons;
        told.lines += 1;
        let names = (0..16).filter(|bit| buttons >> bit & 1 != 0).map(|bit| {
            // SAFETY: a literal of the gamepad's.
            unsafe { CStr::from_ptr(pn_hz_gamepad_button_name(bit)) }.to_string_lossy()
        });
        let names: Vec<_> = names.collect();
        log(format_args!(
            "input: on-screen controls hold {}",
            if names.is_empty() {
                "nothing".into()
            } else {
                names.join("+")
            }
        ));
    }
}

/// One pointer of a MotionEvent: its masked action, pointer id, its place divided by the view's width and height, and the contact's size (getTouchMajor divided by the view's height, 0 when
/// the device reports none). ACTION_MOVE carries every pointer: one call each. Touches on a control drive it; the rest inside the game's picture are fingers on the touch screen.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_input_touch2(action: c_int, id: c_int, x: f32, y: f32, size: f32) {
    let mut input = input();
    if input.held {
        return;
    }
    let touches = &mut input.touches;
    touches.tell();
    let changed = touches.controls.event(action, id, x, y, size);
    touches.publish(changed);
    if changed.pad {
        touches.tell_held();
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_input_touch(action: c_int, id: c_int, x: f32, y: f32) {
    nxhost_input_touch2(action, id, x, y, 0.0);
}

/// How the buttons and the D-pad feel ([`Feel`]): two buttons at once 0 to 100 %, the D-pad's diagonals 0 to 100 %, its slide, the finger's point 0, its contact's area 1 or both 2, and the
/// contact's size 50 to 300 %.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_touch_tune(
    pair: c_int,
    diagonal: c_int,
    dpad_slide: bool,
    method: c_int,
    contact: c_int,
) {
    let mut input = input();
    let touches = &mut input.touches;
    let was = touches.controls.feel;
    touches.controls.tune(Feel {
        pair,
        diagonal,
        dpad_slide,
        method,
        contact,
    });
    touches.feel_told &= touches.controls.feel == was;
}

/// The on-screen right stick's inverted axes (1 x, 2 y), at once.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_touch_invert(invert: c_int) {
    let mut input = input();
    let touches = &mut input.touches;
    if touches.controls.invert != invert & 3 {
        touches.controls.invert = invert & 3;
        touches.feel_told = false;
        touches.publish(Changed {
            pad: true,
            fingers: false,
        });
    }
}

/// The view's size in pixels and where the game's picture lies in it, normalized.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_touch_layout(w: f32, h: f32, x: f32, y: f32, wide: f32, tall: f32) {
    let mut input = input();
    let controls = &mut input.touches.controls;
    if w > 0.0 && h > 0.0 {
        controls.screen = (w, h);
    }
    if wide > 0.0 && tall > 0.0 {
        controls.picture = (x, y, wide, tall);
    }
}

/// On by default; off sends every touch to the game (a gamepad is in use, say).
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_touch_controls_enable(on: bool) {
    let mut input = input();
    let touches = &mut input.touches;
    if touches.controls.enabled != on {
        touches.release();
        touches.controls.enabled = on;
    }
}

/// The launcher's own layout, at most [`PN_TOUCH_CONTROLS`]; none or null brings the default one back. Touches held on the old one are let go. The number of controls now.
///
/// # Safety
/// `n` controls, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_touch_controls_set(
    controls: *const PnTouchControl,
    n: c_int,
) -> c_int {
    let n = if controls.is_null() { 0 } else { n.max(0) };
    let own: &[PnTouchControl] = match n {
        0 => &[],
        // SAFETY: the caller's contract.
        n => unsafe { std::slice::from_raw_parts(controls, n as usize) },
    };
    let kept = {
        let mut input = input();
        let touches = &mut input.touches;
        let changed = touches.controls.set_layout(own);
        touches.publish(changed);
        touches.layout_told = false;
        touches.controls.controls().len()
    };
    log(format_args!(
        "input: on-screen controls: {kept}, {} layout",
        if n > 0 {
            "the launcher's"
        } else {
            "the default"
        }
    ));
    kept as c_int
}

/// A cross D-pad's shape, after [`nxhost_touch_controls_set`]: it reaches `wide` radii across and `tall` up and down (0.5 to 1.5), and with `centre` its middle presses the direction a touch
/// lies in. False when control `i` is not a D-pad.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_touch_dpad_shape(i: c_int, wide: f32, tall: f32, centre: bool) -> bool {
    let mut input = input();
    let touches = &mut input.touches;
    touches.layout_told = false;
    touches.controls.shape_dpad(i, wide, tall, centre)
}

/// What each control holds now, at most `max`, and the sticks' tilt (left x and y, right x and y; -1 to 1, y up), to draw them.
///
/// # Safety
/// Room for `max` controls and four floats, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_touch_controls_state(
    pressed: *mut u64,
    max: c_int,
    stick: *mut f32,
) {
    let input = input();
    let controls = &input.touches.controls;
    let n = controls
        .controls()
        .len()
        .min(usize::try_from(max).unwrap_or(0));
    // SAFETY: the caller's contract.
    unsafe {
        if !pressed.is_null() {
            pressed.copy_from_nonoverlapping(controls.pressed.as_ptr(), n);
        }
        if !stick.is_null() {
            let [[lx, ly], [rx, ry]] = controls.tilt;
            stick.cast::<[f32; 4]>().write([lx, ly, rx, ry]);
        }
    }
}
const _: () = assert!(PN_TOUCH_CONTROLS <= 32); // a bit each, of what a finger presses
