//! Custom character skins: DFF/TXD pairs the players drop into
//! `<game>/sa-coop/skins/`, packed into `sa-coop/skins.img`, which the game
//! loads through a line in data/gta.dat. In game they're loaded into the
//! "special character" slots by a short internal name (script text labels hold
//! at most 7 characters), derived from the file name so every PC agrees.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const SKINS_DIR: &str = "sa-coop/skins";
pub const SKINS_IMG: &str = "sa-coop/skins.img";
pub const SKINS_LIST: &str = "sa-coop/skins.txt";
/// gta.dat line (paths there are relative to the game folder, Windows style)
pub const GTA_DAT_LINE: &str = "IMG SA-COOP\\SKINS.IMG";

#[derive(Clone, Debug, PartialEq)]
pub struct Skin {
    /// file name without extension, as the player named it
    pub name: String,
    pub dff: PathBuf,
    pub txd: PathBuf,
}

/// 7-character name used inside the game ("c" + 6 hex digits).
pub fn internal_name(name: &str) -> String {
    let mut h: u32 = 0x811c9dc5;
    for b in name.to_ascii_lowercase().bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    format!("c{:06x}", h & 0xFF_FFFF)
}

/// DFF + TXD pairs (same base name) in `dir`.
pub fn scan(dir: &Path) -> Vec<Skin> {
    let mut out = vec![];
    let Ok(rd) = fs::read_dir(dir) else { return out };
    let files: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    for f in &files {
        let ext = f.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if ext != "dff" {
            continue;
        }
        let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
        let txd = files.iter().find(|t| {
            t.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("txd"))
                && t.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case(&stem))
        });
        if let Some(txd) = txd {
            out.push(Skin { name: stem, dff: f.clone(), txd: txd.clone() });
        }
    }
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    out
}

/// Write a version-2 IMG archive holding `files` (name, bytes).
pub fn write_img(path: &Path, files: &[(String, Vec<u8>)]) -> io::Result<()> {
    const SECTOR: usize = 2048;
    let header_len = 8 + files.len() * 32;
    let mut offset = header_len.div_ceil(SECTOR);
    let mut dir = Vec::with_capacity(header_len);
    dir.extend_from_slice(b"VER2");
    dir.extend_from_slice(&(files.len() as u32).to_le_bytes());
    for (name, data) in files {
        let sectors = data.len().div_ceil(SECTOR).max(1);
        if sectors > u16::MAX as usize {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{name} is too big")));
        }
        dir.extend_from_slice(&(offset as u32).to_le_bytes());
        dir.extend_from_slice(&(sectors as u16).to_le_bytes());
        dir.extend_from_slice(&0u16.to_le_bytes());
        let mut n = [0u8; 24];
        let b = name.as_bytes();
        n[..b.len().min(23)].copy_from_slice(&b[..b.len().min(23)]);
        dir.extend_from_slice(&n);
        offset += sectors;
    }
    let mut f = fs::File::create(path)?;
    f.write_all(&dir)?;
    f.write_all(&vec![0u8; header_len.div_ceil(SECTOR) * SECTOR - header_len])?;
    for (_, data) in files {
        f.write_all(data)?;
        let pad = data.len().div_ceil(SECTOR).max(1) * SECTOR - data.len();
        f.write_all(&vec![0u8; pad])?;
    }
    Ok(())
}

/// Entry names in an IMG v2 archive.
pub fn read_img_names(path: &Path) -> io::Result<Vec<String>> {
    let d = fs::read(path)?;
    if d.len() < 8 || &d[..4] != b"VER2" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not an IMG v2 archive"));
    }
    let n = u32::from_le_bytes(d[4..8].try_into().unwrap()) as usize;
    let mut out = vec![];
    for i in 0..n {
        let o = 8 + i * 32;
        if o + 32 > d.len() {
            break;
        }
        let raw = &d[o + 8..o + 32];
        let end = raw.iter().position(|&c| c == 0).unwrap_or(24);
        out.push(String::from_utf8_lossy(&raw[..end]).into_owned());
    }
    Ok(out)
}

