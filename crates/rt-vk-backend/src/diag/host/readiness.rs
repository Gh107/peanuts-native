// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The readiness check's Vulkan facts ([`nxhost_vk_readiness`]): what the device and the driver the game would run on report, for the
//! launcher to compare with the host's own needs and the game profile's rows (`Readiness.java`; `app/README.md`, "Readiness
//! check"). [`profile`] says the same and more for a driver's profile.
//!
//! It makes an instance of its own on the driver the replay loads (`DM_VK_DRIVER`, else the system's) and asks the first physical
//! device, as the replay does. Nothing here decides: the facts are `key=value` lines whose keys the profiles' `readiness.tsv` rows
//! name (`games/README.md`, "Readiness rows"), and a key the driver does not report is simply absent (it reads as missing).

/// A line of the report.
macro_rules! fact {
    ($to:expr, $($arg:tt)*) => {{ let _ = writeln!($to, $($arg)*); }};
}

pub(super) mod answers;
mod probe;
mod profile;

pub(super) use profile::hal_probe;

use super::super::cfmt::cut;
use super::replay::vka_driver_tag;
use super::{put, text};
use crate::texture::vk::ImageFormatProperties;
use answers::*;
use probe::{Extensions, exported_allowed};
use rt_config::log::Hex;
use rt_gpu_hal::device_facts::pn_hal_list_complete;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fmt::Write;
use std::ptr::{null, null_mut};

type Handle = *mut c_void;
type Entry = Option<unsafe extern "C" fn()>;
type Ask = unsafe extern "C" fn(Handle, *mut c_void);
/// `vkGetPhysicalDeviceFormatProperties`: linear and optimal tiling's features, a buffer's.
type Formats = unsafe extern "C" fn(Handle, i32, *mut [u32; 3]);

const VULKAN_1_1: u32 = 1 << 22 | 1 << 12;
const VULKAN_1_2: u32 = 1 << 22 | 2 << 12;
const VULKAN_1_3: u32 = 1 << 22 | 3 << 12;

unsafe extern "C" {
    // custom_driver/loader.rs: the custom driver when DM_VK_DRIVER names one (opened once per process: the replay gets the same library)
    safe fn vka_driver_open() -> *mut c_void;
}

/// The driver, open, with its first physical device.
struct Phone {
    get: unsafe extern "C" fn(Handle, *const c_char) -> Entry,
    instance: Handle,
    physical: Handle,
    /// The instance's version.
    loader: u32,
    properties: Answer,
    api: u32,
    /// The device's extensions, and whether the list is all there.
    extensions: Vec<String>,
    complete: bool,
}

/// Why there is no phone to ask.
enum No {
    Library,
    /// With the instance's version.
    Vulkan(u32, String),
}

/// `VkApplicationInfo`
#[repr(C)]
struct AppInfo {
    kind: i32,
    next: *const c_void,
    name: *const c_char,
    version: u32,
    engine: *const c_char,
    engine_version: u32,
    api: u32,
}

/// `VkInstanceCreateInfo`
#[repr(C)]
struct InstanceInfo {
    kind: i32,
    next: *const c_void,
    flags: u32,
    app: *const AppInfo,
    layers: u32,
    layer_names: *const *const c_char,
    extensions: u32,
    extension_names: *const *const c_char,
}

fn library() -> *mut c_void {
    let own = vka_driver_open();
    if !own.is_null() {
        return own;
    }
    #[cfg(target_os = "android")]
    use libc::dlopen;
    #[cfg(not(target_os = "android"))]
    unsafe extern "C" {
        // desktop-host: the loader's other names too
        #[link_name = "dm_desktop_dlopen"]
        fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    }
    // SAFETY: a library's name.
    unsafe { dlopen(c"libvulkan.so".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) }
}

impl Phone {
    /// Vulkan's function of this name, of the type `F`.
    fn find<F: Copy>(&self, name: &CStr) -> Option<F> {
        // SAFETY: the instance; the caller gives the function its type.
        unsafe { find(self.get, self.instance, name) }
    }

