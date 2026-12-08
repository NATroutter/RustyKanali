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
    println!("cargo:rerun-if-changed=Cargo.toml");
    let source = output.join("app-icon.rc");
    let copied_icon = output.join("app-icon.ico");
    let resource = output.join("app-icon.res");
    std::fs::copy(icon, &copied_icon).expect("copy the Windows icon");
    std::fs::write(&source, resource_script()).expect("write the Windows resource script");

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

/// The icon and the version resource. Windows shows the version in the file
/// properties, and the installer compares it to decide whether to replace an
/// installed executable.
fn resource_script() -> String {
    let part = |name: &str| -> u16 {
        env::var(name)
            .expect("package version")
            .parse()
            .expect("numeric package version")
    };
    let (major, minor, patch) = (
        part("CARGO_PKG_VERSION_MAJOR"),
        part("CARGO_PKG_VERSION_MINOR"),
        part("CARGO_PKG_VERSION_PATCH"),
    );
    let version = env::var("CARGO_PKG_VERSION").expect("package version");
    let authors = env::var("CARGO_PKG_AUTHORS").expect("package authors");
    // VS_FF_PRERELEASE for versions such as 1.2.0-beta.1.
    let flags = if version.contains('-') { 0x2 } else { 0x0 };
    format!(
        r#"1 ICON "app-icon.ico"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEFLAGSMASK 0x3F
FILEFLAGS {flags:#x}
FILEOS 0x40004
FILETYPE 0x1
FILESUBTYPE 0x0
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "{authors}"
            VALUE "FileDescription", "RustyKanali"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "RustyKanali"
            VALUE "OriginalFilename", "RustyKanali.exe"
            VALUE "ProductName", "RustyKanali"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#
    )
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
