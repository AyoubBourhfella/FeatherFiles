//! System resource (CPU / RAM / GPU) and network throughput (download / upload) sampling for the dock.
//! Only polled when enabled in Dock settings AND no fullscreen app or Game Mode is active.

use std::collections::HashMap;
use std::time::Instant;

/// Raw cumulative CPU ticks from `GetSystemTimes` (`kernel` includes `idle` on Windows).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuCounters {
    pub idle: u64,
    pub kernel: u64,
    pub user: u64,
}

/// Raw cumulative network octets across active physical interfaces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetCounters {
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

/// Snapshot formatted for dock display.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SysMonSample {
    pub cpu_pct: Option<f32>,
    pub ram_pct: Option<f32>,
    pub gpu_pct: Option<f32>,
    pub down_bps: u64,
    pub up_bps: u64,
}

/// Computes CPU usage percentage (`0.0..=100.0`) from two `GetSystemTimes` snapshots.
pub fn cpu_percent(prev: CpuCounters, cur: CpuCounters) -> f32 {
    let kernel = cur.kernel.saturating_sub(prev.kernel);
    let user = cur.user.saturating_sub(prev.user);
    let total = kernel.saturating_add(user);
    if total == 0 {
        return 0.0;
    }
    let idle = cur.idle.saturating_sub(prev.idle).min(total);
    let busy = total - idle;
    ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
}

/// Computes `(rx_bytes_per_sec, tx_bytes_per_sec)` from two byte counter snapshots and `elapsed_ms`.
pub fn net_rates(prev: NetCounters, cur: NetCounters, elapsed_ms: u64) -> (u64, u64) {
    if elapsed_ms == 0 {
        return (0, 0);
    }
    let drx = cur.rx_bytes.saturating_sub(prev.rx_bytes) as u128;
    let dtx = cur.tx_bytes.saturating_sub(prev.tx_bytes) as u128;
    let ms = elapsed_ms as u128;
    (((drx * 1000) / ms) as u64, ((dtx * 1000) / ms) as u64)
}

/// Aggregates Windows `\GPU Engine(*)\Utilization Percentage` instance values the way Task Manager does:
/// sums across processes sharing each engine (`luid_..._phys_..._eng_..._engtype_...`) and takes the
/// busiest engine percentage clamped to `0.0..=100.0`. Returns `None` when no valid GPU samples exist.
pub fn aggregate_gpu_engines<'a>(samples: impl IntoIterator<Item = (&'a str, f64)>) -> Option<f32> {
    let mut engines: HashMap<&'a str, f64> = HashMap::new();
    for (name, val) in samples {
        if !val.is_finite() || val < 0.0 {
            continue;
        }
        let key = name.find("luid_").map_or(name, |i| &name[i..]);
        *engines.entry(key).or_insert(0.0) += val;
    }
    engines
        .into_values()
        .reduce(f64::max)
        .map(|v| v.clamp(0.0, 100.0) as f32)
}

/// Compact transfer-rate string for the dock's right island.
pub fn format_speed(bytes_per_sec: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;
    if bytes_per_sec < KB {
        format!("{bytes_per_sec} B/s")
    } else if bytes_per_sec < MB {
        format!("{} KB/s", bytes_per_sec / KB)
    } else if bytes_per_sec < GB {
        format!("{:.1} MB/s", bytes_per_sec as f64 / MB as f64)
    } else {
        format!("{:.1} GB/s", bytes_per_sec as f64 / GB as f64)
    }
}

#[cfg(windows)]
struct GpuProbe {
    query: isize,
    counter: isize,
    buf: Vec<u8>,
}

#[cfg(windows)]
unsafe impl Send for GpuProbe {}

#[cfg(windows)]
impl GpuProbe {
    fn open() -> Option<Self> {
        use windows::Win32::System::Performance::{PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhOpenQueryW, PDH_HCOUNTER, PDH_HQUERY};
        use windows::core::{PCWSTR, w};

        let mut query = PDH_HQUERY::default();
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 || query.0.is_null() {
            return None;
        }
        let mut counter = PDH_HCOUNTER::default();
        if unsafe { PdhAddEnglishCounterW(query, w!("\\GPU Engine(*)\\Utilization Percentage"), 0, &mut counter) } != 0 || counter.0.is_null() {
            unsafe {
                let _ = PdhCloseQuery(query);
            }
            return None;
        }
        // First collect initializes rate counters; failure means no active GPU engine counters exist.
        if unsafe { PdhCollectQueryData(query) } != 0 {
            unsafe {
                let _ = PdhCloseQuery(query);
            }
            return None;
        }
        Some(Self {
            query: query.0 as isize,
            counter: counter.0 as isize,
            buf: Vec::new(),
        })
    }