    fn open(app: &CStr) -> Result<Self, No> {
        let library = library();
        // SAFETY: an open library, and the function of that name.
        let get = unsafe {
            let get = (!library.is_null())
                .then(|| libc::dlsym(library, c"vkGetInstanceProcAddr".as_ptr()));
            let get = get.filter(|f| !f.is_null()).ok_or(No::Library)?;
            std::mem::transmute::<Handle, unsafe extern "C" fn(Handle, *const c_char) -> Entry>(get)
        };
        type Version = unsafe extern "C" fn(*mut u32) -> i32;
        type Create = unsafe extern "C" fn(*const InstanceInfo, *const c_void, *mut Handle) -> i32;
        type List = unsafe extern "C" fn(Handle, *mut u32, *mut Handle) -> i32;
        type Extensions =
            unsafe extern "C" fn(Handle, *const c_char, *mut u32, *mut [u8; 260]) -> i32;
        let mut loader = 1 << 22;
        // SAFETY: Vulkan's functions by their names, complete descriptions, and room for the answers.
        unsafe {
            if let Some(version) = find::<Version>(get, null_mut(), c"vkEnumerateInstanceVersion") {
                version(&mut loader);
            }
            let no = |why: &str| No::Vulkan(loader, why.into());
            let create: Create =
                find(get, null_mut(), c"vkCreateInstance").ok_or(no("no vkCreateInstance"))?;
            let app = AppInfo {
                kind: 0,
                next: null(),
                name: app.as_ptr(),
                version: 0,
                engine: c"nxnative".as_ptr(),
                engine_version: 0,
                api: match loader {
                    VULKAN_1_3.. => VULKAN_1_3,
                    VULKAN_1_1.. => VULKAN_1_1,
                    _ => 1 << 22,
                },
            };
            let info = InstanceInfo {
                kind: 1,
                next: null(),
                flags: 0,
                app: &app,
                layers: 0,
                layer_names: null(),
                extensions: 0,
                extension_names: null(),
            };
            let mut instance = null_mut();
            let r = create(&info, null(), &mut instance);
            if r != 0 {
                return Err(no(&format!("vkCreateInstance returned {r}")));
            }
            let mut phone = Phone {
                get,
                instance,
                physical: null_mut(),
                loader,
                properties: Answer::new(PROPERTIES),
                api: 0,
                extensions: vec![],
                complete: false,
            };
            let mut n = 1;
            let list: Option<List> = phone.find(c"vkEnumeratePhysicalDevices");
            let r = list.map_or(-1, |list| list(instance, &mut n, &mut phone.physical));
            if r < 0 || n == 0 || phone.physical.is_null() {
                return Err(no("no Vulkan physical device"));
            }
            if let Some(ask) = phone.find::<Ask>(c"vkGetPhysicalDeviceProperties") {
                ask(phone.physical, phone.properties.plain());
            }
            phone.api = phone.properties.word("apiVersion");
            if let Some(list) = phone.find::<Extensions>(c"vkEnumerateDeviceExtensionProperties") {
                let (mut n, mut filled) = (0, 0);
                let counted = list(phone.physical, null(), &mut n, null_mut());
                let mut all = vec![[0; 260]; n as usize];
                if n != 0 {
                    filled = list(phone.physical, null(), &mut n, all.as_mut_ptr());
                }
                all.truncate(n as usize);
                let name = |e: [u8; 260]| {
                    let name = CStr::from_bytes_until_nul(&e[..256]).unwrap_or_default();
                    name.to_string_lossy().into_owned()
                };
                phone.extensions = all.into_iter().map(name).collect();
                phone.complete = pn_hal_list_complete(counted, filled);
            }
            Ok(phone)
        }
    }

    fn has(&self, extension: &str) -> bool {
        self.extensions.iter().any(|e| e == extension)
    }

    /// What the device says of `answers`, those that are asked for.
    fn ask_properties<const N: usize>(&self, answers: [(bool, &mut Answer); N]) {
        let mut all = Answer::new(PROPERTIES);
        let first = chain(answers);
        all.next(first);
        if let Some(ask) = self.find::<Ask>(c"vkGetPhysicalDeviceProperties2")
            && !first.is_null()
        {
            // SAFETY: room for the answers.
            unsafe { ask(self.physical, all.structure()) };
        }
    }

    /// The features of Vulkan 1.0, and those of `answers` that are asked for.
    fn ask_features<const N: usize>(&self, answers: [(bool, &mut Answer); N]) -> Answer {
        let mut all = Answer::new(FEATURES);
        all.next(chain(answers));
        // SAFETY: room for the answers.
        unsafe {
            if let Some(ask) = self.find::<Ask>(c"vkGetPhysicalDeviceFeatures2") {
                ask(self.physical, all.structure());
            } else if let Some(ask) = self.find::<Ask>(c"vkGetPhysicalDeviceFeatures") {
                ask(self.physical, all.plain());
            }
        }
        all
    }

