//! Capability-probe-gated Vulkan extension policy for HarmonyOS GPUs.
//!
//! HarmonyOS devices expose different Vulkan extension sets even among Maleoon/Mali
//! generations. Unverified extensions can crash the vendor ICD (field evidence below),
//! while newer GPUs may support extra extensions that speed up translation.
//!
//! The policy therefore probes the physical device *before* `vkCreateDevice` and:
//! - keeps the proven Maleoon 920 / 920C baseline enable set intact (including the
//!   `VDE-AL00` Maleoon 920 driver `B312` device verified on 2026-12-27);
//! - withholds extensions/features that are known to crash Maleoon 935 (`SGT-AL00`,
//!   Kirin 9030) and Mali-G610 (`BRE-AL80`, Kirin 8000A) drivers;
//! - denies any vocabulary extension outside the verified baseline by default on
//!   unvalidated or crash-prone GPUs, so an unknown newer GPU can never silently
//!   enable an unproven extension;
//! - grants the fast path (all `recommended_enables`) only when capability probing
//!   confirms the verified baseline or a clean superset of it;
//! - falls back to the full conservative withhold list when probing fails.
//!
//! Field crash evidence:
//! - Maleoon 935 (`harmonios-logs-20261217-132810.log`): `SIGSEGV (si_addr=0x10)`
//!   inside `libbishenggpucompiler_v350.so.15+0x17139ac` on `metal2vulkan-pipelines`.
//! - Mali-G610 / driver `54.2.0` (`harmonios-logs-20261219-000728.log`,
//!   `harmonios-logs-20261219-015505.log`): `SIGSEGV` inside `libGLES_mali.so` on
//!   `vkEndCommandBuffer(secondary_cb)` with `RASTERIZATION_ORDER_ATTACHMENT_*`.
//!
//! Set `HM_VULKAN_ALLOW_UNVERIFIED_EXTENSIONS=1` to bypass for driver debugging.

use metal2vulkan::device::{DeviceDescription, VkExtension, VkFeature};
use metal2vulkan::vk::ApiVersion;
use metal2vulkan_runtime::DeviceOptions;
use std::collections::BTreeSet;
use std::path::Path;

/// Extensions in the verified Maleoon 920 / 920C baseline vocabulary.
///
/// Captured from `VDE-AL00` (HUAWEI Pura X, Maleoon 920, Vulkan `1.3.309`,
/// driver `B312` / `740.267.1641`, 98 device extensions) on 2026-12-27 and
/// matching the `MRT-AL10` Maleoon 920C baseline (98 extensions).
const VERIFIED_BASELINE_EXTENSIONS: &[VkExtension] = &[
    VkExtension::ExtDepthClipEnable,
    VkExtension::ExtExtendedDynamicState,
    VkExtension::ExtExtendedDynamicState2,
    VkExtension::ExtImageRobustness,
    VkExtension::ExtLineRasterization,
    VkExtension::ExtPrimitiveTopologyListRestart,
    VkExtension::ExtProvokingVertex,
    VkExtension::ExtRobustness2,
    VkExtension::ExtSampleLocations,
    VkExtension::ExtShaderAtomicFloat,
    VkExtension::ExtShaderAtomicFloat2,
    VkExtension::ExtShaderDemoteToHelperInvocation,
    VkExtension::ExtSubgroupSizeControl,
    VkExtension::ExtTextureCompressionAstcHdr,
    VkExtension::ExtVertexAttributeDivisor,
    VkExtension::KhrDynamicRendering,
    VkExtension::KhrFormatFeatureFlags2,
    VkExtension::KhrMaintenance4,
    VkExtension::KhrMaintenance5,
    VkExtension::KhrShaderTerminateInvocation,
    VkExtension::KhrSynchronization2,
    VkExtension::KhrZeroInitializeWorkgroupMemory,
];

