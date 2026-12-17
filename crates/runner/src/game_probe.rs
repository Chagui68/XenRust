//! Inspects an Xbox 360 `.iso`, `default.xex`, or extracted game folder to discover:
//! - Which languages the game actually contains (XEX XDBF/SPA tables + ISO/folder locale files)
//! - Whether the title supports Xbox 360 DLC (`XamContent*` / ISO DLC layout)
//! - Whether the title uses Xbox 360 Avatars (`XamAvatar*` imports)

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use xenrust_iso::Xdvdfs;
use xenrust_kernel::XboxLanguage;
use xenrust_xex::{ImportKind, XexImage};

/// Detected capabilities of one Xbox 360 game in the launcher's library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameCapabilities {
    pub title_id: u32,
    pub supports_dlc: bool,
    pub dlc_reason: String,
    pub uses_avatars: bool,
    pub avatar_reason: String,
    pub languages: Vec<XboxLanguage>,
    pub language_source: String,
}

impl Default for GameCapabilities {
    fn default() -> Self {
        Self {
            title_id: 0,
            supports_dlc: false,
            dlc_reason: "Sin analizar".into(),
            uses_avatars: false,
            avatar_reason: "Sin analizar".into(),
            languages: vec![XboxLanguage::English],
            language_source: "Por defecto".into(),
        }
    }
}

/// Finds a companion `.iso` next to an extracted `default.xex` (`../iso/*.iso`, `../../iso/*.iso`,
/// or `../../../iso/*.iso`), matching `load_xex_from_arg`.
fn find_companion_iso(xex_path: &Path) -> Option<PathBuf> {
    let mut cur = xex_path.parent();
    for _ in 0..3 {
        let dir = cur?;
        if let Ok(rd) = std::fs::read_dir(dir.join("iso")) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("iso")) {
                    return Some(p);
                }
            }
        }
        cur = dir.parent();
    }
    None
}

/// Parses an Xbox 360 XDBF (SPA) resource block and extracts all language IDs that have a
/// non-empty StringTable (`namespace == 3`, `id` in `1..=13`).
pub fn parse_xdbf_languages(data: &[u8]) -> Vec<XboxLanguage> {
    if data.len() < 24 || &data[0..4] != b"XDBF" {
        return Vec::new();
    }
    let entry_count = u32::from_be_bytes([data[12], data[13], data[14], data[15]]) as usize;
    let max_entries = (data.len().saturating_sub(24)) / 18;
    let count = entry_count.min(max_entries).min(4096);
    let mut found = BTreeSet::new();
    for i in 0..count {
        let off = 24 + i * 18;
        let namespace = u16::from_be_bytes([data[off], data[off + 1]]);
        if namespace != 3 {
            continue;
        }
        let id = u64::from_be_bytes([
            data[off + 2],
            data[off + 3],
            data[off + 4],
            data[off + 5],
            data[off + 6],
            data[off + 7],
            data[off + 8],
            data[off + 9],
        ]);
        let length = u32::from_be_bytes([
            data[off + 14],
            data[off + 15],
            data[off + 16],
            data[off + 17],
        ]);
        if length > 0
            && id <= 13
            && let Some(lang) = XboxLanguage::from_xam_id(id as u32)
        {
            found.insert(lang);
        }
    }
    found.into_iter().collect()
}

/// Extracts language hints from a single relative ISO or folder path (skipping `$SystemUpdate`).
fn languages_from_entry_path(rel_path: &str, out: &mut BTreeSet<XboxLanguage>) {
    let norm = rel_path.replace('\\', "/");
    let lower = norm.to_ascii_lowercase();
    if lower.starts_with("$systemupdate") || lower.contains("/$systemupdate") {
        return;
    }
    let parts: Vec<&str> = lower.split('/').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return;
    }
    // 1. Explicit localization parent folders: `AMLoctext/<lang>`, `loc/<lang>`, `lang/<lang>`,
    //    `localization/<lang>`, `languages/<lang>`, `loctext/<lang>`.
    for win in parts.windows(2) {
        let parent = win[0];
        let child = win[1];
        if matches!(
            parent,
            "amloctext" | "loctext" | "loc" | "lang" | "langs" | "languages" | "localization"
        ) && let Some(lang) = XboxLanguage::parse(child)
        {
            out.insert(lang);
        }
    }
    let file = *parts.last().unwrap_or(&"");
    // 2. Kinect speech packs `nuisp<LCID>` (e.g. `nuisp3082` = es-ES, `nuisp1033` = en-US).
    if let Some(lcid) = file.strip_prefix("nuisp")
        && let Some(lang) = XboxLanguage::parse(lcid)
    {
        out.insert(lang);
    }
    // 3. Locale-prefixed config / localization files like `en-US_default_x360.cfg`, `fr-FR_*.cfg`.
    if let Some((prefix, rest)) = file.split_once('_')
        && (prefix.contains('-') || rest.contains("default") || rest.contains("loc"))
        && let Some(lang) = XboxLanguage::parse(prefix)
    {
        out.insert(lang);
    }
    // 4. Filenames like `strings_es.bin`, `text_fr.xml`, `locale_de.dat`.
    if let Some(stem) = file.split('.').next()
        && let Some((head, tail)) = stem.rsplit_once('_')
        && matches!(
            head,
            "strings" | "text" | "loc" | "lang" | "locale" | "menu"
        )
        && let Some(lang) = XboxLanguage::parse(tail)
    {
        out.insert(lang);
    }
}

