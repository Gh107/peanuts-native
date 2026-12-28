// SPDX-License-Identifier: GPL-3.0-or-later
//! What a task or mesh module puts into the arena, and where.

use super::module::{Module, Scalar};
use crate::spv::*;
use core::ffi::c_int;

use crate::PnMemuLayout;

/// What an output variable of a mesh module holds.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// The per-vertex block: the BuiltIn of each member.
    Position([Option<u32>; 8]),
    /// A per-vertex or per-primitive location, its place in the arena's order.
    Vertex(u32),
    Primitive(u32),
    Indices,
    PrimitiveId,
    Cull,
}

pub(super) struct Output {
    pub id: u32,
    pub kind: Kind,
    /// The type of one vertex's or primitive's element.
    pub elem: u32,
}

/// A module's layout and the variables it goes through (0: it has none).
#[derive(Default)]
pub(super) struct Interface {
    pub layout: PnMemuLayout,
    pub outputs: Vec<Output>,
    pub payload: u32,
    pub local_index: u32,
    pub workgroup: u32,
}

impl PnMemuLayout {
    pub fn of(w: &[u32]) -> Result<Self, String> {
        Ok(Interface::read(&Module::read(w)?)?.layout)
    }

    /// The per-vertex locations, then the per-primitive ones.
    pub(super) fn vertex_locations(&self) -> &[u8] {
        &self.vloc[..(self.nvloc.max(0) as usize).min(32)]
    }

    pub(super) fn primitive_locations(&self) -> &[u8] {
        &self.ploc[..(self.nploc.max(0) as usize).min(32)]
    }

    /// The corners of a primitive.
    pub(super) fn corners(&self) -> u32 {
        if self.points != 0 { 1 } else { 3 }
    }

    /// The word of a vertex its location `k` starts at.
    pub(super) fn vertex_word(&self, k: u32) -> u32 {
        4 + u32::from(self.point_size != 0) + 4 * k
    }

    /// The word of an expanded primitive its location `k` starts at.
    pub(super) fn primitive_word(&self, k: u32) -> u32 {
        self.corners() + u32::from(self.cull != 0) + u32::from(self.prim_id != 0) + 4 * k
    }
}

/// The most words a task payload may have, 16 times what Vulkan asks of a device (`maxTaskPayloadSize`, 16 KB): the compute
/// form has code for each workgroup's worth of them, and a module that names billions must not take the memory for it.
const MAX_PAYLOAD_WORDS: u32 = 1 << 16;

/// `location` among the `n` taken so far.
fn add_location(all: &mut [u8; 32], n: &mut c_int, location: u32) -> Result<(), String> {
    let slot = all
        .get_mut(*n as usize)
        .ok_or("more than 32 output locations")?;
    *slot = location as u8;
    *n += 1;
    Ok(())
}

impl Interface {
    pub fn read(m: &Module) -> Result<Self, String> {
        if m.model != MODEL_TASK && m.model != MODEL_MESH {
            return Err(format!(
                "not a task or mesh module (execution model {})",
                m.model
            ));
        }
        let mut s = Interface::default();
        s.layout.task = c_int::from(m.model == MODEL_TASK);
        s.layout.local = m.local.map(|n| n.max(1));
        s.layout.threads = s
            .layout
            .local
            .iter()
            .try_fold(1u32, |n, &l| n.checked_mul(l))
            .ok_or("a workgroup of too many invocations")?;
        for (op, x) in m.declarations() {
            if op == OP_EXECUTION_MODE && x.len() >= 3 && x[1] == m.entry {
                match x[2] {
                    EM_OUTPUT_VERTICES if x.len() >= 4 => s.layout.max_v = x[3],
                    EM_OUTPUT_PRIMITIVES if x.len() >= 4 => s.layout.max_p = x[3],
                    EM_OUTPUT_POINTS => s.layout.points = 1,
                    EM_OUTPUT_LINES => return Err("a mesh program that outputs lines".into()),
                    _ => {}
                }
            }
            if op == OP_VARIABLE && x.len() >= 4 {
                s.variable(m, x[2], x[3], m.pointee(x[1]))?;
            }
        }
        if s.layout.task == 0 {
            s.arrange(m)?;
        }
        if s.layout.payload_words > MAX_PAYLOAD_WORDS {
            return Err(format!(
                "a task payload of {} words",
                s.layout.payload_words
            ));
        }
        Ok(s)
    }

    fn variable(&mut self, m: &Module, id: u32, class: u32, ty: u32) -> Result<(), String> {
        match (class, m.builtin(id)) {
            (SC_INPUT, Some(BI_LOCAL_INVOCATION_INDEX)) => self.local_index = id,
            (SC_INPUT, Some(BI_WORKGROUP_ID)) => self.workgroup = id,
            (SC_TASK_PAYLOAD, _) => {
                let words = match m.array(ty) {
                    Some((of, n)) if n != 0 && m.scalar(of) == Some(Scalar::Uint) => n,
                    _ => return Err("a task payload that is not an array of uint".into()),
                };
                if self.layout.payload_words != 0 {
                    return Err("two task payloads".into());
                }
                (self.layout.payload_words, self.payload) = (words, id);
            }
            (SC_OUTPUT, builtin) => {
                if self.layout.task != 0 {
                    return Err("a task module with an output".into());
                }
                if self.outputs.len() == 64 {
                    return Err("more than 64 outputs".into());
                }
                let elem = match m.array(ty) {
                    Some((of, n)) if n != 0 => of,
                    _ => return Err(format!("output {id} is not an array")),
                };
                let kind = self.kind(m, id, builtin, elem)?;
                self.outputs.push(Output { id, kind, elem });
            }
            _ => {}
        }
        Ok(())
    }