/// Maleoon 935 (`SGT-AL00`, Kirin 9030 / `libbishenggpucompiler_v350`) crash-prone extensions.
const MALEOON_935_UNVERIFIED_EXTENSIONS: &[VkExtension] = &[
    VkExtension::KhrPushDescriptor,
    VkExtension::KhrDynamicRenderingLocalRead,
    VkExtension::KhrShaderMaximalReconvergence,
    VkExtension::KhrShaderQuadControl,
    VkExtension::KhrShaderSubgroupUniformControlFlow,
    VkExtension::KhrShaderSubgroupRotate,
    VkExtension::KhrRayQuery,
    VkExtension::KhrAccelerationStructure,
    VkExtension::KhrDeferredHostOperations,
    VkExtension::ExtDescriptorBuffer,
];

/// Mali-G610 (`BRE-AL80`, Kirin 8000A, driver `54.2.0`) crash-prone extensions.
const MALI_G610_UNVERIFIED_EXTENSIONS: &[VkExtension] = &[
    VkExtension::ExtRasterizationOrderAttachmentAccess,
    VkExtension::ExtExtendedDynamicState3,
    VkExtension::ExtMutableDescriptorType,
    VkExtension::ExtCustomBorderColor,
    VkExtension::ExtBorderColorSwizzle,
    VkExtension::ExtShaderImageAtomicInt64,
];

/// All crash-prone extensions; used as the conservative fallback when probing fails.
fn all_unverified_extensions() -> Vec<VkExtension> {
    MALEOON_935_UNVERIFIED_EXTENSIONS
        .iter()
        .chain(MALI_G610_UNVERIFIED_EXTENSIONS)
        .copied()
        .collect()
}

const MALEOON_935_UNVERIFIED_FEATURES: &[VkFeature] = &[
    VkFeature::DynamicRenderingLocalRead,
    VkFeature::ShaderMaximalReconvergence,
    VkFeature::ShaderQuadControl,
    VkFeature::ShaderSubgroupUniformControlFlow,
    VkFeature::ShaderSubgroupRotate,
    VkFeature::ShaderSubgroupRotateClustered,
    VkFeature::RayQuery,
    VkFeature::AccelerationStructure,
];

const MALI_G610_UNVERIFIED_FEATURES: &[VkFeature] = &[
    VkFeature::RasterizationOrderColorAttachmentAccess,
    VkFeature::RasterizationOrderDepthAttachmentAccess,
    VkFeature::RasterizationOrderStencilAttachmentAccess,
    VkFeature::ExtendedDynamicState3ColorWriteMask,
    VkFeature::BorderColorSwizzle,
    VkFeature::BorderColorSwizzleFromImage,
    VkFeature::ShaderImageInt64Atomics,
];

fn all_unverified_features() -> Vec<VkFeature> {
    MALEOON_935_UNVERIFIED_FEATURES
        .iter()
        .chain(MALI_G610_UNVERIFIED_FEATURES)
        .copied()
        .collect()
}

fn baseline_extensions() -> BTreeSet<VkExtension> {
    VERIFIED_BASELINE_EXTENSIONS.iter().copied().collect()
}

/// Physical-device identity and capability snapshot obtained before `vkCreateDevice`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProbedGpu {
    pub device_name: String,
    pub driver_version: u32,
    pub api_version: ApiVersion,
    pub vendor_id: u32,
    pub device_id: u32,
    pub extensions: BTreeSet<VkExtension>,
    pub features: BTreeSet<VkFeature>,
}

impl Default for ProbedGpu {
    fn default() -> Self {
        Self {
            device_name: String::new(),
            driver_version: 0,
            api_version: ApiVersion::V1_3,
            vendor_id: 0,
            device_id: 0,
            extensions: BTreeSet::new(),
            features: BTreeSet::new(),
        }
    }
}

