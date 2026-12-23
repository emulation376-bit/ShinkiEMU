use super::*;
use crate::{
    NativeCancellation,
    detection::{DetectionError, LocalTree, MAX_FILES, MAX_READ_BYTES, detect_game_directory},
};
use std::fs;

const CONTENT: u64 = 2048;
const TOC: u64 = 8192;
const EXPANDED: u64 = 360;

fn put_be(output: &mut [u8], at: usize, value: u64, width: usize) {
    output[at..at + width].copy_from_slice(&value.to_be_bytes()[8 - width..]);
}

fn utf_table(name: &str, columns: &[(&str, usize)], rows: &[Vec<u64>]) -> Vec<u8> {
    let mut strings = format!("{name}\0").into_bytes();
    let mut schema = Vec::new();
    for &(key, width) in columns {
        let ty = match width { 4 => 4, 8 => 6, _ => panic!("bad fixture width") };
        schema.push(0x50 | ty);
        schema.extend((strings.len() as u32).to_be_bytes());
        strings.extend(format!("{key}\0").bytes());
    }
    let stride = columns.iter().map(|&(_, width)| width).sum::<usize>();
    let row_at = 24 + schema.len();
    let strings_at = row_at + stride * rows.len();
    let end = strings_at + strings.len();
    let mut out = vec![0; 8 + end];
    out[..4].copy_from_slice(b"@UTF");
    for (at, value, width) in [
        (4, end, 4),
        (8, row_at, 4),
        (12, strings_at, 4),
        (16, end, 4),
        (24, columns.len(), 2),
        (26, stride, 2),
        (28, rows.len(), 4),
    ] {
        put_be(&mut out, at, value as u64, width);
    }
    out[32..32 + schema.len()].copy_from_slice(&schema);
    let mut at = 8 + row_at;
    for row in rows {
        for (&value, &(_, width)) in row.iter().zip(columns) {
            put_be(&mut out, at, value, width);
            at += width;
        }
    }
    out[8 + strings_at..].copy_from_slice(&strings);
    out
}

fn insert_chunk(out: &mut [u8], offset: u64, magic: &[u8; 4], table: &[u8]) {
    let offset = offset as usize;
    out[offset..offset + 4].copy_from_slice(magic);
    out[offset + 8..offset + 16].copy_from_slice(&(table.len() as u64).to_le_bytes());
    out[offset + 16..offset + 16 + table.len()].copy_from_slice(table);
}

