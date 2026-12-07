use std::io::{self, BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Copy)]
pub enum DownloadProgress {
    Transfer { received: u64, total: Option<u64> },
    Verifying,
}

// Pin both the build and its published SHA-256. No download is made until
// the user selects Download in Settings.
const INSTALL: &str = r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$folder = $env:RUSTYKANALI_INSTALL_FOLDER
$package = 'ffmpeg-9.0.2-essentials_build'
$expected = '60f467265b1e312373dbcd92200c2618a74850f98d3d078e94296bb3fa2047ba'
$archive = Join-Path ([IO.Path]::GetTempPath()) ('rustykanali-' + [Guid]::NewGuid().ToString() + '.zip')
$staged = Join-Path $folder ('.rustykanali-' + [Guid]::NewGuid().ToString() + '.tmp')
try {
    [void][IO.Directory]::CreateDirectory($folder)
    if (@(Get-ChildItem -LiteralPath $folder -Force).Count) { throw 'Choose an empty install folder.' }
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    try {
        $request = [Net.HttpWebRequest]::Create("https://www.gyan.dev/ffmpeg/builds/packages/$package.zip")
        $request.Timeout = 30000
        $request.ReadWriteTimeout = 15000
        $response = $request.GetResponse()
        try {
            $total = $response.ContentLength
            $received = 0L
            $lastUpdate = -200L
            $clock = [Diagnostics.Stopwatch]::StartNew()
            $inputStream = $response.GetResponseStream()
            try {
                $outputStream = [IO.File]::Open($archive, [IO.FileMode]::CreateNew)
                try {
                    $buffer = New-Object byte[] 65536
                    while (($count = $inputStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
                        $received += $count
                        if ($received -gt 160MB -or $clock.Elapsed.TotalMinutes -gt 5) { throw 'Download exceeded its size or time limit.' }
                        $outputStream.Write($buffer, 0, $count)
                        if ($clock.ElapsedMilliseconds - $lastUpdate -ge 200) {
                            [Console]::WriteLine("progress $received $total")
                            $lastUpdate = $clock.ElapsedMilliseconds
                        }
                    }
                    [Console]::WriteLine("progress $received $total")
                } finally { $outputStream.Dispose() }
            } finally { $inputStream.Dispose() }
        } finally { $response.Dispose() }
    } catch { throw ('Could not download FFmpeg from Gyan.dev. ' + $_.Exception.Message) }
    [Console]::WriteLine('verifying')
    if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $expected) {
        throw 'FFmpeg archive checksum did not match.'
    }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($archive)
    try {
        $entry = $zip.GetEntry("$package/bin/ffmpeg.exe")
        if ($null -eq $entry) { $entry = $zip.GetEntry("$package\bin\ffmpeg.exe") }
        if ($null -eq $entry) { throw 'Could not find ffmpeg.exe in the verified archive.' }
        if (@(Get-ChildItem -LiteralPath $folder -Force).Count) { throw 'Install folder is no longer empty.' }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $staged)
        [IO.File]::Move($staged, (Join-Path $folder 'ffmpeg.exe'))
    } finally { $zip.Dispose() }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
} finally {
    [IO.File]::Delete($archive)
    [IO.File]::Delete($staged)
}
"#;

pub fn folder_is_empty(folder: &Path) -> bool {
    match folder.read_dir() {
        Ok(mut entries) => entries.next().is_none(),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

pub fn download(
    folder: PathBuf,
    mut progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf, String> {
    if !folder.is_absolute() || !folder_is_empty(&folder) {
        return Err("Choose an empty install folder.".into());
    }
    let windows = std::env::var_os("SystemRoot").ok_or("SystemRoot is unavailable")?;
    let mut child =
        Command::new(PathBuf::from(windows).join("System32/WindowsPowerShell/v1.0/powershell.exe"))
            .creation_flags(0x0800_0000)
            .env("RUSTYKANALI_INSTALL_FOLDER", &folder)
            .env("RUSTYKANALI_INSTALL_SCRIPT", INSTALL)
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "& ([scriptblock]::Create($env:RUSTYKANALI_INSTALL_SCRIPT))",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| error.to_string())?;
    let mut stderr = child.stderr.take().expect("piped stderr");
    let errors = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    for line in BufReader::new(child.stdout.take().expect("piped stdout")).lines() {
        let Ok(line) = line else { break };
        let mut fields = line.split_whitespace();
        match fields.next() {
            Some("progress") => {
                if let Some(received) = fields.next().and_then(|field| field.parse().ok()) {
                    let total = fields
                        .next()
                        .and_then(|field| field.parse().ok())
                        .filter(|&value| value != 0);
                    progress(DownloadProgress::Transfer { received, total });
                }
            }
            Some("verifying") => progress(DownloadProgress::Verifying),
            _ => {}
        }
    }
    let status = child.wait().map_err(|error| error.to_string());
    let error = errors.join().unwrap_or_default();
    if !status?.success() {
        let error = String::from_utf8_lossy(&error);
        return Err(if error.trim().is_empty() {
            "FFmpeg setup ended unexpectedly.".into()
        } else {
            error.trim().to_owned()
        });
    }
    Ok(folder.join("ffmpeg.exe"))
}

pub fn check() -> Result<(), String> {
    let executable = crate::settings::ffmpeg().map_err(|error| error.to_string())?;
    let output = Command::new(executable)
        .creation_flags(0x0800_0000)
        .args(["-hide_banner", "-encoders"])
        .output()
        .map_err(|error: io::Error| format!("Could not start FFmpeg. {error}"))?;
    if !output.status.success() {
        return Err("FFmpeg could not list its encoders.".into());
    }
    if !String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line.split_whitespace().nth(1) == Some("libx264"))
    {
        return Err("This FFmpeg build does not provide libx264.".into());
    }
    Ok(())
}