/// Driver family classified from the probed physical device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum GpuFamily {
    /// Maleoon 920 / 920C: proven baseline, full fast path.
    VerifiedBaseline,
    /// Maleoon 935: known compiler crashes on unverified extensions.
    Maleoon935,
    /// Mali-G610: known ICD crashes on ROAA / EDS3 / border-color extensions.
    MaliG610,
    /// Any other GPU: deny unverified extensions until validated.
    #[default]
    Unknown,
}

impl ProbedGpu {
    pub(crate) fn family(&self) -> GpuFamily {
        let name = self.device_name.to_ascii_lowercase();
        if name.contains("maleoon 935") {
            GpuFamily::Maleoon935
        } else if name.contains("mali-g610") {
            GpuFamily::MaliG610
        } else if name.contains("maleoon 920") {
            GpuFamily::VerifiedBaseline
        } else {
            GpuFamily::Unknown
        }
    }
}

/// Result of applying the capability-gated extension policy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExtensionGateDecision {
    pub family: GpuFamily,
    pub probe_ok: bool,
    pub fast_path: bool,
    pub withheld_extensions: BTreeSet<VkExtension>,
    pub withheld_features: BTreeSet<VkFeature>,
    /// Extensions beyond the verified baseline seen on an unvalidated GPU.
    pub denied_unverified_extensions: Vec<VkExtension>,
}

/// Result of one-line logging of the gate decision.
impl ExtensionGateDecision {
    pub(crate) fn log_summary(&self, probed: Option<&ProbedGpu>) {
        let name = probed
            .map(|p| p.device_name.as_str())
            .unwrap_or("<probe-failed>");
        let driver = probed.map(|p| p.driver_version).unwrap_or(0);
        eprintln!(
            "[VkExtGate] device={name} driver=0x{driver:08x} family={:?} probe_ok={} fast_path={} withheld_ext={} withheld_feat={} denied_unverified={:?}",
            self.family,
            self.probe_ok,
            self.fast_path,
            self.withheld_extensions.len(),
            self.withheld_features.len(),
            self.denied_unverified_extensions,
        );
    }
}

/// Probe the physical device with the same loader/instance settings as `DeviceOptions`.
///
/// Returns `None` when Vulkan is unavailable or the query fails, so the caller
/// conservatively withholds all unverified extensions.
pub(crate) fn probe_gpu(options: &DeviceOptions) -> Option<ProbedGpu> {
    let loader = options.loader.as_deref().unwrap_or_else(|| {
        if cfg!(target_env = "ohos") {
            Path::new("/system/lib64/libvulkan.so")
        } else if cfg!(target_os = "android") {
            Path::new("libvulkan.so")
        } else {
            Path::new("libvulkan.so.1")
        }
    });
    // SAFETY: opening the Vulkan loader performs its normal initialization.
    let entry = unsafe { ash::Entry::load_from(loader) }.ok()?;
    let api_version = options
        .instance_api_version
        .unwrap_or(metal2vulkan::vk::ApiVersion::V1_3);
    let app = ash::vk::ApplicationInfo {
        api_version: ash::vk::make_api_version(
            0,
            api_version.major as u32,
            api_version.minor as u32,
            0,
        ),
        ..Default::default()
    };
    let layers: Vec<*const std::ffi::c_char> = options.layers.iter().map(|l| l.as_ptr()).collect();
    let extensions: Vec<*const std::ffi::c_char> = options
        .instance_extensions
        .iter()
        .map(|e| e.as_ptr())
        .collect();
    let info = ash::vk::InstanceCreateInfo {
        p_application_info: &app,
        enabled_layer_count: layers.len() as u32,
        pp_enabled_layer_names: layers.as_ptr(),
        enabled_extension_count: extensions.len() as u32,
        pp_enabled_extension_names: extensions.as_ptr(),
        ..Default::default()
    };
    // SAFETY: `info` and the C strings it points to outlive the call.
    let instance = unsafe { entry.create_instance(&info, None) }.ok()?;
    // SAFETY: `instance` is valid and outlives the query.
    let physical_devices = unsafe { instance.enumerate_physical_devices() }.ok()?;
    let physical = physical_devices.first().copied()?;
    // SAFETY: `physical` was enumerated from `instance`, and `api_version` is at most the
    // instance's requested version.
    let desc = unsafe { DeviceDescription::query(&instance, physical, api_version) }.ok()?;
    // SAFETY: `instance` is a locally owned temporary instance with no live devices.
    unsafe {
        instance.destroy_instance(None);
    }
    Some(ProbedGpu {
        device_name: desc.device_name,
        driver_version: desc.driver_version,
        api_version: desc.api_version,
        vendor_id: desc.vendor_id,
        device_id: desc.device_id,
        extensions: desc.extensions,
        features: desc.features,
    })
}

