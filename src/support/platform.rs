//! Platform abstraction: Windows is a first-class single-machine host
//! (Surface-class dev boxes: local device via hdc, local emulator, no
//! cross-machine anything). Everything OS-specific lives here.

use std::path::{Path, PathBuf};

/// Create a Windows directory junction (no admin rights needed, unlike
/// symlinks). Used to alias SDK version directories (`default` → `vX.Y.Z`).
///
/// A junction is an NTFS reparse point (`IO_REPARSE_TAG_MOUNT_POINT`) whose
/// substitute name is `\??\<absolute target>`. It is installed in-process with
/// `FSCTL_SET_REPARSE_POINT` on a handle to the link directory — no external
/// process, no shell and no temporary file.
#[cfg(windows)]
#[allow(dead_code)] // Windows-only link helper, kept for the remote deploy path
pub fn junction(link: &Path, target: &Path) -> Result<(), String> {
    let (substitute, print) = junction_names(target)?;
    if std::fs::symlink_metadata(link).is_ok() {
        return Err(format!(
            "junction {}: link path already exists",
            link.display()
        ));
    }
    // A reparse point is a property of a directory, so the link directory has
    // to exist first; callers have already cleared the path.
    std::fs::create_dir(link).map_err(|e| format!("junction {}: mkdir: {e}", link.display()))?;
    match set_mount_point(link, &substitute, &print) {
        Ok(()) => Ok(()),
        Err(e) => {
            // A half-built attempt must not leave an empty directory behind.
            let _ = std::fs::remove_dir(link);
            Err(e)
        }
    }
}

/// The two UTF-16 names a mount-point reparse point stores: the substitute
/// name (`\??\` + target), which is what the object manager follows, and the
/// print name a shell shows. Only an absolute *local* path qualifies: a
/// junction cannot point at a network share (Windows refuses one as well).
#[cfg(windows)]
fn junction_names(target: &Path) -> Result<(Vec<u16>, Vec<u16>), String> {
    use std::os::windows::ffi::OsStrExt;

    fn units(bytes: &[u8]) -> Vec<u16> {
        bytes.iter().map(|b| u16::from(*b)).collect()
    }

    let mut wide: Vec<u16> = target.as_os_str().encode_wide().collect();
    for unit in wide.iter_mut() {
        if *unit == u16::from(b"/"[0]) {
            *unit = u16::from(b"\\"[0]);
        }
    }
    // `\\?\C:\...` is a legal absolute spelling, but the reparse point stores
    // the plain form (`\??\C:\...`), so drop the verbatim prefix first.
    let verbatim = units(b"\\\\?\\");
    if wide.starts_with(&verbatim) {
        wide.drain(..verbatim.len());
    }
    let unc = units(b"\\\\");
    if wide.starts_with(&unc) {
        return Err(format!(
            "junction target must be a local absolute path (a junction cannot point at a \
             network share): {}",
            target.display()
        ));
    }
    // Absolute and drive-rooted: `C:\...` or `C:\`. Drive-relative `C:x`,
    // rooted-without-drive `\x` and device paths are not junction targets.
    let drive_rooted = wide.len() >= 3
        && char::from_u32(u32::from(wide[0])).is_some_and(|c| c.is_ascii_alphabetic())
        && wide[1] == u16::from(b":"[0])
        && wide[2] == u16::from(b"\\"[0]);
    if !drive_rooted {
        return Err(format!(
            "junction target must be an absolute path such as C:\\sdk\\v5: {}",
            target.display()
        ));
    }
    // `\??\` is the NT object-manager prefix for the target object namespace.
    let mut substitute = units(b"\\??\\");
    substitute.extend_from_slice(&wide);
    Ok((substitute, wide))
}