/// Pack every skin from the skins folder, and those other players shared, into skins.img, write skins.txt
/// ("name<TAB>internal" per line) and make sure gta.dat loads the archive.
/// Returns the installed skins. The game must be restarted to see changes.
pub fn install(game_root: &Path) -> io::Result<Vec<Skin>> {
    let dir = game_root.join(SKINS_DIR);
    fs::create_dir_all(&dir)?;
    let mut skins = scan(&dir);
    for s in crate::shared::skins(game_root) {
        if !skins.iter().any(|m| m.name.eq_ignore_ascii_case(&s.name)) {
            skins.push(s);
        }
    }
    let mut files = vec![];
    let mut list = String::new();
    for s in &skins {
        let id = internal_name(&s.name);
        files.push((format!("{id}.dff"), fs::read(&s.dff)?));
        files.push((format!("{id}.txd"), fs::read(&s.txd)?));
        list.push_str(&format!("{}\t{id}\n", s.name));
    }
    if skins.is_empty() {
        let _ = fs::remove_file(game_root.join(SKINS_LIST));
        return Ok(skins);
    }
    // a game that's running keeps the file it opened
    let tmp = game_root.join(SKINS_IMG).with_extension("img.new");
    write_img(&tmp, &files)?;
    fs::rename(&tmp, game_root.join(SKINS_IMG))?;
    fs::write(game_root.join(SKINS_LIST), list)?;
    ensure_gta_dat(game_root)?;
    Ok(skins)
}

/// Add the skins archive to data/gta.dat (keeping a one-time backup).
pub fn ensure_gta_dat(game_root: &Path) -> io::Result<bool> {
    let p = game_root.join("data").join("gta.dat");
    let text = String::from_utf8_lossy(&fs::read(&p)?).into_owned();
    if text.lines().any(|l| l.trim().eq_ignore_ascii_case(GTA_DAT_LINE)) {
        return Ok(false);
    }
    let backup = game_root.join("data").join("gta.dat.sa-coop-backup");
    if !backup.exists() {
        fs::copy(&p, &backup)?;
    }
    // Next to the other IMG lines, so it's loaded with them.
    let mut lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
    let at = lines.iter().rposition(|l| l.trim_start().to_ascii_uppercase().starts_with("IMG ")).map(|i| i + 1).unwrap_or(0);
    lines.insert(at, GTA_DAT_LINE.to_string());
    fs::write(&p, lines.join("\r\n") + "\r\n")?;
    Ok(true)
}

/// Installed skins: (name, internal name), from skins.txt.
pub fn installed(game_root: &Path) -> Vec<(String, String)> {
    fs::read_to_string(game_root.join(SKINS_LIST))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('\t').map(|(a, b)| (a.trim().to_string(), b.trim().to_string())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn img_round_trip_and_names() {
        let dir = std::env::temp_dir().join(format!("sacoop-skins-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(SKINS_DIR)).unwrap();
        fs::create_dir_all(dir.join("data")).unwrap();
        fs::write(dir.join("data/gta.dat"), "IMG DATA\\PATHS\\CARREC.IMG\r\nIMG MODELS\\CUTSCENE.IMG\r\nCOLFILE 0 MODELS\\COLL\\WEAPONS.COL\r\n").unwrap();
        fs::write(dir.join(SKINS_DIR).join("Goku.DFF"), vec![1u8; 5000]).unwrap();
        fs::write(dir.join(SKINS_DIR).join("goku.txd"), vec![2u8; 100]).unwrap();
        fs::write(dir.join(SKINS_DIR).join("lonely.dff"), vec![3u8; 10]).unwrap(); // no txd: skipped
        let skins = install(&dir).unwrap();
        assert_eq!(skins.len(), 1);
        let id = internal_name("Goku");
        assert_eq!(id.len(), 7);
        assert_eq!(id, internal_name("goku"));
        assert_eq!(read_img_names(&dir.join(SKINS_IMG)).unwrap(), vec![format!("{id}.dff"), format!("{id}.txd")]);
        let img = fs::read(dir.join(SKINS_IMG)).unwrap();
        assert_eq!(img.len() % 2048, 0);
        // dff starts at sector 1, 3 sectors long; txd right after
        assert_eq!(u32::from_le_bytes(img[8..12].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(img[12..14].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(img[40..44].try_into().unwrap()), 4);
        assert_eq!(img[2048], 1);
        assert_eq!(img[4 * 2048], 2);
        assert_eq!(installed(&dir), vec![("Goku".to_string(), id)]);
        let dat = fs::read_to_string(dir.join("data/gta.dat")).unwrap();
        let lines: Vec<&str> = dat.lines().collect();
        assert_eq!(lines[2], GTA_DAT_LINE);
        assert!(!ensure_gta_dat(&dir).unwrap(), "line added twice");
        assert!(dir.join("data/gta.dat.sa-coop-backup").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
