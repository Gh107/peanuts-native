// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A driver's profile as JSON ([`nxhost_vk_hal_probe`], `driver-profile.json`): what the HAL would choose on it, its memory, formats,
//! subgroups, limits and features. Nothing in it says whose phone it is, and it never calls `vka_init`, so Vulkan 1.1 and 1.2
//! drivers and those without placed maps give a whole profile too.

use super::super::super::cfmt::pn_vkb_json_string;
use super::super::written;
use super::*;
use rt_gpu_hal::device_facts::{PnHalDevExts, dev_exts};

unsafe extern "C" {
    // vka_hal.c: the HAL's classification, without a device
    safe fn vka_hal_backend_name_of(driver: c_int, vendor: u32) -> *const c_char;
    safe fn vka_hal_mem_strategy_name_of(
        driver: c_int,
        vendor: u32,
        api: u32,
        placed: c_int,
        exported: c_int,
    ) -> *const c_char;
}

const BCN: [(&str, i32); 12] = [
    ("BC1_RGB_UNORM", 131),
    ("BC1_RGBA_UNORM", 133),
    ("BC2_UNORM", 135),
    ("BC3_UNORM", 137),
    ("BC4_UNORM", 139),
    ("BC4_SNORM", 140),
    ("BC5_UNORM", 141),
    ("BC5_SNORM", 142),
    ("BC6H_UFLOAT", 143),
    ("BC6H_SFLOAT", 144),
    ("BC7_UNORM", 145),
    ("BC7_SRGB", 146),
];
const ASTC: [(&str, i32); 14] = [
    ("ASTC_4x4_UNORM", 157),
    ("ASTC_5x4_UNORM", 159),
    ("ASTC_5x5_UNORM", 161),
    ("ASTC_6x5_UNORM", 163),
    ("ASTC_6x6_UNORM", 165),
    ("ASTC_8x5_UNORM", 167),
    ("ASTC_8x6_UNORM", 169),
    ("ASTC_8x8_UNORM", 171),
    ("ASTC_10x5_UNORM", 173),
    ("ASTC_10x6_UNORM", 175),
    ("ASTC_10x8_UNORM", 177),
    ("ASTC_10x10_UNORM", 179),
    ("ASTC_12x10_UNORM", 181),
    ("ASTC_12x12_UNORM", 183),
];
const COLOR_STORAGE: [(&str, i32); 11] = [
    ("R8G8B8A8_UNORM", 37),
    ("R8G8B8A8_SRGB", 43),
    ("R16G16B16A16_SFLOAT", 97),
    ("R32G32B32A32_SFLOAT", 109),
    ("R16G16_SFLOAT", 83),
    ("R32_SFLOAT", 100),
    ("R8_UNORM", 9),
    ("R16_UINT", 74),
    ("R32_UINT", 98),
    ("B10G11R11_UFLOAT", 122),
    ("A2B10G10R10_UNORM", 64),
];
const DEPTH: [(&str, i32); 5] = [
    ("D16_UNORM", 124),
    ("D32_SFLOAT", 126),
    ("D24_UNORM_S8_UINT", 129),
    ("D32_SFLOAT_S8_UINT", 130),
    ("S8_UINT", 127),
];
const VERTEX_SCALED: [(&str, i32); 6] = [
    ("R8G8_USCALED", 18),
    ("R8G8B8A8_USCALED", 39),
    ("R16G16_SSCALED", 80),
    ("R16G16_USCALED", 79),
    ("R16G16B16A16_SSCALED", 94),
    ("R16G16B16A16_USCALED", 93),
];

/// A JSON string.
fn json(s: &str) -> String {
    let s = CString::new(s).unwrap_or_default();
    // SAFETY: room for each byte's longest form, and a string.
    written(6 * s.count_bytes() + 3, |to, n| unsafe {
        pn_vkb_json_string(to, n, s.as_ptr());
    })
}

