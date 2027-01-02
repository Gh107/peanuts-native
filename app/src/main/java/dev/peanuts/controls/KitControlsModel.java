// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
package dev.peanuts.controls;

import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.TreeMap;

/**
 * Pure-Java declarative kit controls and device rules view-model (no Android imports, no reflection).
 * Implements the 5-level precedence chain (USER &gt; DEVICE_RULE &gt; KIT_DEFAULT &gt; GLOBAL &gt; CORE)
 * plus ENV_LOCKED, strict structural/allowlist validation, preset expansion, and deterministic
 * JSON / key-value override persistence.
 */
public final class KitControlsModel {
    public static final int MAX_KIT_CONTROLS = 32;
    public static final int MAX_CONTROL_OPTIONS = 16;
    public static final int MIN_CONTROL_OPTIONS = 2;
    public static final int MAX_PRESET_SETS = 8;
    public static final int MAX_DEVICE_RULES = 64;
    public static final int MAX_SLIDER_STEPS = 1000;
    public static final int MAX_CONTROL_ID_LEN = 48;
    public static final int MAX_LABEL_BYTES = 64;
    public static final int MAX_OPTION_LABEL_BYTES = 32;
    public static final int MAX_UNIT_BYTES = 8;
    public static final int MAX_DESC_BYTES = 160;
    public static final int MAX_FLAG_LEN = 48;
    public static final int MAX_NAMESPACE_LEN = 48;
    public static final int KIT_PARAM_SLOTS = 16;
    public static final int MIN_CONTROL_ORDER = -1000;
    public static final int MAX_CONTROL_ORDER = 1000;
    public static final long MAX_EXACT_F64_INT = 1L << 53;
    public static final int MAX_PERSIST_BYTES = 256 * 1024;
    public static final String DEFAULT_COMPANION_NAMESPACE = "@kit";
    public static final String PRESET_CUSTOM = "Custom";
    public static final String ENV_LOCKED_REASON = "Overridden by env.txt";

    public static final Set<String> CONTROL_CAPABILITIES = Collections.unmodifiableSet(
        new HashSet<>(Arrays.asList(
            "runtime_tuning", "typed_patches", "content_recipes", "native_screen_fill", "anchors"
        ))
    );

    public static final Set<String> RESERVED_CONTROL_IDS = Collections.unmodifiableSet(
        new HashSet<>(Arrays.asList("custom", "default", "reset", "all", "none"))
    );

    public static final Set<String> KIT_LIVE_KEY_ALLOWLIST = Collections.unmodifiableSet(
        new HashSet<>(Arrays.asList(
            "DM_FPS_LIMIT", "DM_DYNAMIC_RESOLUTION", "DM_DRS", "DM_OPMODE",
            "DM_LSFG", "DM_LSFG_MULT", "DM_LSFG_TARGET", "DM_LSFG_FLOW", "DM_LSFG_MIN_FPS",
            "DM_VK_FSR", "DM_VK_FSR_SHARP", "DM_VK_FSR3_SHARP",
            "DM_VK_NDSR", "DM_VK_NDSR_SHARP", "DM_VK_NDSR_INPUT",
            "DM_VK_GSR2_CLARITY", "DM_VK_DLSS", "DM_VK_DLSS_SHARP",
            "DM_VK_PRESENT_NEAREST", "DM_VK_PRESENT_SGSR",
            "DM_VK_CRT", "DM_VK_CRT_LINES", "DM_VK_PICTURE_SIZE", "DM_VK_PICTURE_ASPECT", "DM_VK_STRETCH",
            "DM_VK_VEGETATION", "DM_VK_TEX_SOFT", "DM_VK_TEX_SOFT_LEVELS",
            "DM_VK_CUBE_EVERY", "DM_VK_PSO_MISS_BUDGET_MS", "DM_VK_IMG_LIMIT_MB", "DM_VK_UPLOAD_MT",
            "DM_RUMBLE", "DM_RUMBLE_GAIN", "DM_PAD_DEADZONE", "DM_PAD_ANTI_DEADZONE",
            "DM_PAD_LABELLED", "DM_MOTION", "DM_PAD_MOTION", "DM_MOTION_SENS"
        ))
    );

    public static final Set<String> KIT_POLICY_ALLOWLIST = Collections.unmodifiableSet(
        new HashSet<>(Arrays.asList(
            "gpu.tex_residency", "gpu.tex_upload_track", "gpu.tex_linger", "gpu.tex_soft_mips",
            "gpu.render_pass", "gpu.barrier_mode", "gpu.pso_prep", "gpu.pso_async", "gpu.sparse_textures",
            "nvn.replay_threading",
            "host.thread_pacing", "host.core_preempt", "host.audio_clock",
            "power.gpu_floor", "power.adpf", "power.thermal_cap_30fps",
            "pacing.fps_limit", "pacing.present_interval", "pacing.fps_hold", "pacing.fps_decouple",
            "display.op_mode"
        ))
    );

    public static final int FEATURE_PLACED_MAPS = 1 << 0;
    public static final int FEATURE_FD_ALIAS = 1 << 1;
    public static final int FEATURE_NATIVE_BCN = 1 << 2;
    public static final int FEATURE_MESH_SHADER = 1 << 3;
    public static final int FEATURE_DYNAMIC_RENDERING = 1 << 4;
    public static final int FEATURE_AHB_ALIAS = 1 << 5;

    public enum Kind { TOGGLE, SLIDER, CHOICE, PRESET }
    public enum Group { PERFORMANCE, PICTURE, SPEED, GAME, ADVANCED }
    public enum ApplyMode { LIVE, RESTART }
    public enum SliderValueType { INT, FLOAT }
    public enum SliderFormat { INTEGER, DECIMAL1, DECIMAL2, PERCENT }
    public enum BindKind { LIVE_KEY, POLICY, KIT_PARAM, PATCH_OPTION, COMPANION_FLAG }
    public enum KitParamEncoding { U32, I32, F32, BOOL, ENUM_U32 }
    public enum Source { USER, DEVICE_RULE, KIT_DEFAULT, GLOBAL, CORE, ENV_LOCKED }

    public enum GpuBackend {
        TURNIP_ADRENO(0, "turnip_adreno"),
        QUALCOMM_STOCK(1, "qualcomm_stock"),
        MALI_STOCK(2, "mali_stock"),
        MALI_PANVK(3, "mali_panvk"),
        XCLIPSE_RADV(4, "xclipse_radv"),
        GENERIC_FALLBACK(5, "generic_fallback"),
        POWERVR(6, "powervr");

        public final int code;
        public final String wire;

        GpuBackend(int code, String wire) {
            this.code = code;
            this.wire = wire;
        }
    }

    public enum DeviceTier {
        LOW_MEM(0, "low_mem"),
        MID_RANGE(1, "mid_range"),
        HIGH_END(2, "high_end");

        public final int code;
        public final String wire;

        DeviceTier(int code, String wire) {
            this.code = code;
            this.wire = wire;
        }
    }

    public static int featureBit(String name) {
        if (name == null) return 0;
        switch (name) {
            case "placed_maps": return FEATURE_PLACED_MAPS;
            case "fd_alias": return FEATURE_FD_ALIAS;
            case "native_bcn": return FEATURE_NATIVE_BCN;
            case "mesh_shader": return FEATURE_MESH_SHADER;
            case "dynamic_rendering": return FEATURE_DYNAMIC_RENDERING;
            case "ahb_alias": return FEATURE_AHB_ALIAS;
            default: return 0;
        }
    }

    /** Immutable typed scalar matching Rust {@code ControlValue}. */
    public static final class Value {
        public enum Type { BOOL, INT, FLOAT, STR }

        public final Type type;
        private final boolean boolVal;
        private final long intVal;
        private final double floatVal;
        private final String strVal;

        private Value(Type type, boolean boolVal, long intVal, double floatVal, String strVal) {
            this.type = type;
            this.boolVal = boolVal;
            this.intVal = intVal;
            this.floatVal = floatVal;
            this.strVal = strVal;
        }

