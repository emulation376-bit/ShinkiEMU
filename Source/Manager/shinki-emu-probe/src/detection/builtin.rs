//! Ordered composition of read-only recognition rules built into the Manager.
use super::siglus::SelectedRoot;
use super::*;

pub(super) fn recognize<T: DetectionTree>(
    scan: &mut Scan<'_, T>,
    root: &Path,
) -> DetectionResult<()> {
    let mut advdata = adv32::DataDirectory::default();
    let mut has_state_directory = false;
    let directory = Directory::read(scan, root, Path::new(""), |name| {
        has_state_directory |= name.eq_ignore_ascii_case(".shinki");
        advdata.observe(name);
    })?;
    // Only examine the USRDIR child of an extracted PSP_GAME.
    for parent in directory
        .children
        .iter()
        .filter(|p| p.as_os_str().eq_ignore_ascii_case("PSP_GAME"))
    {
        let psp = Directory::read(scan, root, parent, |_| {})?;
        for path in psp.children.iter().filter(|p| {
            p.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("USRDIR"))
        }) {
            let nested = Directory::read(scan, root, path, |_| {})?;
            kid::recognize(scan, root, &nested.files)?;
        }
    }
    let siglus = SelectedRoot::select(scan, root, &directory.files)?;
    directory.inspect_files(scan, root, &siglus)?;
    scan.hunex_ps(root, &directory.files, &directory.children)?;

    if directory
        .children
        .iter()
        .any(|p| p.as_os_str().eq_ignore_ascii_case("wind3d11data"))
    {
        scan.kaleido_pc(root)?;
    }
    scan.stcm2(root, &directory.files, &directory.children)?;
    scan.musica(root, &directory.files, has_state_directory)?;
    scan.loose_krkr(root, &directory.files)?;
    scan.ons(root, &directory.files)?;
    scan.flyingshine_pack(root, &directory.files)?;
    scan.ig(root, &directory.files)?;
    scan.softpal_manifest(root, |scan, path| inspect_file(scan, root, path, &siglus))?;
    // An append already covered by lookahead keeps its existing scan position.
    if let Some(path) = siglus.append_directory().filter(|path| !is_lookahead(path)) {
        inspect_directory(scan, root, path, &siglus)?;
    }
    advdata.inspect(scan, root)?;

    directory.inspect_children(scan, root, &siglus)?;
    if directory
        .files
        .iter()
        .any(|path| path.as_os_str().eq_ignore_ascii_case("game.exe"))
    {
        scan.mages_pc(root)?;
    }
    crysirror::recognize(scan, root, &directory.files, &directory.children)?;
    // The loose-project provider is currently Web-only. Never supersede
    // another match or allow ambiguous case-insensitive entry points.
    #[cfg(target_arch = "wasm32")]
    if scan.matches.is_empty() {
        recognize_loose_script(scan, root, &directory)?;
    }
    Ok(())
}

fn lookahead_child(parent: &Path, name: &OsStr) -> bool {
    if parent.as_os_str().is_empty() {
        ["data", "gamedata", "startdata", "game", "usrdir"]
            .into_iter()
            .any(|child| name.eq_ignore_ascii_case(child))
    } else {
        parent.as_os_str().eq_ignore_ascii_case("data") && name.eq_ignore_ascii_case("pack")
    }
}

fn is_lookahead(path: &Path) -> bool {
    path.parent()
        .zip(path.file_name())
        .is_some_and(|(parent, name)| lookahead_child(parent, name))
}

struct Directory {
    files: Vec<PathBuf>,
    children: Vec<PathBuf>,
}

impl Directory {
    fn read<T: DetectionTree>(
        scan: &mut Scan<'_, T>,
        root: &Path,
        relative: &Path,
        mut other_directory: impl FnMut(OsString),
    ) -> DetectionResult<Self> {
        scan.checkpoint()?;
        let mut files = Vec::new();
        let mut children = Vec::new();
        scan.entries(&root.join(relative), |name, kind| {
            if kind == EntryKind::File {
                files.push(relative.join(name));
            } else if kind == EntryKind::Directory {
                if !lookahead_child(relative, &name) {
                    other_directory(name.clone());
                }
                children.push(relative.join(name));
            }
            Ok(())
        })?;
        files.sort();
        children.sort();
        Ok(Self { files, children })
    }

