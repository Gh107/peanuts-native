// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Vulkan's structures of facts, read by the names of their fields.
//!
//! A layout is the fields of a structure in the header's order (`third_party/vulkan-headers`), each a word: `name*n` takes n words,
//! `name!` two on their own alignment. `rest*n` is room for fields nobody asks for. The structure's type and next pointer, which
//! come before the fields, are not in it.

use std::ffi::{CStr, c_void};
use std::ptr::null_mut;

/// `VkPhysicalDeviceProperties`, its limits and its sparse properties in it.
pub const PROPERTIES: (i32, &str) = (
    1_000_059_001,
    "\
    apiVersion driverVersion vendorID deviceID deviceType deviceName*64 pipelineCacheUUID*4 pad \
    maxImageDimension1D maxImageDimension2D maxImageDimension3D maxImageDimensionCube maxImageArrayLayers \
    maxTexelBufferElements maxUniformBufferRange maxStorageBufferRange maxPushConstantsSize maxMemoryAllocationCount \
    maxSamplerAllocationCount bufferImageGranularity! sparseAddressSpaceSize! maxBoundDescriptorSets \
    maxPerStageDescriptorSamplers maxPerStageDescriptorUniformBuffers maxPerStageDescriptorStorageBuffers \
    maxPerStageDescriptorSampledImages maxPerStageDescriptorStorageImages maxPerStageDescriptorInputAttachments \
    maxPerStageResources maxDescriptorSetSamplers maxDescriptorSetUniformBuffers maxDescriptorSetUniformBuffersDynamic \
    maxDescriptorSetStorageBuffers maxDescriptorSetStorageBuffersDynamic maxDescriptorSetSampledImages \
    maxDescriptorSetStorageImages maxDescriptorSetInputAttachments maxVertexInputAttributes maxVertexInputBindings \
    maxVertexInputAttributeOffset maxVertexInputBindingStride maxVertexOutputComponents maxTessellationGenerationLevel \
    maxTessellationPatchSize maxTessellationControlPerVertexInputComponents maxTessellationControlPerVertexOutputComponents \
    maxTessellationControlPerPatchOutputComponents maxTessellationControlTotalOutputComponents \
    maxTessellationEvaluationInputComponents maxTessellationEvaluationOutputComponents maxGeometryShaderInvocations \
    maxGeometryInputComponents maxGeometryOutputComponents maxGeometryOutputVertices maxGeometryTotalOutputComponents \
    maxFragmentInputComponents maxFragmentOutputAttachments maxFragmentDualSrcAttachments maxFragmentCombinedOutputResources \
    maxComputeSharedMemorySize maxComputeWorkGroupCount*3 maxComputeWorkGroupInvocations maxComputeWorkGroupSize*3 \
    subPixelPrecisionBits subTexelPrecisionBits mipmapPrecisionBits maxDrawIndexedIndexValue maxDrawIndirectCount \
    maxSamplerLodBias maxSamplerAnisotropy maxViewports maxViewportDimensions*2 viewportBoundsRange*2 viewportSubPixelBits \
    minMemoryMapAlignment! minTexelBufferOffsetAlignment! minUniformBufferOffsetAlignment! minStorageBufferOffsetAlignment! \
    minTexelOffset maxTexelOffset minTexelGatherOffset maxTexelGatherOffset minInterpolationOffset maxInterpolationOffset \
    subPixelInterpolationOffsetBits maxFramebufferWidth maxFramebufferHeight maxFramebufferLayers \
    framebufferColorSampleCounts framebufferDepthSampleCounts framebufferStencilSampleCounts \
    framebufferNoAttachmentsSampleCounts maxColorAttachments sampledImageColorSampleCounts sampledImageIntegerSampleCounts \
    sampledImageDepthSampleCounts sampledImageStencilSampleCounts storageImageSampleCounts maxSampleMaskWords \
    timestampComputeAndGraphics timestampPeriod maxClipDistances maxCullDistances maxCombinedClipAndCullDistances \
    discreteQueuePriorities pointSizeRange*2 lineWidthRange*2 pointSizeGranularity lineWidthGranularity strictLines \
    standardSampleLocations optimalBufferCopyOffsetAlignment! optimalBufferCopyRowPitchAlignment! nonCoherentAtomSize! \
    residencyStandard2DBlockShape residencyStandard2DMultisampleBlockShape residencyStandard3DBlockShape \
    residencyAlignedMipSize residencyNonResidentStrict pad",
);
/// `VkPhysicalDeviceFeatures`
pub const FEATURES: (i32, &str) = (
    1_000_059_000,
    "\
    robustBufferAccess fullDrawIndexUint32 imageCubeArray independentBlend geometryShader tessellationShader \
    sampleRateShading dualSrcBlend logicOp multiDrawIndirect drawIndirectFirstInstance depthClamp depthBiasClamp \
    fillModeNonSolid depthBounds wideLines largePoints alphaToOne multiViewport samplerAnisotropy textureCompressionETC2 \
    textureCompressionASTC_LDR textureCompressionBC occlusionQueryPrecise pipelineStatisticsQuery \
    vertexPipelineStoresAndAtomics fragmentStoresAndAtomics shaderTessellationAndGeometryPointSize shaderImageGatherExtended \
    shaderStorageImageExtendedFormats shaderStorageImageMultisample shaderStorageImageReadWithoutFormat \
    shaderStorageImageWriteWithoutFormat shaderUniformBufferArrayDynamicIndexing shaderSampledImageArrayDynamicIndexing \
    shaderStorageBufferArrayDynamicIndexing shaderStorageImageArrayDynamicIndexing shaderClipDistance shaderCullDistance \
    shaderFloat64 shaderInt64 shaderInt16 shaderResourceResidency shaderResourceMinLod sparseBinding sparseResidencyBuffer \
    sparseResidencyImage2D sparseResidencyImage3D sparseResidency2Samples sparseResidency4Samples sparseResidency8Samples \
    sparseResidency16Samples sparseResidencyAliased variableMultisampleRate inheritedQueries",
);
pub const FEATURES_11: (i32, &str) = (
    49,
    "\
    storageBuffer16BitAccess uniformAndStorageBuffer16BitAccess storagePushConstant16 storageInputOutput16 multiview \
    multiviewGeometryShader multiviewTessellationShader variablePointersStorageBuffer variablePointers protectedMemory \
    samplerYcbcrConversion shaderDrawParameters",
);
pub const FEATURES_12: (i32, &str) = (
    51,
    "\
    samplerMirrorClampToEdge drawIndirectCount storageBuffer8BitAccess uniformAndStorageBuffer8BitAccess \
    storagePushConstant8 shaderBufferInt64Atomics shaderSharedInt64Atomics shaderFloat16 shaderInt8 descriptorIndexing \
    shaderInputAttachmentArrayDynamicIndexing shaderUniformTexelBufferArrayDynamicIndexing \
    shaderStorageTexelBufferArrayDynamicIndexing shaderUniformBufferArrayNonUniformIndexing \
    shaderSampledImageArrayNonUniformIndexing shaderStorageBufferArrayNonUniformIndexing \
    shaderStorageImageArrayNonUniformIndexing shaderInputAttachmentArrayNonUniformIndexing \
    shaderUniformTexelBufferArrayNonUniformIndexing shaderStorageTexelBufferArrayNonUniformIndexing \
    descriptorBindingUniformBufferUpdateAfterBind descriptorBindingSampledImageUpdateAfterBind \
    descriptorBindingStorageImageUpdateAfterBind descriptorBindingStorageBufferUpdateAfterBind \
    descriptorBindingUniformTexelBufferUpdateAfterBind descriptorBindingStorageTexelBufferUpdateAfterBind \
    descriptorBindingUpdateUnusedWhilePending descriptorBindingPartiallyBound descriptorBindingVariableDescriptorCount \
    runtimeDescriptorArray samplerFilterMinmax scalarBlockLayout imagelessFramebuffer uniformBufferStandardLayout \
    shaderSubgroupExtendedTypes separateDepthStencilLayouts hostQueryReset timelineSemaphore bufferDeviceAddress \
    bufferDeviceAddressCaptureReplay bufferDeviceAddressMultiDevice vulkanMemoryModel vulkanMemoryModelDeviceScope \
    vulkanMemoryModelAvailabilityVisibilityChains shaderOutputViewportIndex shaderOutputLayer subgroupBroadcastDynamicId",
);
pub const FEATURES_13: (i32, &str) = (
    53,
    "\
    robustImageAccess inlineUniformBlock descriptorBindingInlineUniformBlockUpdateAfterBind pipelineCreationCacheControl \
    privateData shaderDemoteToHelperInvocation shaderTerminateInvocation subgroupSizeControl computeFullSubgroups \
    synchronization2 textureCompressionASTC_HDR shaderZeroInitializeWorkgroupMemory dynamicRendering shaderIntegerDotProduct \
    maintenance4",
);
pub const MESH_FEATURES: (i32, &str) = (1_000_328_000, "taskShader meshShader rest*3");
pub const PLACED_FEATURES: (i32, &str) = (
    1_000_272_000,
    "memoryMapPlaced memoryMapRangePlaced memoryUnmapReserve",
);
pub const ADDRESS_FEATURES: (i32, &str) = (1_000_257_000, "bufferDeviceAddress rest*2");
pub const VERTEX_INPUT_FEATURES: (i32, &str) = (1_000_352_000, "vertexInputDynamicState");
pub const ROBUSTNESS_FEATURES: (i32, &str) = (
    1_000_286_000,
    "robustBufferAccess2 robustImageAccess2 nullDescriptor",
);
pub const INDEX_FEATURES: (i32, &str) = (1_000_265_000, "indexTypeUint8");
pub const DIVISOR_FEATURES: (i32, &str) =
    (1_000_190_002, "vertexAttributeInstanceRateDivisor rest");