    /// What output `id` holds; a location's place is known once all are ([`Self::arrange`]).
    fn kind(
        &mut self,
        m: &Module,
        id: u32,
        builtin: Option<u32>,
        elem: u32,
    ) -> Result<Kind, String> {
        let l = &mut self.layout;
        match builtin {
            Some(BI_PRIMITIVE_TRIANGLE_INDICES | BI_PRIMITIVE_POINT_INDICES) => {
                return Ok(Kind::Indices);
            }
            Some(BI_PRIMITIVE_LINE_INDICES) => return Err("line indices".into()),
            Some(BI_PRIMITIVE_ID)
                if m.per_primitive(id) && m.scalar(elem) == Some(Scalar::Uint) =>
            {
                l.prim_id = 1;
                return Ok(Kind::PrimitiveId);
            }
            Some(BI_CULL_PRIMITIVE) => {
                l.cull = 1;
                return Ok(Kind::Cull);
            }
            Some(b) => return Err(format!("output built-in {b}")),
            None => {}
        }
        if let Some(at) = m.location(id) {
            if at >= 32 {
                return Err(format!("output location {at}"));
            }
            if !matches!(m.vector(elem), Some((of, 4)) if m.scalar(of) == Some(Scalar::Float)) {
                return Err(format!("output at location {at} is not a vec4 array"));
            }
            return if m.per_primitive(id) {
                add_location(&mut l.ploc, &mut l.nploc, at)?;
                Ok(Kind::Primitive(0))
            } else {
                add_location(&mut l.vloc, &mut l.nvloc, at)?;
                Ok(Kind::Vertex(0))
            };
        }
        let Some(block) = m.declared(elem, OP_TYPE_STRUCT, 2) else {
            return Err(format!("output {id} of no known kind"));
        };
        let members = m.member_builtins(elem);
        for k in 0..block.len() - 2 {
            match members.get(k).copied().flatten() {
                Some(BI_POINT_SIZE) => l.point_size = 1,
                Some(BI_POSITION) => {}
                Some(BI_CLIP_DISTANCE) => {
                    let (ty, n) = m
                        .array(block[k + 2])
                        .ok_or("clip distances that are not 1 to 8 floats")?;
                    if !(1..=8).contains(&n) || m.scalar(ty) != Some(Scalar::Float) {
                        return Err("clip distances that are not 1 to 8 floats".into());
                    }
                    l.clip_count = n;
                }
                Some(b) => return Err(format!("per-vertex built-in {b}")),
                None => return Err("a per-vertex block member that is not a built-in".into()),
            }
        }
        Ok(Kind::Position(members))
    }

    /// The arena's order, once every output is known.
    fn arrange(&mut self, m: &Module) -> Result<(), String> {
        let l = &mut self.layout;
        if l.max_v == 0 || l.max_p == 0 {
            return Err("a mesh module without OutputVertices / OutputPrimitivesEXT".into());
        }
        let count = |of: fn(&Kind) -> bool| self.outputs.iter().filter(|o| of(&o.kind)).count();
        let blocks = count(|k| matches!(k, Kind::Position(_)));
        let indices = count(|k| *k == Kind::Indices);
        if blocks != 1 || indices != 1 {
            return Err(format!(
                "a mesh module with {blocks} position blocks and {indices} index arrays"
            ));
        }
        l.vloc[..l.nvloc as usize].sort_unstable();
        l.ploc[..l.nploc as usize].sort_unstable();
        for o in &mut self.outputs {
            let (all, k) = match &mut o.kind {
                Kind::Vertex(k) => (l.vertex_locations(), k),
                Kind::Primitive(k) => (l.primitive_locations(), k),
                _ => continue,
            };
            let at = m.location(o.id);
            let place = all.iter().rposition(|&a| Some(u32::from(a)) == at);
            *k = place.unwrap_or(0) as u32;
        }
        let reserved = crate::PN_PSO_MEMU_PRIM_ID_LOC;
        if l.prim_id != 0
            && l.vertex_locations()
                .iter()
                .chain(l.primitive_locations())
                .any(|&i| u32::from(i) == reserved)
        {
            return Err(format!(
                "a primitive ID, and an output at location {reserved}"
            ));
        }
        l.vw = l.vertex_word(l.nvloc as u32) + l.clip_count;
        l.pw = l.primitive_word(l.nploc as u32);
        l.indexed = c_int::from(l.points == 0 && l.nploc == 0 && l.cull == 0 && l.prim_id == 0);
        Ok(())
    }
}