// Synthetic prefix only: even the compressed stream is dummy data, because
// recognition reads the format evidence, not playable script bodies.
fn script(wrapped: bool) -> Vec<u8> {
    let mut prefix = vec![0; EXPANDED as usize];
    prefix[..6].copy_from_slice(b"STCM2L");
    for (at, word) in [(0x20, 240_u32), (0x24, 1), (0x28, 2), (0x2c, 296)] {
        prefix[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    prefix[0x50..0x5c].copy_from_slice(b"GLOBAL_DATA\0");
    if !wrapped {
        return prefix;
    }
    let mut out = b"CRILAYLA".to_vec();
    out.extend((EXPANDED as u32 - 256).to_le_bytes());
    out.extend(4_u32.to_le_bytes());
    out.extend([0; 4]);
    out.extend(&prefix[..256]);
    out
}

fn bank(members: &[(u64, Vec<u8>)]) -> Vec<u8> {
    let mut out = vec![0; TOC as usize + 4096];
    insert_chunk(
        &mut out,
        0,
        b"CPK ",
        &utf_table("CpkHeader", &[("TocOffset", 8), ("ContentOffset", 8)], &[vec![TOC, CONTENT]]),
    );
    let rows: Vec<_> = members
        .iter()
        .map(|(offset, bytes)| {
            // An out-of-range index entry is intentional in some tests.
            if *offset < TOC - CONTENT {
                let start = (CONTENT + offset) as usize;
                out[start..start + bytes.len()].copy_from_slice(bytes);
            }
            vec![*offset, bytes.len() as u64, EXPANDED]
        })
        .collect();
    insert_chunk(
        &mut out,
        TOC,
        b"TOC ",
        &utf_table("CpkTocInfo", &[("FileOffset", 8), ("FileSize", 4), ("ExtractSize", 4)], &rows),
    );
    out
}

fn pair() -> Vec<(u64, Vec<u8>)> {
    vec![(0, script(true)), (512, script(false))]
}

fn export(root: &Path) -> PathBuf {
    let romfs = root.join(ROMFS);
    fs::create_dir_all(&romfs).unwrap();
    fs::write(root.join(CONTROL), [0; 0x4000]).unwrap();
    romfs
}

fn matches(root: &Path) -> DetectionResult<bool> {
    detect_game_directory(root, &NativeCancellation::new(0)).map(|hits| {
        hits.iter().any(|hit| hit.family_id == "stcm2" && hit.format == "stcm2l.cpk" && hit.is_candidate())
    })
}

#[test]
fn recognizes_both_export_layouts_at_the_launch_root_only() {
    for name in STORY_BANKS {
        let library = tempfile::tempdir().unwrap();
        let root = library.path().join("arbitrary");
        let romfs = export(&root);
        fs::write(romfs.join(name), bank(&pair())).unwrap();
        assert_eq!(crate::engine_families::label("stcm2"), Some("STCM2"));
        assert!(matches(&root).unwrap());
        assert!(!matches(library.path()).unwrap());
        assert!(!matches(&romfs).unwrap());
    }
}

#[test]
fn library_scan_returns_launch_roots_not_child_romfs() {
    use crate::{
        cache::ProbeCache,
        detection::DeclaredRules,
        scan::{LocalRequest, ScanKind, scan_local},
    };
    use std::collections::BTreeSet;

    let library = tempfile::tempdir().unwrap();
    let paths = [library.path().to_path_buf()];
    let mut expected = Vec::new();
    for (index, name) in STORY_BANKS.into_iter().enumerate() {
        let root = library.path().join(format!("export-{index}"));
        fs::write(export(&root).join(name), bank(&pair())).unwrap();
        expected.push(fs::canonicalize(root).unwrap());
    }
    let mut cache = ProbeCache::load(library.path(), DeclaredRules::default());
    let report = scan_local(
        &mut cache,
        LocalRequest {
            kind: ScanKind::Import,
            max_depth: 5,
            offer_unrecognized: false,
            paths: &paths,
            games: &[],
            excluded: &BTreeSet::new(),
            cancel: &NativeCancellation::new(0),
            bypass_cache: false,
        },
        || None,
        |_| false,
        |_| Ok(None::<()>),
        |_, _| {},
    ).unwrap();
    let observed = report.games.into_iter().map(|hit| hit.path).collect::<Vec<_>>();
    assert_eq!(observed, expected);
}

#[test]
fn rejects_blank_magic_only_near_family_and_unbounded_members() {
    let root = tempfile::tempdir().unwrap();
    assert!(!matches(root.path()).unwrap());
    let story = export(root.path()).join(STORY_BANKS[0]);
    for malformed in [
        b"CPK ".to_vec(),
        bank(&[(0, vec![0; EXPANDED as usize]), (512, vec![0; EXPANDED as usize])]),
        bank(&[(0, script(true)), (0, script(true))]), // Repeated TOC row.
        bank(&[(0, script(true)), (TOC - CONTENT, script(false))]), // Into TOC.
        bank(&[(0, script(true)), (u64::MAX, script(false))]), // Offset overflow.
        bank(&pair())[..TOC as usize + 18].to_vec(), // Truncated TOC.
        {
            let mut data = bank(&pair());
            data[16] = 0; // Only plain @UTF.
            data
        },
        {
            let mut data = bank(&pair());
            data[CONTENT as usize + 12..CONTENT as usize + 16].copy_from_slice(&u32::MAX.to_le_bytes());
            data
        },
        {
            let mut data = bank(&pair());
            data[CONTENT as usize + 512 + 0x2c] ^= 1; // Wrong STCM2L link math.
            data
        },
    ] {
        fs::write(&story, malformed).unwrap();
        assert!(!matches(root.path()).unwrap());
    }
    fs::write(&story, bank(&pair())).unwrap();
    fs::write(root.path().join(CONTROL), b"short").unwrap();
    assert!(!matches(root.path()).unwrap());
}

#[test]
fn bounds_probe_cost_and_propagates_budget_failures() {
    let root = tempfile::tempdir().unwrap();
    let path = export(root.path()).join(STORY_BANKS[0]);
    let mut outside_sample = vec![(u64::MAX, script(false)); SAMPLE_ROWS];
    outside_sample.extend(pair());
    fs::write(&path, bank(&outside_sample)).unwrap();
    assert!(!matches(root.path()).unwrap());
    let mut oversized = bank(&pair());
    oversized[TOC as usize + 8..TOC as usize + 16]
        .copy_from_slice(&(CPK_TOC_LIMIT as u64 + 1).to_le_bytes());
    oversized.resize(TOC as usize + 16 + CPK_TOC_LIMIT + 1, 0);
    fs::write(&path, oversized).unwrap();
    assert!(!matches(root.path()).unwrap());
    fs::write(&path, bank(&pair())).unwrap();
    let cancellation = NativeCancellation::new(0);
    let mut scan = Scan {
        tree: &LocalTree,
        cancellation: &cancellation,
        matches: Vec::new(),
        entries: 0,
        files: 1,
        read_bytes: 0,
    };
    scan.stcm2(root.path(), &[CONTROL.into()], &[ROMFS.into()]).unwrap();
    assert_eq!(scan.matches.len(), 1);
    assert!(scan.read_bytes < 1024, "synthetic case used {} bytes", scan.read_bytes);
    scan.matches.clear();
    scan.read_bytes = MAX_READ_BYTES;
    assert!(matches!(
        scan.stcm2(root.path(), &[CONTROL.into()], &[ROMFS.into()]),
        Err(DetectionError::ReadLimit)
    ));
    assert!(scan.matches.is_empty());
    scan.files = MAX_FILES;
    assert!(matches!(
        scan.stcm2(root.path(), &[CONTROL.into()], &[ROMFS.into()]),
        Err(DetectionError::ReadLimit)
    ));
    assert!(scan.matches.is_empty());
}