/// A group of formats; how many of them no vertex buffer can have.
fn formats(o: &mut String, phone: &Phone, group: &str, list: &[(&str, i32)]) -> usize {
    let mut missing = 0;
    let line = |(name, format): &(&str, i32)| {
        let [optimal, buffer] = phone.format(*format);
        let vertex = buffer & 0x40 != 0;
        missing += usize::from(!vertex);
        let can = |flag| optimal & flag != 0;
        format!(
            "      \"{name}\": {{\"sampled\": {}, \"storage\": {}, \"color_attachment\": {}, \"depth_stencil\": {}, \"transfer_dst\": {}, \"linear_filter\": {}, \"vertex_buffer\": {vertex}, \"optimal_features\": \"{}\", \"buffer_features\": \"{}\"}}",
            can(1),
            can(2),
            can(0x80),
            can(0x200),
            can(0x8000),
            can(0x1000),
            Hex(optimal.into()),
            Hex(buffer.into())
        )
    };
    let lines: Vec<_> = list.iter().map(line).collect();
    fact!(o, "    \"{group}\": {{\n{}\n    }},", lines.join(",\n"));
    missing
}

impl Phone {
    fn profile(&self, o: &mut String) {
        let p = &self.properties;
        let api = self.api;
        let [v11, v12, v13] = [VULKAN_1_1, VULKAN_1_2, VULKAN_1_3].map(|v| api >= v);
        // (a KHR name or its EXT predecessor counts as one)
        let e: PnHalDevExts = dev_exts(self.extensions.iter().map(String::as_str));
        let [mesh, placed, vertex, robust, index, divisor, library, push] =
            [e.mesh, e.placed, e.vin, e.rob, e.i8, e.div, e.gpl, e.push].map(|has| has != 0);
        let memory = self.probe_memory(Extensions {
            addresses: e.bda != 0,
            map2: e.map2 != 0,
            exported: e.fd != 0,
            hardware_buffers: false,
            placed,
        });
        let hidden = !placed && memory.placed.works;
        let named = v12 || e.drv != 0;
        let [
            mut driver,
            mut group,
            mut limits_3,
            mut p13,
            mut task,
            mut align,
            mut pushes,
        ] = [
            DRIVER,
            SUBGROUP,
            MAINTENANCE_3,
            PROPERTIES_13,
            MESH,
            PLACED,
            PUSH,
        ]
        .map(Answer::new);
        self.ask_properties([
            (named, &mut driver),
            (v11, &mut group),
            (v11, &mut limits_3),
            (v13, &mut p13),
            (mesh, &mut task),
            (placed, &mut align),
            (push, &mut pushes),
        ]);
        let [
            mut shaders,
            mut maps,
            mut inputs,
            mut reads,
            mut indices,
            mut rates,
            mut parts,
        ] = [
            MESH_FEATURES,
            PLACED_FEATURES,
            VERTEX_INPUT_FEATURES,
            ROBUSTNESS_FEATURES,
            INDEX_FEATURES,
            DIVISOR_FEATURES,
            LIBRARY_FEATURES,
        ]
        .map(Answer::new);
        let [mut f13, mut f12, mut f11] = [FEATURES_13, FEATURES_12, FEATURES_11].map(Answer::new);
        let core = self.ask_features([
            (mesh, &mut shaders),
            (placed, &mut maps),
            (vertex, &mut inputs),
            (robust, &mut reads),
            (index, &mut indices),
            (divisor, &mut rates),
            (library, &mut parts),
            (v13, &mut f13),
            (v12, &mut f12),
            (v12, &mut f11),
        ]);
        let queue = self.queue();
        let binds = queue.is_some_and(|q| q.1 & 8 != 0);
        let (heaps, types) = self.memory();
        let (id, vendor) = (driver.word("driverID") as c_int, p.word("vendorID"));
        // SAFETY: names that stay, and the custom driver's or null.
        let (backend, strategy, own) = unsafe {
            let backend = if v13 {
                text(vka_hal_backend_name_of(id, vendor))
            } else {
                "GenericFallback".into()
            };
            let (maps, exports) = (memory.placed.works, memory.exported.works);
            let strategy =
                vka_hal_mem_strategy_name_of(id, vendor, api, maps.into(), exports.into());
            let own = vka_driver_tag();
            let own = (!own.is_null()).then(|| text(own));
            (backend, text(strategy), own)
        };
        let tier = match (v13, v11) {
            (true, _) => "1.3+",
            (_, true) => "1.1/1.2",
            _ => "1.0",
        };
        let hex = |v: u32| Hex(v.into());
        fact!(o, "{{\n  \"format\": \"peanuts-hal-probe/1\",");
        fact!(o, "  \"vk_instance\": \"{}\",", version(self.loader));
        fact!(
            o,
            "  \"vk_api\": \"{}\",\n  \"vulkan_tier\": \"{tier}\",",
            version(api)
        );
        fact!(o, "  \"gpu_name\": {},", json(&p.text("deviceName")));
        fact!(o, "  \"vendor_id\": \"{}\",", hex(vendor));
        fact!(o, "  \"device_id\": \"{}\",", hex(p.word("deviceID")));
        fact!(o, "  \"driver_id\": {id},");
        fact!(
            o,
            "  \"driver_version\": \"{}\",",
            hex(p.word("driverVersion"))
        );
        fact!(
            o,
            "  \"driver_name\": {},",
            json(&driver.text("driverName"))
        );
        fact!(
            o,
            "  \"driver_info\": {},",
            json(&driver.text("driverInfo"))
        );
        fact!(
            o,
            "  \"conformance_version\": \"{}\",",
            conformance(&driver)
        );
        let own = own.map_or("null".into(), |own| json(&own));
        fact!(o, "  \"custom_driver_tag\": {own},");
        fact!(o, "  \"selected_backend\": \"{backend}\",");
        fact!(o, "  \"memory_strategy\": \"{strategy}\",");

        fact!(o, "  \"memory\": {{");
        fact!(o, "    \"placed_advertised\": {placed},");
        fact!(o, "    \"placed_usable\": {},", memory.placed.works);
        fact!(o, "    \"placed_unadvertised\": {hidden},");
        fact!(o, "    \"placed_probe\": {},", json(&memory.placed.why));
        fact!(o, "    \"fd_alias_usable\": {},", memory.exported.works);
        fact!(o, "    \"fd_alias_probe\": {},", json(&memory.exported.why));
        fact!(o, "    \"map2_available\": {},", memory.map2);
        let least = align.wide("minPlacedMemoryMapAlignment");
        fact!(o, "    \"min_placed_alignment\": {least},");
        fact!(o, "    \"device_local_mib\": {},", local_mib(&heaps));
        let most = p.word("maxMemoryAllocationCount");
        fact!(o, "    \"max_memory_allocation_count\": {most},");
        let most = limits_3.wide("maxMemoryAllocationSize");
        fact!(o, "    \"max_memory_allocation_size\": {most},");
        let list = |items: Vec<String>| items.join(", ");
        let heap = |(size, flags): &(u64, u32)| {
            format!(
                "{{\"size_mib\": {}, \"flags\": \"{}\"}}",
                size >> 20,
                hex(*flags)
            )
        };
        fact!(
            o,
            "    \"heaps\": [{}],",
            list(heaps.iter().map(heap).collect())
        );
        let kind = |[heap, flags]: &[u32; 2]| {
            format!("{{\"heap\": {heap}, \"flags\": \"{}\"}}", hex(*flags))
        };
        fact!(
            o,
            "    \"types\": [{}]\n  }},",
            list(types.iter().map(kind).collect())
        );

        fact!(o, "  \"extension_count\": {},", self.extensions.len());
        let names = self.extensions.iter().map(|e| json(e)).collect();
        fact!(o, "  \"extensions\": [{}],", list(names));

        fact!(o, "  \"formats\": {{");
        formats(o, self, "bcn", &BCN);
        formats(o, self, "astc", &ASTC);
        formats(o, self, "color_storage", &COLOR_STORAGE);
        formats(o, self, "depth", &DEPTH);
        let missing = formats(o, self, "vertex_scaled", &VERTEX_SCALED);
        fact!(o, "    \"scaled_vertex_missing_count\": {missing},");
        fact!(
            o,
            "    \"requires_scaled_vertex_convert\": {}\n  }},",
            missing > 0
        );

        let size = group.word("subgroupSize");
        let or_size = |name| Some(p13.word(name)).filter(|n| *n != 0).unwrap_or(size);
        let operations = group.word("supportedOperations");
        fact!(o, "  \"subgroups\": {{\n    \"size\": {size},");
        fact!(o, "    \"min_size\": {},", or_size("minSubgroupSize"));
        fact!(o, "    \"max_size\": {},", or_size("maxSubgroupSize"));
        fact!(
            o,
            "    \"supported_stages\": \"{}\",",
            hex(group.word("supportedStages"))
        );
        fact!(o, "    \"supported_operations\": \"{}\",", hex(operations));
        let quads = group.on("quadOperationsInAllStages");
        fact!(o, "    \"quad_in_all_stages\": {quads},");
        let required = if f13.on("subgroupSizeControl") {
            p13.word("requiredSubgroupSizeStages")
        } else {
            0
        };
        fact!(o, "    \"required_size_stages\": \"{}\",", hex(required));
        fact!(o, "    \"subgroup_size_control_ext\": {},", e.sub_ctrl != 0);
        const OPERATIONS: [&str; 8] = [
            "basic",
            "vote",
            "arithmetic",
            "ballot",
            "shuffle",
            "shuffle_relative",
            "clustered",
            "quad",
        ];
        let can = |(i, name)| format!("\"{name}\": {}", operations >> i & 1 != 0);
        let can = list(OPERATIONS.iter().enumerate().map(can).collect());
        fact!(o, "    \"ops\": {{{can}}}\n  }},");

        fact!(o, "  \"limits\": {{");
        let limits = |o: &mut String, names: &[&str]| {
            for name in names {
                fact!(o, "    \"{name}\": {},", p.word(name));
            }
        };
        limits(
            o,
            &[
                "maxImageDimension2D",
                "maxImageDimension3D",
                "maxImageDimensionCube",
                "maxImageArrayLayers",
                "maxComputeSharedMemorySize",
            ],
        );
        let [x, y, z] = p.words("maxComputeWorkGroupCount");
        fact!(o, "    \"maxComputeWorkGroupCount\": [{x}, {y}, {z}],");
        limits(
            o,
            &[
                "maxComputeWorkGroupInvocations",
                "maxUniformBufferRange",
                "maxStorageBufferRange",
            ],
        );
        for name in [
            "minUniformBufferOffsetAlignment",
            "minStorageBufferOffsetAlignment",
        ] {
            fact!(o, "    \"{name}\": {},", p.wide(name));
        }
        limits(
            o,
            &[
                "maxPerStageDescriptorSampledImages",
                "maxPerStageDescriptorStorageImages",
                "maxBoundDescriptorSets",
                "maxPushConstantsSize",
            ],
        );
        fact!(
            o,
            "    \"maxPushDescriptors\": {},",
            pushes.word("maxPushDescriptors")
        );
        limits(
            o,
            &[
                "maxVertexInputBindings",
                "maxVertexInputAttributes",
                "maxMemoryAllocationCount",
                "maxSamplerAllocationCount",
            ],
        );
        let sparse = p.wide("sparseAddressSpaceSize") >> 20;
        fact!(o, "    \"sparseAddressSpaceMiB\": {sparse},");
        let tick = f32::from_bits(p.word("timestampPeriod"));
        fact!(o, "    \"timestampPeriod\": {tick:.6},");
        let stamps = p.on("timestampComputeAndGraphics");
        fact!(o, "    \"timestampComputeAndGraphics\": {stamps},");
        for name in ["maxMeshSharedMemorySize", "maxTaskSharedMemorySize"] {
            fact!(o, "    \"{name}\": {},", task.word(name));
        }
        fact!(o, "    \"queue_graphicsCompute\": {},", queue.is_some());
        fact!(o, "    \"queue_sparseBinding\": {binds},");
        let (shape, strict) = (
            "residencyStandard2DBlockShape",
            "residencyNonResidentStrict",
        );
        fact!(o, "    \"sparse_standard2DBlockShape\": {},", p.on(shape));
        fact!(o, "    \"sparse_nonResidentStrict\": {},", p.on(strict));
        let sparse = self.sparse_images(&core, binds);
        fact!(o, "    \"sparse_residencyImages\": {sparse}\n  }},");

        // (a structure the driver was not asked for is all zeroes: false)
        let said: [(&Answer, &[&str]); 3] = [
            (
                &core,
                &[
                    "textureCompressionBC",
                    "textureCompressionASTC_LDR",
                    "textureCompressionETC2",
                    "geometryShader",
                    "tessellationShader",
                    "shaderInt64",
                    "shaderInt16",
                    "shaderFloat64",
                    "shaderStorageImageReadWithoutFormat",
                    "shaderStorageImageWriteWithoutFormat",
                    "shaderStorageImageExtendedFormats",
                    "dualSrcBlend",
                    "logicOp",
                    "depthClamp",
                    "fillModeNonSolid",
                    "multiViewport",
                    "imageCubeArray",
                    "independentBlend",
                    "sparseBinding",
                    "sparseResidencyBuffer",
                    "sparseResidencyImage2D",
                ],
            ),
            (
                &f12,
                &[
                    "timelineSemaphore",
                    "bufferDeviceAddress",
                    "runtimeDescriptorArray",
                    "descriptorBindingPartiallyBound",
                    "descriptorBindingSampledImageUpdateAfterBind",
                    "imagelessFramebuffer",
                    "samplerFilterMinmax",
                    "drawIndirectCount",
                ],
            ),
            (
                &f13,
                &[
                    "dynamicRendering",
                    "synchronization2",
                    "subgroupSizeControl",
                    "pipelineCreationCacheControl",
                ],
            ),
        ];
        let mut lines: Vec<(&str, bool)> = vec![];
        for (of, names) in said {
            lines.extend(names.iter().map(|name| (*name, of.on(name))));
        }
        lines.extend([
            ("memoryMapPlaced", maps.on("memoryMapPlaced") || hidden),
            ("pushDescriptor", push),
            (
                "vertexInputDynamicState",
                inputs.on("vertexInputDynamicState"),
            ),
            ("nullDescriptor", reads.on("nullDescriptor")),
            ("indexTypeUint8", indices.on("indexTypeUint8")),
            (
                "vertexAttributeInstanceRateDivisor",
                rates.on("vertexAttributeInstanceRateDivisor"),
            ),
            (
                "graphicsPipelineLibrary",
                parts.on("graphicsPipelineLibrary"),
            ),
            ("meshShader", shaders.on("meshShader")),
            ("taskShader", shaders.on("taskShader")),
        ]);
        let lines = lines
            .iter()
            .map(|(name, on)| format!("    \"{name}\": {on}"));
        let lines: Vec<_> = lines.collect();
        fact!(o, "  \"features\": {{\n{}\n  }}\n}}", lines.join(",\n"));
    }
}