    /// A format's features: optimal tiling's, and a buffer's.
    fn format(&self, format: i32) -> [u32; 2] {
        let mut said = [0; 3];
        if let Some(ask) = self.find::<Formats>(c"vkGetPhysicalDeviceFormatProperties") {
            // SAFETY: room for the answer.
            unsafe { ask(self.physical, format, &mut said) };
        }
        [said[1], said[2]]
    }

    /// Whether sparse images can be made as the replay takes them (`vka_dev.c`): binding, 2D residency, the standard block shape and
    /// strict reads of what is not resident, on the replay's queue.
    fn sparse_images(&self, features: &Answer, queue_binds: bool) -> bool {
        let p = &self.properties;
        features.on("sparseBinding")
            && features.on("sparseResidencyImage2D")
            && p.on("residencyStandard2DBlockShape")
            && p.on("residencyNonResidentStrict")
            && queue_binds
    }

    /// The memory heaps, bytes and flags, and the types, each its heap and its flags.
    fn memory(&self) -> (Vec<(u64, u32)>, Vec<[u32; 2]>) {
        let mut said = Answer::new((0, "types types*64 heaps heap*65"));
        if let Some(ask) = self.find::<Ask>(c"vkGetPhysicalDeviceMemoryProperties") {
            // SAFETY: room for the answer.
            unsafe { ask(self.physical, said.plain()) };
        }
        let words: [u32; 130] = said.words("types");
        let heap = |i: usize| {
            let at = 66 + 4 * i;
            (
                u64::from(words[at + 1]) << 32 | u64::from(words[at]),
                words[at + 2],
            )
        };
        let kind = |i: usize| [words[2 + 2 * i], words[1 + 2 * i]];
        let types = (0..words[0].min(32) as usize).map(kind);
        (
            (0..words[65].min(16) as usize).map(heap).collect(),
            types.collect(),
        )
    }
}

/// The device-local heaps, in MiB (on a phone, the system's RAM the GPU shares).
fn local_mib(heaps: &[(u64, u32)]) -> u64 {
    heaps
        .iter()
        .filter(|h| h.1 & 1 != 0)
        .map(|h| h.0)
        .sum::<u64>()
        >> 20
}

impl Drop for Phone {
    fn drop(&mut self) {
        type Destroy = unsafe extern "C" fn(Handle, *const c_void);
        if let Some(destroy) = self.find::<Destroy>(c"vkDestroyInstance") {
            // SAFETY: its own, and nothing of it is left.
            unsafe { destroy(self.instance, null()) };
        }
    }
}

/// # Safety
///
/// `F` is the type of the function of that name.
unsafe fn find<F: Copy>(
    get: unsafe extern "C" fn(Handle, *const c_char) -> Entry,
    instance: Handle,
    name: &CStr,
) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<Handle>()) };
    // SAFETY: the instance or null; the caller's type.
    unsafe { get(instance, name.as_ptr()).map(|f| std::mem::transmute_copy(&f)) }
}

fn version(v: u32) -> String {
    format!("{}.{}.{}", v >> 22 & 0x7f, v >> 12 & 0x3ff, v & 0xfff)
}

/// The extensions a requirement or the report may name; each one present is `ext.<name>=1`.
const EXTENSIONS: [&str; 20] = [
    "VK_KHR_swapchain",
    "VK_KHR_map_memory2",
    "VK_EXT_map_memory_placed",
    "VK_KHR_external_memory_fd",
    "VK_KHR_push_descriptor",
    "VK_EXT_vertex_input_dynamic_state",
    "VK_KHR_robustness2",
    "VK_EXT_robustness2",
    "VK_KHR_index_type_uint8",
    "VK_EXT_index_type_uint8",
    "VK_KHR_vertex_attribute_divisor",
    "VK_EXT_vertex_attribute_divisor",
    "VK_EXT_graphics_pipeline_library",
    "VK_EXT_mesh_shader",
    "VK_GOOGLE_display_timing",
    "VK_EXT_transform_feedback",
    "VK_EXT_custom_border_color",
    "VK_EXT_depth_clip_enable",
    "VK_EXT_provoking_vertex",
    "VK_QCOM_queue_perf_hint",
];