    fn inspect_files<T: DetectionTree>(
        &self,
        scan: &mut Scan<'_, T>,
        root: &Path,
        siglus: &SelectedRoot,
    ) -> DetectionResult<()> {
        if self.files.first().is_some_and(|p| {
            p.parent().is_some_and(|d| {
                d.as_os_str().is_empty() || d.as_os_str().eq_ignore_ascii_case("USRDIR")
            })
        }) {
            kid::recognize(scan, root, &self.files)?;
        }
        for path in &self.files {
            scan.checkpoint()?;
            inspect_file(scan, root, path, siglus)?;
        }
        Ok(())
    }

    fn inspect_children<T: DetectionTree>(
        &self,
        scan: &mut Scan<'_, T>,
        root: &Path,
        siglus: &SelectedRoot,
    ) -> DetectionResult<()> {
        for path in self.children.iter().filter(|path| is_lookahead(path)) {
            inspect_directory(scan, root, path, siglus)?;
        }
        Ok(())
    }
}

fn inspect_directory<T: DetectionTree>(
    scan: &mut Scan<'_, T>,
    root: &Path,
    path: &Path,
    siglus: &SelectedRoot,
) -> DetectionResult<()> {
    let directory = Directory::read(scan, root, path, |_| {})?;
    if path.as_os_str().eq_ignore_ascii_case("Data") {
        for game in directory.children.iter().filter(|child| {
            child.file_name().is_some_and(|name| name.eq_ignore_ascii_case("Game"))
        }) {
            scan.aquaplus(&root.join(game))?;
        }
    }
    directory.inspect_files(scan, root, siglus)?;
    directory.inspect_children(scan, root, siglus)
}

fn inspect_file<T: DetectionTree>(
    scan: &mut Scan<'_, T>,
    root: &Path,
    path: &Path,
    siglus: &SelectedRoot,
) -> DetectionResult<()> {
    scan.count_file()?;
    scan.checkpoint()?;
    let full = root.join(path);
    let Some(mut source) = scan.open(&full, 0)? else {
        return Ok(());
    };
    if path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("pack") || extension.eq_ignore_ascii_case("pac")
    }) && let Some(index_end) = source.length.checked_sub(28)
    {
        let mut footer = [0; 28];
        scan.read_at(&mut source, index_end, &mut footer)?;
        let count = u32::from_le_bytes(footer[16..20].try_into().unwrap());
        let index_start = u64::from_le_bytes(footer[20..28].try_into().unwrap());
        if count != 0 && index_start < index_end {
            let format = match &footer[..16] {
                b"FilePackVer1.0\0\0" => Some("filepack-1.0"),
                b"FilePackVer2.0\0\0" => Some("filepack-2.0"),
                b"FilePackVer3.0\0\0" => Some("filepack-3.0"),
                b"FilePackVer3.1\0\0" => Some("filepack-3.1"),
                _ => None,
            };
            if let Some(format) = format {
                return scan.matched("qlie", format);
            }
        }
    }
    let mut head = [0; 128];
    let size = source.length.min(head.len() as u64) as usize;
    scan.read_at(&mut source, 0, &mut head[..size])?;
    match scan.formats(path, &mut source, &head[..size], siglus) {
        Ok(()) | Err(formats::Rejected::NoMatch) => Ok(()),
        Err(formats::Rejected::Abort(error)) => Err(error),
    }
}

#[cfg(target_arch = "wasm32")]
fn recognize_loose_script<T: DetectionTree>(
    scan: &mut Scan<'_, T>,
    root: &Path,
    directory: &Directory,
) -> DetectionResult<()> {
    let mut roots = directory
        .children
        .iter()
        .filter(|p| p.as_os_str().eq_ignore_ascii_case("scr"));
    let (Some(dir), None) = (roots.next(), roots.next()) else {
        return Ok(());
    };
    let scripts = Directory::read(scan, root, dir, |_| {})?;
    let mut entries = scripts.files.iter().filter(|p| {
        p.file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("start.sc"))
    });
    let (Some(path), None) = (entries.next(), entries.next()) else {
        return Ok(());
    };
    let Some(mut file) = scan.open(&root.join(path), 0)? else {
        return Ok(());
    };
    if !(1..=16 * 1024 * 1024).contains(&file.length) {
        return Ok(());
    }
    let mut bytes = vec![0; file.length.min(16384) as usize];
    scan.read_at(&mut file, 0, &mut bytes)?;
    if file.length > bytes.len() as u64 {
        bytes.truncate(bytes.iter().rposition(|b| *b == 10).unwrap_or(0));
    }
    if loose_script(&bytes) {
        scan.matched("musica", "musica.loose")?;
    }
    Ok(())
}