        public static Value ofBool(boolean v) { return new Value(Type.BOOL, v, 0, 0.0, null); }
        public static Value ofInt(long v) { return new Value(Type.INT, false, v, v, null); }
        public static Value ofFloat(double v) {
            if (!Double.isFinite(v)) throw new IllegalArgumentException("non-finite float");
            return new Value(Type.FLOAT, false, 0, v, null);
        }
        public static Value ofStr(String v) {
            if (v == null) throw new IllegalArgumentException("null string value");
            return new Value(Type.STR, false, 0, 0.0, v);
        }

        public boolean asBool() { return boolVal; }
        public long asLong() { return intVal; }
        public double asDouble() { return type == Type.INT ? (double) intVal : floatVal; }
        public String asString() { return strVal; }

        public String canonicalKey() {
            switch (type) {
                case BOOL: return Boolean.toString(boolVal);
                case INT: return Long.toString(intVal);
                case FLOAT: return Double.toString(floatVal);
                case STR: return strVal;
                default: throw new IllegalStateException();
            }
        }

        public boolean sameOption(Value other) {
            if (other == null || this.type != other.type) return false;
            switch (type) {
                case BOOL: return this.boolVal == other.boolVal;
                case INT: return this.intVal == other.intVal;
                case FLOAT: return Double.doubleToRawLongBits(this.floatVal) == Double.doubleToRawLongBits(other.floatVal);
                case STR: return Objects.equals(this.strVal, other.strVal);
                default: return false;
            }
        }

        @Override
        public boolean equals(Object o) {
            return (o instanceof Value) && sameOption((Value) o);
        }

        @Override
        public int hashCode() {
            switch (type) {
                case BOOL: return Boolean.hashCode(boolVal);
                case INT: return Long.hashCode(intVal);
                case FLOAT: return Long.hashCode(Double.doubleToRawLongBits(floatVal));
                case STR: return Objects.hashCode(strVal);
                default: return 0;
            }
        }

        @Override
        public String toString() { return canonicalKey(); }
    }

    /** Closed 5-kind typed binding matching Rust {@code ControlBind}. */
    public static final class Bind {
        public final BindKind kind;
        public final String target;
        public final int slot;
        public final KitParamEncoding encoding;
        public final Map<String, Long> enumMap;
        public final String needsMarker;
        public final String namespace;

        private Bind(
            BindKind kind,
            String target,
            int slot,
            KitParamEncoding encoding,
            Map<String, Long> enumMap,
            String needsMarker,
            String namespace
        ) {
            this.kind = kind;
            this.target = target;
            this.slot = slot;
            this.encoding = encoding;
            this.enumMap = enumMap == null
                ? Collections.emptyMap()
                : Collections.unmodifiableMap(new TreeMap<>(enumMap));
            this.needsMarker = needsMarker;
            this.namespace = namespace;
        }

        public static Bind liveKey(String key) {
            return new Bind(BindKind.LIVE_KEY, key, -1, null, null, null, null);
        }

        public static Bind policy(String field) {
            return new Bind(BindKind.POLICY, field, -1, null, null, null, null);
        }

        public static Bind kitParam(int slot, KitParamEncoding encoding, Map<String, Long> map) {
            return new Bind(BindKind.KIT_PARAM, null, slot, encoding, map, null, null);
        }

        public static Bind patchOption(String optionId, String needsMarker) {
            return new Bind(BindKind.PATCH_OPTION, optionId, -1, null, null, needsMarker, null);
        }

        public static Bind companionFlag(String flag, String namespace) {
            String ns = namespace == null ? DEFAULT_COMPANION_NAMESPACE : namespace;
            return new Bind(BindKind.COMPANION_FLAG, flag, -1, null, null, null, ns);
        }

        public ApplyMode defaultApply() {
            switch (kind) {
                case POLICY:
                case PATCH_OPTION:
                    return ApplyMode.RESTART;
                default:
                    return ApplyMode.LIVE;
            }
        }

        public boolean allowsApply(ApplyMode mode) {
            switch (kind) {
                case LIVE_KEY: return mode == ApplyMode.LIVE;
                case POLICY:
                case PATCH_OPTION: return mode == ApplyMode.RESTART;
                default: return true;
            }
        }
    }

    public static final class ChoiceOption {
        public final Value value;
        public final String label;
        public final String description;

        public ChoiceOption(Value value, String label, String description) {
            this.value = value;
            this.label = label;
            this.description = description;
        }
    }

    public static final class PresetOption {
        public final String value;
        public final String label;
        public final String description;
        public final Map<String, Value> sets;

        public PresetOption(String value, String label, String description, Map<String, Value> sets) {
            this.value = value;
            this.label = label;
            this.description = description;
            this.sets = Collections.unmodifiableMap(new LinkedHashMap<>(sets));
        }
    }

    public static final class Control {
        public final String id;
        public final Kind kind;
        public final String label;
        public final String description;
        public final Group group;
        public final ApplyMode apply;
        public final Value defaultValue;
        public final String capability;
        public final Bind bind;
        public final int order;
        public final boolean quickMenu;
        public final boolean hiddenOnDefault;
        public final String[] toggleLabels;
        public final SliderValueType sliderValueType;
        public final double min;
        public final double max;
        public final double step;
        public final String unit;
        public final SliderFormat format;
        public final List<ChoiceOption> choiceOptions;
        public final List<PresetOption> presetOptions;
        public final boolean readOnly;
        public final String readOnlyNote;

        private Control(Builder b) {
            this.id = b.id;
            this.kind = b.kind;
            this.label = b.label;
            this.description = b.description;
            this.group = b.group == null ? Group.GAME : b.group;
            this.bind = b.bind;
            ApplyMode effApply = b.apply;
            if (effApply == null) {
                effApply = b.bind != null ? b.bind.defaultApply() : ApplyMode.LIVE;
            }
            this.apply = effApply;
            this.defaultValue = b.defaultValue;
            this.capability = b.capability;
            this.order = b.order;
            this.quickMenu = b.quickMenu != null ? b.quickMenu : (effApply == ApplyMode.LIVE);
            this.hiddenOnDefault = b.hiddenOnDefault;
            this.toggleLabels = b.toggleLabels == null ? null : Arrays.copyOf(b.toggleLabels, b.toggleLabels.length);
            this.sliderValueType = b.sliderValueType;
            this.min = b.min;
            this.max = b.max;
            this.step = b.step;
            this.unit = b.unit;
            this.format = b.format;
            this.choiceOptions = Collections.unmodifiableList(new ArrayList<>(b.choiceOptions));
            this.presetOptions = Collections.unmodifiableList(new ArrayList<>(b.presetOptions));
            this.readOnly = b.readOnly;
            this.readOnlyNote = b.readOnlyNote;
        }

        public boolean acceptsValue(Value val) {
            if (val == null) return false;
            switch (kind) {
                case TOGGLE:
                    return val.type == Value.Type.BOOL;
                case SLIDER:
                    if (sliderValueType == SliderValueType.INT) {
                        if (val.type != Value.Type.INT) return false;
                        long v = val.asLong();
                        if (v < -MAX_EXACT_F64_INT || v > MAX_EXACT_F64_INT) return false;
                        double fv = (double) v;
                        return fv >= min && fv <= max && isStepAligned(fv, min, step);
                    }
                    if (val.type != Value.Type.INT && val.type != Value.Type.FLOAT) return false;
                    double fv = val.asDouble();
                    return Double.isFinite(fv) && fv >= min && fv <= max && isStepAligned(fv, min, step);
                case CHOICE:
                    for (ChoiceOption o : choiceOptions) {
                        if (o.value.sameOption(val)) return true;
                    }
                    return false;
                case PRESET:
                    if (val.type != Value.Type.STR) return false;
                    for (PresetOption o : presetOptions) {
                        if (o.value.equals(val.asString())) return true;
                    }
                    return false;
                default:
                    return false;
            }
        }

