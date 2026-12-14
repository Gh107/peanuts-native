// Peanuts Native — Rust SPIR-V Post-Passes
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Refactored SPIR-V pass pipeline from `packer/vk_android_spv.py` and
// `packer/vk_android_spv_native/spvn.c` by davdxpx, igawa6.

//! Insertion-order-preserving SPIR-V module index matching `vk_android_spv.py`
//! and `spvn.c`.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

/// Fast non-cryptographic hasher for bounded SPIR-V ID maps/sets.
#[derive(Default)]
pub(crate) struct FastHasher(u64);

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        for &b in bytes {
            h = h.rotate_left(5) ^ u64::from(b);
            h = h.wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        self.0 = h;
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.0 = (self.0.rotate_left(5) ^ (i as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

pub(crate) type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;
pub(crate) type FastSet<K> = HashSet<K, BuildHasherDefault<FastHasher>>;

use crate::module::{
    MAX_BOUND, OP_CAPABILITY, OP_CONSTANT, OP_DECORATE, OP_ENTRY_POINT, OP_EXECUTION_MODE,
    OP_EXTENSION, OP_NAME, OP_VARIABLE, SpvError, at, opc,
};

/// Indexed view of a [`crate::SpvModule`].
#[derive(Debug, Clone, Default)]
pub struct SpvIndex {
    pub(crate) names: FastMap<u32, Vec<u32>>,
    pub(crate) types: FastMap<u32, Vec<u32>>,
    pub ord_types: Vec<u32>,
    pub(crate) consts: FastMap<u32, Vec<u32>>,
    pub ord_consts: Vec<u32>,
    pub(crate) vars: FastMap<u32, (u32, u32)>,
    pub ord_vars: Vec<u32>,
    pub(crate) decos: FastMap<u32, Vec<(u32, Vec<u32>)>>,
    pub ord_decos: Vec<u32>,
    pub caps: Vec<u32>,
    pub exts: Vec<Vec<u32>>,
    pub entry: Option<Vec<u32>>,
    pub modes: Vec<Vec<u32>>,
}

impl SpvIndex {
    /// Rebuilds the index from a SPIR-V header bound and instruction stream.
    pub fn rebuild(&mut self, bound: u32, ins: &[Vec<u32>]) -> Result<(), SpvError> {
        if bound > MAX_BOUND {
            return Err(SpvError::fallback(
                "index_",
                line!(),
                "bound exceeds MAX_BOUND",
            ));
        }
        self.names.clear();
        self.types.clear();
        self.ord_types.clear();
        self.consts.clear();
        self.ord_consts.clear();
        self.vars.clear();
        self.ord_vars.clear();
        self.decos.clear();
        self.ord_decos.clear();
        self.caps.clear();
        self.exts.clear();
        self.entry = None;
        self.modes.clear();

        for x in ins {
            let op = opc(x);
            if op == OP_NAME {
                let id = at(x, 1, "index_", line!())?;
                if id >= bound {
                    return Err(SpvError::fallback("index_", line!(), "OpName id >= bound"));
                }
                self.names.insert(id, x.clone());
            } else if op == OP_DECORATE {
                let id = at(x, 1, "index_", line!())?;
                let d = at(x, 2, "index_", line!())?;
                if id >= bound {
                    return Err(SpvError::fallback(
                        "index_",
                        line!(),
                        "OpDecorate id >= bound",
                    ));
                }
                self.deco_set(id, d, &x[3..]);
            } else if op == OP_CAPABILITY {
                let c = at(x, 1, "index_", line!())?;
                self.caps.push(c);
            } else if op == OP_EXTENSION {
                self.exts.push(x.clone());
            } else if op == OP_ENTRY_POINT {
                self.entry = Some(x.clone());
            } else if op == OP_EXECUTION_MODE {
                self.modes.push(if x.len() > 2 {
                    x[2..].to_vec()
                } else {
                    Vec::new()
                });
            } else if (19..=39).contains(&op) {
                let id = at(x, 1, "index_", line!())?;
                if id >= bound {
                    return Err(SpvError::fallback("index_", line!(), "type id >= bound"));
                }
                self.set_type(id, x.clone());
            } else if op == OP_CONSTANT {
                let id = at(x, 2, "index_", line!())?;
                let _ = at(x, 1, "index_", line!())?;
                if id >= bound {
                    return Err(SpvError::fallback("index_", line!(), "const id >= bound"));
                }
                self.set_const(id, x.clone());
            } else if op == OP_VARIABLE && x.len() >= 4 {
                let id = x[2];
                if id >= bound {
                    return Err(SpvError::fallback("index_", line!(), "var id >= bound"));
                }
                self.set_var(id, x[1], x[3]);
            }
        }
        Ok(())
    }

    pub fn set_type(&mut self, id: u32, ins: Vec<u32>) {
        if !self.types.contains_key(&id) {
            self.ord_types.push(id);
        }
        self.types.insert(id, ins);
    }

    pub fn set_const(&mut self, id: u32, ins: Vec<u32>) {
        if !self.consts.contains_key(&id) {
            self.ord_consts.push(id);
        }
        self.consts.insert(id, ins);
    }

    pub fn set_var(&mut self, id: u32, ptr: u32, sc: u32) {
        if !self.vars.contains_key(&id) {
            self.ord_vars.push(id);
        }
        self.vars.insert(id, (ptr, sc));
    }

    pub fn deco_touch(&mut self, id: u32) {
        if !self.decos.contains_key(&id) {
            self.ord_decos.push(id);
            self.decos.insert(id, Vec::new());
        }
    }

    pub fn deco_reset_one(&mut self, id: u32) {
        self.deco_touch(id);
        if let Some(list) = self.decos.get_mut(&id) {
            list.clear();
        }
    }

    pub fn deco_set(&mut self, id: u32, deco: u32, ops: &[u32]) {
        self.deco_touch(id);
        let list = self.decos.get_mut(&id).expect("touched above");
        if let Some(ent) = list.iter_mut().find(|(d, _)| *d == deco) {
            ent.1 = ops.to_vec();
        } else {
            list.push((deco, ops.to_vec()));
        }
    }

    pub fn deco_find(&self, id: u32, deco: u32) -> Option<&[u32]> {
        self.decos
            .get(&id)?
            .iter()
            .find(|(d, _)| *d == deco)
            .map(|(_, ops)| ops.as_slice())
    }

    pub fn deco_is1(&self, id: u32, deco: u32, val: u32) -> bool {
        matches!(self.deco_find(id, deco), Some([v]) if *v == val)
    }

    pub fn deco_op0(&self, id: u32, deco: u32) -> Result<u32, SpvError> {
        match self.deco_find(id, deco) {
            Some(ops) if !ops.is_empty() => Ok(ops[0]),
            _ => Err(SpvError::fallback(
                "deco_op0",
                line!(),
                "missing decoration operand",
            )),
        }
    }

    pub fn has_cap(&self, cap: u32) -> bool {
        self.caps.contains(&cap)
    }
}