    fn sample(&mut self) -> Option<f32> {
        use windows::Win32::System::Performance::{
            PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PDH_HCOUNTER, PDH_HQUERY,
        };
        const PDH_MORE_DATA: u32 = 0x8000_07D2;
        const PDH_CSTATUS_VALID_DATA: u32 = 0;
        const PDH_CSTATUS_NEW_DATA: u32 = 1;

        let query = PDH_HQUERY(self.query as *mut _);
        let counter = PDH_HCOUNTER(self.counter as *mut _);
        if unsafe { PdhCollectQueryData(query) } != 0 {
            return None;
        }
        let mut buf_size = 0u32;
        let mut count = 0u32;
        let status = unsafe { PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut buf_size, &mut count, None) };
        if status != PDH_MORE_DATA || buf_size == 0 || count == 0 {
            return None;
        }
        if self.buf.len() < buf_size as usize {
            self.buf.resize(buf_size as usize, 0);
        }
        let mut actual_size = self.buf.len() as u32;
        let status = unsafe {
            PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut actual_size,
                &mut count,
                Some(self.buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W),
            )
        };
        if status != 0 || count == 0 {
            return None;
        }
        let items = unsafe { std::slice::from_raw_parts(self.buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W, count as usize) };
        let mut parsed: Vec<(String, f64)> = Vec::with_capacity(items.len());
        for item in items {
            let cstatus = item.FmtValue.CStatus;
            if cstatus != PDH_CSTATUS_VALID_DATA && cstatus != PDH_CSTATUS_NEW_DATA {
                continue;
            }
            if item.szName.is_null() {
                continue;
            }
            if let Ok(name) = unsafe { item.szName.to_string() } {
                let val = unsafe { item.FmtValue.Anonymous.doubleValue };
                parsed.push((name, val));
            }
        }
        aggregate_gpu_engines(parsed.iter().map(|(n, v)| (n.as_str(), *v)))
    }
}

#[cfg(windows)]
impl Drop for GpuProbe {
    fn drop(&mut self) {
        use windows::Win32::System::Performance::{PDH_HQUERY, PdhCloseQuery};
        if self.query != 0 {
            unsafe {
                let _ = PdhCloseQuery(PDH_HQUERY(self.query as *mut _));
            }
        }
    }
}

#[cfg(not(windows))]
struct GpuProbe;

#[cfg(not(windows))]
impl GpuProbe {
    fn open() -> Option<Self> {
        None
    }

    fn sample(&mut self) -> Option<f32> {
        None
    }
}

/// Minimum interval between expensive PDH `\GPU Engine(*)\Utilization Percentage` collections.
const GPU_SAMPLE_EVERY: std::time::Duration = std::time::Duration::from_secs(4);

/// Stateful sampler that computes deltas between consecutive ticks and resets cleanly when paused.
#[derive(Default)]
pub struct Sampler {
    prev_cpu: Option<CpuCounters>,
    prev_net: Option<(NetCounters, Instant)>,
    gpu: Option<GpuProbe>,
    gpu_unavailable: bool,
    last_gpu: Option<f32>,
    last_gpu_at: Option<Instant>,
}

impl std::fmt::Debug for Sampler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sampler")
            .field("prev_cpu", &self.prev_cpu)
            .field("gpu_active", &self.gpu.is_some())
            .field("gpu_unavailable", &self.gpu_unavailable)
            .finish()
    }
}

impl Sampler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears stored deltas and releases GPU PDH query so resuming after a fullscreen pause is clean.
    pub fn reset(&mut self) {
        self.prev_cpu = None;
        self.prev_net = None;
        self.gpu = None;
        self.gpu_unavailable = false;
        self.last_gpu = None;
        self.last_gpu_at = None;
    }

    /// Samples the requested subsystems (`want_res`, `want_net`). Disables and resets unused counters.
    pub fn sample(&mut self, want_res: bool, want_net: bool) -> SysMonSample {
        let mut out = SysMonSample::default();
        let now = Instant::now();
        if want_res {
            out.ram_pct = read_ram_pct();
            if let Some(cur) = read_cpu() {
                out.cpu_pct = self.prev_cpu.map(|prev| cpu_percent(prev, cur));
                self.prev_cpu = Some(cur);
            }
            if self.gpu.is_none() && !self.gpu_unavailable {
                self.gpu = GpuProbe::open();
                if self.gpu.is_none() {
                    self.gpu_unavailable = true;
                }
            }
            // PDH GPU Engine(*) enumerates every process's engines; throttle to avoid CPU/DPC spikes.
            let gpu_due = self.last_gpu_at.is_none_or(|t| now.saturating_duration_since(t) >= GPU_SAMPLE_EVERY);
            if gpu_due {
                if let Some(gpu) = self.gpu.as_mut() {
                    self.last_gpu = gpu.sample();
                    self.last_gpu_at = Some(now);
                }
            }
            out.gpu_pct = self.last_gpu;
        } else {
            self.prev_cpu = None;
            self.gpu = None;
            self.gpu_unavailable = false;
            self.last_gpu = None;
            self.last_gpu_at = None;
        }
        if want_net {
            if let Some(cur) = read_net() {
                if let Some((prev, prev_at)) = self.prev_net {
                    let ms = now.saturating_duration_since(prev_at).as_millis() as u64;
                    let (rx, tx) = net_rates(prev, cur, ms);
                    out.down_bps = rx;
                    out.up_bps = tx;
                }
                self.prev_net = Some((cur, now));
            }
        } else {
            self.prev_net = None;
        }
        out
    }
}

