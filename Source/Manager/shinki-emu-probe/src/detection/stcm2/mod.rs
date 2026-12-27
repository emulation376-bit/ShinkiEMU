//! Recognize extracted STCM2L exports without loading a core or decompressing scripts.
use super::{DetectionResult, DetectionTree, EntryKind, Scan, Source};
use std::path::{Path, PathBuf};

const CONTROL: &str = "control.nacp";
const ROMFS: &str = "romfs";
const STORY_BANKS: [&str; 2] = ["script.cpk", "STORY_01.CPK"];
const CPK_HEADER_LIMIT: usize = 4 * 1024;
const CPK_TOC_LIMIT: usize = 128 * 1024;
const SAMPLE_ROWS: usize = 8;
const SCRIPT_PREFIX: usize = 0x5c;
const MAX_SCRIPT: u64 = 8 * 1024 * 1024;

impl<T: DetectionTree> Scan<'_, T> {
    pub(super) fn stcm2(
        &mut self,
        root: &Path,
        files: &[PathBuf],
        directories: &[PathBuf],
    ) -> DetectionResult<()> {
        // The core opens the export root, not the romfs child or a CPK on its own.
        if !files.iter().any(|p| p == Path::new(CONTROL))
            || !directories.iter().any(|p| p == Path::new(ROMFS))
        {
            return Ok(());
        }
        // Root files already count against the scan's file budget. No NACP
        // values for a particular title or release are used for recognition.
        if !self
            .open(&root.join(CONTROL), 128)?
            .is_some_and(|source| source.length == 0x4000)
        {
            return Ok(());
        }
        let romfs = root.join(ROMFS);
        let mut banks = [false; STORY_BANKS.len()];
        self.entries(&romfs, |name, kind| {
            if kind == EntryKind::File
                && let Some(index) = STORY_BANKS.iter().position(|bank| name == *bank)
            {
                banks[index] = true;
            }
            Ok(())
        })?;
        for (bank, present) in STORY_BANKS.into_iter().zip(banks) {
            if !present {
                continue;
            }
            self.count_file()?;
            if let Some(mut source) = self.open(&romfs.join(bank), 0)?
                && self.stcm2_bank(&mut source)?
            {
                return self.matched("stcm2", "stcm2l.cpk");
            }
        }
        Ok(())
    }

    fn stcm2_bank(&mut self, source: &mut Source) -> DetectionResult<bool> {
        let Some(header) = self.plain_utf_chunk(source, 0, b"CPK ", CPK_HEADER_LIMIT)? else {
            return Ok(false);
        };
        let Some(layout) = BankLayout::parse(&header) else {
            return Ok(false);
        };
        let header_end = 16 + header.len() as u64;
        if layout.toc < header_end || layout.content < header_end || layout.content >= source.length {
            return Ok(false);
        }
        let Some(toc) = self.plain_utf_chunk(source, layout.toc, b"TOC ", CPK_TOC_LIMIT)? else {
            return Ok(false);
        };
        let Some(table) = UtfTable::parse(&toc, b"CpkTocInfo") else {
            return Ok(false);
        };
        let (Some(offset), Some(size), Some(expanded)) = (
            table.integer_column(b"FileOffset"),
            table.integer_column(b"FileSize"),
            table.integer_column(b"ExtractSize"),
        ) else {
            return Ok(false);
        };
        let base = layout.toc.min(layout.content);
        let toc_end = layout.toc + 16 + toc.len() as u64;
        let mut first: Option<(u64, u64)> = None;
        for row in 0..table.row_count.min(SAMPLE_ROWS) {
            self.checkpoint()?;
            let Some(start) = base.checked_add(offset.read(&table, row)) else {
                continue;
            };
            let stored = size.read(&table, row);
            let expanded = expanded.read(&table, row);
            let Some(end) = start.checked_add(stored) else {
                continue;
            };
            if start < layout.content
                || end > source.length
                || (start < toc_end && end > layout.toc)
                || !(SCRIPT_PREFIX as u64..=MAX_SCRIPT).contains(&stored)
                || !(SCRIPT_PREFIX as u64..=MAX_SCRIPT).contains(&expanded)
            {
                continue;
            }
            if first.is_some_and(|(lo, hi)| start < hi && end > lo) {
                continue;
            }
            if self.stcm2_member(source, start, stored, expanded)? {
                if first.is_some() {
                    return Ok(true);
                }
                first = Some((start, end));
            }
        }
        Ok(false)
    }

    fn plain_utf_chunk(
        &mut self,
        source: &mut Source,
        offset: u64,
        magic: &[u8; 4],
        cap: usize,
    ) -> DetectionResult<Option<Vec<u8>>> {
        let mut head = [0; 16];
        let Some(table) = offset.checked_add(head.len() as u64) else {
            return Ok(None);
        };
        if table > source.length {
            return Ok(None);
        }
        self.read_at(source, offset, &mut head)?;
        let length = le(&head[8..]);
        if !head.starts_with(magic) || !(32..=cap as u64).contains(&length)
            || length > source.length - table
        {
            return Ok(None);
        }
        // This path accepts only plain @UTF. No unmasking or decompression.
        self.bytes(source, table, length as usize).map(Some)
    }

    fn stcm2_member(
        &mut self,
        source: &mut Source,
        offset: u64,
        stored: u64,
        expanded: u64,
    ) -> DetectionResult<bool> {
        let mut wrapper = [0; 16];
        self.read_at(source, offset, &mut wrapper)?;
        let prefix = if wrapper.starts_with(b"CRILAYLA") {
            // CRILAYLA stores the first 256 expanded bytes verbatim after the
            // compressed stream. Read only that prefix, never the stream.
            let body = le(&wrapper[8..12]);
            let compressed = le(&wrapper[12..16]);
            if body == 0 || compressed == 0 || body + 256 != expanded
                || 16 + compressed + 256 > stored
            {
                return Ok(false);
            }
            offset + 16 + compressed
        } else if stored == expanded && wrapper.starts_with(b"STCM2L") {
            offset
        } else {
            return Ok(false);
        };
        let mut head = [0; SCRIPT_PREFIX];
        self.read_at(source, prefix, &mut head)?;
        let exports = le(&head[0x20..0x24]);
        let count = le(&head[0x24..0x28]);
        let link = le(&head[0x2c..0x30]);
        // The v2 export rows are 40 bytes, and collection link follows the
        // export table and its 16-byte delimiter. Some exports have an appendix.
        Ok(head.starts_with(b"STCM2L")
            && le(&head[0x28..0x2c]) == 2
            && &head[0x50..] == b"GLOBAL_DATA\0"
            && exports >= SCRIPT_PREFIX as u64
            && count > 0
            && exports + count * 40 + 16 == link
            && expanded.checked_sub(link + 64).is_some_and(|appendix| appendix <= 64 * 1024))
    }
}

