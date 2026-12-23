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
    let siglus = SelectedRoot::select(scan, root, &directory.files)?;
    directory.inspect_files(scan, root, &siglus)?;

    scan.stcm2(root, &directory.files, &directory.children)?;
    scan.musica(root, &directory.files, has_state_directory)?;
    scan.loose_krkr(root, &directory.files)?;
    scan.ons(root, &directory.files)?;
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
    crysirror::recognize(scan, root, &directory.files, &directory.children)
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
