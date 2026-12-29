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

/// Where tauri.windows.conf.json expects transcribe.cpp's DLLs, relative to
/// src-tauri; the installer puts its contents beside the executable.
const TRANSCRIBE_RUNTIME_DIR: &str = "windows-runtime/transcribe";

/// On Windows x64, copy transcribe.cpp's runtime DLLs into
/// `windows-runtime/transcribe/`: the library itself, ggml's core, one CPU
/// module per instruction-set level, of which the app loads the best one the
/// PC runs, and the Vulkan module for a graphics card (see macalla-engines'
/// Cargo.toml). transcribe-cpp reports their folders as build metadata, which
/// reaches this crate because it depends on transcribe-cpp directly. The
/// folder is emptied first, so a module dropped upstream never lingers in an
/// installer. Fails the build when the CPU modules or the Vulkan module are
/// missing, rather than producing an installer whose engines cannot start or
/// never use the graphics card. Does nothing for any other target.
fn stage_transcribe_runtime() {
    use std::path::{Path, PathBuf};
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("x86_64")
    {
        return;
    }
    println!("cargo:rerun-if-env-changed=DEP_TRANSCRIBE_CPP_RUNTIME_DIR");
    println!("cargo:rerun-if-env-changed=DEP_TRANSCRIBE_CPP_MODULE_DIR");
    let mut sources: Vec<PathBuf> = ["DEP_TRANSCRIBE_CPP_RUNTIME_DIR", "DEP_TRANSCRIBE_CPP_MODULE_DIR"]
        .iter()
        .filter_map(|key| std::env::var_os(key).map(PathBuf::from))
        .collect();
    sources.dedup();
    if sources.is_empty() {
        panic!(
            "transcribe-cpp reported no runtime folder: it must be built with the \
             `dynamic-backends` feature on Windows x64"
        );
    }
    let dest = Path::new(TRANSCRIBE_RUNTIME_DIR);
    let _ = std::fs::remove_dir_all(dest);
    std::fs::create_dir_all(dest).expect("create windows-runtime/transcribe");
    let mut copied = Vec::new();
    for dir in &sources {
        let entries = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()));
        for path in entries.filter_map(|e| e.ok().map(|e| e.path())) {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.to_ascii_lowercase().ends_with(".dll") || copied.iter().any(|c| c == name) {
                continue;
            }
            std::fs::copy(&path, dest.join(name))
                .unwrap_or_else(|e| panic!("copying {}: {e}", path.display()));
            copied.push(name.to_string());
        }
    }
    let cpu_modules = copied.iter().filter(|n| n.to_ascii_lowercase().starts_with("ggml-cpu")).count();
    if cpu_modules == 0 {
        panic!("no ggml-cpu module among transcribe.cpp's DLLs in {sources:?}: {copied:?}");
    }
    // The graphics-card module is optional at run time (a PC without a Vulkan
    // driver skips it) but not in the installer: an installer without it would
    // quietly leave every PC on the CPU.
    if !copied.iter().any(|n| n.eq_ignore_ascii_case("ggml-vulkan.dll")) {
        panic!("no ggml-vulkan.dll among transcribe.cpp's DLLs in {sources:?}: {copied:?}");
    }
    println!(
        "cargo:warning=staged {} transcribe.cpp DLL(s), {cpu_modules} CPU module(s)",
        copied.len()
    );
}
