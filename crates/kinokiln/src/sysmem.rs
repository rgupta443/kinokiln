//! What macOS says about memory: how much there is, how much a model can take without
//! other apps being compressed or swapped, whether the system is under pressure, and what
//! a worker process really holds.
//!
//! On Apple Silicon the GPU has no memory of its own: model weights and Metal buffers are
//! wired unified memory, so "RAM" and "GPU memory" are one pool and one set of numbers.
//! Everything is in decimal GB (1e9 bytes), like the workers' own reports.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// The kernel's memory pressure level (`kern.memorystatus_vm_pressure_level`), the same
/// signal Activity Monitor colours green, yellow and red.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pressure {
    #[default]
    Normal,
    /// macOS is compressing memory to keep up.
    Warn,
    /// macOS is close to running out: swapping heavily, may kill processes.
    Critical,
}

impl Pressure {
    /// The sysctl reports 1 (normal), 2 (warn) or 4 (critical).
    pub fn from_level(level: i32) -> Self {
        match level {
            l if l >= 4 => Pressure::Critical,
            2 | 3 => Pressure::Warn,
            _ => Pressure::Normal,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Pressure::Normal => "normal",
            Pressure::Warn => "warn",
            Pressure::Critical => "critical",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SystemMemory {
    pub total_gb: f64,
    /// Free memory plus what macOS can drop at no cost to anyone (file cache, purgeable
    /// buffers). Taking more than this makes macOS compress or swap other apps.
    pub available_gb: f64,
    pub pressure: Pressure,
    pub swap_used_gb: f64,
}

/// A process's physical footprint: what Activity Monitor shows as "Memory", including
/// the GPU buffers that plain RSS leaves out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Footprint {
    pub now_gb: f64,
    /// The highest it has been since the process started.
    pub peak_gb: f64,
}

/// Where the runner gets its memory readings. The real one asks macOS; tests script one.
pub trait Probe: Send + Sync {
    fn system(&self) -> Option<SystemMemory>;
    fn footprint(&self, pid: u32) -> Option<Footprint>;
}

/// Readings from macOS. Returns `None` where they are unavailable (other platforms).
#[derive(Debug, Default)]
pub struct Os;

impl Probe for Os {
    fn system(&self) -> Option<SystemMemory> {
        os::system()
    }
    fn footprint(&self, pid: u32) -> Option<Footprint> {
        os::footprint(pid)
    }
}

/// A probe that reports whatever it was last told: for tests of the runner's policy.
/// Footprints are unknown, so workers count as holding their manifest estimate.
#[derive(Debug, Default)]
pub struct Scripted(Mutex<Option<SystemMemory>>);

impl Scripted {
    pub fn new(sys: SystemMemory) -> Self {
        Self(Mutex::new(Some(sys)))
    }
    pub fn set(&self, sys: SystemMemory) {
        *self.0.lock().unwrap() = Some(sys);
    }
}

impl Probe for Scripted {
    fn system(&self) -> Option<SystemMemory> {
        *self.0.lock().unwrap()
    }
    fn footprint(&self, _pid: u32) -> Option<Footprint> {
        None
    }
}

/// Total unified memory in GB, if macOS will say.
pub fn total_gb() -> Option<f64> {
    os::total_gb()
}

#[cfg(target_os = "macos")]
mod os {
    use std::ffi::CStr;

    use super::{Footprint, Pressure, SystemMemory};

    const GB: f64 = 1e9;

    /// Read a fixed-size value with `sysctlbyname`.
    fn sysctl<T: Copy>(name: &CStr) -> Option<T> {
        let mut value = std::mem::MaybeUninit::<T>::zeroed();
        let mut len = std::mem::size_of::<T>();
        // SAFETY: `value` is a valid buffer of `len` bytes; the kernel writes at most that
        // many and reports how many it wrote.
        let rc = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        // SAFETY: zero-initialised and filled by the kernel; `T` is plain data.
        (rc == 0 && len == std::mem::size_of::<T>()).then(|| unsafe { value.assume_init() })
    }

    pub fn total_gb() -> Option<f64> {
        sysctl::<u64>(c"hw.memsize").map(|b| b as f64 / GB)
    }

    pub fn system() -> Option<SystemMemory> {
        let total_gb = total_gb()?;
        // SAFETY: sysconf has no preconditions.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as f64;
        let pages = |name: &CStr| sysctl::<u32>(name).map(f64::from);
        // File-backed ("external") pages can be dropped and read back from disk, and
        // purgeable ones were volunteered by their owners. Anonymous memory is left out:
        // macOS can only reclaim it by compressing or swapping, which is the pressure
        // this number exists to avoid.
        let available = pages(c"vm.page_free_count")?
            + pages(c"vm.page_pageable_external_count")?
            + pages(c"vm.page_purgeable_count").unwrap_or(0.0);
        let pressure = sysctl::<i32>(c"kern.memorystatus_vm_pressure_level")
            .map(Pressure::from_level)
            .unwrap_or_default();
        let swap_used_gb = sysctl::<libc::xsw_usage>(c"vm.swapusage")
            .map(|s| s.xsu_used as f64 / GB)
            .unwrap_or(0.0);
        Some(SystemMemory {
            total_gb,
            available_gb: (available * page / GB).min(total_gb),
            pressure,
            swap_used_gb,
        })
    }

    pub fn footprint(pid: u32) -> Option<Footprint> {
        let mut info = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
        // SAFETY: the buffer is a `rusage_info_v4`, the layout the V4 flavor fills in.
        let rc = unsafe {
            libc::proc_pid_rusage(
                pid as libc::c_int,
                libc::RUSAGE_INFO_V4,
                info.as_mut_ptr().cast(),
            )
        };
        if rc != 0 {
            return None;
        }
        // SAFETY: zero-initialised and filled by the kernel; plain integers.
        let info = unsafe { info.assume_init() };
        Some(Footprint {
            now_gb: info.ri_phys_footprint as f64 / GB,
            peak_gb: info.ri_lifetime_max_phys_footprint as f64 / GB,
        })
    }
}

#[cfg(not(target_os = "macos"))]
mod os {
    use super::{Footprint, SystemMemory};

    pub fn total_gb() -> Option<f64> {
        None
    }
    pub fn system() -> Option<SystemMemory> {
        None
    }
    pub fn footprint(_pid: u32) -> Option<Footprint> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_levels_map_from_the_sysctl() {
        assert_eq!(Pressure::from_level(1), Pressure::Normal);
        assert_eq!(Pressure::from_level(0), Pressure::Normal);
        assert_eq!(Pressure::from_level(2), Pressure::Warn);
        assert_eq!(Pressure::from_level(4), Pressure::Critical);
        assert!(Pressure::Critical > Pressure::Warn && Pressure::Warn > Pressure::Normal);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_readings_are_sane() {
        let sys = Os.system().expect("macOS reports memory");
        assert!(sys.total_gb > 4.0, "{sys:?}");
        assert!(
            sys.available_gb >= 0.0 && sys.available_gb <= sys.total_gb,
            "{sys:?}"
        );
        assert_eq!(total_gb(), Some(sys.total_gb));

        let me = Os
            .footprint(std::process::id())
            .expect("own footprint is readable");
        assert!(me.now_gb > 0.0 && me.peak_gb >= me.now_gb * 0.5, "{me:?}");
        assert!(Os.footprint(u32::MAX - 7).is_none());
    }

    #[test]
    fn scripted_probe_reports_what_it_is_told() {
        let mut sys = SystemMemory {
            total_gb: 36.0,
            available_gb: 20.0,
            pressure: Pressure::Normal,
            swap_used_gb: 0.0,
        };
        let probe = Scripted::new(sys);
        assert_eq!(probe.system(), Some(sys));
        sys.pressure = Pressure::Critical;
        probe.set(sys);
        assert_eq!(probe.system().unwrap().pressure, Pressure::Critical);
        assert!(probe.footprint(1).is_none());
    }
}