/// Parses culture tokens from a `cultures.txt` file (e.g., Kinect Sports `AM/AMLoctext/cultures.txt`).
fn languages_from_cultures_text(text: &str, out: &mut BTreeSet<XboxLanguage>) {
    for token in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_') {
        if token.len() >= 2
            && token.len() <= 8
            && let Some(lang) = XboxLanguage::parse(token)
        {
            out.insert(lang);
        }
    }
}

/// Recursively collects relative file/folder paths up to `max_depth`, skipping `$SystemUpdate`.
fn collect_dir_entries(root: &Path, cur: &Path, depth: usize, out: &mut Vec<String>) {
    if depth == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(cur) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case("$SystemUpdate") {
            continue;
        }
        if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
        if path.is_dir() {
            collect_dir_entries(root, &path, depth - 1, out);
        }
    }
}

/// Inspects an ISO, `default.xex`, or game directory and returns detected languages, DLC support,
/// and Xbox 360 Avatar support.
pub fn probe_game(path: &Path) -> Option<GameCapabilities> {
    let target = if path.is_dir() {
        path.join("default.xex")
    } else {
        path.to_path_buf()
    };
    let is_iso = target
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("iso"));

    let mut entry_paths: Vec<String> = Vec::new();
    let mut cultures_blob: Option<String> = None;

    let xex_bytes = if is_iso {
        let mut iso = Xdvdfs::open_file(&target).ok()?;
        for e in iso.entries() {
            entry_paths.push(e.path.clone());
        }
        if let Some(cpath) = entry_paths
            .iter()
            .find(|p| p.to_ascii_lowercase().ends_with("cultures.txt"))
            .cloned()
            && let Ok(bytes) = iso.read_file(&cpath)
        {
            cultures_blob = Some(String::from_utf8_lossy(&bytes).into_owned());
        }
        iso.read_file("default.xex").ok()?
    } else {
        if let Some(parent) = target.parent() {
            collect_dir_entries(parent, parent, 3, &mut entry_paths);
            if let Some(cpath) = entry_paths
                .iter()
                .find(|p| p.to_ascii_lowercase().ends_with("cultures.txt"))
                .cloned()
                && let Ok(text) = std::fs::read_to_string(parent.join(&cpath))
            {
                cultures_blob = Some(text);
            }
        }
        if let Some(iso_path) = find_companion_iso(&target)
            && let Ok(mut iso) = Xdvdfs::open_file(&iso_path)
        {
            for e in iso.entries() {
                entry_paths.push(e.path.clone());
            }
            if cultures_blob.is_none()
                && let Some(cpath) = entry_paths
                    .iter()
                    .find(|p| p.to_ascii_lowercase().ends_with("cultures.txt"))
                    .cloned()
                && let Ok(bytes) = iso.read_file(&cpath)
            {
                cultures_blob = Some(String::from_utf8_lossy(&bytes).into_owned());
            }
        }
        std::fs::read(&target).ok()?
    };

    let xex = XexImage::load(&xex_bytes).ok()?;
    let title_id = xex.header.execution_info.map_or(0, |e| e.title_id);

    // 1. Inspect XAM imports for DLC & Avatars.
    let mut xam_ordinals: BTreeSet<u16> = BTreeSet::new();
    for lib in &xex.import_libraries {
        if lib.name.eq_ignore_ascii_case("xam.xex") {
            for imp in &lib.imports {
                if imp.kind == ImportKind::Function {
                    xam_ordinals.insert(imp.ordinal);
                }
            }
        }
    }

    // DLC support: `XamContentCreateEnumerator` (0x025C), `XamContentAggregateCreateEnumerator`
    // (0x025B), `XamContentGetLicenseMask` (0x0262), or explicit DLC directory inside the ISO.
    let has_content_enum = xam_ordinals.contains(&0x025C) || xam_ordinals.contains(&0x025B);
    let has_license_mask = xam_ordinals.contains(&0x0262);
    let has_iso_dlc_dir = entry_paths.iter().any(|p| {
        let l = p.to_ascii_lowercase();
        l == "dlc"
            || l == "am_dlc"
            || l.starts_with("dlc/")
            || l.starts_with("am_dlc/")
            || l.contains("/dlc/")
    });
    let supports_dlc = has_content_enum || has_license_mask || has_iso_dlc_dir;
    let dlc_reason = if has_iso_dlc_dir && has_content_enum {
        "Detectado: XamContentCreateEnumerator + estructura DLC en ISO".into()
    } else if has_license_mask {
        "Detectado: XamContentGetLicenseMask / XamContentCreateEnumerator".into()
    } else if has_content_enum {
        "Detectado: XamContentCreateEnumerator (paquetes STFS)".into()
    } else if has_iso_dlc_dir {
        "Detectado: carpeta de soporte DLC dentro del ISO".into()
    } else {
        "Este juego no importa APIs de contenido descargable (XamContent)".into()
    };

    // Avatar support: `XamAvatar*` imports (`0x05DC..=0x05F5`).
    let avatar_imports = xam_ordinals.range(0x05DC..=0x05F5).count();
    let has_avatar_pack = entry_paths
        .iter()
        .any(|p| p.to_ascii_lowercase().contains("avatarassetpack"));
    let uses_avatars = avatar_imports > 0;
    let avatar_reason = if avatar_imports > 0 && has_avatar_pack {
        format!("Requiere Avatar Xbox 360 ({avatar_imports} APIs XamAvatar + AvatarAssetPack)")
    } else if avatar_imports > 0 {
        format!("Requiere Avatar Xbox 360 ({avatar_imports} APIs XamAvatar en default.xex)")
    } else {
        "Este título no usa avatares del sistema Xbox 360".into()
    };

    // 2. Language detection: combine XEX XDBF/SPA string tables + ISO/folder locale paths.
    let mut lang_set: BTreeSet<XboxLanguage> = BTreeSet::new();
    let mut sources: Vec<&'static str> = Vec::new();

    // A) XEX embedded SPA/XDBF resource (usually named `<TITLEID>`).
    let mut xdbf_hits = 0usize;
    for res in &xex.header.resources {
        if let Some(slice) = xex.guest_slice(res.address, res.size as usize) {
            let langs = parse_xdbf_languages(slice);
            if !langs.is_empty() {
                xdbf_hits += langs.len();
                lang_set.extend(langs);
            }
        }
    }
    if xdbf_hits > 0 {
        sources.push("XEX (XDBF/SPA)");
    }

    // B) ISO / folder localization directories, configs, and Kinect speech packs.
    let before_fs = lang_set.len();
    for p in &entry_paths {
        languages_from_entry_path(p, &mut lang_set);
    }
    if let Some(text) = &cultures_blob {
        languages_from_cultures_text(text, &mut lang_set);
    }
    if lang_set.len() > before_fs || cultures_blob.is_some() {
        sources.push(if is_iso { "ISO" } else { "Archivos del juego" });
    }

    let languages: Vec<XboxLanguage> = if lang_set.is_empty() {
        vec![XboxLanguage::English]
    } else {
        XboxLanguage::ALL
            .iter()
            .copied()
            .filter(|l| lang_set.contains(l))
            .collect()
    };
    let language_source = if sources.is_empty() {
        "Idioma base (sin tablas adicionales detectadas)".into()
    } else {
        format!("{} ({} idiomas)", sources.join(" + "), languages.len())
    };

    Some(GameCapabilities {
        title_id,
        supports_dlc,
        dlc_reason,
        uses_avatars,
        avatar_reason,
        languages,
        language_source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_languages_from_iso_paths_and_speech_packs() {
        let mut set = BTreeSet::new();
        for p in [
            "AM/AMLoctext/es-es/loctext/olympus_frontend_default_gtb",
            "AM/AMLoctext/pt-br/loctext/olympus_frontend_default_gtb",
            "AM/AMLoctext/jp/loctext/olympus_frontend_default_gtb",
            "en-US_default_x360.cfg",
            "fr-FR_default_x360.cfg",
            "nuisp1031",
            "nuisp3082",
            "$SystemUpdate/L.dash.xex.media.xzp",
        ] {
            languages_from_entry_path(p, &mut set);
        }
        assert!(set.contains(&XboxLanguage::Spanish));
        assert!(set.contains(&XboxLanguage::Portuguese));
        assert!(set.contains(&XboxLanguage::Japanese));
        assert!(set.contains(&XboxLanguage::English));
        assert!(set.contains(&XboxLanguage::French));
        assert!(set.contains(&XboxLanguage::German));
    }

    #[test]
    fn parses_xdbf_string_table_language_ids() {
        // Minimal synthetic XDBF header with 2 string tables: English (1) and Spanish (5).
        let mut buf = Vec::new();
        buf.extend_from_slice(b"XDBF");
        buf.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        buf.extend_from_slice(&2u32.to_be_bytes()); // entry_table_length
        buf.extend_from_slice(&2u32.to_be_bytes()); // entry_count
        buf.extend_from_slice(&0u32.to_be_bytes()); // free_table_length
        buf.extend_from_slice(&0u32.to_be_bytes()); // free_count
        for lang_id in [1u64, 5u64] {
            buf.extend_from_slice(&3u16.to_be_bytes()); // StringTable namespace
            buf.extend_from_slice(&lang_id.to_be_bytes());
            buf.extend_from_slice(&0u32.to_be_bytes());
            buf.extend_from_slice(&64u32.to_be_bytes()); // non-zero length
        }
        assert_eq!(
            parse_xdbf_languages(&buf),
            vec![XboxLanguage::English, XboxLanguage::Spanish]
        );
    }
}
