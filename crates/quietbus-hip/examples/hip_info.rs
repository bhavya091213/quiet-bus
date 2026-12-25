//! Prints the GPU that Quietbus would use, or why it cannot.

fn main() {
    match quietbus_hip::detect() {
        Ok(info) => {
            let (major, minor, patch) = info.runtime_version;
            let (compiler_major, compiler_minor) = info.compiler_version;
            println!("Device:       {}", info.name);
            println!("Architecture: {}", info.architecture);
            println!("HIP runtime:  {major}.{minor}.{patch}");
            println!("Comgr:        {compiler_major}.{compiler_minor}");
        }
        Err(error) => println!("No GPU compute: {error}"),
    }
}