/// Install the mount-point reparse point on the (fresh, empty) link directory.
#[cfg(windows)]
#[allow(unsafe_code)] // CreateFileW / DeviceIoControl / CloseHandle
fn set_mount_point(link: &Path, substitute: &[u16], print: &[u16]) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, MAXIMUM_REPARSE_DATA_BUFFER_SIZE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    // REPARSE_DATA_BUFFER is an 8-byte header followed by the 8-byte
    // MOUNTMNT_REPARSE_BUFFER header (four u16 offsets/lengths) and one UTF-16
    // path buffer holding the substitute name, a NUL, the print name and a NUL.
    const REPARSE_HEADER: usize = 8;
    const MOUNT_POINT_HEADER: usize = 8;
    let substitute_bytes = substitute.len() * 2;
    let print_bytes = print.len() * 2;
    let data_bytes = MOUNT_POINT_HEADER + substitute_bytes + 2 + print_bytes + 2;
    let total_bytes = REPARSE_HEADER + data_bytes;
    if total_bytes > MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize {
        return Err(format!(
            "junction {}: target path too long for a reparse point ({total_bytes} > \
             {MAXIMUM_REPARSE_DATA_BUFFER_SIZE} bytes)",
            link.display()
        ));
    }
    // Every length fits a u16: the whole buffer is at most 16 KiB.
    let mut buffer = Vec::with_capacity(total_bytes);
    buffer.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buffer.extend_from_slice(&(data_bytes as u16).to_le_bytes());
    buffer.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    buffer.extend_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
    buffer.extend_from_slice(&(substitute_bytes as u16).to_le_bytes());
    buffer.extend_from_slice(&((substitute_bytes + 2) as u16).to_le_bytes()); // PrintNameOffset
    buffer.extend_from_slice(&(print_bytes as u16).to_le_bytes());
    for unit in substitute {
        buffer.extend_from_slice(&unit.to_le_bytes());
    }
    buffer.extend_from_slice(&0u16.to_le_bytes());
    for unit in print {
        buffer.extend_from_slice(&unit.to_le_bytes());
    }
    buffer.extend_from_slice(&0u16.to_le_bytes());
    debug_assert_eq!(buffer.len(), total_bytes);

    let mut path: Vec<u16> = link.as_os_str().encode_wide().collect();
    path.push(0);
    // SAFETY: `path` is a NUL-terminated UTF-16 string; a null security
    // descriptor and template handle are the documented CreateFileW defaults.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(format!(
            "junction {}: open link directory: {}",
            link.display(),
            win32_error()
        ));
    }
    let mut returned = 0u32;
    // SAFETY: `handle` is the live directory handle opened above, `buffer` is a
    // live `buffer.len()`-byte buffer, and `returned` is a live u32.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_REPARSE_POINT,
            buffer.as_ptr() as *const core::ffi::c_void,
            buffer.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    // Read GetLastError before CloseHandle can overwrite it.
    let failure = (ok == 0).then(win32_error);
    // SAFETY: `handle` came from CreateFileW above and is closed exactly once.
    let _ = unsafe { CloseHandle(handle) };
    match failure {
        Some(e) => Err(format!(
            "junction {}: set reparse point: {e}",
            link.display()
        )),
        None => Ok(()),
    }
}

/// The last Win32 error on the calling thread: its code plus the message std renders
/// from that code (no FormatMessage call of our own needed).
#[cfg(windows)]
#[allow(unsafe_code)]
fn win32_error() -> String {
    // SAFETY: GetLastError has no preconditions; it reads thread state and must
    // be called before the next Win32 call on this thread overwrites it.
    let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
    format!(
        "{} (error {})",
        std::io::Error::from_raw_os_error(code as i32),
        code
    )
}

/// Non-Windows fallback: a plain symlink serves the same aliasing purpose.
#[allow(dead_code)] // same call site as the Windows branch above
#[cfg(not(windows))]
pub fn junction(link: &Path, target: &Path) -> Result<(), String> {
    std::os::unix::fs::symlink(target, link)
        .map_err(|e| format!("create link {}: {}", link.display(), e))
}