pub const LIBRARY_FEATURES: (i32, &str) = (1_000_320_000, "graphicsPipelineLibrary");

pub const PROPERTIES_11: (i32, &str) = (
    50,
    "uuids*10 rest*2 subgroupSize subgroupSupportedStages rest*16",
);
pub const PROPERTIES_13: (i32, &str) = (
    54,
    "minSubgroupSize maxSubgroupSize rest requiredSubgroupSizeStages rest*64",
);
pub const DRIVER: (i32, &str) = (
    1_000_196_000,
    "driverID driverName*64 driverInfo*64 conformanceVersion",
);
pub const SUBGROUP: (i32, &str) = (
    1_000_094_000,
    "subgroupSize supportedStages supportedOperations quadOperationsInAllStages",
);
pub const MAINTENANCE_3: (i32, &str) = (
    1_000_168_000,
    "maxPerSetDescriptors maxMemoryAllocationSize!",
);
pub const MESH: (i32, &str) = (
    1_000_328_001,
    "\
    task*9 maxTaskSharedMemorySize maxTaskPayloadAndSharedMemorySize mesh*8 maxMeshSharedMemorySize rest*32",
);
pub const TRANSFORM_FEEDBACK: (i32, &str) = (
    1_000_028_001,
    "\
    maxTransformFeedbackStreams maxTransformFeedbackBuffers maxTransformFeedbackBufferSize! \
    maxTransformFeedbackStreamDataSize maxTransformFeedbackBufferDataSize maxTransformFeedbackBufferDataStride rest*5",
);
pub const PUSH: (i32, &str) = (1_000_080_000, "maxPushDescriptors");
pub const PLACED: (i32, &str) = (1_000_272_001, "minPlacedMemoryMapAlignment!");

