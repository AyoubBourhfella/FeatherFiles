//! The process's own memory.

/// Snapshot of the current process's memory footprint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcessMemory {
    pub working_set_bytes: u64,
    pub private_bytes: u64,
}

/// Reads the current process's Working Set and Private Usage via `K32GetProcessMemoryInfo`.
pub fn process_memory_info() -> Option<ProcessMemory> {
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            pmc.cb,
        )
    };
    ok.as_bool().then_some(ProcessMemory {
        working_set_bytes: pmc.WorkingSetSize as u64,
        private_bytes: pmc.PrivateUsage as u64,
    })
}

/// Gives the pages of this process that are not in use right now back to Windows (they come back from the standby list when touched
/// again). For a helper that waits idle between jobs, such as DirectLook between previews: Task Manager showed it holding what the
/// last preview used (issue 440).
pub fn trim_working_set() {
    use windows::Win32::System::Memory::{GetProcessHeap, HeapCompact};
    use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    // Coalesce free blocks in the default process heap so empty segments can be returned to Windows.
    if let Ok(heap) = unsafe { GetProcessHeap() } {
        let _ = unsafe { HeapCompact(heap, Default::default()) };
    }
    // (both sizes usize::MAX: "remove as many pages as possible", as documented)
    let _ = unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_current_process_memory_counters() {
        let info = process_memory_info().expect("process memory counters");
        assert!(info.working_set_bytes > 0);
        assert!(info.private_bytes > 0);
    }
}
