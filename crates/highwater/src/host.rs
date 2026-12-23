//! Facts about the machine that help to interpret a result.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Host {
    pub os: String,
    pub kernel: String,
    pub cpu_model: String,
    pub cpus: usize,
    /// CPU frequency governor or Windows power plan, if the system exposes it.
    pub governor: Option<String>,
    /// Running under a hypervisor, which makes timing noisier.
    pub virtual_machine: bool,
}

#[cfg(target_os = "linux")]
pub fn detect() -> Host {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let release = read("/etc/os-release");
    let os = release.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).unwrap_or("Linux");
    let cpuinfo = read("/proc/cpuinfo");
    let field = |name: &str| {
        let line = cpuinfo.lines().find(|l| l.split(':').next().is_some_and(|k| k.trim() == name))?;
        Some(line.split_once(':')?.1.trim().to_string())
    };
    let governor = read("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor").trim().to_string();
    Host {
        os: os.trim_matches('"').into(),
        kernel: read("/proc/sys/kernel/osrelease").trim().into(),
        cpu_model: field("model name").unwrap_or_default(),
        cpus: crate::platform::online_cpus(),
        governor: (!governor.is_empty()).then_some(governor),
        virtual_machine: field("flags").is_some_and(|f| f.split(' ').any(|f| f == "hypervisor")),
    }
}

#[cfg(target_os = "macos")]
pub fn detect() -> Host {
    use crate::platform::macos::{system_number, system_text};
    let version = system_text(c"kern.osproductversion").unwrap_or_default();
    Host {
        os: format!("macOS {version}").trim_end().into(),
        kernel: system_text(c"kern.osrelease").unwrap_or_default(),
        cpu_model: system_text(c"machdep.cpu.brand_string").unwrap_or_default(),
        cpus: crate::platform::online_cpus(),
        governor: None,
        virtual_machine: system_number(c"kern.hv_vmm_present") == Some(1),
    }
}

#[cfg(windows)]
pub fn detect() -> Host {
    use crate::platform::windows::{power_plan, registry_text};
    let version = |name| registry_text(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", name);
    let build = version("CurrentBuildNumber").unwrap_or_default();
    // The registry still says "Windows 10" on Windows 11.
    let product = version("ProductName").unwrap_or_else(|| "Windows".into());
    let is_11 = build.parse::<u32>().is_ok_and(|b| b >= 22_000);
    let product = if is_11 { product.replace("Windows 10", "Windows 11") } else { product };
    // The processor says that a hypervisor is present on every machine that uses Hyper-V or
    // WSL, so the name of the machine is the better sign.
    let machine = registry_text(r"HARDWARE\DESCRIPTION\System\BIOS", "SystemProductName").unwrap_or_default();
    let virtual_names = ["Virtual", "VMware", "KVM", "QEMU", "Bochs", "HVM domU"];
    Host {
        os: [Some(product), version("DisplayVersion")].into_iter().flatten().collect::<Vec<_>>().join(" "),
        kernel: format!("10.0.{build}"),
        cpu_model: registry_text(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString")
            .unwrap_or_default(),
        cpus: crate::platform::online_cpus(),
        governor: power_plan(),
        virtual_machine: virtual_names.iter().any(|n| machine.contains(n)),
    }
}