        public String optionLabel(Value val) {
            if (val == null) return "";
            if (kind == Kind.TOGGLE) {
                if (toggleLabels != null && toggleLabels.length == 2) {
                    return val.asBool() ? toggleLabels[1] : toggleLabels[0];
                }
                return val.asBool() ? "On" : "Off";
            }
            if (kind == Kind.CHOICE) {
                for (ChoiceOption o : choiceOptions) {
                    if (o.value.sameOption(val)) return o.label;
                }
            } else if (kind == Kind.PRESET && val.type == Value.Type.STR) {
                for (PresetOption o : presetOptions) {
                    if (o.value.equals(val.asString())) return o.label;
                }
            } else if (kind == Kind.SLIDER) {
                String suffix = unit == null ? "" : unit;
                if (sliderValueType == SliderValueType.INT) {
                    return val.asLong() + suffix;
                }
                return val.asDouble() + suffix;
            }
            return val.canonicalKey();
        }

        public static final class Builder {
            final String id;
            final Kind kind;
            final String label;
            String description;
            Group group;
            ApplyMode apply;
            Value defaultValue;
            String capability;
            Bind bind;
            int order;
            Boolean quickMenu;
            boolean hiddenOnDefault;
            String[] toggleLabels;
            SliderValueType sliderValueType;
            double min;
            double max;
            double step;
            String unit;
            SliderFormat format;
            final List<ChoiceOption> choiceOptions = new ArrayList<>();
            final List<PresetOption> presetOptions = new ArrayList<>();
            boolean readOnly;
            String readOnlyNote;

            public Builder(String id, Kind kind, String label) {
                this.id = id;
                this.kind = kind;
                this.label = label;
            }

            public Builder description(String d) { this.description = d; return this; }
            public Builder group(Group g) { this.group = g; return this; }
            public Builder apply(ApplyMode a) { this.apply = a; return this; }
            public Builder defaultValue(Value v) { this.defaultValue = v; return this; }
            public Builder capability(String c) { this.capability = c; return this; }
            public Builder bind(Bind b) { this.bind = b; return this; }
            public Builder order(int o) { this.order = o; return this; }
            public Builder quickMenu(boolean q) { this.quickMenu = q; return this; }
            public Builder hiddenOnDefault(boolean h) { this.hiddenOnDefault = h; return this; }
            public Builder toggleLabels(String off, String on) { this.toggleLabels = new String[]{off, on}; return this; }
            public Builder sliderInt(long min, long max, long step) {
                this.sliderValueType = SliderValueType.INT;
                this.min = min;
                this.max = max;
                this.step = step;
                return this;
            }
            public Builder sliderFloat(double min, double max, double step) {
                this.sliderValueType = SliderValueType.FLOAT;
                this.min = min;
                this.max = max;
                this.step = step;
                return this;
            }
            public Builder unit(String u) { this.unit = u; return this; }
            public Builder format(SliderFormat f) { this.format = f; return this; }
            public Builder addChoice(ChoiceOption o) { this.choiceOptions.add(o); return this; }
            public Builder addPreset(PresetOption o) { this.presetOptions.add(o); return this; }
            public Builder readOnly(String note) { this.readOnly = true; this.readOnlyNote = note; return this; }
            public Control build() { return new Control(this); }
        }
    }

    /** Hardware snapshot matching Rust {@code PnDeviceFacts}. */
    public static final class DeviceFacts {
        public final int backend;
        public final int tier;
        public final boolean dualScreen;
        public final long gpuVendor;
        public final long gpuDevice;
        public final long driverId;
        public final long driverVersion;
        public final long vkApi;
        public final int ramGb;
        public final int displayHz;
        public final int androidSdk;
        public final int featureFlags;

        public DeviceFacts(
            int backend,
            int tier,
            boolean dualScreen,
            long gpuVendor,
            long gpuDevice,
            long driverId,
            long driverVersion,
            long vkApi,
            int ramGb,
            int displayHz,
            int androidSdk,
            int featureFlags
        ) {
            this.backend = backend;
            this.tier = tier;
            this.dualScreen = dualScreen;
            this.gpuVendor = gpuVendor & 0xFFFFFFFFL;
            this.gpuDevice = gpuDevice & 0xFFFFFFFFL;
            this.driverId = driverId & 0xFFFFFFFFL;
            this.driverVersion = driverVersion & 0xFFFFFFFFL;
            this.vkApi = vkApi & 0xFFFFFFFFL;
            this.ramGb = ramGb;
            this.displayHz = displayHz;
            this.androidSdk = androidSdk;
            this.featureFlags = featureFlags & 0xFFFF;
        }

        public static DeviceFacts unknown() {
            return new DeviceFacts(GpuBackend.GENERIC_FALLBACK.code, 0, false, 0, 0, 0, 0, 0, 0, 0, 0, 0);
        }

        public boolean isUnknown() {
            return gpuVendor == 0 && backend == GpuBackend.GENERIC_FALLBACK.code;
        }
    }

    public static final class RulePredicate {
        public final Set<Integer> backends;
        public final Long gpuVendor;
        public final Long gpuDevice;
        public final String gpuDeviceMask;
        public final Set<Long> driverIds;
        public final Long driverVersionMin;
        public final Long driverVersionMax;
        public final Long vkApiMin;
        public final Integer ramGbMin;
        public final Integer ramGbMax;
        public final Integer displayHzMin;
        public final Integer displayHzMax;
        public final Boolean dualScreen;
        public final Set<Integer> tiers;
        public final List<String> featureAll;

        private RulePredicate(Builder b) {
            this.backends = b.backends == null ? null : Collections.unmodifiableSet(new LinkedHashSet<>(b.backends));
            this.gpuVendor = b.gpuVendor;
            this.gpuDevice = b.gpuDevice;
            this.gpuDeviceMask = b.gpuDeviceMask;
            this.driverIds = b.driverIds == null ? null : Collections.unmodifiableSet(new LinkedHashSet<>(b.driverIds));
            this.driverVersionMin = b.driverVersionMin;
            this.driverVersionMax = b.driverVersionMax;
            this.vkApiMin = b.vkApiMin;
            this.ramGbMin = b.ramGbMin;
            this.ramGbMax = b.ramGbMax;
            this.displayHzMin = b.displayHzMin;
            this.displayHzMax = b.displayHzMax;
            this.dualScreen = b.dualScreen;
            this.tiers = b.tiers == null ? null : Collections.unmodifiableSet(new LinkedHashSet<>(b.tiers));
            this.featureAll = Collections.unmodifiableList(new ArrayList<>(b.featureAll));
        }

        public static RulePredicate always() { return new Builder().build(); }

        public boolean isEmpty() {
            return backends == null && gpuVendor == null && gpuDevice == null && gpuDeviceMask == null
                && driverIds == null && driverVersionMin == null && driverVersionMax == null
                && vkApiMin == null && ramGbMin == null && ramGbMax == null
                && displayHzMin == null && displayHzMax == null && dualScreen == null
                && tiers == null && featureAll.isEmpty();
        }

        public boolean matches(DeviceFacts f) {
            if (f == null || f.isUnknown()) return isEmpty();
            if (backends != null && !backends.contains(f.backend)) return false;
            if (gpuVendor != null && f.gpuVendor != gpuVendor) return false;
            if (gpuDevice != null && f.gpuDevice != gpuDevice) return false;
            if (gpuDeviceMask != null) {
                long[] vm = parseGpuDeviceMask(gpuDeviceMask);
                if (vm == null || (f.gpuDevice & vm[1]) != (vm[0] & vm[1])) return false;
            }
            if (driverIds != null && !driverIds.contains(f.driverId)) return false;
            if (driverVersionMin != null && f.driverVersion < driverVersionMin) return false;
            if (driverVersionMax != null && f.driverVersion > driverVersionMax) return false;
            if (vkApiMin != null && f.vkApi < vkApiMin) return false;
            if (ramGbMin != null && f.ramGb < ramGbMin) return false;
            if (ramGbMax != null && f.ramGb > ramGbMax) return false;
            if (displayHzMin != null && f.displayHz < displayHzMin) return false;
            if (displayHzMax != null && f.displayHz > displayHzMax) return false;
            if (dualScreen != null && f.dualScreen != dualScreen) return false;
            if (tiers != null && !tiers.contains(f.tier)) return false;
            for (String feat : featureAll) {
                int bit = featureBit(feat);
                if (bit == 0 || (f.featureFlags & bit) == 0) return false;
            }
            return true;
        }

