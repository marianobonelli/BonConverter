//! Index of the files in the chosen folder, built with a SINGLE walk of the
//! tree. Walking the whole tree once per format goes unnoticed on a fast
//! disk, but on a USB drive or a network folder each walk costs seconds. So
//! the tree is walked once and each format filters this index.

use std::path::{Path, PathBuf};

use walkdir::WalkDir;

/// Folders that never hold monitor data and that on a USB drive are usually
/// protected (Windows) or full of junk files (macOS). Also BonConverter's
/// default output folder: it holds already converted shapes, which don't
/// need to be walked again.
const SKIPPED_DIRS: &[&str] = &[
    "$recycle.bin",
    "system volume information",
    ".trashes",
    ".spotlight-v100",
    ".fseventsd",
    ".temporaryitems",
    ".git",
    "bonconverter_salida",
];

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub path: PathBuf,
    /// Lowercase file name, for case-insensitive comparisons (FAT32 and the
    /// monitors mix `L0.TXT`, `l0.txt`, ...).
    pub name_lower: String,
}

impl FileEntry {
    /// Lowercase extension, without the dot ("" if there is none).
    pub fn ext(&self) -> &str {
        match self.name_lower.rfind('.') {
            Some(i) if i > 0 => &self.name_lower[i + 1..],
            _ => "",
        }
    }

    pub fn parent(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new(""))
    }
}

#[derive(Debug, Default)]
pub struct FileIndex {
    pub root: PathBuf,
    /// Sorted by path, so that detection is deterministic.
    pub files: Vec<FileEntry>,
    /// Folders or files that could not be read (permissions, USB drive
    /// unplugged halfway, ...). Reported in the UI.
    pub unreadable: usize,
}

impl FileIndex {
    pub fn build(root: &Path) -> FileIndex {
        let mut files = Vec::new();
        let mut unreadable = 0usize;
        let walker = WalkDir::new(root).into_iter().filter_entry(|e| {
            if e.depth() == 0 || !e.file_type().is_dir() {
                return true;
            }
            let name = e.file_name().to_string_lossy().to_lowercase();
            !SKIPPED_DIRS.contains(&name.as_str())
        });
        for entry in walker {
            let entry = match entry {
                Ok(e) => e,
                Err(_) => {
                    unreadable += 1;
                    continue;
                }
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let name_lower = entry.file_name().to_string_lossy().to_lowercase();
            // "._FILE": metadata that macOS leaves when copying to a FAT USB
            // drive. It has the same extension as the original and is not data.
            if name_lower.starts_with("._") {
                continue;
            }
            files.push(FileEntry { path: entry.into_path(), name_lower });
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        FileIndex { root: root.to_path_buf(), files, unreadable }
    }

    pub fn with_ext<'a>(&'a self, ext: &'a str) -> impl Iterator<Item = &'a FileEntry> + 'a {
        self.files.iter().filter(move |f| f.ext() == ext)
    }

    pub fn named<'a>(&'a self, name_lower: &'a str) -> impl Iterator<Item = &'a FileEntry> + 'a {
        self.files.iter().filter(move |f| f.name_lower == name_lower)
    }
}

/// Reads the first `max` bytes of a file (or all of it, if it is smaller).
pub fn read_head(path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut buf = Vec::with_capacity(max.min(1 << 20));
    file.by_ref().take(max as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Reads the last `max` bytes of a file (or all of it, if it is smaller).
pub fn read_tail(path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let len = file.seek(SeekFrom::End(0))?;
    let start = len.saturating_sub(max as u64);
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    file.read_to_end(&mut buf)?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_system_dirs_output_dir_and_macos_metadata() {
        let dir = std::env::temp_dir().join(format!("bonconverter-fsindex-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("field").join("sub")).unwrap();
        std::fs::create_dir_all(dir.join("System Volume Information")).unwrap();
        std::fs::create_dir_all(dir.join("BonConverter_salida")).unwrap();
        std::fs::write(dir.join("field").join("WorkReg.TXT"), "x").unwrap();
        std::fs::write(dir.join("field").join("._WorkReg.TXT"), "x").unwrap();
        std::fs::write(dir.join("field").join("sub").join("a.GBD"), "x").unwrap();
        std::fs::write(dir.join("System Volume Information").join("b.gbd"), "x").unwrap();
        std::fs::write(dir.join("BonConverter_salida").join("c.gbd"), "x").unwrap();

        let index = FileIndex::build(&dir);
        let mut names: Vec<&str> = index.files.iter().map(|f| f.name_lower.as_str()).collect();
        names.sort();
        assert_eq!(names, vec!["a.gbd", "workreg.txt"]);
        assert_eq!(index.with_ext("gbd").count(), 1);
        assert_eq!(index.named("workreg.txt").count(), 1);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn head_and_tail() {
        let dir = std::env::temp_dir().join(format!("bonconverter-fsindex-ht-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("x.bin");
        std::fs::write(&f, b"0123456789").unwrap();
        assert_eq!(read_head(&f, 3).unwrap(), b"012");
        assert_eq!(read_tail(&f, 3).unwrap(), b"789");
        assert_eq!(read_tail(&f, 100).unwrap(), b"0123456789");
        std::fs::remove_dir_all(&dir).ok();
    }
}
