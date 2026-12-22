use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, ptr::null_mut};

use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
    RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY,
};

pub(super) fn git_directories() -> Vec<PathBuf> {
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .flat_map(|hive| {
            [RRF_SUBKEY_WOW6464KEY, RRF_SUBKEY_WOW6432KEY]
                .into_iter()
                .filter_map(move |view| install_path(hive, view))
        })
        .filter(|root| root.is_absolute())
        .map(|root| root.join("bin"))
        .collect()
}

fn install_path(hive: HKEY, view: u32) -> Option<PathBuf> {
    let key: Vec<_> = r"Software\GitForWindows"
        .encode_utf16()
        .chain([0])
        .collect();
    let name: Vec<_> = "InstallPath".encode_utf16().chain([0]).collect();
    let flags = view | RRF_RT_REG_SZ;
    let mut bytes = 0;
    if unsafe {
        RegGetValueW(
            hive,
            key.as_ptr(),
            name.as_ptr(),
            flags,
            null_mut(),
            null_mut(),
            &mut bytes,
        )
    } != 0
        || bytes == 0
        || bytes % 2 != 0
        || bytes > 64 * 1024
    {
        return None;
    }
    let mut value = vec![0u16; bytes as usize / 2];
    if unsafe {
        RegGetValueW(
            hive,
            key.as_ptr(),
            name.as_ptr(),
            flags,
            null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    } != 0
    {
        return None;
    }
    let len = value
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(value.len());
    Some(PathBuf::from(OsString::from_wide(&value[..len])))
}