        public static final class Builder {
            Set<Integer> backends;
            Long gpuVendor;
            Long gpuDevice;
            String gpuDeviceMask;
            Set<Long> driverIds;
            Long driverVersionMin;
            Long driverVersionMax;
            Long vkApiMin;
            Integer ramGbMin;
            Integer ramGbMax;
            Integer displayHzMin;
            Integer displayHzMax;
            Boolean dualScreen;
            Set<Integer> tiers;
            final List<String> featureAll = new ArrayList<>();

            public Builder backends(int... codes) {
                backends = new LinkedHashSet<>();
                for (int c : codes) backends.add(c);
                return this;
            }
            public Builder gpuVendor(long v) { gpuVendor = v & 0xFFFFFFFFL; return this; }
            public Builder gpuDevice(long d) { gpuDevice = d & 0xFFFFFFFFL; return this; }
            public Builder gpuDeviceMask(String spec) { gpuDeviceMask = spec; return this; }
            public Builder driverIds(long... ids) {
                driverIds = new LinkedHashSet<>();
                for (long id : ids) driverIds.add(id & 0xFFFFFFFFL);
                return this;
            }
            public Builder driverVersionRange(Long min, Long max) {
                driverVersionMin = min;
                driverVersionMax = max;
                return this;
            }
            public Builder vkApiMin(long packed) { vkApiMin = packed & 0xFFFFFFFFL; return this; }
            public Builder ramGbRange(Integer min, Integer max) {
                ramGbMin = min;
                ramGbMax = max;
                return this;
            }
            public Builder displayHzRange(Integer min, Integer max) {
                displayHzMin = min;
                displayHzMax = max;
                return this;
            }
            public Builder dualScreen(boolean ds) { dualScreen = ds; return this; }
            public Builder tiers(int... codes) {
                tiers = new LinkedHashSet<>();
                for (int c : codes) tiers.add(c);
                return this;
            }
            public Builder requireFeature(String feat) { featureAll.add(feat); return this; }
            public RulePredicate build() { return new RulePredicate(this); }
        }
    }

    public static final class DeviceRule {
        public final String id;
        public final RulePredicate when;
        public final String recommendDriver;
        public final Map<String, Value> set;
        public final String note;

        public DeviceRule(String id, RulePredicate when, String recommendDriver, Map<String, Value> set, String note) {
            this.id = id;
            this.when = when == null ? RulePredicate.always() : when;
            this.recommendDriver = recommendDriver;
            this.set = set == null
                ? Collections.emptyMap()
                : Collections.unmodifiableMap(new LinkedHashMap<>(set));
            this.note = note;
        }
    }

    public static final class ResolvedControl {
        public final Control control;
        public final Value effectiveValue;
        public final Source source;
        public final Value recommendedValue;
        public final boolean changedFromRecommended;
        public final boolean restartRequired;
        public final String lockedReason;
        public final String sourceRuleId;
        public final boolean visible;
        public final boolean enabled;

        ResolvedControl(
            Control control,
            Value effectiveValue,
            Source source,
            Value recommendedValue,
            boolean changedFromRecommended,
            String lockedReason,
            String sourceRuleId,
            boolean visible,
            boolean enabled
        ) {
            this.control = control;
            this.effectiveValue = effectiveValue;
            this.source = source;
            this.recommendedValue = recommendedValue;
            this.changedFromRecommended = changedFromRecommended;
            this.restartRequired = control.apply == ApplyMode.RESTART;
            this.lockedReason = lockedReason;
            this.sourceRuleId = sourceRuleId;
            this.visible = visible;
            this.enabled = enabled;
        }

        public boolean isModified() { return source == Source.USER; }
        public boolean isLocked() { return source == Source.ENV_LOCKED || !enabled; }
    }

    public static final class ResolvedState {
        public final List<ResolvedControl> controls;
        public final Map<String, ResolvedControl> byId;
        public final List<String> matchedRuleIds;
        public final String recommendDriver;

        ResolvedState(
            List<ResolvedControl> controls,
            List<String> matchedRuleIds,
            String recommendDriver
        ) {
            this.controls = Collections.unmodifiableList(controls);
            Map<String, ResolvedControl> map = new LinkedHashMap<>();
            for (ResolvedControl rc : controls) map.put(rc.control.id, rc);
            this.byId = Collections.unmodifiableMap(map);
            this.matchedRuleIds = Collections.unmodifiableList(matchedRuleIds);
            this.recommendDriver = recommendDriver;
        }

        public ResolvedControl get(String id) { return byId.get(id); }

        public List<ResolvedControl> quickMenuControls() {
            List<ResolvedControl> out = new ArrayList<>();
            for (ResolvedControl rc : controls) {
                if (rc.visible && rc.control.quickMenu) out.add(rc);
            }
            return out;
        }
    }

    private final List<Control> controls;
    private final Map<String, Control> byId;
    private final List<DeviceRule> deviceRules;
    private final int trustTier;
    private final Map<String, Value> userOverrides = new TreeMap<>();
    private boolean dirty;

    public KitControlsModel(List<Control> controls, List<DeviceRule> deviceRules, int trustTier) {
        if (trustTier < 0 || trustTier > 2) {
            throw new IllegalArgumentException("trust_tier must be 0, 1, or 2");
        }
        this.controls = new ArrayList<>(controls);
        this.byId = new LinkedHashMap<>();
        for (Control c : this.controls) {
            this.byId.put(c.id, c);
        }
        this.deviceRules = new ArrayList<>(deviceRules);
        this.trustTier = trustTier;
        validate();
    }

    public List<Control> controls() { return Collections.unmodifiableList(controls); }
    public List<DeviceRule> deviceRules() { return Collections.unmodifiableList(deviceRules); }
    public int trustTier() { return trustTier; }
    public boolean isDirty() { return dirty; }
    public void markClean() { dirty = false; }
    public Map<String, Value> userOverrides() { return Collections.unmodifiableMap(new TreeMap<>(userOverrides)); }