#[cfg(windows)]
fn filetime_u64(ft: windows::Win32::Foundation::FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

#[cfg(windows)]
pub fn read_cpu() -> Option<CpuCounters> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::GetSystemTimes;
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    Some(CpuCounters {
        idle: filetime_u64(idle),
        kernel: filetime_u64(kernel),
        user: filetime_u64(user),
    })
}

#[cfg(not(windows))]
pub fn read_cpu() -> Option<CpuCounters> {
    None
}

#[cfg(windows)]
pub fn read_ram_pct() -> Option<f32> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut mem) }.ok()?;
    Some((mem.dwMemoryLoad as f32).clamp(0.0, 100.0))
}

#[cfg(not(windows))]
pub fn read_ram_pct() -> Option<f32> {
    None
}

#[cfg(windows)]
pub fn read_net() -> Option<NetCounters> {
    use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;

    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    let err = unsafe { GetIfTable2(&mut table) };
    if err.is_err() || table.is_null() {
        return None;
    }
    let mut rx = 0u64;
    let mut tx = 0u64;
    unsafe {
        let count = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
        for row in rows {
            let flags = row.InterfaceAndOperStatusFlags._bitfield;
            if row.Type == IF_TYPE_SOFTWARE_LOOPBACK
                || row.OperStatus != IfOperStatusUp
                || row.PhysicalAddressLength == 0
                || (flags & 0x01) == 0
                || (flags & 0x02) != 0
            {
                continue;
            }
            rx = rx.saturating_add(row.InOctets);
            tx = tx.saturating_add(row.OutOctets);
        }
        FreeMibTable(table as *const _);
    }
    Some(NetCounters { rx_bytes: rx, tx_bytes: tx })
}

#[cfg(not(windows))]
pub fn read_net() -> Option<NetCounters> {
    None
}

#[cfg(test)]
mod tests {
    use super::{CpuCounters, NetCounters, aggregate_gpu_engines, cpu_percent, format_speed, net_rates};

    #[test]
    fn cpu_percent_subtracts_idle_from_kernel() {
        let a = CpuCounters { idle: 1000, kernel: 1200, user: 800 };
        // total delta = (1600 - 1200) + (1400 - 800) = 1000; idle delta = 250 -> 75% busy
        let b = CpuCounters { idle: 1250, kernel: 1600, user: 1400 };
        assert!((cpu_percent(a, b) - 75.0).abs() < 0.01);
        assert_eq!(cpu_percent(a, a), 0.0);
    }

    #[test]
    fn net_rates_handles_zero_elapsed_and_resets() {
        let a = NetCounters { rx_bytes: 1_000_000, tx_bytes: 500_000 };
        let b = NetCounters { rx_bytes: 3_000_000, tx_bytes: 1_000_000 };
        assert_eq!(net_rates(a, b, 2000), (1_000_000, 250_000));
        assert_eq!(net_rates(a, b, 0), (0, 0));
        // counter reset -> saturates cleanly to 0
        assert_eq!(net_rates(b, a, 1000), (0, 0));
    }

    #[test]
    fn format_speed_scales_units_cleanly() {
        assert_eq!(format_speed(0), "0 B/s");
        assert_eq!(format_speed(512), "512 B/s");
        assert_eq!(format_speed(15 * 1024), "15 KB/s");
        assert_eq!(format_speed(5 * 1024 * 1024 + 256 * 1024), "5.2 MB/s");
        assert_eq!(format_speed(2 * 1024 * 1024 * 1024), "2.0 GB/s");
    }

    #[test]
    fn gpu_engine_aggregation_sums_per_engine_and_takes_max() {
        assert_eq!(aggregate_gpu_engines([]), None);
        assert_eq!(aggregate_gpu_engines([("pid_1_luid_0x1_phys_0_eng_0_engtype_3D", 0.0)]), Some(0.0));
        let samples = [
            ("pid_100_luid_0x1_phys_0_eng_0_engtype_3D", 22.5),
            ("pid_200_luid_0x1_phys_0_eng_0_engtype_3D", 17.5),
            ("pid_100_luid_0x1_phys_0_eng_1_engtype_Copy", 12.0),
            ("pid_999_luid_0x1_phys_0_eng_2_engtype_3D", -5.0),
            ("pid_999_luid_0x1_phys_0_eng_2_engtype_3D", f64::NAN),
        ];
        // engine 0 total = 40.0, engine 1 total = 12.0 -> max is 40.0
        assert_eq!(aggregate_gpu_engines(samples), Some(40.0));
        assert_eq!(aggregate_gpu_engines([("pid_1_luid_0x1_eng_0", 140.0)]), Some(100.0));
    }
}