/// Keep the withhold sets dependency-closed against `gpu`.
///
/// `metal2vulkan_runtime::device::create::enable_set` filters the recommended enables by
/// `withheld_extensions` / `withheld_features` without recomputing their closure, so every
/// extension that requires a withheld extension and every feature exposed only through a
/// withheld extension must be withheld too; otherwise `DeviceDescription::with_enabled`
/// refuses the device.
fn close_withholds(
    withheld_extensions: &mut BTreeSet<VkExtension>,
    withheld_features: &mut BTreeSet<VkFeature>,
    gpu: &ProbedGpu,
) {
    loop {
        let mut added = Vec::new();
        for &ext in &gpu.extensions {
            if withheld_extensions.contains(&ext) {
                continue;
            }
            if ext
                .requires(gpu.api_version)
                .iter()
                .any(|dep| withheld_extensions.contains(dep))
            {
                added.push(ext);
            }
        }
        if added.is_empty() {
            break;
        }
        withheld_extensions.extend(added);
    }

    let remaining_extensions: BTreeSet<VkExtension> = gpu
        .extensions
        .difference(withheld_extensions)
        .copied()
        .collect();
    for &feature in &gpu.features {
        if !withheld_features.contains(&feature)
            && !feature
                .exposure()
                .exposed(gpu.api_version, &remaining_extensions)
        {
            withheld_features.insert(feature);
        }
    }
}

/// Apply the capability-gated withhold sets to `options`.
///
/// `allow_unverified` is the `HM_VULKAN_ALLOW_UNVERIFIED_EXTENSIONS=1` debug bypass.
/// `probed == None` falls back to the full conservative withhold list, so a failed
/// probe can never enable an unverified extension.
pub(crate) fn apply_capability_gated_workarounds(
    options: &mut DeviceOptions,
    probed: Option<&ProbedGpu>,
    allow_unverified: bool,
) -> ExtensionGateDecision {
    let family = probed.map(ProbedGpu::family).unwrap_or(GpuFamily::Unknown);
    let mut decision = ExtensionGateDecision {
        family,
        probe_ok: probed.is_some(),
        ..Default::default()
    };
    if allow_unverified {
        decision.fast_path = decision.probe_ok;
        return decision;
    }

    if let Some(gpu) = probed {
        match family {
            GpuFamily::Maleoon935 => {
                options
                    .withheld_extensions
                    .extend(MALEOON_935_UNVERIFIED_EXTENSIONS.iter().copied());
                options
                    .withheld_features
                    .extend(MALEOON_935_UNVERIFIED_FEATURES.iter().copied());
            }
            GpuFamily::MaliG610 => {
                options
                    .withheld_extensions
                    .extend(MALI_G610_UNVERIFIED_EXTENSIONS.iter().copied());
                options
                    .withheld_features
                    .extend(MALI_G610_UNVERIFIED_FEATURES.iter().copied());
            }
            GpuFamily::VerifiedBaseline | GpuFamily::Unknown => {}
        }

        // Deny-by-default: any vocabulary extension outside the verified baseline is
        // withheld on unvalidated or crash-prone GPUs until verified on that driver.
        let baseline = baseline_extensions();
        if family != GpuFamily::VerifiedBaseline {
            let extra: Vec<VkExtension> = gpu.extensions.difference(&baseline).copied().collect();
            options.withheld_extensions.extend(extra.iter().copied());
            decision.denied_unverified_extensions = extra;
        }

        // Fast path (all recommended enables) only when the probed driver is the proven
        // baseline or an unknown GPU that advertises the entire baseline and no extra
        // unverified vocabulary extensions.
        close_withholds(
            &mut options.withheld_extensions,
            &mut options.withheld_features,
            gpu,
        );

        decision.fast_path = family == GpuFamily::VerifiedBaseline
            || (family == GpuFamily::Unknown
                && baseline.is_subset(&gpu.extensions)
                && decision.denied_unverified_extensions.is_empty());
    } else {
        // Conservative fallback preserves the pre-probe behavior verbatim.
        options
            .withheld_extensions
            .extend(all_unverified_extensions());
        options.withheld_features.extend(all_unverified_features());
    }

    decision.withheld_extensions = options.withheld_extensions.clone();
    decision.withheld_features = options.withheld_features.clone();
    decision
}