    private void validate() {
        if (controls.size() > MAX_KIT_CONTROLS) {
            throw new IllegalArgumentException("too_many_controls: " + controls.size());
        }
        if (deviceRules.size() > MAX_DEVICE_RULES) {
            throw new IllegalArgumentException("too_many_device_rules: " + deviceRules.size());
        }
        Set<String> seenIds = new HashSet<>();
        Set<Integer> usedSlots = new HashSet<>();
        for (Control c : controls) {
            if (!isValidId(c.id) || RESERVED_CONTROL_IDS.contains(c.id)) {
                throw new IllegalArgumentException("invalid_control_id: " + c.id);
            }
            if (!seenIds.add(c.id)) {
                throw new IllegalArgumentException("duplicate_control_id: " + c.id);
            }
            if (!isValidText(c.label, 1, MAX_LABEL_BYTES, true)) {
                throw new IllegalArgumentException("label_too_long: " + c.id);
            }
            if (c.description != null && !isValidText(c.description, 0, MAX_DESC_BYTES, false)) {
                throw new IllegalArgumentException("note_too_long: " + c.id);
            }
            if (c.order < MIN_CONTROL_ORDER || c.order > MAX_CONTROL_ORDER) {
                throw new IllegalArgumentException("invalid_control_order: " + c.id);
            }
            if (c.capability != null && !CONTROL_CAPABILITIES.contains(c.capability)) {
                throw new IllegalArgumentException("missing_capability: " + c.capability);
            }
            if (c.kind == Kind.PRESET) {
                if (c.bind != null) throw new IllegalArgumentException("invalid_preset_target: preset has bind");
                validatePresetOptions(c);
            } else {
                if (c.bind == null) throw new IllegalArgumentException("missing_bind: " + c.id);
                validateBind(c, usedSlots);
            }
            if (c.kind == Kind.SLIDER) validateSlider(c);
            if (c.kind == Kind.CHOICE) validateChoiceOptions(c);
            if (c.kind != Kind.PRESET && !c.acceptsValue(c.defaultValue)) {
                throw new IllegalArgumentException("default_out_of_range: " + c.id);
            }
        }
        // Second pass for preset targets (no cycles, no nested presets, valid domain).
        for (Control c : controls) {
            if (c.kind != Kind.PRESET) continue;
            for (PresetOption opt : c.presetOptions) {
                for (Map.Entry<String, Value> e : opt.sets.entrySet()) {
                    String tid = e.getKey();
                    if (tid.equals(c.id)) {
                        throw new IllegalArgumentException("invalid_preset_target: self-ref " + c.id);
                    }
                    Control target = byId.get(tid);
                    if (target == null || target.kind == Kind.PRESET) {
                        throw new IllegalArgumentException("invalid_preset_target: " + tid);
                    }
                    if (!target.acceptsValue(e.getValue())) {
                        throw new IllegalArgumentException("default_out_of_range: preset target " + tid);
                    }
                }
            }
        }
        // Validate device rules.
        Set<String> seenRuleIds = new HashSet<>();
        for (DeviceRule r : deviceRules) {
            if (!isValidId(r.id)) {
                throw new IllegalArgumentException("invalid_rule_id: " + r.id);
            }
            if (!seenRuleIds.add(r.id)) {
                throw new IllegalArgumentException("duplicate_rule_id: " + r.id);
            }
            if (r.note != null && !isValidText(r.note, 0, MAX_DESC_BYTES, false)) {
                throw new IllegalArgumentException("note_too_long: " + r.id);
            }
            if (r.when.gpuDeviceMask != null && parseGpuDeviceMask(r.when.gpuDeviceMask) == null) {
                throw new IllegalArgumentException("invalid_device_mask: " + r.when.gpuDeviceMask);
            }
            if (r.when.driverVersionMin != null && r.when.driverVersionMax != null
                && r.when.driverVersionMin > r.when.driverVersionMax) {
                throw new IllegalArgumentException("invalid_rule_range: driver_version");
            }
            if (r.when.ramGbMin != null && r.when.ramGbMax != null && r.when.ramGbMin > r.when.ramGbMax) {
                throw new IllegalArgumentException("invalid_rule_range: ram_gb");
            }
            if (r.when.displayHzMin != null && r.when.displayHzMax != null && r.when.displayHzMin > r.when.displayHzMax) {
                throw new IllegalArgumentException("invalid_rule_range: display_hz");
            }
            if (r.when.backends != null && r.when.backends.isEmpty()) {
                throw new IllegalArgumentException("invalid_rule_predicate: backend");
            }
            if (r.when.driverIds != null && r.when.driverIds.isEmpty()) {
                throw new IllegalArgumentException("invalid_rule_predicate: driver_id");
            }
            if (r.when.tiers != null && r.when.tiers.isEmpty()) {
                throw new IllegalArgumentException("invalid_rule_predicate: tier");
            }
            for (String feat : r.when.featureAll) {
                if (featureBit(feat) == 0) {
                    throw new IllegalArgumentException("invalid_feature_flag: " + feat);
                }
            }
            if (r.recommendDriver != null) {
                if (!isValidRecommendDriver(r.recommendDriver)) {
                    throw new IllegalArgumentException("invalid_recommend_driver: " + r.recommendDriver);
                }
                if (trustTier == 1 && "official_turnip".equals(r.recommendDriver)) {
                    throw new IllegalArgumentException("trust_tier_denied: official_turnip on Tier 1");
                }
            }
            for (Map.Entry<String, Value> e : r.set.entrySet()) {
                Control target = byId.get(e.getKey());
                if (target == null) {
                    throw new IllegalArgumentException("unknown_control_id: " + e.getKey());
                }
                if (!target.acceptsValue(e.getValue())) {
                    throw new IllegalArgumentException("default_out_of_range: rule " + r.id + " -> " + e.getKey());
                }
            }
        }
    }

    private void validateSlider(Control c) {
        if (!Double.isFinite(c.min) || !Double.isFinite(c.max) || !Double.isFinite(c.step)) {
            throw new IllegalArgumentException("invalid_slider_bounds: " + c.id);
        }
        if (!(c.min < c.max && c.step > 0.0)) {
            throw new IllegalArgumentException("invalid_slider_bounds: " + c.id);
        }
        double steps = (c.max - c.min) / c.step;
        if (!Double.isFinite(steps) || steps > MAX_SLIDER_STEPS + 1e-6) {
            throw new IllegalArgumentException("slider_step_too_fine: " + c.id);
        }
        if (c.unit != null && !isValidText(c.unit, 1, MAX_UNIT_BYTES, true)) {
            throw new IllegalArgumentException("label_too_long: unit " + c.id);
        }
    }

    private void validateChoiceOptions(Control c) {
        if (c.choiceOptions.size() < MIN_CONTROL_OPTIONS) {
            throw new IllegalArgumentException("too_few_options: " + c.id);
        }
        if (c.choiceOptions.size() > MAX_CONTROL_OPTIONS) {
            throw new IllegalArgumentException("too_many_options: " + c.id);
        }
        List<Value> seen = new ArrayList<>();
        for (ChoiceOption o : c.choiceOptions) {
            if (o.value == null || (o.value.type != Value.Type.INT && o.value.type != Value.Type.STR)) {
                throw new IllegalArgumentException("default_out_of_range: choice option " + c.id);
            }
            for (Value prev : seen) {
                if (prev.sameOption(o.value)) {
                    throw new IllegalArgumentException("duplicate_option_value: " + c.id);
                }
            }
            seen.add(o.value);
            if (!isValidText(o.label, 1, MAX_OPTION_LABEL_BYTES, true)) {
                throw new IllegalArgumentException("label_too_long: option " + c.id);
            }
            if (o.description != null && !isValidText(o.description, 0, MAX_DESC_BYTES, false)) {
                throw new IllegalArgumentException("note_too_long: option " + c.id);
            }
        }
    }

    private void validatePresetOptions(Control c) {
        if (c.presetOptions.size() < MIN_CONTROL_OPTIONS) {
            throw new IllegalArgumentException("too_few_options: " + c.id);
        }
        if (c.presetOptions.size() > MAX_CONTROL_OPTIONS) {
            throw new IllegalArgumentException("too_many_options: " + c.id);
        }
        Set<String> seen = new HashSet<>();
        for (PresetOption o : c.presetOptions) {
            if (!isValidText(o.value, 1, MAX_CONTROL_ID_LEN, true) || !seen.add(o.value)) {
                throw new IllegalArgumentException("duplicate_option_value: preset " + c.id);
            }
            if (!isValidText(o.label, 1, MAX_OPTION_LABEL_BYTES, true)) {
                throw new IllegalArgumentException("label_too_long: preset option " + c.id);
            }
            if (o.description != null && !isValidText(o.description, 0, MAX_DESC_BYTES, false)) {
                throw new IllegalArgumentException("note_too_long: preset option " + c.id);
            }
            if (o.sets.isEmpty()) {
                throw new IllegalArgumentException("invalid_preset_target: empty sets " + c.id);
            }
            if (o.sets.size() > MAX_PRESET_SETS) {
                throw new IllegalArgumentException("too_many_preset_sets: " + c.id);
            }
        }
        if (!c.acceptsValue(c.defaultValue)) {
            throw new IllegalArgumentException("default_out_of_range: preset " + c.id);
        }
    }

