#[cfg(target_os = "linux")]
pub(super) fn statistics() -> Option<(f64, u64)> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // The executable name is parenthesized and can contain spaces or parentheses.
    let (_, fields) = stat.rsplit_once(") ")?;
    let mut fields = fields.split_ascii_whitespace();
    let user_ticks = fields.nth(11)?.parse::<u64>().ok()?;
    let kernel_ticks = fields.next()?.parse::<u64>().ok()?;
    let resident_pages = fields.nth(8)?.parse::<u64>().ok()?;
    let cpu_seconds =
        (user_ticks + kernel_ticks) as f64 / rustix::param::clock_ticks_per_second() as f64;
    let resident_bytes = resident_pages * rustix::param::page_size() as u64;
    Some((cpu_seconds, resident_bytes))
}

#[cfg(not(target_os = "linux"))]
pub(super) fn statistics() -> Option<(f64, u64)> {
    None
}
