// SPDX-License-Identifier: MIT
//
// Included by build.rs. The Windows installer ships the Visual C++ runtime
// DLLs the app needs next to its executable, so a PC without the Visual C++
// Redistributable can still start it. The C++ engine code links the runtime
// dynamically (its build script picks /MD, so a static runtime cannot be
// forced from here), and the app imports msvcp140.dll, which in turn needs
// vcruntime140.dll and vcruntime140_1.dll. Microsoft lists these as
// redistributable for app-local deployment.
//
// tauri.windows.conf.json lists the copies as bundle resources, placed in the
// install folder beside the executable, where Windows looks first.

/// The runtime DLLs the installer ships, as named in the redistributable folder.
const WINDOWS_RUNTIME_DLLS: [&str; 3] = ["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"];

/// Where tauri.windows.conf.json expects the copies, relative to src-tauri.
const WINDOWS_RUNTIME_DIR: &str = "windows-runtime";

/// On a Windows target, copy the runtime DLLs from the Visual Studio
/// redistributable folder into `windows-runtime/`. Fails the build when they
/// cannot be found, rather than producing an installer that crashes on a
/// clean PC. Does nothing for any other target.
fn copy_windows_runtime() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let source = windows_runtime_source().unwrap_or_else(|| {
        panic!(
            "the Visual C++ runtime DLLs were not found: install the Visual Studio \
             Build Tools with the C++ workload, or set MACALLA_VC_REDIST_DIR to a \
             folder holding {WINDOWS_RUNTIME_DLLS:?}"
        )
    });
    println!("cargo:rerun-if-env-changed=MACALLA_VC_REDIST_DIR");
    std::fs::create_dir_all(WINDOWS_RUNTIME_DIR).expect("create windows-runtime");
    for dll in WINDOWS_RUNTIME_DLLS {
        let from = source.join(dll);
        println!("cargo:rerun-if-changed={}", from.display());
        std::fs::copy(&from, std::path::Path::new(WINDOWS_RUNTIME_DIR).join(dll))
            .unwrap_or_else(|e| panic!("copying {}: {e}", from.display()));
    }
}

/// The folder holding the x64 runtime DLLs: MACALLA_VC_REDIST_DIR if set,
/// otherwise the newest Visual Studio install's
/// `VC\Redist\MSVC\<version>\x64\Microsoft.VC<toolset>.CRT`, found with
/// vswhere.
fn windows_runtime_source() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    let holds_all = |dir: &PathBuf| WINDOWS_RUNTIME_DLLS.iter().all(|d| dir.join(d).is_file());
    if let Some(dir) = std::env::var_os("MACALLA_VC_REDIST_DIR").map(PathBuf::from) {
        return holds_all(&dir).then_some(dir);
    }
    let program_files = std::env::var_os("ProgramFiles(x86)")?;
    let vswhere =
        PathBuf::from(program_files).join(r"Microsoft Visual Studio\Installer\vswhere.exe");
    let out = std::process::Command::new(vswhere)
        .args([
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
        ])
        .output()
        .ok()?;
    let install = PathBuf::from(String::from_utf8(out.stdout).ok()?.trim());
    let version_file = install.join(r"VC\Auxiliary\Build\Microsoft.VCRedistVersion.default.txt");
    let version = std::fs::read_to_string(version_file).ok()?;
    let x64 = install
        .join(r"VC\Redist\MSVC")
        .join(version.trim())
        .join("x64");
    std::fs::read_dir(&x64)
        .ok()?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|dir| {
            dir.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("Microsoft.VC") && n.ends_with(".CRT"))
        })
        .find(holds_all)
}