    private void validateBind(Control c, Set<Integer> usedSlots) {
        Bind b = c.bind;
        if (!b.allowsApply(c.apply)) {
            throw new IllegalArgumentException("invalid_apply_mode: " + c.id);
        }
        switch (b.kind) {
            case LIVE_KEY:
                if (!KIT_LIVE_KEY_ALLOWLIST.contains(b.target)) {
                    throw new IllegalArgumentException("disallowed_live_key: " + b.target);
                }
                break;
            case POLICY:
                if (!KIT_POLICY_ALLOWLIST.contains(b.target)) {
                    throw new IllegalArgumentException("disallowed_policy: " + b.target);
                }
                break;
            case KIT_PARAM:
                if (b.slot < 0 || b.slot >= KIT_PARAM_SLOTS) {
                    throw new IllegalArgumentException("invalid_kit_param_slot: " + b.slot);
                }
                if (!usedSlots.add(b.slot)) {
                    throw new IllegalArgumentException("duplicate_kit_param_slot: " + b.slot);
                }
                if (b.encoding == null) {
                    throw new IllegalArgumentException("invalid_kit_param_encoding: null");
                }
                if (b.encoding == KitParamEncoding.ENUM_U32) {
                    if (c.kind != Kind.CHOICE) {
                        throw new IllegalArgumentException("invalid_kit_param_encoding: enum_u32 requires choice");
                    }
                    Set<String> expected = new HashSet<>();
                    for (ChoiceOption o : c.choiceOptions) expected.add(o.value.canonicalKey());
                    if (!b.enumMap.keySet().equals(expected)) {
                        throw new IllegalArgumentException("invalid_kit_param_map: " + c.id);
                    }
                } else {
                    if (!b.enumMap.isEmpty()) {
                        throw new IllegalArgumentException("invalid_kit_param_map: map requires enum_u32");
                    }
                    boolean ok = false;
                    if (c.kind == Kind.TOGGLE && b.encoding == KitParamEncoding.BOOL) ok = true;
                    if (c.kind == Kind.SLIDER && c.sliderValueType == SliderValueType.INT) {
                        if (b.encoding == KitParamEncoding.U32) ok = c.min >= 0.0 && c.max <= 4294967295.0;
                        if (b.encoding == KitParamEncoding.I32) ok = c.min >= Integer.MIN_VALUE && c.max <= Integer.MAX_VALUE;
                    }
                    if (c.kind == Kind.SLIDER && c.sliderValueType == SliderValueType.FLOAT && b.encoding == KitParamEncoding.F32) {
                        ok = true;
                    }
                    if (c.kind == Kind.CHOICE && (b.encoding == KitParamEncoding.U32 || b.encoding == KitParamEncoding.I32)) {
                        ok = true;
                        for (ChoiceOption o : c.choiceOptions) {
                            if (o.value.type != Value.Type.INT) { ok = false; break; }
                            long v = o.value.asLong();
                            if (b.encoding == KitParamEncoding.U32 && (v < 0 || v > 4294967295L)) ok = false;
                            if (b.encoding == KitParamEncoding.I32 && (v < Integer.MIN_VALUE || v > Integer.MAX_VALUE)) ok = false;
                        }
                    }
                    if (!ok) {
                        throw new IllegalArgumentException("invalid_kit_param_encoding: " + c.id);
                    }
                }
                break;
            case PATCH_OPTION:
                if (b.target == null || b.target.isEmpty() || b.target.length() > 64) {
                    throw new IllegalArgumentException("unknown_patch_option: " + b.target);
                }
                break;
            case COMPANION_FLAG:
                if (!isValidCompanionFlag(b.target) || !isValidText(b.namespace, 1, MAX_NAMESPACE_LEN, true)) {
                    throw new IllegalArgumentException("invalid_companion_flag: " + c.id);
                }
                break;
        }
    }

    /**
     * Resolves every control using strict 5-level precedence:
     * ENV_LOCKED &gt; USER &gt; DEVICE_RULE &gt; KIT_DEFAULT &gt; GLOBAL &gt; CORE.
     * Never writes computed defaults (levels 2..5) into {@code userOverrides}.
     */
    public ResolvedState resolve(
        DeviceFacts facts,
        Map<String, Value> globalDefaults,
        Map<String, Value> coreDefaults,
        Map<String, String> envOverrides
    ) {
        Map<String, Value> ruleValues = new LinkedHashMap<>();
        Map<String, String> ruleSources = new LinkedHashMap<>();
        List<String> matchedRuleIds = new ArrayList<>();
        String recommendDriver = null;

        for (DeviceRule r : deviceRules) {
            if (!r.when.matches(facts)) continue;
            matchedRuleIds.add(r.id);
            for (Map.Entry<String, Value> e : r.set.entrySet()) {
                ruleValues.put(e.getKey(), e.getValue());
                ruleSources.put(e.getKey(), r.id);
            }
            if (r.recommendDriver != null) {
                boolean allowed = (trustTier == 0)
                    || (trustTier == 1 && ("system".equals(r.recommendDriver) || isUint(r.recommendDriver)));
                if (allowed) {
                    recommendDriver = r.recommendDriver;
                }
            }
        }

        Map<String, Value> globals = globalDefaults == null ? Collections.emptyMap() : globalDefaults;
        Map<String, Value> cores = coreDefaults == null ? Collections.emptyMap() : coreDefaults;
        Map<String, String> envs = envOverrides == null ? Collections.emptyMap() : envOverrides;

        // Sort stably by (order, declarationOrder).
        List<Control> ordered = new ArrayList<>(controls);
        final Map<String, Integer> declIndex = new LinkedHashMap<>();
        for (int i = 0; i < controls.size(); i++) declIndex.put(controls.get(i).id, i);
        ordered.sort((a, b) -> {
            int cmp = Integer.compare(a.order, b.order);
            return cmp != 0 ? cmp : Integer.compare(declIndex.get(a.id), declIndex.get(b.id));
        });

        List<ResolvedControl> out = new ArrayList<>(ordered.size());
        for (Control c : ordered) {
            Value recommended = ruleValues.get(c.id);
            String ruleId = ruleSources.get(c.id);
            String envKey = (c.bind != null && (c.bind.kind == BindKind.LIVE_KEY || c.bind.kind == BindKind.POLICY))
                ? c.bind.target
                : null;
            boolean envLocked = envKey != null && envs.containsKey(envKey);
            Value effective;
            Source source;
            String lockedReason = null;

            if (envLocked) {
                effective = userOverrides.containsKey(c.id) ? userOverrides.get(c.id)
                    : (recommended != null ? recommended : c.defaultValue);
                source = Source.ENV_LOCKED;
                lockedReason = ENV_LOCKED_REASON;
            } else if (c.kind != Kind.PRESET && userOverrides.containsKey(c.id)) {
                effective = userOverrides.get(c.id);
                source = Source.USER;
            } else if (recommended != null) {
                effective = recommended;
                source = Source.DEVICE_RULE;
            } else if (c.defaultValue != null) {
                effective = c.defaultValue;
                source = Source.KIT_DEFAULT;
            } else if (globals.containsKey(c.id)) {
                effective = globals.get(c.id);
                source = Source.GLOBAL;
            } else if (cores.containsKey(c.id)) {
                effective = cores.get(c.id);
                source = Source.CORE;
            } else {
                effective = c.defaultValue;
                source = Source.CORE;
            }

            boolean changedFromRec = recommended != null && !effective.sameOption(recommended);
            boolean enabled = !c.readOnly && !envLocked;
            if (c.readOnly && lockedReason == null) {
                lockedReason = c.readOnlyNote;
            }
            out.add(new ResolvedControl(
                c,
                effective,
                source,
                recommended,
                changedFromRec,
                lockedReason,
                source == Source.DEVICE_RULE ? ruleId : null,
                true,
                enabled
            ));
        }

        return new ResolvedState(out, matchedRuleIds, recommendDriver);
    }

    /** Computes active preset option value for a preset control, or {@link #PRESET_CUSTOM}. */
    public String presetDisplayValue(String presetId, ResolvedState resolved) {
        Control preset = byId.get(presetId);
        if (preset == null || preset.kind != Kind.PRESET) {
            throw new IllegalArgumentException("not a preset: " + presetId);
        }
        for (PresetOption opt : preset.presetOptions) {
            boolean match = true;
            for (Map.Entry<String, Value> e : opt.sets.entrySet()) {
                ResolvedControl member = resolved.get(e.getKey());
                if (member == null || !member.effectiveValue.sameOption(e.getValue())) {
                    match = false;
                    break;
                }
            }
            if (match) return opt.value;
        }
        return PRESET_CUSTOM;
    }