fn le(bytes: &[u8]) -> u64 {
    bytes.iter().rev().fold(0, |n, &byte| (n << 8) | u64::from(byte))
}

fn be(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |n, &byte| (n << 8) | u64::from(byte))
}

struct BankLayout {
    content: u64,
    toc: u64,
}

impl BankLayout {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let table = UtfTable::parse(bytes, b"CpkHeader")?;
        if table.row_count != 1 {
            return None;
        }
        Some(Self {
            content: table.integer_column(b"ContentOffset")?.read(&table, 0),
            toc: table.integer_column(b"TocOffset")?.read(&table, 0),
        })
    }
}

/// The bounded plain @UTF subset used by CPK offsets and member extents.
/// Table offsets are relative to the body (eight bytes past the magic).
struct UtfTable<'a> {
    columns: &'a [u8],
    column_count: usize,
    rows: &'a [u8],
    row_count: usize,
    row_size: usize,
    strings: &'a [u8],
}

#[derive(Clone, Copy)]
enum IntegerColumn {
    Constant(u64),
    Row { offset: usize, width: usize },
}

impl IntegerColumn {
    fn read(self, table: &UtfTable<'_>, row: usize) -> u64 {
        match self {
            Self::Constant(value) => value,
            Self::Row { offset, width } => {
                let start = row * table.row_size + offset;
                be(&table.rows[start..start + width])
            }
        }
    }
}

impl<'a> UtfTable<'a> {
    fn parse(bytes: &'a [u8], name: &[u8]) -> Option<Self> {
        if bytes.len() < 32 || !bytes.starts_with(b"@UTF") {
            return None;
        }
        let body = bytes.get(8..8_usize.checked_add(be(&bytes[4..8]) as usize)?)?;
        let header = body.get(..24)?;
        let rows = be(&header[..4]) as usize;
        let strings = be(&header[4..8]) as usize;
        let data = be(&header[8..12]) as usize;
        let row_size = be(&header[18..20]) as usize;
        let row_count = be(&header[20..24]) as usize;
        let column_count = be(&header[16..18]) as usize;
        let row_end = rows.checked_add(row_size.checked_mul(row_count)?)?;
        if !(1..=64).contains(&column_count) || row_count == 0 || row_end > strings {
            return None;
        }
        let strings = body.get(strings..data)?;
        if cstr(strings, be(&header[12..16]) as usize)? != name {
            return None;
        }
        Some(Self {
            columns: body.get(24..rows)?,
            column_count,
            rows: body.get(rows..row_end)?,
            row_count,
            row_size,
            strings,
        })
    }

    fn integer_column(&self, name: &[u8]) -> Option<IntegerColumn> {
        const WIDTHS: [usize; 12] = [1, 1, 2, 2, 4, 4, 8, 8, 4, 8, 4, 8];
        let mut tail = self.columns;
        let mut row_offset = 0;
        let mut result = None;
        for _ in 0..self.column_count {
            let (descriptor, rest) = tail.split_at_checked(5)?;
            tail = rest;
            let (storage, kind) = (descriptor[0] & 0xf0, descriptor[0] & 0x0f);
            let width = *WIDTHS.get(kind as usize)?;
            let column_name = cstr(self.strings, be(&descriptor[1..5]) as usize)?;
            let column = match storage {
                0x10 => None,
                0x30 => {
                    let (constant, rest) = tail.split_at_checked(width)?;
                    tail = rest;
                    Some(IntegerColumn::Constant(be(constant)))
                }
                0x50 => {
                    let offset = row_offset;
                    row_offset += width;
                    Some(IntegerColumn::Row { offset, width })
                }
                _ => return None,
            };
            if column_name == name {
                if result.is_some() || !matches!(kind, 0 | 2 | 4 | 6) {
                    return None;
                }
                result = Some(column?);
            }
        }
        if row_offset != self.row_size {
            return None;
        }
        result
    }
}

fn cstr(bytes: &[u8], start: usize) -> Option<&[u8]> {
    let rest = bytes.get(start..)?;
    let end = rest.iter().position(|&b| b == 0)?;
    Some(&rest[..end])
}

#[cfg(test)]
mod tests;