/// True on Windows (MSVC or GNU target).
pub fn is_windows() -> bool {
    cfg!(windows)
}

/// True on macOS. Test-only after the emulator/LSP removal (no production caller).
/// Symmetric with [`is_windows`] so callers never spell out `cfg!` themselves.
#[cfg(test)]
pub fn is_macos() -> bool {
    cfg!(target_os = "macos")
}

/// Locate an executable on PATH without shelling out to `which`/`where`
/// (native Windows shells have neither as an external binary hvolt can exec).
pub fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for n in exe_names(name) {
            let p = dir.join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// The machine's host name, without an external process.
///
/// `hdc`'s handshake carries this in the public-key field, so it has to be non-empty:
/// returning `None` lets the caller fall back to `"localhost"`. Both branches use the
/// platform call directly — `libc` on unix, the `COMPUTERNAME` env var on Windows,
/// which is what `GetComputerName` returns anyway.
pub fn hostname() -> Option<String> {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // The second unsafe site in the crate: `gethostname` has no safe wrapper in std,
        // and the buffer we hand it is a local array of exactly the length we pass, which
        // is the contract it documents.
        #[allow(unsafe_code)]
        // SAFETY: `buf` is a valid, writable array of 256 bytes; `buf.len()` is that length.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
        if rc != 0 {
            return None;
        }
        let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
        let name = String::from_utf8_lossy(&buf[..end]).trim().to_string();
        if name.is_empty() {
            None
        } else {
            Some(name)
        }
    }
    #[cfg(windows)]
    {
        let name = std::env::var("COMPUTERNAME").ok()?.trim().to_string();
        if name.is_empty() {
            None
        } else {
            Some(name)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

/// User home: HOME (msys/ssh shells) > USERPROFILE (native) > cwd.
pub fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

/// Executable file names to try for a tool, platform-aware.
pub fn exe_names(base: &str) -> Vec<String> {
    if is_windows() {
        vec![format!("{}.exe", base), base.to_string()]
    } else {
        vec![base.to_string()]
    }
}

/// Find `<dir>/<name>(.exe)` under one or more candidate dirs.
#[cfg(test)]
pub fn find_in_dirs(name: &str, dirs: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    for dir in dirs {
        for n in exe_names(name) {
            let p = dir.join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Node/JDK bin subdir: POSIX trees use bin/, the Windows node zip puts
/// node.exe at the tree root. Returns the dir containing the binary.
#[allow(dead_code)] // kept for toolchain lookups that are not wired up yet
pub fn tool_bin_dir(root: &std::path::Path, binary: &str) -> PathBuf {
    for n in exe_names(binary) {
        let in_bin = root.join("bin").join(&n);
        if in_bin.is_file() {
            return root.join("bin");
        }
        let at_root = root.join(&n);
        if at_root.is_file() {
            return root.to_path_buf();
        }
    }
    root.join("bin") // conventional default when nothing exists yet
}

/// Direct-JS launcher for ohpm (pm-cli.js beside the wrapper) — works on
/// any platform with node, independent of shell dialect.
#[allow(dead_code)] // fallback launcher for ohpm; the direct binary path works
pub fn ohpm_via_node(bin_dir: &std::path::Path) -> Option<PathBuf> {
    let js = bin_dir.join("pm-cli.js");
    js.is_file().then_some(js)
}

/// Extract a zip archive (pure Rust — Windows has no unzip). Rejects
/// path traversal entries. Returns count of files written.
pub fn extract_zip(archive: &std::path::Path, dest: &std::path::Path) -> Result<usize, String> {
    use std::io;
    let zf = std::fs::File::open(archive).map_err(|e| format!("open zip: {}", e))?;
    let mut ar = zip::ZipArchive::new(zf).map_err(|e| format!("read zip: {}", e))?;
    let mut n = 0usize;
    for i in 0..ar.len() {
        let mut f = ar.by_index(i).map_err(|e| format!("entry {}: {}", i, e))?;
        let name = match f.enclosed_name() {
            Some(p) => p.to_path_buf(),
            None => return Err(format!("unsafe zip entry path: {:?}", f.name())),
        };
        let out = win_long(&dest.join(name));
        if f.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| format!("mkdir: {}", e))?;
        } else {
            if let Some(par) = out.parent() {
                std::fs::create_dir_all(par).map_err(|e| format!("mkdir: {}", e))?;
            }
            let mut w = io::BufWriter::with_capacity(
                1 << 20,
                std::fs::File::create(&out).map_err(|e| format!("create: {}", e))?,
            );
            io::copy(&mut f, &mut w).map_err(|e| format!("write: {}", e))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Some(mode) = f.unix_mode() {
                    let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode));
                }
            }
            n += 1;
        }
    }
    Ok(n)
}

/// Windows MAX_PATH(260) bites SDK trees hard (ets/api deep nests).
/// The \?\ verbatim prefix lifts the limit for the whole WinAPI surface;
/// std::fs honors it when the path is absolute & normalized. No-op off Windows.
pub fn win_long(p: &std::path::Path) -> PathBuf {
    if !is_windows() {
        return p.to_path_buf();
    }
    let unified = p.to_string_lossy().replace('/', "\\");
    if unified.starts_with("\\\\?\\") {
        return PathBuf::from(unified);
    }
    if !p.is_absolute() {
        return PathBuf::from(unified); // relative paths cannot be verbatim
    }
    PathBuf::from(format!("\\\\?\\{}", unified))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_names_per_platform() {
        let n = exe_names("hvbin");
        if is_windows() {
            assert_eq!(n, vec!["hvbin.exe", "hvbin"]);
        } else {
            assert_eq!(n, vec!["hvbin"]);
        }
    }

    #[test]
    fn find_in_dirs_resolves_real_file() {
        // uses this source file itself as a known-existing "binary"
        let here = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
        let got = find_in_dirs("main", [here.clone()]);
        let want: Option<PathBuf> = exe_names("main")
            .into_iter()
            .map(|n| here.join(n))
            .find(|p| p.is_file());
        assert_eq!(got, want);
        assert!(find_in_dirs("definitely-not-here", [here]).is_none());
    }

    #[test]
    fn tool_bin_dir_handles_both_layouts() {
        let tmp = std::env::temp_dir().join(format!("hvolt-plat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        // posix layout: tmp/bin/node
        std::fs::create_dir_all(tmp.join("bin")).unwrap();
        std::fs::write(tmp.join("bin").join("node"), "").unwrap();
        assert_eq!(tool_bin_dir(&tmp, "node"), tmp.join("bin"));
        // windows layout: tmp/node.exe (only when no bin/node exists)
        let tmp2 = tmp.join("w");
        std::fs::create_dir_all(&tmp2).unwrap();
        std::fs::write(tmp2.join("node.exe"), "").unwrap();
        let expect_root = if is_windows() {
            tmp2.clone()
        } else {
            tmp2.join("bin")
        };
        assert_eq!(tool_bin_dir(&tmp2, "node"), expect_root);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn extract_zip_roundtrip_with_mode_and_traversal_guard() {
        use std::io::Write;
        // build a small zip with the same crate, then extract it
        let tmp = std::env::temp_dir().join(format!("hvolt-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let zpath = tmp.join("t.zip");
        {
            let fo = std::fs::File::create(&zpath).unwrap();
            let mut wo = zip::ZipWriter::new(fo);
            let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)
                .unix_permissions(0o755);
            wo.start_file("pkg/bin/tool", opts).unwrap();
            wo.write_all(b"#!/bin/sh\necho hi").unwrap();
            wo.finish().unwrap();
        }
        let outdir = tmp.join("out");
        std::fs::create_dir_all(&outdir).unwrap();
        let n = extract_zip(&zpath, &outdir).unwrap();
        assert_eq!(n, 1);
        assert!(outdir.join("pkg/bin/tool").is_file());
        // unix exec bit preserved where applicable
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(outdir.join("pkg/bin/tool"))
                .unwrap()
                .permissions()
                .mode();
            assert!(m & 0o111 != 0, "exec bit lost: {:o}", m);
        }
        // traversal entry rejected
        {
            let fo = std::fs::File::create(tmp.join("evil.zip")).unwrap();
            let mut wo = zip::ZipWriter::new(fo);
            let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            wo.start_file("../escape.txt", opts).unwrap();
            wo.write_all(b"x").unwrap();
            wo.finish().unwrap();
        }
        assert!(extract_zip(&tmp.join("evil.zip"), &outdir).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn on_path_finds_known_binary() {
        // the rust toolchain running these tests must be findable on PATH
        let r = on_path("rustc");
        assert!(r.is_some(), "rustc on PATH should be found");
        assert!(on_path("definitely-not-a-binary-xyz").is_none());
    }

    #[test]
    fn win_long_prefix_shape() {
        if is_windows() {
            let p = std::path::Path::new("C:\\Users\\x\\a/b");
            let w = win_long(p);
            assert!(
                w.to_string_lossy().starts_with("\\\\\\?\\"),
                "{}",
                w.display()
            );
            assert!(!w.to_string_lossy().contains('/'));
            // idempotent
            assert_eq!(win_long(&w), w);
        } else {
            let p = std::path::Path::new("/home/x/a/b");
            assert_eq!(win_long(p), p.to_path_buf());
        }
    }

    #[test]
    fn home_dir_nonempty() {
        assert!(!home_dir().to_string_lossy().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn junction_resolves_to_target() {
        let root = std::env::temp_dir().join(format!("hvolt-junction-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let target = root.join("target");
        let link = root.join("link");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("marker.txt"), "ok").unwrap();
        junction(&link, &target).unwrap();
        // Contents resolve through the reparse point; removing the link removes
        // only the junction, never the target.
        assert!(link.is_dir());
        assert!(link.join("marker.txt").is_file());
        std::fs::remove_dir(&link).unwrap();
        assert!(target.join("marker.txt").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn junction_rejects_relative_and_share_targets() {
        let link = std::env::temp_dir().join(format!("hvolt-junction-bad-{}", std::process::id()));
        assert!(junction(&link, Path::new("relative\\dir")).is_err());
        assert!(junction(&link, Path::new("\\\\server\\share\\dir")).is_err());
        assert!(!link.exists(), "a rejected target must not create the link");
    }
}

#[cfg(test)]
mod os_predicates {
    use super::{is_macos, is_windows};

    /// The helpers must agree with the compile target — on Linux both are false, so this
    /// stays valid on every CI host.
    #[test]
    fn predicates_match_the_compile_target() {
        assert_eq!(is_windows(), cfg!(windows));
        assert_eq!(is_macos(), cfg!(target_os = "macos"));
        assert!(!(is_windows() && is_macos()));
    }
}

/// CLI convention shared by the binary and the embedded library: a broken
/// stdout pipe (head/less closing early) exits silently with the default
/// SIGPIPE action instead of a Rust panic.
#[cfg(unix)]
pub fn reset_sigpipe() {
    // The only `unsafe` in the crate: restoring the default SIGPIPE action so
    // `hvolt ... | head` exits quietly instead of panicking on EPIPE.
    #[allow(unsafe_code)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

/// Windows has no SIGPIPE: ERROR_PIPE_BUSY(232) surfaces as a println! panic.
/// Same CLI convention: a closed pipe means "consumer done", exit silently.
#[cfg(windows)]
pub fn install_pipe_quiet_exit() {
    std::panic::set_hook(Box::new(|info| {
        let msg = info.to_string();
        if msg.contains("failed printing to stdout") {
            crate::support::cli_exit(0);
        }
        eprintln!("{}", msg);
        crate::support::cli_exit(101);
    }));
}