    /** Sets an explicit user override for a control (never writes computed defaults). */
    public void setOverride(String id, Value value) {
        Control c = byId.get(id);
        if (c == null) throw new IllegalArgumentException("unknown_control_id: " + id);
        if (c.readOnly) throw new IllegalStateException("control is read-only: " + id);
        if (c.kind == Kind.PRESET) {
            if (value == null || value.type != Value.Type.STR) {
                throw new IllegalArgumentException("preset value must be string");
            }
            applyPreset(id, value.asString());
            return;
        }
        if (!c.acceptsValue(value)) {
            throw new IllegalArgumentException("default_out_of_range: " + id + " = " + value);
        }
        Value prev = userOverrides.put(id, value);
        if (!Objects.equals(prev, value)) dirty = true;
    }

    /** Applies a preset option atomically: pre-validates every member before mutating overrides or dirty flag. */
    public void applyPreset(String presetId, String optionValue) {
        Control preset = byId.get(presetId);
        if (preset == null || preset.kind != Kind.PRESET) {
            throw new IllegalArgumentException("not a preset: " + presetId);
        }
        PresetOption chosen = null;
        for (PresetOption opt : preset.presetOptions) {
            if (opt.value.equals(optionValue)) { chosen = opt; break; }
        }
        if (chosen == null) {
            throw new IllegalArgumentException("unknown preset option: " + optionValue);
        }
        // Pre-validate every target before mutating any state.
        for (Map.Entry<String, Value> e : chosen.sets.entrySet()) {
            Control target = byId.get(e.getKey());
            if (target == null) throw new IllegalArgumentException("unknown_control_id: " + e.getKey());
            if (target.readOnly) throw new IllegalStateException("control is read-only: " + e.getKey());
            if (target.kind == Kind.PRESET) throw new IllegalArgumentException("invalid_preset_target: " + e.getKey());
            if (!target.acceptsValue(e.getValue())) {
                throw new IllegalArgumentException("default_out_of_range: " + e.getKey() + " = " + e.getValue());
            }
        }
        for (Map.Entry<String, Value> e : chosen.sets.entrySet()) {
            Value prev = userOverrides.put(e.getKey(), e.getValue());
            if (!Objects.equals(prev, e.getValue())) dirty = true;
        }
    }

    /** Deletes a single user override so the device/kit default takes effect immediately. */
    public boolean resetControl(String id) {
        boolean removed = userOverrides.remove(id) != null;
        if (removed) dirty = true;
        return removed;
    }

    /**
     * Clears only user overrides on controls that have a recommended value from {@code [[device_rules]]},
     * leaving unrelated user overrides untouched.
     */
    public int resetAllToRecommended(ResolvedState resolved) {
        int cleared = 0;
        for (ResolvedControl rc : resolved.controls) {
            if (rc.recommendedValue != null && userOverrides.remove(rc.control.id) != null) {
                cleared++;
            }
        }
        if (cleared > 0) dirty = true;
        return cleared;
    }

    /** Deterministic JSON serialization of user overrides only (sorted keys). */
    public String overridesToJson() {
        StringBuilder sb = new StringBuilder();
        sb.append('{');
        boolean first = true;
        for (Map.Entry<String, Value> e : userOverrides.entrySet()) {
            if (!first) sb.append(',');
            first = false;
            appendJsonString(sb, e.getKey());
            sb.append(':');
            Value v = e.getValue();
            switch (v.type) {
                case BOOL: sb.append(v.asBool() ? "true" : "false"); break;
                case INT: sb.append(v.asLong()); break;
                case FLOAT: sb.append(Double.toString(v.asDouble())); break;
                case STR: appendJsonString(sb, v.asString()); break;
            }
        }
        sb.append('}');
        return sb.toString();
    }

    /** Loads user overrides from JSON produced by {@link #overridesToJson()}, validating each entry. */
    public void loadOverridesJson(String json) {
        if (json == null || json.trim().isEmpty()) {
            userOverrides.clear();
            dirty = false;
            return;
        }
        if (json.getBytes(StandardCharsets.UTF_8).length > MAX_PERSIST_BYTES) {
            throw new IllegalArgumentException("overrides JSON exceeds size limit");
        }
        Map<String, Value> parsed = parseFlatJsonObject(json);
        userOverrides.clear();
        for (Map.Entry<String, Value> e : parsed.entrySet()) {
            Control c = byId.get(e.getKey());
            if (c != null && c.kind != Kind.PRESET && c.acceptsValue(e.getValue())) {
                userOverrides.put(e.getKey(), e.getValue());
            }
        }
        dirty = false;
    }

    /** Deterministic LF-only key-value lines for simple storage ({@code id=type:value}). */
    public String overridesToKeyValue() {
        StringBuilder sb = new StringBuilder();
        for (Map.Entry<String, Value> e : userOverrides.entrySet()) {
            Value v = e.getValue();
            sb.append(e.getKey()).append('=');
            switch (v.type) {
                case BOOL: sb.append("b:").append(v.asBool()); break;
                case INT: sb.append("i:").append(v.asLong()); break;
                case FLOAT: sb.append("f:").append(v.asDouble()); break;
                case STR: sb.append("s:").append(escapeKv(v.asString())); break;
            }
            sb.append('\n');
        }
        return sb.toString();
    }

    public void loadOverridesKeyValue(String text) {
        if (text == null || text.isEmpty()) {
            userOverrides.clear();
            dirty = false;
            return;
        }
        if (text.getBytes(StandardCharsets.UTF_8).length > MAX_PERSIST_BYTES) {
            throw new IllegalArgumentException("overrides key-value exceeds size limit");
        }
        Map<String, Value> next = new TreeMap<>();
        Set<String> seenKeys = new HashSet<>();
        String[] lines = text.split("\n", -1);
        for (String raw : lines) {
            String line = raw.endsWith("\r") ? raw.substring(0, raw.length() - 1) : raw;
            if (line.isEmpty()) continue;
            int eq = line.indexOf('=');
            if (eq <= 0 || eq + 2 >= line.length() || line.charAt(eq + 2) != ':') continue;
            String id = line.substring(0, eq);
            if (!seenKeys.add(id)) {
                throw new IllegalArgumentException("duplicate key: " + id);
            }
            char tag = line.charAt(eq + 1);
            String body = line.substring(eq + 3);
            Control c = byId.get(id);
            if (c == null || c.kind == Kind.PRESET) continue;
            Value v = null;
            if (tag == 'b' && ("true".equals(body) || "false".equals(body))) {
                v = Value.ofBool("true".equals(body));
            } else if (tag == 'i') {
                try { v = Value.ofInt(Long.parseLong(body)); } catch (NumberFormatException ignored) {}
            } else if (tag == 'f') {
                try { v = Value.ofFloat(Double.parseDouble(body)); } catch (NumberFormatException ignored) {}
            } else if (tag == 's') {
                v = Value.ofStr(unescapeKv(body));
            }
            if (v != null && c.acceptsValue(v)) {
                next.put(id, v);
            }
        }
        userOverrides.clear();
        userOverrides.putAll(next);
        dirty = false;
    }

    private static String escapeKv(String s) {
        StringBuilder sb = new StringBuilder(s.length());
        for (int i = 0; i < s.length(); i++) {
            char ch = s.charAt(i);
            switch (ch) {
                case '\\': sb.append("\\\\"); break;
                case '\n': sb.append("\\n"); break;
                case '\r': sb.append("\\r"); break;
                case '\t': sb.append("\\t"); break;
                default: sb.append(ch); break;
            }
        }
        return sb.toString();
    }

    private static String unescapeKv(String s) {
        StringBuilder sb = new StringBuilder(s.length());
        for (int i = 0; i < s.length(); i++) {
            char ch = s.charAt(i);
            if (ch == '\\' && i + 1 < s.length()) {
                char next = s.charAt(++i);
                switch (next) {
                    case '\\': sb.append('\\'); break;
                    case 'n': sb.append('\n'); break;
                    case 'r': sb.append('\r'); break;
                    case 't': sb.append('\t'); break;
                    default: throw new IllegalArgumentException("bad escape in key-value: \\" + next);
                }
            } else {
                sb.append(ch);
            }
        }
        return sb.toString();
    }

