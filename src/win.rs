//! Thin Win32 FFI: VmmemWSL memory, host memory, single instance, dark title bar, local time.
//! Hand-written bindings keep the binary small and the dependency list short.

use std::ffi::c_void;

type Handle = *mut c_void;

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

/// SYSTEM_PROCESS_INFORMATION up to WorkingSetSize (x64 layout).
/// The first 48 "reserved" bytes start with WorkingSetPrivateSize — the number Task Manager shows.
#[repr(C)]
struct SystemProcessInformation {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
}

#[repr(C)]
struct MemoryStatusEx {
    length: u32,
    memory_load: u32,
    total_phys: u64,
    avail_phys: u64,
    total_page_file: u64,
    avail_page_file: u64,
    total_virtual: u64,
    avail_virtual: u64,
    avail_extended_virtual: u64,
}

#[repr(C)]
#[derive(Default)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret_len: *mut u32) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegSetKeyValueW(key: Handle, sub_key: *const u16, value: *const u16, kind: u32, data: *const c_void, len: u32) -> i32;
    fn RegDeleteKeyValueW(key: Handle, sub_key: *const u16, value: *const u16) -> i32;
    fn RegGetValueW(key: Handle, sub_key: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut c_void, len: *mut u32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetUserDefaultUILanguage() -> u16;
    fn GlobalMemoryStatusEx(status: *mut MemoryStatusEx) -> i32;
    fn CreateMutexW(attrs: *const c_void, initial_owner: i32, name: *const u16) -> Handle;
    fn GetLastError() -> u32;
    fn GetLocalTime(time: *mut SystemTime);
}

#[link(name = "user32")]
unsafe extern "system" {
    fn FindWindowW(class: *const u16, title: *const u16) -> Handle;
    fn ShowWindow(hwnd: Handle, cmd: i32) -> i32;
    fn SetForegroundWindow(hwnd: Handle) -> i32;
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(hwnd: Handle, attr: u32, value: *const c_void, size: u32) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const SYSTEM_PROCESS_INFORMATION_CLASS: u32 = 5;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

/// Private working set of the WSL VM process(es), in MB — the "Memory" column of Task Manager.
pub fn vmmem_mb() -> Option<f64> {
    let mut size: u32 = 1 << 20;
    loop {
        // u64 buffer keeps entries 8-byte aligned
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let mut ret = 0u32;
        let status = unsafe {
            NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION_CLASS, buf.as_mut_ptr().cast(), size, &mut ret)
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            size = ret.max(size.saturating_mul(2)) + 64 * 1024;
            continue;
        }
        if status != 0 {
            return None;
        }
        let base = buf.as_ptr().cast::<u8>();
        let mut offset = 0usize;
        let mut total = 0i64;
        let mut found = false;
        loop {
            // SAFETY: the kernel filled the buffer with a chain of aligned entries; offsets come from it.
            let info = unsafe { &*base.add(offset).cast::<SystemProcessInformation>() };
            let name = &info.image_name;
            if !name.buffer.is_null() && name.length > 0 {
                let chars = unsafe { std::slice::from_raw_parts(name.buffer, name.length as usize / 2) };
                let name = String::from_utf16_lossy(chars).to_ascii_lowercase();
                if name.starts_with("vmmem") {
                    total += info.working_set_private_size;
                    found = true;
                }
            }
            if info.next_entry_offset == 0 {
                break;
            }
            offset += info.next_entry_offset as usize;
        }
        return found.then(|| total as f64 / (1024.0 * 1024.0));
    }
}

/// (used, total) physical memory of the Windows host, in MB.
pub fn host_memory_mb() -> Option<(f64, f64)> {
    let mut st = MemoryStatusEx {
        length: std::mem::size_of::<MemoryStatusEx>() as u32,
        memory_load: 0,
        total_phys: 0,
        avail_phys: 0,
        total_page_file: 0,
        avail_page_file: 0,
        total_virtual: 0,
        avail_virtual: 0,
        avail_extended_virtual: 0,
    };
    if unsafe { GlobalMemoryStatusEx(&mut st) } == 0 {
        return None;
    }
    let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
    Some((mb(st.total_phys - st.avail_phys), mb(st.total_phys)))
}

/// Returns true when another instance is already running (and brings its window forward).
pub fn focus_existing_instance(title: &str) -> bool {
    const ERROR_ALREADY_EXISTS: u32 = 183;
    let name = wide("Local\\WslTaskManagerRs");
    let handle = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
    if handle.is_null() || unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
        // keep the mutex for the lifetime of the process
        return false;
    }
    let title = wide(title);
    let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
    if !hwnd.is_null() {
        unsafe {
            ShowWindow(hwnd, 9); // SW_RESTORE
            SetForegroundWindow(hwnd);
        }
    }
    true
}

/// Dark title bar (DWMWA_USE_IMMERSIVE_DARK_MODE). Returns false while the window doesn't exist yet.
pub fn set_dark_title_bar(title: &str) -> bool {
    let title = wide(title);
    let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
    if hwnd.is_null() {
        return false;
    }
    let on: i32 = 1;
    unsafe { DwmSetWindowAttribute(hwnd, 20, (&on as *const i32).cast(), 4) };
    true
}

/// Russian when Windows' display language is Russian, English otherwise.
pub fn system_lang() -> crate::i18n::Lang {
    const LANG_RUSSIAN: u16 = 0x19;
    if unsafe { GetUserDefaultUILanguage() } & 0x3ff == LANG_RUSSIAN {
        crate::i18n::Lang::Ru
    } else {
        crate::i18n::Lang::En
    }
}

// HKEY_CURRENT_USER is the sign-extended 0x80000001.
const HKEY_CURRENT_USER: Handle = 0x8000_0001_u32 as i32 as isize as Handle;
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "WSL Task Manager";

/// Is there a "start with Windows" entry for this app?
pub fn autostart_enabled() -> bool {
    const RRF_RT_REG_SZ: u32 = 0x2;
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    let mut len = 0u32;
    let rc = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut len)
    };
    rc == 0
}

/// Add or remove the per-user autostart entry (`"<exe>" --minimized`). Returns false on failure.
pub fn set_autostart(on: bool) -> bool {
    const REG_SZ: u32 = 1;
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    if !on {
        let rc = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) };
        return rc == 0 || rc == 2; // ERROR_FILE_NOT_FOUND: already gone
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let data = wide(&format!("\"{}\" --minimized", exe.display()));
    let rc = unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32)
    };
    rc == 0
}

pub fn local_hms() -> String {
    let mut t = SystemTime::default();
    unsafe { GetLocalTime(&mut t) };
    format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second)
}
