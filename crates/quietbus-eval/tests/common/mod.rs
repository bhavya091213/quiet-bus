//! Shared by the tests that count instructions.

/// Says so and returns true on a virtual machine, such as GitHub's Macs. Those do
/// not count instructions.
pub fn has_no_counter() -> bool {
    let answer = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "kern.hv_vmm_present"])
        .output()
        .unwrap();
    let is_virtual = answer.stdout.trim_ascii() == b"1";
    if is_virtual {
        eprintln!("skipped: a virtual machine has no instruction counter");
    }
    is_virtual
}
