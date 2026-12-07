use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let icon = Path::new("assets/branding/icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=Cargo.lock");
    let built_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock after Unix epoch")
        .as_nanos();
    let version = env::var("CARGO_PKG_VERSION").expect("package version");
    println!("cargo:rustc-env=RUSTYKANALI_BUILD_TIME={built_at}");
    std::fs::write(
        output.join("service-build.txt"),
        format!("RustyKanali {version} {built_at}"),
    )
    .expect("write the Windows build identity");
    let source = output.join("app-icon.rc");
    let copied_icon = output.join("app-icon.ico");
    let resource = output.join("app-icon.res");
    std::fs::copy(icon, &copied_icon).expect("copy the Windows icon");
    std::fs::write(
        &source,
        "1 ICON \"app-icon.ico\"\n2 RCDATA \"service-build.txt\"\n",
    )
    .expect("write the Windows resource script");

    let status = if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let compile = |program: &Path| {
            Command::new(program)
                .current_dir(&output)
                .args(["/nologo", "/fo", "app-icon.res", "app-icon.rc"])
                .status()
        };
        compile(Path::new("rc.exe")).or_else(|_| compile(&sdk_resource_compiler()?))
    } else {
        Command::new("windres")
            .current_dir(&output)
            .args(["--output-format=coff", "app-icon.rc", "app-icon.res"])
            .status()
    }
    .expect("run the Windows resource compiler");
    assert!(status.success(), "compile the Windows icon resource");
    println!("cargo:rustc-link-arg-bins={}", resource.display());
}

fn sdk_resource_compiler() -> std::io::Result<PathBuf> {
    let programs = env::var_os("ProgramFiles(x86)")
        .ok_or_else(|| std::io::Error::other("Windows SDK directory unavailable"))?;
    let bin = PathBuf::from(programs).join("Windows Kits/10/bin");
    let mut compilers: Vec<_> = std::fs::read_dir(bin)?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let version = entry.file_name();
            let version: Vec<u32> = version
                .to_str()?
                .split('.')
                .map(str::parse)
                .collect::<Result<_, _>>()
                .ok()?;
            let path = entry.path().join("x64/rc.exe");
            path.is_file().then_some((version, path))
        })
        .collect();
    compilers.sort_unstable();
    compilers
        .pop()
        .map(|(_, path)| path)
        .ok_or_else(|| std::io::Error::other("rc.exe was not found in the Windows SDK"))
}