/// Formats whose sparse residency decides how large sparse texture arrays are made (`vka_tex.c`: a format without it gets a dense
/// image, capped by `DM_VK_SPARSE_RES` `dense_mb=`).
const SPARSE_FORMATS: [(&str, i32); 7] = [
    ("rgba8", 37),
    ("rgba16f", 97),
    ("bc1", 133),
    ("bc6h", 143),
    ("bc7", 145),
    ("astc4x4", 157),
    ("astc8x8", 171),
];

const LIMITS: [&str; 8] = [
    "maxComputeSharedMemorySize",
    "maxImageDimension2D",
    "maxImageArrayLayers",
    "maxStorageBufferRange",
    "maxPerStageDescriptorSampledImages",
    "maxPerStageDescriptorStorageImages",
    "maxBoundDescriptorSets",
    "maxMemoryAllocationCount",
];

const FEATURES_SAID: [&str; 24] = [
    "geometryShader",
    "tessellationShader",
    "textureCompressionBC",
    "textureCompressionASTC_LDR",
    "textureCompressionETC2",
    "shaderInt64",
    "shaderInt16",
    "shaderFloat64",
    "shaderStorageImageReadWithoutFormat",
    "shaderStorageImageWriteWithoutFormat",
    "shaderStorageImageExtendedFormats",
    "shaderImageGatherExtended",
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
    "sparseResidencyImage3D",
    "sparseResidencyAliased",
];
const FEATURES_SAID_11: [&str; 2] = ["shaderDrawParameters", "storageBuffer16BitAccess"];
const FEATURES_SAID_12: [&str; 9] = [
    "timelineSemaphore",
    "bufferDeviceAddress",
    "runtimeDescriptorArray",
    "descriptorBindingPartiallyBound",
    "descriptorBindingSampledImageUpdateAfterBind",
    "shaderFloat16",
    "storageBuffer8BitAccess",
    "scalarBlockLayout",
    "drawIndirectCount",
];
const FEATURES_SAID_13: [&str; 3] = [
    "dynamicRendering",
    "synchronization2",
    "subgroupSizeControl",
];
const FEATURES_SAID_MESH: [&str; 2] = ["meshShader", "taskShader"];

/// A driver's string on one line: no trouble for the parser, which splits at the first '='.
fn one_line(mut s: String) -> String {
    cut(&mut s, 512);
    s.replace(['\n', '\r'], " ")
}

fn features(o: &mut String, said: &Answer, names: &[&str]) {
    for name in names {
        fact!(o, "feature.{name}={}", c_int::from(said.on(name)));
    }
}