/// Whether the debug bypass is enabled via `HM_VULKAN_ALLOW_UNVERIFIED_EXTENSIONS`.
pub(crate) fn allow_unverified_extensions() -> bool {
    std::env::var_os("HM_VULKAN_ALLOW_UNVERIFIED_EXTENSIONS")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use metal2vulkan::device::{ContainmentPolicy, DeviceDescription, GuestIsolation};
    use metal2vulkan::vk::ApiVersion;

    fn baseline_probed() -> ProbedGpu {
        ProbedGpu {
            device_name: "Maleoon 920".into(),
            driver_version: 0xb910_b669, // B312 / 740.267.1641 on VDE-AL00
            api_version: ApiVersion::from_packed(0x0040_3135), // 1.3.309
            vendor_id: 0x19e5,
            device_id: 0x2000_1000,
            extensions: baseline_extensions(),
            features: BTreeSet::new(),
        }
    }

    fn closes_cleanly(desc: &DeviceDescription, opts: &DeviceOptions) {
        let mut set = desc.recommended_enables(&opts.policy);
        set.features.retain(|f| !opts.withheld_features.contains(f));
        set.extensions
            .retain(|e| !opts.withheld_extensions.contains(e));
        desc.clone()
            .with_enabled(&set)
            .expect("withheld extensions must leave a valid EnableSet");
    }

    #[test]
    fn vde_al00_maleoon_920_b312_keeps_baseline_fast_path() {
        let probed = baseline_probed();
        assert_eq!(probed.family(), GpuFamily::VerifiedBaseline);
        let mut opts = DeviceOptions::default();
        let decision = apply_capability_gated_workarounds(&mut opts, Some(&probed), false);
        assert!(decision.probe_ok);
        assert!(decision.fast_path);
        assert!(opts.withheld_extensions.is_empty());
        assert!(opts.withheld_features.is_empty());
        assert!(decision.denied_unverified_extensions.is_empty());

        let desc = DeviceDescription::new(ApiVersion::V1_3);
        closes_cleanly(&desc, &opts);
    }

    #[test]
    fn maleoon_935_and_mali_g610_crash_extensions_are_withheld_by_probe() {
        let mut desc = DeviceDescription::new(ApiVersion::V1_3);
        for ext in all_unverified_extensions()
            .into_iter()
            .chain(baseline_extensions())
        {
            desc.extensions.insert(ext);
        }
        for feat in all_unverified_features() {
            desc.features.insert(feat);
        }
        desc.features.insert(VkFeature::BufferDeviceAddress);
        desc.features.insert(VkFeature::Synchronization2);
        desc.features.insert(VkFeature::Maintenance5);

        for (name, driver, expected_family) in [
            ("Maleoon 935", 0x0350_0000, GpuFamily::Maleoon935),
            ("Mali-G610", 0x3602_0000, GpuFamily::MaliG610),
        ] {
            let probed = ProbedGpu {
                device_name: name.into(),
                driver_version: driver,
                extensions: desc.extensions.clone(),
                features: desc.features.clone(),
                ..Default::default()
            };
            assert_eq!(probed.family(), expected_family);
            let mut opts = DeviceOptions::default();
            opts.policy.isolation = GuestIsolation::Off;
            opts.policy.containment = ContainmentPolicy::UnsafeOff;
            let decision = apply_capability_gated_workarounds(&mut opts, Some(&probed), false);
            assert!(decision.probe_ok);
            assert!(!decision.fast_path);
            for ext in all_unverified_extensions() {
                assert!(opts.withheld_extensions.contains(&ext), "{ext:?} withheld");
            }
            for feat in all_unverified_features() {
                assert!(opts.withheld_features.contains(&feat), "{feat:?} withheld");
            }
            closes_cleanly(&desc, &opts);
        }
    }

    #[test]
    fn unknown_gpu_denies_unverified_extensions_until_validated() {
        let mut desc = DeviceDescription::new(ApiVersion::V1_3);
        desc.extensions = baseline_extensions();
        desc.extensions.insert(VkExtension::KhrMaintenance8);
        desc.extensions.insert(VkExtension::KhrPushDescriptor);
        desc.features.insert(VkFeature::Maintenance5);

        let probed = ProbedGpu {
            device_name: "Maleoon 9xx".into(),
            extensions: desc.extensions.clone(),
            features: desc.features.clone(),
            ..Default::default()
        };
        assert_eq!(probed.family(), GpuFamily::Unknown);
        let mut opts = DeviceOptions::default();
        let decision = apply_capability_gated_workarounds(&mut opts, Some(&probed), false);
        assert!(!decision.fast_path);
        assert!(
            opts.withheld_extensions
                .contains(&VkExtension::KhrMaintenance8)
        );
        assert!(
            opts.withheld_extensions
                .contains(&VkExtension::KhrPushDescriptor)
        );
        assert_eq!(decision.denied_unverified_extensions.len(), 2);
        closes_cleanly(&desc, &opts);

        // A newer GPU that proves the full baseline and adds no unverified
        // vocabulary extension gets the fast path.
        let mut clean = baseline_probed();
        clean.device_name = "Maleoon Next".into();
        let mut opts_clean = DeviceOptions::default();
        let decision_clean =
            apply_capability_gated_workarounds(&mut opts_clean, Some(&clean), false);
        assert!(decision_clean.fast_path);
        assert!(opts_clean.withheld_extensions.is_empty());
    }

    #[test]
    fn probe_failure_falls_back_to_conservative_withhold() {
        let mut opts = DeviceOptions::default();
        let decision = apply_capability_gated_workarounds(&mut opts, None, false);
        assert!(!decision.probe_ok);
        assert!(!decision.fast_path);
        assert_eq!(
            opts.withheld_extensions.len(),
            all_unverified_extensions().len()
        );
        assert_eq!(
            opts.withheld_features.len(),
            all_unverified_features().len()
        );
        closes_cleanly(&DeviceDescription::new(ApiVersion::V1_3), &opts);
    }

    #[test]
    fn debug_bypass_allows_unverified_extensions() {
        let mut desc = DeviceDescription::new(ApiVersion::V1_3);
        desc.extensions.insert(VkExtension::KhrPushDescriptor);
        desc.extensions.insert(VkExtension::KhrMaintenance5);
        let probed = ProbedGpu {
            device_name: "Maleoon 935".into(),
            extensions: desc.extensions.clone(),
            ..Default::default()
        };
        let mut opts = DeviceOptions::default();
        let decision = apply_capability_gated_workarounds(&mut opts, Some(&probed), true);
        assert!(decision.fast_path);
        assert!(opts.withheld_extensions.is_empty());
        assert!(opts.withheld_features.is_empty());
        closes_cleanly(&desc, &opts);
    }
}