// Match structure, not dialogue text or path markers. Keep operands as bytes
// so a Shift-JIS name need not round-trip through UTF-8 during detection.
#[cfg(any(target_arch = "wasm32", test))]
fn loose_script(bytes: &[u8]) -> bool {
    fn bgm(word: &[u8]) -> bool {
        let Some(at) = word.iter().position(|b| *b == b'[') else {
            return false;
        };
        let (name, params) = (&word[..at], &word[at + 1..]);
        let Some(params) = params.strip_suffix(b"]") else {
            return false;
        };
        let mut args = params.split(|b| *b == b',');
        let number = |s: &[u8]| {
            std::str::from_utf8(s)
                .ok()
                .and_then(|s| s.parse::<i32>().ok())
                .is_some()
        };
        name.len() > 4
            && [b".ogg", b".wav", b".mp3"]
                .iter()
                .any(|ext| name[name.len() - 4..].eq_ignore_ascii_case(*ext))
            && args.next().is_some_and(number)
            && args.next().is_some_and(number)
            && args.next().is_none()
    }
    if bytes.contains(&0) {
        return false;
    }
    let mut message = false;
    let mut targets = None;
    let mut found = [false; 2];
    let mut stage = false;
    let mut music = false;
    for line in bytes
        .strip_prefix(&[239, 187, 191])
        .unwrap_or(bytes)
        .split(|b| *b == 10)
    {
        let mut words = line
            .split(|b| b.is_ascii_whitespace())
            .filter(|s| !s.is_empty());
        match words.next() {
            Some(b".message") => {
                message |= words
                    .next()
                    .is_some_and(|id| id.len() <= 10 && id.iter().all(u8::is_ascii_digit))
                    && words.next().is_some();
            }
            Some(b".select") if message && targets.is_none() => {
                let target = |word: &[u8]| {
                    word.iter()
                        .position(|b| *b == b':')
                        .filter(|i| *i > 0 && *i + 1 < word.len())
                };
                if let (Some(a), Some(b)) = (words.next(), words.next()) {
                    if let (Some(i), Some(j)) = (target(a), target(b)) {
                        let pair = (&a[i + 1..], &b[j + 1..]);
                        if pair.0 != pair.1 {
                            targets = Some(pair);
                        }
                    }
                }
            }
            Some(b".label") => {
                if let (Some((a, b)), Some(name)) = (targets, words.next()) {
                    found[0] |= name == a;
                    found[1] |= name == b;
                }
            }
            Some(b".stage") => {
                stage |= matches!(words.next(), Some(b"*"))
                    && words.next().is_some_and(|n| {
                        n.len() > 4 && n[n.len() - 4..].eq_ignore_ascii_case(b".png")
                    })
                    && (0..2).all(|_| {
                        words
                            .next()
                            .is_some_and(|n| n.iter().all(u8::is_ascii_digit))
                    })
            }
            Some(b".playBGM") => music |= words.next().is_some_and(bgm),
            Some(b".end") if message && words.next().is_none() => {
                if targets.map_or(stage && music, |_| found == [true, true]) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}
#[test]
fn loose_script_requires_matching_commands() {
    assert!(loose_script(
        b".message 7  Guide Hello\n.select A:a B:b\n.label a\n.end\n.label b\n.end"
    ));
    assert!(loose_script(
        b".stage * town.png 0 0\n.playBGM music.ogg[50,-100]\n.message 2 Hello\n.end"
    ));
    for bytes in [
        b".message 7 Plain\n.end".as_slice(),
        b".message 7 Hello\n.select One:a Two:b\n.label a\n.end",
        b".stage * town.png 0 0\n.playBGM bad[,]\n.message 7 Hello\n.end",
        b".message x Hi\n.playBGM track\n.end",
        b".message 7 Hello\n.select A:a B:b\n.label a\n.label b\n.end\0",
    ] {
        assert!(!loose_script(bytes))
    }
}