impl Phone {
    fn facts(&self, o: &mut String) {
        let p = &self.properties;
        fact!(o, "gpu.name={}", one_line(p.text("deviceName")));
        let hex = |name| Hex(p.word(name).into());
        fact!(
            o,
            "gpu.vendor={}\ngpu.device={}",
            hex("vendorID"),
            hex("deviceID")
        );
        fact!(
            o,
            "driver.version={}\nvk.api={}",
            hex("driverVersion"),
            version(self.api)
        );
        let (v12, v13) = (self.api >= VULKAN_1_2, self.api >= VULKAN_1_3);
        for name in EXTENSIONS.into_iter().filter(|e| self.has(e)) {
            fact!(o, "ext.{name}=1");
        }
        let complete = c_int::from(self.complete);
        fact!(
            o,
            "ext.count={}\next.complete={complete}",
            self.extensions.len()
        );
        let mesh = self.has("VK_EXT_mesh_shader");
        let placed = self.has("VK_EXT_map_memory_placed");
        let hidden = self.memory_facts(placed, o) && !placed;
        if hidden {
            // placed maps the driver has but does not advertise count as present: the replay uses them the same way
            fact!(
                o,
                "ext.VK_KHR_map_memory2=1\next.VK_EXT_map_memory_placed=1"
            );
            fact!(o, "placed.unadvertised=1");
        }
        // the driver's identity (1.2 core), and the 1.1 and 1.3 properties the requirements may name
        if v12
            && self
                .find::<Ask>(c"vkGetPhysicalDeviceProperties2")
                .is_some()
        {
            let [mut p13, mut p11, mut task, mut driver] =
                [PROPERTIES_13, PROPERTIES_11, MESH, DRIVER].map(Answer::new);
            self.ask_properties([
                (v13, &mut p13),
                (true, &mut p11),
                (mesh, &mut task),
                (true, &mut driver),
            ]);
            fact!(o, "driver.id={}", driver.word("driverID") as i32);
            fact!(o, "driver.name={}", one_line(driver.text("driverName")));
            fact!(o, "driver.info={}", one_line(driver.text("driverInfo")));
            fact!(o, "driver.conformance={}", conformance(&driver));
            let stages = Hex(p11.word("subgroupSupportedStages").into());
            let size = p11.word("subgroupSize");
            fact!(
                o,
                "limit.subgroupSize={size}\nlimit.subgroupStages={stages}"
            );
            let mut limit = |of: &Answer, name| fact!(o, "limit.{name}={}", of.word(name));
            if v13 {
                limit(&p13, "minSubgroupSize");
                limit(&p13, "maxSubgroupSize");
            }
            if mesh {
                limit(&task, "maxMeshSharedMemorySize");
                limit(&task, "maxTaskSharedMemorySize");
            }
        }
        for name in LIMITS {
            fact!(o, "limit.{name}={}", p.word(name));
        }
        fact!(
            o,
            "limit.sparseAddressSpaceMiB={}",
            p.wide("sparseAddressSpaceSize") >> 20
        );
        // core 1.0 by name, then the 1.2 and 1.3 ones the replay requires or uses, and the extensions' own
        let [mut shaders, mut maps, mut f13, mut f12, mut f11] = [
            MESH_FEATURES,
            PLACED_FEATURES,
            FEATURES_13,
            FEATURES_12,
            FEATURES_11,
        ]
        .map(Answer::new);
        let core = self.ask_features([
            (mesh, &mut shaders),
            (placed, &mut maps),
            (v13, &mut f13),
            (v12, &mut f12),
            (v12, &mut f11),
        ]);
        features(o, &core, &FEATURES_SAID);
        if v12 {
            features(o, &f11, &FEATURES_SAID_11);
            features(o, &f12, &FEATURES_SAID_12);
        }
        if v13 {
            features(o, &f13, &FEATURES_SAID_13);
        }
        if placed {
            features(o, &maps, &["memoryMapPlaced"]);
        }
        if hidden {
            fact!(o, "feature.memoryMapPlaced=1");
        }
        if mesh {
            features(o, &shaders, &FEATURES_SAID_MESH);
        }
        // the replay's one queue is the first family with graphics and compute; sparse binds go to it too
        let queue = self.queue();
        let binds = queue.is_some_and(|q| q.1 & 8 != 0);
        fact!(o, "queue.graphicsCompute={}", c_int::from(queue.is_some()));
        fact!(o, "queue.sparseBinding={}", c_int::from(binds));
        let shape = c_int::from(p.on("residencyStandard2DBlockShape"));
        let strict = c_int::from(p.on("residencyNonResidentStrict"));
        fact!(
            o,
            "sparse.standard2DBlockShape={shape}\nsparse.nonResidentStrict={strict}"
        );
        let sparse = self.sparse_images(&core, binds);
        fact!(o, "sparse.residencyImages={}", c_int::from(sparse));
        for (name, format) in SPARSE_FORMATS {
            let [optimal, _] = self.format(format);
            // sampled and copied to
            fact!(
                o,
                "format.{name}={}",
                c_int::from(optimal & 0x8001 == 0x8001)
            );
            let made = sparse && self.sparse_format(format);
            fact!(o, "sparse.format.{name}={}", c_int::from(made));
        }
        fact!(o, "memory.deviceLocalMiB={}", local_mib(&self.memory().0));
    }