/// The words of a structure's type and next pointer.
const HEAD: usize = 4;

/// Each field of a layout: its name, its first word and how many it has.
fn fields(layout: &'static str) -> impl Iterator<Item = (&'static str, usize, usize)> {
    let mut at = HEAD;
    layout.split_ascii_whitespace().map(move |field| {
        let (name, n) = if let Some(name) = field.strip_suffix('!') {
            at = at.next_multiple_of(2);
            (name, 2)
        } else {
            field
                .split_once('*')
                .map_or((field, 1), |(name, n)| (name, n.parse().unwrap_or(1)))
        };
        let first = at;
        at += n;
        (name, first, n)
    })
}

/// A structure the driver answers in; all zeroes before that.
pub struct Answer {
    layout: &'static str,
    words: Vec<u64>,
}

impl Answer {
    pub fn new((kind, layout): (i32, &'static str)) -> Self {
        let size = fields(layout)
            .map(|(_, at, n)| at + n)
            .max()
            .unwrap_or(HEAD);
        let mut words = vec![0; size.div_ceil(2)];
        words[0] = kind as u64;
        Answer { layout, words }
    }

    pub fn structure(&mut self) -> *mut c_void {
        self.words.as_mut_ptr().cast()
    }

    /// The fields alone, for the calls of Vulkan 1.0.
    pub fn plain(&mut self) -> *mut c_void {
        self.words[HEAD / 2..].as_mut_ptr().cast()
    }

    pub fn next(&mut self, next: *mut c_void) {
        self.words[1] = next.expose_provenance() as u64;
    }

    fn at(&self, name: &str) -> usize {
        let mut fields = fields(self.layout).filter(|f| f.0 == name);
        fields.next().unwrap_or_else(|| panic!("no field {name}")).1
    }

    fn word_at(&self, at: usize) -> u32 {
        (self.words[at / 2] >> (32 * (at % 2))) as u32
    }

    pub fn word(&self, name: &str) -> u32 {
        self.word_at(self.at(name))
    }

    pub fn words<const N: usize>(&self, name: &str) -> [u32; N] {
        let at = self.at(name);
        std::array::from_fn(|i| self.word_at(at + i))
    }

    pub fn wide(&self, name: &str) -> u64 {
        self.words[self.at(name) / 2]
    }

    pub fn on(&self, name: &str) -> bool {
        self.word(name) != 0
    }

    pub fn text(&self, name: &str) -> String {
        let at = self.at(name);
        let bytes: Vec<u8> = (at..at + 64)
            .flat_map(|i| self.word_at(i).to_le_bytes())
            .collect();
        let text = CStr::from_bytes_until_nul(&bytes).unwrap_or_default();
        text.to_string_lossy().into_owned()
    }
}

/// Links the structures that are asked for, the last one first; the first of the chain.
pub fn chain<'a>(answers: impl IntoIterator<Item = (bool, &'a mut Answer)>) -> *mut c_void {
    let mut first = null_mut();
    for (_, answer) in answers.into_iter().filter(|a| a.0) {
        answer.next(first);
        first = answer.structure();
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_lie_where_the_header_has_them() {
        // the offsets of the C structures (VkPhysicalDeviceProperties2 and the others), in words
        for (answer, name, at) in [
            (PROPERTIES, "deviceName", 4 + 5),
            (PROPERTIES, "maxImageDimension1D", (16 + 296) / 4),
            (PROPERTIES, "sparseAddressSpaceSize", (16 + 296 + 56) / 4),
            (
                PROPERTIES,
                "maxComputeWorkGroupInvocations",
                (16 + 296 + 232) / 4,
            ),
            (PROPERTIES, "timestampPeriod", (16 + 296 + 424) / 4),
            (PROPERTIES, "nonCoherentAtomSize", (16 + 296 + 496) / 4),
            (PROPERTIES, "residencyStandard2DBlockShape", (16 + 800) / 4),
            (FEATURES, "inheritedQueries", 4 + 54),
            (FEATURES_12, "subgroupBroadcastDynamicId", 4 + 46),
            (MESH, "maxMeshSharedMemorySize", (16 + 76) / 4),
            (MAINTENANCE_3, "maxMemoryAllocationSize", (16 + 8) / 4),
            (
                TRANSFORM_FEEDBACK,
                "maxTransformFeedbackBufferDataStride",
                (16 + 24) / 4,
            ),
        ] {
            assert_eq!(Answer::new(answer).at(name), at, "{name}");
        }
        assert_eq!(Answer::new(PROPERTIES).words.len() * 8, 16 + 824);
        assert_eq!(Answer::new(FEATURES).words.len() * 8, 16 + 220 + 4);
    }
}