/// The driver's profile: its JSON, and 0, 1 with an `error` in it.
fn profile() -> (String, c_int) {
    let mut o = String::new();
    let format = "{\"format\": \"peanuts-hal-probe/1\"";
    match Phone::open(c"peanuts hal probe") {
        Err(No::Library) => {
            fact!(
                o,
                "{format}, \"error\": \"no Vulkan library (libvulkan.so)\"}}"
            );
            return (o, 1);
        }
        Err(No::Vulkan(loader, why)) => {
            let loader = version(loader);
            fact!(
                o,
                "{format}, \"vk_instance\": \"{loader}\", \"error\": \"{why}\"}}"
            );
            return (o, 1);
        }
        Ok(phone) => phone.profile(&mut o),
    }
    (o, 0)
}

/// The driver's profile into `cap` bytes: 0, 1 with an `error` in it, -1 when they are too few (or null).
///
/// # Safety
///
/// `to` is null or has `cap` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn nxhost_vk_hal_probe(to: *mut c_char, cap: c_int) -> c_int {
    if to.is_null() || cap < 64 {
        return -1;
    }
    let (mut o, mut code) = profile();
    if o.len() >= cap as usize {
        o = "{\"format\":\"peanuts-hal-probe/1\",\"error\":\"truncated\"}\n".into();
        code = -1;
    }
    // SAFETY: the caller's.
    unsafe { put(to, cap as usize, &o) };
    code
}