    public static boolean isStepAligned(double val, double min, double step) {
        double off = (val - min) / step;
        return Math.abs(off - Math.rint(off)) <= 1e-6;
    }

    public static long[] parseGpuDeviceMask(String spec) {
        if (spec == null) return null;
        int slash = spec.indexOf('/');
        if (slash <= 0 || slash != spec.lastIndexOf('/')) return null;
        Long val = parseU32(spec.substring(0, slash).trim());
        Long mask = parseU32(spec.substring(slash + 1).trim());
        if (val == null || mask == null || mask == 0L || (val & ~mask) != 0L) return null;
        return new long[]{val, mask};
    }

    private static Long parseU32(String s) {
        try {
            long v;
            if (s.startsWith("0x") || s.startsWith("0X")) {
                if (s.length() <= 2) return null;
                v = Long.parseLong(s.substring(2), 16);
            } else {
                v = Long.parseLong(s, 10);
            }
            return (v >= 0L && v <= 0xFFFFFFFFL) ? v : null;
        } catch (NumberFormatException e) {
            return null;
        }
    }

    private static boolean isUint(String s) {
        if (s == null || s.isEmpty()) return false;
        try {
            long v = Long.parseLong(s, 10);
            return v >= 0L && v <= 0xFFFFFFFFL;
        } catch (NumberFormatException e) {
            return false;
        }
    }

    private static boolean isValidRecommendDriver(String s) {
        return "system".equals(s) || "official_turnip".equals(s) || isUint(s);
    }

    private static boolean isValidId(String id) {
        if (id == null || id.isEmpty() || id.length() > MAX_CONTROL_ID_LEN) return false;
        char first = id.charAt(0);
        if (first < 'a' || first > 'z') return false;
        for (int i = 0; i < id.length(); i++) {
            char ch = id.charAt(i);
            boolean ok = (ch >= 'a' && ch <= 'z') || (ch >= '0' && ch <= '9')
                || ch == '_' || ch == '.' || ch == '-';
            if (!ok) return false;
        }
        return true;
    }

    private static boolean isValidCompanionFlag(String flag) {
        if (flag == null || flag.isEmpty() || flag.length() > MAX_FLAG_LEN) return false;
        for (int i = 0; i < flag.length(); i++) {
            char ch = flag.charAt(i);
            boolean ok = (ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z')
                || (ch >= '0' && ch <= '9') || ch == '_' || ch == '.' || ch == '-';
            if (!ok) return false;
        }
        return true;
    }

    private static boolean isValidText(String s, int minBytes, int maxBytes, boolean trimmed) {
        if (s == null) return false;
        int len = s.getBytes(StandardCharsets.UTF_8).length;
        if (len < minBytes || len > maxBytes) return false;
        if (trimmed && !s.equals(s.trim())) return false;
        for (int i = 0; i < s.length(); i++) {
            if (Character.isISOControl(s.charAt(i))) return false;
        }
        return true;
    }

    private static void appendJsonString(StringBuilder sb, String s) {
        sb.append('"');
        for (int i = 0; i < s.length(); i++) {
            char ch = s.charAt(i);
            switch (ch) {
                case '"': sb.append("\\\""); break;
                case '\\': sb.append("\\\\"); break;
                case '\b': sb.append("\\b"); break;
                case '\f': sb.append("\\f"); break;
                case '\n': sb.append("\\n"); break;
                case '\r': sb.append("\\r"); break;
                case '\t': sb.append("\\t"); break;
                default:
                    if (ch < 0x20) {
                        sb.append(String.format("\\u%04x", (int) ch));
                    } else {
                        sb.append(ch);
                    }
            }
        }
        sb.append('"');
    }

    private static Map<String, Value> parseFlatJsonObject(String text) {
        FlatJson p = new FlatJson(text);
        return p.readObject();
    }

    private static final class FlatJson {
        private final String s;
        private int i;

        FlatJson(String s) { this.s = s; }

        private void ws() {
            while (i < s.length() && " \t\r\n".indexOf(s.charAt(i)) >= 0) i++;
        }

        private Map<String, Value> readObject() {
            Map<String, Value> out = new LinkedHashMap<>();
            ws();
            if (i >= s.length() || s.charAt(i++) != '{') {
                throw new IllegalArgumentException("expected '{'");
            }
            ws();
            if (i < s.length() && s.charAt(i) == '}') {
                i++;
                ws();
                if (i != s.length()) throw new IllegalArgumentException("trailing JSON");
                return out;
            }
            while (true) {
                ws();
                String key = readString();
                ws();
                if (i >= s.length() || s.charAt(i++) != ':') {
                    throw new IllegalArgumentException("expected ':'");
                }
                ws();
                Value val = readValue();
                if (out.put(key, val) != null) {
                    throw new IllegalArgumentException("duplicate key: " + key);
                }
                ws();
                if (i >= s.length()) throw new IllegalArgumentException("unexpected EOF");
                char sep = s.charAt(i++);
                if (sep == '}') break;
                if (sep != ',') throw new IllegalArgumentException("expected ',' or '}'");
            }
            ws();
            if (i != s.length()) throw new IllegalArgumentException("trailing JSON");
            return out;
        }

        private String readString() {
            if (i >= s.length() || s.charAt(i++) != '"') {
                throw new IllegalArgumentException("expected '\"'");
            }
            StringBuilder sb = new StringBuilder();
            while (i < s.length()) {
                char ch = s.charAt(i++);
                if (ch == '"') return sb.toString();
                if (ch == '\\') {
                    if (i >= s.length()) throw new IllegalArgumentException("bad escape");
                    char esc = s.charAt(i++);
                    switch (esc) {
                        case '"': sb.append('"'); break;
                        case '\\': sb.append('\\'); break;
                        case '/': sb.append('/'); break;
                        case 'b': sb.append('\b'); break;
                        case 'f': sb.append('\f'); break;
                        case 'n': sb.append('\n'); break;
                        case 'r': sb.append('\r'); break;
                        case 't': sb.append('\t'); break;
                        case 'u':
                            if (i + 4 > s.length()) throw new IllegalArgumentException("bad \\u escape");
                            String hex = s.substring(i, i + 4);
                            for (int k = 0; k < 4; k++) {
                                char hc = hex.charAt(k);
                                boolean isHex = (hc >= '0' && hc <= '9')
                                    || (hc >= 'a' && hc <= 'f')
                                    || (hc >= 'A' && hc <= 'F');
                                if (!isHex) throw new IllegalArgumentException("bad \\u hex: " + hex);
                            }
                            sb.append((char) Integer.parseInt(hex, 16));
                            i += 4;
                            break;
                        default:
                            throw new IllegalArgumentException("bad escape: \\" + esc);
                    }
                } else {
                    if (ch < 0x20) {
                        throw new IllegalArgumentException("raw control char in JSON string");
                    }
                    sb.append(ch);
                }
            }
            throw new IllegalArgumentException("unterminated string");
        }

        private Value readValue() {
            if (i >= s.length()) throw new IllegalArgumentException("unexpected EOF");
            char ch = s.charAt(i);
            if (ch == '"') return Value.ofStr(readString());
            if (s.startsWith("true", i)) { i += 4; return Value.ofBool(true); }
            if (s.startsWith("false", i)) { i += 5; return Value.ofBool(false); }
            if (ch == '-' || (ch >= '0' && ch <= '9')) return readNumber();
            throw new IllegalArgumentException("unexpected token at " + i);
        }

        private Value readNumber() {
            int start = i;
            if (s.charAt(i) == '-') i++;
            boolean isFloat = false;
            while (i < s.length()) {
                char ch = s.charAt(i);
                if (ch >= '0' && ch <= '9') {
                    i++;
                } else if (ch == '.' || ch == 'e' || ch == 'E' || ch == '+' || ch == '-') {
                    isFloat = true;
                    i++;
                } else {
                    break;
                }
            }
            String num = s.substring(start, i);
            try {
                return isFloat ? Value.ofFloat(Double.parseDouble(num)) : Value.ofInt(Long.parseLong(num));
            } catch (NumberFormatException e) {
                throw new IllegalArgumentException("bad number: " + num);
            }
        }
    }
}
