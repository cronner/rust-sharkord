//! Graphics adapter discovery for the optional GPU preference.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuInfo {
    pub name: String,
    pub luid: u64,
    pub memory_mb: u64,
}

pub fn label(gpu: &GpuInfo) -> String {
    if gpu.memory_mb >= 1024 {
        format!("{} ({} GB)", gpu.name, gpu.memory_mb / 1024)
    } else if gpu.memory_mb > 0 {
        format!("{} ({} MB)", gpu.name, gpu.memory_mb)
    } else {
        gpu.name.clone()
    }
}

pub fn resolve_luid(gpu_name: &str) -> Option<u64> {
    let wanted = gpu_name.trim();
    if wanted.is_empty() {
        return None;
    }
    list_gpus()
        .into_iter()
        .find(|gpu| gpu.name.eq_ignore_ascii_case(wanted))
        .map(|gpu| gpu.luid)
}

#[cfg(windows)]
mod win {
    use windows::core::Interface;
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIFactory1, DXGI_ADAPTER_DESC1,
        DXGI_ADAPTER_FLAG_SOFTWARE,
    };

    use super::GpuInfo;

    fn adapter_name(desc: &DXGI_ADAPTER_DESC1) -> String {
        let end = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        String::from_utf16_lossy(&desc.Description[..end])
            .trim()
            .to_string()
    }

    fn luid_value(luid: windows::Win32::Foundation::LUID) -> u64 {
        ((luid.HighPart as u32 as u64) << 32) | luid.LowPart as u64
    }

    fn is_software(desc: &DXGI_ADAPTER_DESC1, name: &str) -> bool {
        (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0
            || name.eq_ignore_ascii_case("Microsoft Basic Render Driver")
    }

    pub fn list_gpus() -> Vec<GpuInfo> {
        let mut result = Vec::new();
        // SAFETY: DXGI factory creation and adapter enumeration take no pointers
        // from us; every returned adapter is an owned COM interface and the loop
        // stops at the first error.
        unsafe {
            let factory: IDXGIFactory1 = match CreateDXGIFactory1() {
                Ok(f) => f,
                Err(_) => return result,
            };
            for i in 0..32u32 {
                let adapter: IDXGIAdapter1 = match factory.EnumAdapters1(i) {
                    Ok(a) => a,
                    Err(_) => break,
                };
                let desc = match adapter.GetDesc1() {
                    Ok(d) => d,
                    Err(_) => continue,
                };
                let name = adapter_name(&desc);
                if name.is_empty() || is_software(&desc, &name) {
                    continue;
                }
                result.push(GpuInfo {
                    name,
                    luid: luid_value(desc.AdapterLuid),
                    memory_mb: (desc.DedicatedVideoMemory / (1024 * 1024)) as u64,
                });
            }
        }
        result
    }

    pub fn find_adapter(gpu_name: &str) -> Option<IDXGIAdapter> {
        let wanted = gpu_name.trim();
        if wanted.is_empty() {
            return None;
        }
        // SAFETY: same DXGI calls as list_gpus; each adapter is an owned COM
        // interface and the loop stops at the first error.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            for i in 0..32u32 {
                let adapter: IDXGIAdapter1 = match factory.EnumAdapters1(i) {
                    Ok(a) => a,
                    Err(_) => break,
                };
                let desc = match adapter.GetDesc1() {
                    Ok(d) => d,
                    Err(_) => continue,
                };
                let name = adapter_name(&desc);
                if is_software(&desc, &name) || !name.eq_ignore_ascii_case(wanted) {
                    continue;
                }
                return adapter.cast::<IDXGIAdapter>().ok();
            }
        }
        None
    }
}

#[cfg(windows)]
pub use win::{find_adapter, list_gpus};

#[cfg(not(windows))]
pub fn list_gpus() -> Vec<GpuInfo> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_shows_memory_when_known() {
        let gpu = GpuInfo {
            name: "Test GPU".to_string(),
            luid: 7,
            memory_mb: 8192,
        };
        assert_eq!(label(&gpu), "Test GPU (8 GB)");
        assert_eq!(
            label(&GpuInfo {
                name: "Small GPU".to_string(),
                luid: 8,
                memory_mb: 512,
            }),
            "Small GPU (512 MB)"
        );
    }

    #[cfg(windows)]
    #[test]
    fn dxgi_gpu_list_resolves_names() {
        let gpus = list_gpus();
        for gpu in &gpus {
            println!(
                "gpu: {} luid={} memory={}MB",
                gpu.name, gpu.luid, gpu.memory_mb
            );
            assert!(!gpu.name.is_empty());
            assert_eq!(resolve_luid(&gpu.name), Some(gpu.luid));
            assert!(find_adapter(&gpu.name).is_some());
        }
        assert!(!gpus.is_empty(), "ingen DXGI-grafikchips fundet");
    }
}
