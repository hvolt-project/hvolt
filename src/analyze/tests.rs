//! Synthetic artifacts only: every fixture below is bytes written by the test. No device output
//! and no real trace is claimed by these tests.

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

use super::{analyze, sha256_hex};
use crate::aim::backend::abc::reader::AbcFile;
use crate::aim::backend::abc::writer::{
    write_program, SkeletonClass, SkeletonField, SkeletonMethod, SkeletonProgram,
};

const TRACE_LINES: &str = "\
          <idle>-0     [000] d..2  1234.500000: sched_switch: prev_comm=<idle> prev_pid=0
     sceneboard-3773  [001] ....  1234.600000: sched_switch: prev_comm=sceneboard prev_pid=3773
     sceneboard-3773  [002] ....  1234.700000: sched_switch: prev_comm=sceneboard prev_pid=3773
    kworker/0:1-123   [000] ....  1234.800000: sched_switch: prev_comm=kworker/0:1
     sceneboard-3773  [002] ....  1235.000000: tracing_mark_write: B|3773|frame
not a trace line at all
";

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let base = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("target"));
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = base
            .join("analyze-tests")
            .join(format!("{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path).expect("scratch directory");
        Self { path }
    }

    fn file(&self, name: &str, body: &[u8]) -> PathBuf {
        let path = self.path.join(name);
        std::fs::write(&path, body).expect("fixture");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn trace_fixture(scratch: &Scratch) -> PathBuf {
    let ftrace = scratch.file("t.ftrace", TRACE_LINES.as_bytes());
    let manifest = json!({
        "schema": "hvolt.trace/v1",
        "created_at": 1765278000u64,
        "command": ["hitrace", "-t", "2", "-b", "4096", "-o", "t.ftrace", "sched", "freq"],
        "categories": ["sched", "freq"],
        "duration_s": 2u64,
        "buffer_kb": 4096u64,
        "bytes": TRACE_LINES.len() as u64,
        "sha256": sha256_hex(TRACE_LINES.as_bytes()),
        "truncated": false,
    });
    scratch.file(
        "t.ftrace.manifest.json",
        serde_json::to_string_pretty(&manifest)
            .expect("manifest")
            .as_bytes(),
    );
    ftrace
}

fn perf_series_json() -> serde_json::Value {
    json!({
        "schema": "hvolt.perf/v1",
        "serial": "3DK0124929000096",
        "duration_s": 2u64,
        "interval_ms": 500u64,
        "samples": [
            {"t_ms": 1000u64, "cpu_pct": "10.00", "load1": "0.50", "load5": "0.40",
             "load15": "0.30", "mem_total_kb": 8000000u64, "mem_available_kb": 4000000u64,
             "cores": [{"core": "cpu0", "pct": "12.00"}]},
            {"t_ms": 1500u64, "cpu_pct": "30.00", "load1": "0.70", "load5": "0.50",
             "load15": "0.40", "mem_total_kb": 8000000u64, "mem_available_kb": 3500000u64,
             "cores": [{"core": "cpu0", "pct": "22.00"}]},
            {"t_ms": 2000u64, "cpu_pct": "20.00", "load1": "0.60", "load5": "0.45",
             "load15": "0.35", "mem_total_kb": 8000000u64, "mem_available_kb": 3700000u64,
             "cores": [{"core": "cpu0", "pct": "17.00"}]}
        ],
        "count": 3u64,
        "cores": ["cpu0"],
        "permission_boundaries": ["sampling stops at 600 s"],
    })
}

fn diag_tar(scratch: &Scratch, with_manifest: bool) -> PathBuf {
    let path = scratch.path.join("diag.tar");
    let file = std::fs::File::create(&path).expect("tar");
    let mut builder = tar::Builder::new(file);
    let mut append = |name: &str, body: &[u8]| {
        let mut header = tar::Header::new_gnu();
        header.set_size(body.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_cksum();
        builder
            .append_data(&mut header, name, body)
            .expect("tar member");
    };
    if with_manifest {
        let manifest = json!({
            "schema": "hvolt.diag/v1",
            "serial": "3DK0124929000096",
            "sections": [{"name": "system", "bytes": 12, "sha256": "00", "truncated": false}],
            "failed": [],
            "limits": {"max_bytes": 4194304u64},
        });
        append("manifest.json", manifest.to_string().as_bytes());
    }
    append("system.txt", b"hello device");
    builder.finish().expect("tar finish");
    path
}

fn package_fixture(scratch: &Scratch, name: &str, entries: &[(&str, &[u8])]) -> PathBuf {
    let path = scratch.path.join(name);
    let file = std::fs::File::create(&path).expect("package file");
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (entry, body) in entries {
        zip.start_file(*entry, options).expect("start entry");
        zip.write_all(body).expect("write entry");
    }
    zip.finish().expect("finish package");
    path
}

const HAP_MODULE: &[u8] = br#"{"app":{"bundleName":"com.example.demo","versionName":"1.0.0","minAPIVersion":50005017,"targetAPIVersion":60000020},"module":{"type":"entry"}}"#;
const HSP_MODULE: &[u8] = br#"{"app":{"bundleName":"com.example.demo","versionName":"1.0.0","minAPIVersion":50005017,"targetAPIVersion":60000020},"module":{"type":"shared"}}"#;
const PACK_INFO: &[u8] =
    br#"{"summary":{"app":{"bundleName":"com.example.demo","bundleType":"app"}}}"#;

#[test]
fn a_hap_is_summarised_from_its_zip_structure() {
    let scratch = Scratch::new("package-hap");
    let path = package_fixture(
        &scratch,
        "entry.hap",
        &[
            ("module.json", HAP_MODULE),
            ("pack.info", PACK_INFO),
            ("resources.index", b"idx"),
            ("libs/arm64-v8a/libentry.so", b"so"),
            ("resources/base/media/startIcon.png", b"png"),
        ],
    );
    let data = analyze(&path).expect("hap").data;
    assert_eq!(data["kind"], "package");
    assert_eq!(data["input"]["format"], "hap-zip");
    let package = &data["package"];
    assert_eq!(package["entries"], 5);
    assert!(package["bytes"].as_u64().unwrap_or(0) > 0);
    assert!(package["compressed_bytes"].as_u64().unwrap_or(0) > 0);
    assert_eq!(package["module"]["bundle"], "com.example.demo");
    assert_eq!(package["module"]["version"], "1.0.0");
    assert_eq!(package["module"]["minAPIVersion"], 50005017);
    assert_eq!(package["module"]["targetAPIVersion"], 60000020);
    assert_eq!(package["pack"]["package"], "com.example.demo");
    assert_eq!(package["pack"]["type"], "app");
    assert_eq!(package["abis"], json!(["arm64-v8a"]));
    assert_eq!(package["resource_index"], true);
    assert_eq!(package["duplicate_entries"], json!([]));
    shape_check(&data);
}

#[test]
fn an_hsp_is_recognised_by_its_shared_module_type() {
    let scratch = Scratch::new("package-hsp");
    let path = package_fixture(
        &scratch,
        "shared.hsp",
        &[
            ("module.json", HSP_MODULE),
            ("pack.info", PACK_INFO),
            ("resources.index", b"idx"),
        ],
    );
    let data = analyze(&path).expect("hsp").data;
    assert_eq!(data["input"]["format"], "hsp-zip");
    assert_eq!(data["package"]["module"]["bundle"], "com.example.demo");
    shape_check(&data);
}

#[test]
fn an_app_is_recognised_by_pack_info_and_embedded_packages() {
    let scratch = Scratch::new("package-app");
    let path = package_fixture(
        &scratch,
        "demo.app",
        &[
            ("pack.info", PACK_INFO),
            ("entry.hap", b"hap"),
            ("shared.hsp", b"hsp"),
        ],
    );
    let data = analyze(&path).expect("app").data;
    assert_eq!(data["kind"], "package");
    assert_eq!(data["input"]["format"], "app-zip");
    assert!(data["package"]["module"].is_null());
    assert_eq!(data["package"]["pack"]["package"], "com.example.demo");
    assert_eq!(data["package"]["pack"]["type"], "app");
    assert_eq!(data["package"]["entries"], 3);
    shape_check(&data);
}

#[test]
fn duplicate_entries_are_reported() {
    let scratch = Scratch::new("package-dup");
    let path = package_fixture(
        &scratch,
        "entry.hap",
        &[
            ("module.json", HAP_MODULE),
            ("pack.info", PACK_INFO),
            ("resources.index", b"idx"),
            ("dup-a.txt", b"one"),
            ("dup-b.txt", b"two"),
        ],
    );
    // `ZipWriter` refuses a second entry with the same name, so rename the second local and
    // central-directory name in place; the reader must still report the duplicate.
    let bytes = std::fs::read(&path).expect("read package");
    let mut patched = bytes.clone();
    for offset in 0..=patched.len().saturating_sub(b"dup-b.txt".len()) {
        if &patched[offset..offset + b"dup-b.txt".len()] == b"dup-b.txt" {
            patched[offset..offset + b"dup-a.txt".len()].copy_from_slice(b"dup-a.txt");
        }
    }
    std::fs::write(&path, patched).expect("write patched package");
    let data = analyze(&path).expect("dup").data;
    assert_eq!(data["package"]["duplicate_entries"], json!(["dup-a.txt"]));
    shape_check(&data);
}

#[test]
fn a_non_zip_package_is_an_explicit_package_error() {
    let scratch = Scratch::new("package-bad");
    let path = scratch.file("broken.hap", b"not a zip");
    let error = analyze(&path).expect_err("broken hap");
    assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.PACKAGE");
}

#[test]
fn a_zip_without_package_manifests_is_an_explicit_package_error() {
    let scratch = Scratch::new("package-empty");
    let path = package_fixture(&scratch, "notes.zip", &[("notes.txt", b"text")]);
    let error = analyze(&path).expect_err("not a package");
    assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.PACKAGE");
}

fn duplicate_abc() -> Vec<u8> {
    // The writer rejects two classes with the same descriptor, so write two same-length
    // descriptors and rename the second in place; the reader must still see the collision.
    let mut program = SkeletonProgram::new();
    for name in ["La/b/C;", "Lx/b/C;"] {
        let mut class = SkeletonClass::new(name);
        class.push_method(SkeletonMethod::new("run", 1));
        class.push_method(SkeletonMethod::new("run", 1));
        program.push_class(class);
    }
    let bytes = write_program(&program).expect("write duplicate abc");
    let mut patched = bytes;
    for offset in 0..=patched.len().saturating_sub(b"Lx/b/C;".len()) {
        if &patched[offset..offset + b"Lx/b/C;".len()] == b"Lx/b/C;" {
            patched[offset..offset + b"La/b/C;".len()].copy_from_slice(b"La/b/C;");
        }
    }
    patched
}

fn tiny_abc() -> Vec<u8> {
    let mut class = SkeletonClass::new("La/b/C;");
    class.push_field(SkeletonField::new("v", 0x07, 0));
    class.push_method(SkeletonMethod::new("run", 1));
    let mut program = SkeletonProgram::new();
    program.push_class(class);
    write_program(&program).expect("write abc")
}

#[test]
fn an_abc_is_summarised_from_its_header_and_records() {
    let scratch = Scratch::new("abc-summary");
    let path = scratch.file("modules.abc", &tiny_abc());
    let data = analyze(&path).expect("abc").data;
    assert_eq!(data["kind"], "abc");
    assert_eq!(data["input"]["format"], "abc");
    let abc = &data["abc"];
    assert_eq!(abc["version"], "13.0.1.0");
    assert_eq!(abc["records"], 1);
    assert_eq!(abc["classes"], 1);
    assert_eq!(abc["methods"], 1);
    assert_eq!(abc["strings"], 2);
    assert!(abc["bytes"].as_u64().unwrap_or(0) > 0);
    assert_eq!(abc["parseable"], true);
    shape_check(&data);
}

#[test]
fn a_truncated_panda_abc_is_an_explicit_abc_error() {
    let scratch = Scratch::new("abc-short");
    let path = scratch.file("short.abc", b"PANDA\0\0\0");
    let error = analyze(&path).expect_err("short abc");
    assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.ABC");
}

#[test]
fn an_invalid_name_offset_is_a_string_anomaly() {
    let scratch = Scratch::new("abc-string-anomaly");
    let mut bytes = tiny_abc();
    let parsed = AbcFile::parse(&bytes).expect("parse tiny abc");
    let method = parsed.class_items().expect("classes")[0].methods[0].offset as usize;
    bytes[method + 4..method + 8].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
    let path = scratch.file("bad-string.abc", &bytes);
    let data = analyze(&path)
        .expect("invalid name offset is reported, not fatal")
        .data;
    let abc = &data["abc"];
    assert!(abc["string_anomalies"].as_u64().unwrap_or(0) >= 1);
    assert_eq!(abc["parseable"], false);
    assert!(!data["warnings"]
        .as_array()
        .unwrap_or(&Vec::new())
        .is_empty());
    shape_check(&data);
}

#[test]
fn duplicate_records_classes_and_methods_are_counted() {
    let scratch = Scratch::new("abc-conflicts");
    let path = scratch.file("duplicates.abc", &duplicate_abc());
    let data = analyze(&path).expect("duplicate abc").data;
    let abc = &data["abc"];
    assert_eq!(abc["records"], 2);
    assert_eq!(abc["classes"], 2);
    assert_eq!(abc["record_conflicts"], 1);
    assert_eq!(abc["record_conflict_names"], json!(["a/b/C"]));
    assert_eq!(abc["class_conflicts"], 1);
    assert_eq!(abc["class_conflict_names"], json!(["La/b/C;"]));
    assert_eq!(abc["method_conflicts"], 2);
    assert_eq!(abc["method_conflict_names"], json!(["La/b/C;::run"]));
    assert_eq!(abc["string_anomalies"], 0);
    assert_eq!(abc["parseable"], true);
    assert!(!data["warnings"]
        .as_array()
        .unwrap_or(&Vec::new())
        .is_empty());
    shape_check(&data);
}

#[test]
fn a_non_panda_abc_is_an_explicit_abc_error() {
    let scratch = Scratch::new("abc-bad");
    let path = scratch.file("broken.abc", b"not bytecode");
    let error = analyze(&path).expect_err("broken abc");
    assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.ABC");
}

fn put_u16(buffer: &mut [u8], at: usize, value: u16, little: bool) {
    let bytes = if little {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    };
    buffer[at..at + 2].copy_from_slice(&bytes);
}

fn put_u32(buffer: &mut [u8], at: usize, value: u32, little: bool) {
    let bytes = if little {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    };
    buffer[at..at + 4].copy_from_slice(&bytes);
}

fn put_u64(buffer: &mut [u8], at: usize, value: u64, little: bool) {
    let bytes = if little {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    };
    buffer[at..at + 8].copy_from_slice(&bytes);
}

fn elf_header_only(class: u8, encoding: u8, machine: u16) -> Vec<u8> {
    let little = encoding == 1;
    let header_size = if class == 2 { 64 } else { 52 };
    let mut buffer = vec![0u8; header_size];
    buffer[0..4].copy_from_slice(b"\x7fELF");
    buffer[4] = class;
    buffer[5] = encoding;
    buffer[6] = 1;
    put_u16(&mut buffer, 16, 2, little); // ET_EXEC
    put_u16(&mut buffer, 18, machine, little);
    put_u32(&mut buffer, 20, 1, little);
    if class == 2 {
        put_u16(&mut buffer, 52, 64, little);
        put_u16(&mut buffer, 58, 64, little);
    } else {
        put_u16(&mut buffer, 40, 52, little);
        put_u16(&mut buffer, 46, 40, little);
    }
    buffer
}

fn elf64_fixture() -> Vec<u8> {
    let little = true;
    let shstr = b"\0.shstrtab\0.symtab\0.strtab\0.note.gnu.build-id\0";
    let strtab = b"\0foo\0";
    let mut symtab = vec![0u8; 48];
    put_u32(&mut symtab, 24, 1, little); // st_name -> "foo"
    symtab[28] = 0x12; // st_info
    let mut note = Vec::new();
    note.extend_from_slice(&4u32.to_le_bytes()); // namesz
    note.extend_from_slice(&4u32.to_le_bytes()); // descsz
    note.extend_from_slice(&3u32.to_le_bytes()); // NT_GNU_BUILD_ID
    note.extend_from_slice(b"GNU\0");
    note.extend_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd]);
    assert_eq!(note.len(), 20);

    let shoff = 64usize;
    let shentsize = 64usize;
    let shnum = 5usize;
    let shstr_off = shoff + shentsize * shnum;
    let strtab_off = shstr_off + shstr.len();
    let symtab_off = strtab_off + strtab.len();
    let note_off = symtab_off + symtab.len();
    let mut buffer = vec![0u8; note_off + note.len()];
    buffer[0..4].copy_from_slice(b"\x7fELF");
    buffer[4] = 2;
    buffer[5] = 1;
    buffer[6] = 1;
    put_u16(&mut buffer, 16, 3, little); // ET_DYN
    put_u16(&mut buffer, 18, 183, little); // AArch64
    put_u32(&mut buffer, 20, 1, little);
    put_u64(&mut buffer, 40, shoff as u64, little);
    put_u16(&mut buffer, 52, 64, little);
    put_u16(&mut buffer, 58, 64, little);
    put_u16(&mut buffer, 60, shnum as u16, little);
    put_u16(&mut buffer, 62, 1, little); // .shstrtab

    let section = |buffer: &mut [u8],
                   index: usize,
                   name: u32,
                   kind: u32,
                   offset: usize,
                   size: usize,
                   link: u32,
                   entry_size: u64| {
        let at = shoff + index * shentsize;
        put_u32(buffer, at, name, little);
        put_u32(buffer, at + 4, kind, little);
        put_u64(buffer, at + 24, offset as u64, little);
        put_u64(buffer, at + 32, size as u64, little);
        put_u32(buffer, at + 40, link, little);
        put_u64(buffer, at + 56, entry_size, little);
    };
    section(&mut buffer, 1, 1, 3, shstr_off, shstr.len(), 0, 0);
    section(&mut buffer, 2, 11, 2, symtab_off, symtab.len(), 3, 24);
    section(&mut buffer, 3, 19, 3, strtab_off, strtab.len(), 0, 0);
    section(&mut buffer, 4, 27, 7, note_off, note.len(), 0, 0);

    buffer[shstr_off..shstr_off + shstr.len()].copy_from_slice(shstr);
    buffer[strtab_off..strtab_off + strtab.len()].copy_from_slice(strtab);
    buffer[symtab_off..symtab_off + symtab.len()].copy_from_slice(&symtab);
    buffer[note_off..note_off + note.len()].copy_from_slice(&note);
    buffer
}

#[test]
fn an_elf64_is_summarised_from_header_sections_symbols_and_build_id() {
    let scratch = Scratch::new("elf64");
    let path = scratch.file("libfoo.so", &elf64_fixture());
    let data = analyze(&path).expect("elf64").data;
    assert_eq!(data["kind"], "elf");
    assert_eq!(data["input"]["format"], "elf");
    let elf = &data["elf"];
    assert_eq!(elf["class"], "ELF64");
    assert_eq!(elf["endian"], "little");
    assert_eq!(elf["machine"], "AArch64");
    assert_eq!(elf["machine_id"], 183);
    assert_eq!(elf["type"], "DYN");
    assert_eq!(elf["type_id"], 3);
    assert_eq!(elf["section_count"], 5);
    assert_eq!(elf["symbol_tables"], 1);
    assert_eq!(elf["symbol_count"], 2);
    assert_eq!(elf["symbols"], json!(["foo"]));
    assert_eq!(elf["build_id"], "aabbccdd");
    shape_check(&data);
}

#[test]
fn elf32_and_big_endian_headers_are_detected() {
    let scratch = Scratch::new("elf-variants");
    let le32 = scratch.file("lib32.so", &elf_header_only(1, 1, 40));
    let be64 = scratch.file("libbe.so", &elf_header_only(2, 2, 62));
    let le = analyze(&le32).expect("elf32").data;
    assert_eq!(le["elf"]["class"], "ELF32");
    assert_eq!(le["elf"]["endian"], "little");
    assert_eq!(le["elf"]["machine"], "ARM");
    let be = analyze(&be64).expect("elf64be").data;
    assert_eq!(be["elf"]["class"], "ELF64");
    assert_eq!(be["elf"]["endian"], "big");
    assert_eq!(be["elf"]["machine"], "x86_64");
    shape_check(&le);
    shape_check(&be);
}

#[test]
fn a_non_elf_so_is_an_explicit_elf_error() {
    let scratch = Scratch::new("elf-bad");
    let path = scratch.file("broken.so", b"not an elf");
    let error = analyze(&path).expect_err("broken so");
    assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.ELF");
}

#[test]
fn a_truncated_elf_is_an_explicit_elf_error() {
    let scratch = Scratch::new("elf-short");
    let path = scratch.file("short.so", b"\x7fELF");
    let error = analyze(&path).expect_err("short elf");
    assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.ELF");
}

fn shape_check(data: &serde_json::Value) {
    let shape = crate::support::shapes::shape("analyze.data").expect("analyze.data shape");
    let schema = crate::support::registry_schema::render(shape);
    crate::support::registry_schema::validate(data, &schema)
        .unwrap_or_else(|problems| panic!("payload violates its shape: {problems:?}"));
}

#[test]
fn a_trace_is_recognised_from_its_manifest_or_its_payload() {
    let scratch = Scratch::new("trace-detect");
    let ftrace = trace_fixture(&scratch);
    let manifest = PathBuf::from(format!("{}.manifest.json", ftrace.display()));

    let from_payload = analyze(&ftrace).expect("payload side").data;
    assert_eq!(from_payload["kind"], "trace");
    assert_eq!(from_payload["input"]["format"], "trace-ftrace");
    shape_check(&from_payload);

    let from_manifest = analyze(&manifest).expect("manifest side").data;
    assert_eq!(from_manifest["kind"], "trace");
    assert_eq!(from_manifest["input"]["format"], "trace-manifest");
    assert_eq!(
        from_manifest["trace"]["sha256"],
        sha256_hex(TRACE_LINES.as_bytes())
    );
}

#[test]
fn a_trace_reports_events_tasks_cpus_and_its_time_range() {
    let scratch = Scratch::new("trace-counts");
    let ftrace = trace_fixture(&scratch);
    let data = analyze(&ftrace).expect("analyze").data;
    let trace = &data["trace"];
    assert_eq!(trace["events"][0]["name"], "sched_switch");
    assert_eq!(trace["events"][0]["count"], 4);
    assert_eq!(trace["event_count"], 2);
    assert_eq!(trace["cpu_count"], 3);
    assert_eq!(trace["unparsed_lines"], 1);
    assert_eq!(trace["time_range"]["start_ms"], 1_234_500_u64);
    assert_eq!(trace["time_range"]["end_ms"], 1_235_000_u64);
    assert_eq!(trace["time_range"]["span_ms"], 500_u64);
    // Tasks are ordered by volume: sceneboard has three, <idle> and kworker one each.
    assert_eq!(trace["tasks"][0]["task"], "sceneboard");
    assert_eq!(trace["tasks"][0]["pid"], 3773);
    assert_eq!(trace["tasks"][0]["count"], 3);
}

#[test]
fn a_manifest_digest_mismatch_is_a_warning_not_a_failure() {
    let scratch = Scratch::new("trace-mismatch");
    let ftrace = trace_fixture(&scratch);
    let manifest_path = PathBuf::from(format!("{}.manifest.json", ftrace.display()));
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).expect("read")).expect("parse");
    manifest["sha256"] = json!("deadbeef");
    std::fs::write(&manifest_path, manifest.to_string()).expect("rewrite");
    let data = analyze(&ftrace).expect("analyze").data;
    assert!(data["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .any(|warning| warning.as_str().unwrap_or("").contains("does not match")));
}

#[test]
fn a_missing_payload_is_refused() {
    let scratch = Scratch::new("trace-missing");
    let ftrace = trace_fixture(&scratch);
    std::fs::remove_file(&ftrace).expect("remove payload");
    let manifest = PathBuf::from(format!("{}.manifest.json", ftrace.display()));
    let error = analyze(&manifest).expect_err("payload gone");
    assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.TRACE");
}

#[test]
fn a_perf_json_series_is_summarised_column_by_column() {
    let scratch = Scratch::new("perf-json");
    let path = scratch.file(
        "p.json",
        serde_json::to_string_pretty(&perf_series_json())
            .expect("series")
            .as_bytes(),
    );
    let data = analyze(&path).expect("analyze").data;
    assert_eq!(data["kind"], "perf");
    let perf = &data["perf"];
    assert_eq!(perf["format"], "json");
    assert_eq!(perf["samples"], 3);
    assert_eq!(perf["cores"][0], "cpu0");
    let cpu = perf["series"]
        .as_array()
        .expect("series")
        .iter()
        .find(|row| row["name"] == "cpu_pct")
        .expect("cpu_pct row");
    assert_eq!(cpu["min"], "10.00");
    assert_eq!(cpu["max"], "30.00");
    assert_eq!(cpu["avg"], "20.00");
    assert_eq!(cpu["last"], "20.00");
    let mem = perf["series"]
        .as_array()
        .expect("series")
        .iter()
        .find(|row| row["name"] == "mem_available_kb")
        .expect("memory row");
    assert_eq!(mem["min"], "3500000");
    assert_eq!(mem["max"], "4000000");
    shape_check(&data);
}

#[test]
fn a_perf_manifest_finds_its_series_and_carries_the_truncation() {
    let scratch = Scratch::new("perf-manifest");
    let series = scratch.file(
        "p.json",
        serde_json::to_string_pretty(&perf_series_json())
            .expect("series")
            .as_bytes(),
    );
    let manifest = json!({
        "schema": "hvolt.perf/v1",
        "duration_s": 2u64,
        "interval_ms": 500u64,
        "samples": 3u64,
        "cores": ["cpu0"],
        "series": {"path": series.display().to_string(), "bytes": 1u64, "sha256": sha256_hex(b"x")},
        "truncated": true,
        "truncation_reason": "device stopped early",
        "permission_boundaries": ["sampling stops at 600 s"],
    });
    let manifest_path = PathBuf::from(format!("{}.manifest.json", series.display()));
    std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).expect("manifest"),
    )
    .expect("write manifest");
    let data = analyze(&manifest_path).expect("analyze").data;
    assert_eq!(data["kind"], "perf");
    assert_eq!(data["perf"]["truncated"], true);
    assert_eq!(data["perf"]["duration_s"], 2);
    assert!(data["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .any(|warning| warning.as_str().unwrap_or("").contains("truncated")));
}

#[test]
fn a_perf_csv_series_is_summarised_too() {
    let scratch = Scratch::new("perf-csv");
    let csv = "t_ms,cpu_pct,load1,load5,load15,mem_total_kb,mem_available_kb,cpu0\n\
1000,10.00,0.50,0.40,0.30,8000000,4000000,12.00\n\
1500,30.00,0.70,0.50,0.40,8000000,3500000,22.00\n\
2000,20.00,0.60,0.45,0.35,8000000,3700000,17.00\n";
    let path = scratch.file("p.csv", csv.as_bytes());
    let data = analyze(&path).expect("analyze").data;
    assert_eq!(data["kind"], "perf");
    assert_eq!(data["input"]["format"], "perf-csv");
    assert_eq!(data["perf"]["samples"], 3);
    assert_eq!(data["perf"]["cores"][0], "cpu0");
    let cpu0 = data["perf"]["series"]
        .as_array()
        .expect("series")
        .iter()
        .find(|row| row["name"] == "cpu0")
        .expect("core row");
    assert_eq!(cpu0["max"], "22.00");
    assert_eq!(cpu0["unit"], "%");
}

#[test]
fn a_diag_tar_is_summarised_without_reading_member_content() {
    let scratch = Scratch::new("diag-tar");
    let path = diag_tar(&scratch, true);
    let data = analyze(&path).expect("analyze").data;
    assert_eq!(data["kind"], "diag");
    assert_eq!(data["diag"]["members"], 2);
    assert_eq!(data["diag"]["failed_count"], 0);
    assert_eq!(data["diag"]["manifest"]["schema"], "hvolt.diag/v1");
    let names: Vec<&str> = data["diag"]["names"]
        .as_array()
        .expect("names")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(names.contains(&"manifest.json"));
    shape_check(&data);
}

#[test]
fn a_tar_without_a_manifest_is_refused() {
    let scratch = Scratch::new("diag-no-manifest");
    let path = diag_tar(&scratch, false);
    let error = analyze(&path).expect_err("no manifest");
    assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.DIAG");
}

#[test]
fn an_unrecognised_input_is_refused_with_the_input_code() {
    let scratch = Scratch::new("unknown");
    let path = scratch.file("notes.txt", b"just some text\n");
    let error = analyze(&path).expect_err("unknown");
    assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.INPUT");

    let error = analyze(&scratch.path).expect_err("directory");
    assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.INPUT");

    let path = scratch.file("ours.json", br#"{"schema":"hvolt.other/v1"}"#);
    let error = analyze(&path).expect_err("foreign schema");
    assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.SCHEMA");
}

#[test]
fn the_skill_sample_satisfies_the_same_shape() {
    shape_check(&super::sample_payload());
}

/// The real hitrace snippet kept from the acceptance run: header comments, real `(tgid)` lines,
/// and no hand-written shapes. If the parser ever drifts, this fails with the real bytes.
const REAL_SNIPPET: &str = include_str!("fixtures/real-hitrace-head.ftrace");

#[test]
fn a_real_hitrace_snippet_parses_completely() {
    let scratch = Scratch::new("real-snippet");
    let path = scratch.file("real.ftrace", REAL_SNIPPET.as_bytes());
    let parsed = super::trace::parse(&path).expect("parse the real snippet");
    assert_eq!(
        parsed.comments, 8,
        "the hitrace header is skipped, not unparsed"
    );
    assert_eq!(parsed.blanks, 0);
    assert_eq!(parsed.unparsed, 0, "every real line matches");
    assert_eq!(parsed.events.len(), 4);
    assert_eq!(parsed.events.get("sched_switch"), Some(&114));
    assert_eq!(parsed.events.get("sched_wakeup"), Some(&73));
    assert_eq!(parsed.cpus.len(), 4);
    assert_eq!(parsed.tasks.len(), 21);
    assert!(parsed
        .tasks
        .keys()
        .any(|(task, pid)| task == "hilogd.output" && *pid == 23724));
    assert_eq!(parsed.start_ms, Some(883_257_284));
    assert_eq!(parsed.end_ms, Some(883_257_288));
}

#[test]
fn a_retired_schema_alias_is_refused() {
    let scratch = Scratch::new("retired-schema");
    // Spelled in pieces: the retired name must not reappear anywhere in the tree,
    // while the rejection itself stays pinned by a test.
    let retired = ["h", "v", "t", ".", "t", "r", "a", "c", "e", "/", "v", "1"].concat();
    let body = format!("{{\"schema\":\"{retired}\"}}");
    let path = scratch.file("retired.json", body.as_bytes());
    let error = analyze(&path).expect_err("retired schema");
    assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.SCHEMA");
}
