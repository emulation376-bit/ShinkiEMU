#![cfg(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", not(target_env = "ohos"))
))]
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const PACKAGE: &str = "example.package";
const STEM: &str = "shinki_emu_fixture";

// Header-only fixtures exercise the real ZIP and target checks without loading
// native code or using any actual game/Manager library. Match the formats used
// in the Core distribution's own tests.
fn library_bytes() -> Vec<u8> {
    let arm = cfg!(target_arch = "aarch64");
    match std::env::consts::DLL_EXTENSION {
        "dll" => {
            let mut b = vec![0; 512];
            let machine: u16 = if arm { 0xaa64 } else { 0x8664 };
            b[..2].copy_from_slice(b"MZ");
            b[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
            b[0x80..0x84].copy_from_slice(b"PE\0\0");
            b[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
            b[0x94..0x96].copy_from_slice(&0xf0u16.to_le_bytes());
            b[0x96..0x98].copy_from_slice(&0x2000u16.to_le_bytes());
            b[0x98..0x9a].copy_from_slice(&0x20bu16.to_le_bytes());
            b
        }
        "so" => {
            let mut b = vec![0; 64];
            let machine: u16 = if arm { 183 } else { 62 };
            b[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
            b[16..18].copy_from_slice(&3u16.to_le_bytes());
            b[18..20].copy_from_slice(&machine.to_le_bytes());
            b[20..24].copy_from_slice(&1u32.to_le_bytes());
            b[52..54].copy_from_slice(&64u16.to_le_bytes());
            b
        }
        "dylib" => {
            let mut b = vec![0; 32];
            let machine: u32 = if arm { 0x0100_000c } else { 0x0100_0007 };
            b[..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
            b[4..8].copy_from_slice(&machine.to_le_bytes());
            b[12..16].copy_from_slice(&6u32.to_le_bytes());
            b
        }
        _ => panic!("unsupported test target"),
    }
}

fn archive(path: &Path, stem: &str, id: &str, version: &str) {
    let library = format!("{stem}.{}", std::env::consts::DLL_EXTENSION);
    let bytes = library_bytes();
    let manifest = json!({
        "schema": "shinki.emu.core_package.v2",
        "plugin_id": id,
        "library": library,
        "version": version,
        "abi": shinki_emu_probe::INDEPENDENT_FAMILY_ABI_FINGERPRINT,
        "files": [{"path": library, "sha256": hex::encode(Sha256::digest(&bytes))}],
        "runtime": {
            "display_name": "Synthetic fixture",
            "target": env!("SHINKI_EMU_BUILD_TARGET"),
            "android_context": "optional",
            "implementations": [{"plugin_id": format!("{id}.logical"), "family_id": "fvp"}],
        },
    });
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    let mut writer = zip::ZipWriter::new(File::create(path).unwrap());
    for (name, data) in [
        (library.as_str(), bytes.as_slice()),
        ("core.json", manifest_bytes.as_slice()),
    ] {
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap();
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shinki-emu-manager"))
        .env("SHINKI_EMU_DATA_DIR", root)
        .arg("core-package")
        .args(args)
        .output()
        .unwrap()
}

fn ok(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn fails(output: Output, expected: &str) {
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(expected),
        "{:?}",
        output
    );
    assert!(output.stdout.is_empty());
}

fn save(path: &Path, value: &Value) {
    fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
}

fn args(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn exact_preview_stage_activation_and_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let one = temp.path().join("one.zip");
    let two = temp.path().join("two.zip");
    let other = temp.path().join("other.zip");
    let plan = temp.path().join("preview.json");
    let receipt = temp.path().join("stage.json");
    let folder = root.join("cores").join(STEM);
    let pending = root.join("cores").join(".pending").join(STEM);
    archive(&one, STEM, PACKAGE, "1.0.0");
    archive(&two, STEM, PACKAGE, "2.0.0");
    archive(&other, "shinki_emu_other", "example.other", "1.0.0");

    let first = ok(run(&root, &["preview", args(&one)]));
    assert_eq!(first["action"], "install");
    assert_eq!(first["plugin_id"], PACKAGE);
    assert!(first["installed"].is_null() && first["pending"].is_null());
    assert!(!folder.exists() && !pending.exists());
    save(&plan, &first);
    fails(
        run(&root, &["stage", args(&other), "--preview", args(&plan)]),
        "PREVIEW_CHANGED",
    );
    let runtime_lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join(".manager-library.lock"))
        .unwrap();
    runtime_lock.try_lock_shared().unwrap();
    fails(
        run(&root, &["stage", args(&one), "--preview", args(&plan)]),
        "SHINKI_EMU_LIBRARY_LEASE",
    );
    assert!(!pending.exists());
    drop(runtime_lock);
    let staged = ok(run(&root, &["stage", args(&one), "--preview", args(&plan)]));
    assert_eq!(staged["state"], "staged");
    assert!(pending.exists() && !folder.exists());
    let pending_preview = ok(run(&root, &["preview", args(&one)]));
    assert_eq!(pending_preview["action"], "already_staged");
    save(&plan, &pending_preview);
    assert_eq!(
        ok(run(&root, &["stage", args(&one), "--preview", args(&plan)])),
        staged
    );
    save(&receipt, &staged);
    let runtime_lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join(".manager-library.lock"))
        .unwrap();
    runtime_lock.try_lock_shared().unwrap();
    fails(
        run(&root, &["activate", "--receipt", args(&receipt)]),
        "SHINKI_EMU_LIBRARY_LEASE",
    );
    assert!(pending.exists() && !folder.exists());
    drop(runtime_lock);
    let installed = ok(run(&root, &["activate", "--receipt", args(&receipt)]));
    assert_eq!(installed["state"], "installed");
    assert_eq!(installed["package"], staged["package"]);
    assert!(folder.exists() && !pending.exists());
    let previous = fs::read(folder.join("install-receipt.json")).unwrap();

    let same = ok(run(&root, &["preview", args(&one)]));
    assert_eq!(same["action"], "unchanged");
    save(&plan, &same);
    assert_eq!(
        ok(run(&root, &["stage", args(&one), "--preview", args(&plan)]))["state"],
        "unchanged"
    );
    assert_eq!(
        fs::read(folder.join("install-receipt.json")).unwrap(),
        previous
    );

    let replacement = ok(run(&root, &["preview", args(&two)]));
    assert_eq!(replacement["action"], "replace");
    assert_eq!(replacement["installed"], installed["package"]);
    save(&plan, &replacement);
    fails(
        run(&root, &["stage", args(&two), "--preview", args(&plan)]),
        "REPLACE_REQUIRED",
    );
    assert!(!pending.exists());
    fails(
        run(
            &root,
            &[
                "stage",
                args(&other),
                "--preview",
                args(&plan),
                "--confirm-replacement",
            ],
        ),
        "PREVIEW_CHANGED",
    );
    let replacement = ok(run(
        &root,
        &[
            "stage",
            args(&two),
            "--preview",
            args(&plan),
            "--confirm-replacement",
        ],
    ));
    assert_eq!(replacement["state"], "staged");
    // Old preview can no longer confer consent after the pending slot changed.
    fails(
        run(
            &root,
            &[
                "stage",
                args(&two),
                "--preview",
                args(&plan),
                "--confirm-replacement",
            ],
        ),
        "PREVIEW_CHANGED",
    );
    let mut stale_activation = replacement.clone();
    stale_activation["installed_before"] = Value::Null;
    save(&receipt, &stale_activation);
    fails(
        run(&root, &["activate", "--receipt", args(&receipt)]),
        "REPLACE_REQUIRED",
    );
    save(&receipt, &replacement);
    let lib = pending.join(format!("{STEM}.{}", std::env::consts::DLL_EXTENSION));
    let bytes = fs::read(&lib).unwrap();
    fs::write(&lib, b"bad payload").unwrap();
    fails(
        run(&root, &["activate", "--receipt", args(&receipt)]),
        "HASH_MISMATCH",
    );
    assert_eq!(
        fs::read(folder.join("install-receipt.json")).unwrap(),
        previous
    );
    fs::write(&lib, bytes).unwrap();

    // Activation is single target: independent staged work remains untouched.
    let other_preview = ok(run(&root, &["preview", args(&other)]));
    save(&plan, &other_preview);
    ok(run(
        &root,
        &["stage", args(&other), "--preview", args(&plan)],
    ));
    let other_dir = root.join("cores/.pending/shinki_emu_other");
    assert!(other_dir.is_dir());
    let result = ok(run(&root, &["activate", "--receipt", args(&receipt)]));
    assert_eq!(result["package"]["version"], "2.0.0");
    assert!(other_dir.is_dir());
    assert!(!root.join("library.sqlite3").exists());
}

#[test]
fn malformed_package_and_cross_process_shared_runtime_lease_fail_closed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    fs::create_dir(&root).unwrap();
    let malformed = temp.path().join("bad.zip");
    fs::write(&malformed, b"not zip").unwrap();
    let valid = temp.path().join("good.zip");
    archive(&valid, STEM, PACKAGE, "1.0.0");
    fails(
        run(&root, &["preview", args(&malformed)]),
        "SHINKI_EMU_CORE_PACKAGE",
    );
    assert!(!root.join("cores").join(STEM).exists());
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join(".manager-library.lock"))
        .unwrap();
    lock.try_lock_shared().unwrap();
    fails(
        run(&root, &["preview", args(&valid)]),
        "SHINKI_EMU_LIBRARY_LEASE",
    );
    let other: PathBuf = temp.path().join("independent");
    assert_eq!(
        ok(run(&other, &["preview", args(&valid)]))["action"],
        "install"
    );
    drop(lock);
    assert_eq!(
        ok(run(&root, &["preview", args(&valid)]))["action"],
        "install"
    );
    assert!(!root.join("library.sqlite3").exists());
}
