// SPDX-License-Identifier: GPL-3.0-only
//! Recognize the neural upscaler interface before the replay substitutes a scaler.
use super::*;

// dmsh_abi_vk.h and VkDescriptorType.
const COMPUTE: u8 = 5;
const HMMA: u16 = 128;
const RW: u8 = 1;
const ATOMIC: u8 = 2;
const COMBINED_SAMPLER: u8 = 1;
const STORAGE_IMAGE: u8 = 3;

fn matches_interface(bindings: &[PnVkaBind]) -> bool {
    let (mut textures, mut images, mut buffers, mut pushes) = (0, 0, 0, 0);
    for b in bindings {
        match b.kind {
            DMSH_VK_KIND_TEX
                if b.desc == COMBINED_SAMPLER && b.skind != 0 && b.dim == 1 && b.count <= 1 =>
            {
                textures += 1
            }
            DMSH_VK_KIND_IMG
                if b.desc == STORAGE_IMAGE
                    && b.flags & (RW | ATOMIC) == RW
                    && b.dim == 1
                    && b.count <= 1 =>
            {
                images += 1
            }
            DMSH_VK_KIND_SBUF if b.flags & RW == 0 => buffers += 1,
            DMSH_VK_KIND_DRVCB => pushes += i32::from(i32::from(b.reg) == PN_PSO_VKA_PUSH_BANK),
            DMSH_VK_KIND_SUPPORT => {}
            _ => return false,
        }
    }
    (textures, images, buffers, pushes) == (1, 1, 1, 1)
}

/// The unlisted neural upscaler must be an HMMA compute shader with exactly
/// one input texture, writable image, read-only buffer and push bank.
///
/// # Safety
/// Non-null entry must be readable and non-null bindings must supply
/// entry.bind_count consecutive records, as for pn_pso_vka_walk.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_vka_ndsr(
    entry: *const PnVkaEntry,
    bindings: *const PnVkaBind,
) -> bool {
    // SAFETY: entry is null or the replay's library entry.
    let Some(e) = (unsafe { entry.as_ref() }) else {
        return false;
    };
    if e.stage != COMPUTE || e.flags & HMMA == 0 || bindings.is_null() {
        return false;
    }
    // SAFETY: bind_count is the length of this entry's record array.
    matches_interface(unsafe { std::slice::from_raw_parts(bindings, usize::from(e.bind_count)) })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn network() -> [PnVkaBind; 6] {
        [
            PnVkaBind {
                kind: DMSH_VK_KIND_TEX,
                desc: COMBINED_SAMPLER,
                skind: 1,
                dim: 1,
                count: 1,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_IMG,
                desc: STORAGE_IMAGE,
                flags: RW,
                dim: 1,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_SBUF,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_DRVCB,
                reg: 24,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_DRVCB,
                reg: 2,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_SUPPORT,
                ..Default::default()
            },
        ]
    }
    #[test]
    fn only_compute_matrix_networks_qualify() {
        let b = network();
        for (stage, flags, expected) in [(5, 128, true), (1, 128, false), (5, 0, false)] {
            let e = PnVkaEntry {
                stage,
                flags,
                bind_count: b.len() as u16,
                ..Default::default()
            };
            // SAFETY: bind_count is the size of the array above.
            assert_eq!(unsafe { pn_pso_vka_ndsr(&e, b.as_ptr()) }, expected);
        }
    }
    #[test]
    fn unrelated_storage_and_extra_bindings_disqualify() {
        let original = network();
        for change in 0..7 {
            let mut b = original;
            match change {
                0 => b[0].count = 2,
                1 => b[1].flags |= ATOMIC,
                2 => b[2].flags = RW,
                3 => b[3].reg = 0,
                4 => b[4] = b[0],
                5 => b[5].kind = 255,
                _ => b[1].flags = 0,
            }
            assert!(!matches_interface(&b));
        }
    }
}