    /// Whether a sparse residency 2D array image of a format can be made (sampled, uploaded to), as `vka_tex.c` asks before it makes
    /// one.
    fn sparse_format(&self, format: i32) -> bool {
        type Image = unsafe extern "C" fn(
            Handle,
            i32,
            i32,
            i32,
            u32,
            u32,
            *mut ImageFormatProperties,
        ) -> i32;
        type Sparse = unsafe extern "C" fn(Handle, i32, i32, i32, u32, i32, *mut u32, *mut c_void);
        let image: Option<Image> = self.find(c"vkGetPhysicalDeviceImageFormatProperties");
        let sparse: Option<Sparse> = self.find(c"vkGetPhysicalDeviceSparseImageFormatProperties");
        let (Some(image), Some(sparse)) = (image, sparse) else {
            return false;
        };
        const IMAGE_2D: i32 = 1;
        const OPTIMAL: i32 = 0;
        const SAMPLED_AND_COPIED: u32 = 4 | 2 | 1;
        const SPARSE_RESIDENCY: u32 = 1 | 2;
        let mut said = ImageFormatProperties::default();
        let mut n = 0;
        let (uses, flags) = (SAMPLED_AND_COPIED, SPARSE_RESIDENCY);
        // SAFETY: room for the answers.
        unsafe {
            if image(
                self.physical,
                format,
                IMAGE_2D,
                OPTIMAL,
                uses,
                flags,
                &mut said,
            ) == 0
            {
                sparse(
                    self.physical,
                    format,
                    IMAGE_2D,
                    1,
                    uses,
                    OPTIMAL,
                    &mut n,
                    null_mut(),
                );
            }
        }
        n != 0
    }

    /// How guest memory would be had; whether it can be placed.
    fn memory_facts(&self, placed: bool, o: &mut String) -> bool {
        let exported = self.has("VK_KHR_external_memory_fd");
        let said = self.probe_memory(Extensions {
            addresses: self.has("VK_KHR_buffer_device_address"),
            map2: self.has("VK_KHR_map_memory2"),
            exported,
            hardware_buffers: self.has("VK_ANDROID_external_memory_android_hardware_buffer")
                && self.has("VK_EXT_queue_family_foreign"),
            placed,
        });
        if !said.no_device {
            fact!(o, "placed.probe.map2Available={}", c_int::from(said.map2));
        }
        let usable = c_int::from(said.placed.works);
        fact!(
            o,
            "memory.placedUsable={usable}\nmemory.placedProbe={}",
            said.placed.why
        );
        if said.no_device || said.placed.works {
            return said.placed.works;
        }
        if exported && exported_allowed() {
            let works = c_int::from(said.exported.works);
            fact!(
                o,
                "memory.fdAlias={works}\nmemory.fdAliasProbe={}",
                said.exported.why
            );
        }
        if !said.exported.works {
            let buffers = &said.hardware_buffers;
            let default = c_int::from(said.hardware_buffers_default);
            fact!(o, "memory.ahbAlias={}", c_int::from(buffers.works));
            fact!(
                o,
                "memory.ahbAliasDefault={default}\nmemory.ahbAliasProbe={}",
                buffers.why
            );
            fact!(o, "memory.shadowPool={}", c_int::from(said.shadow.works));
            fact!(o, "memory.shadowPoolProbe={}", said.shadow.why);
        }
        false
    }
}

fn conformance(driver: &Answer) -> String {
    let [major, minor, sub, patch] = driver.word("conformanceVersion").to_le_bytes();
    format!("{major}.{minor}.{sub}.{patch}")
}

/// The facts of the driver the game would run on, as `key=value` lines: 0, 1 with an `error=` line, -1 when `n` bytes are too few.
///
/// # Safety
///
/// `to` is null or has `n` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn nxhost_vk_readiness(to: *mut c_char, n: c_int) -> c_int {
    if to.is_null() || n < 64 {
        return -1;
    }
    let mut o = String::new();
    let mut failed = false;
    let phone = Phone::open(c"nxnative readiness");
    // SAFETY: the custom driver's name or null. After the instance, which is what loads the driver.
    let own = one_line(unsafe { text(vka_driver_tag()) });
    match phone {
        Err(No::Library) => {
            failed = true;
            fact!(o, "error=no Vulkan library (libvulkan.so)");
        }
        Err(No::Vulkan(loader, why)) => {
            failed = true;
            fact!(
                o,
                "driver.custom={own}\nvk.instance={}\nerror={why}",
                version(loader)
            );
        }
        Ok(phone) => {
            fact!(
                o,
                "driver.custom={own}\nvk.instance={}",
                version(phone.loader)
            );
            phone.facts(&mut o);
        }
    }
    // SAFETY: the caller's.
    unsafe { put(to, n as usize, &o) };
    match failed {
        true => 1,
        false if o.len() >= n as usize => -1,
        false => 0,
    }
}
