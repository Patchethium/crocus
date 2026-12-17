//! Project persistence, validation, relative path resolution, atomic saves and crash recovery.
use crate::project::{ObjectKind, Project, Rational, BLINK, EASING};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::Write,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub const CURRENT_VERSION: u32 = 1;
const AUTOSAVE_EXT: &str = "crocus-autosave";
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecoveryData {
    pub saved_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<PathBuf>,
    pub project: Project,
}

pub fn parse_project(text: &str) -> Result<Project, String> {
    let value: serde_json::Value = serde_json::from_str(text)
        .map_err(|e| format!("Damaged project file (invalid JSON): {e}"))?;
    parse_project_value(value)
}

pub fn parse_project_value(value: serde_json::Value) -> Result<Project, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "Damaged project file: expected a JSON object at the root.".to_owned())?;
    let raw_version = obj.get("version").and_then(|v| v.as_u64()).ok_or_else(|| {
        "Damaged project file: missing or invalid integer \"version\" field.".to_owned()
    })?;
    let version = u32::try_from(raw_version)
        .map_err(|_| format!("Unsupported project version {raw_version}."))?;
    if version == 0 {
        return Err(format!(
            "Invalid project version 0. Expected version {CURRENT_VERSION}."
        ));
    }
    if version > CURRENT_VERSION {
        return Err(format!(
            "Unsupported project version {version} (this build supports up to version {CURRENT_VERSION}). Upgrade Crocus to open this file."
        ));
    }
    let migrated = migrate(value, version)?;
    let project: Project = serde_json::from_value(migrated)
        .map_err(|e| format!("Damaged project file (schema mismatch): {e}"))?;
    validate_project(&project)?;
    Ok(project)
}

fn migrate(mut value: serde_json::Value, version: u32) -> Result<serde_json::Value, String> {
    if version < CURRENT_VERSION {
        return Err(format!(
            "No migration path from project version {version} to {CURRENT_VERSION}."
        ));
    }
    // Early PSD prototypes stored the blink settings directly on the clip.
    for track in value
        .get_mut("tracks")
        .and_then(|v| v.as_array_mut())
        .into_iter()
        .flatten()
    {
        for clip in track
            .get_mut("objects")
            .and_then(|v| v.as_array_mut())
            .into_iter()
            .flatten()
        {
            if clip.get("type").and_then(|v| v.as_str()) != Some("psd") {
                continue;
            }
            let Some(clip) = clip.as_object_mut() else {
                continue;
            };
            let Some(mut blink) = clip.remove("blink").filter(|v| !v.is_null()) else {
                continue;
            };
            let enabled = blink
                .as_object_mut()
                .and_then(|params| params.remove("enabled"))
                .ok_or_else(|| "Invalid PSD blink settings.".to_owned())?;
            let effects = clip
                .entry("effects")
                .or_insert_with(|| serde_json::json!([]));
            if let Some(list) = effects.as_array_mut() {
                list.push(
                    serde_json::json!({"id":BLINK,"type":BLINK,"enabled":enabled,"params":blink}),
                );
            }
        }
    }
    Ok(value)
}

pub fn validate_project(project: &Project) -> Result<(), String> {
    if project.version != CURRENT_VERSION {
        return Err(format!(
            "Project version {} does not match supported version {CURRENT_VERSION}.",
            project.version
        ));
    }
    let s = project.settings;
    if !(1..=65536).contains(&s.width) || !(1..=65536).contains(&s.height) {
        return Err(format!(
            "Invalid project dimensions {}×{}. Width and height must be between 1 and 65536.",
            s.width, s.height
        ));
    }
    if s.rate.0 <= 0 || s.rate.1 <= 0 || !(1.0..=1000.0).contains(&s.fps()) {
        return Err(format!(
            "Invalid project frame rate {}/{}. Frame rate must be between 1 and 1000 fps.",
            s.rate.0, s.rate.1
        ));
    }
    if !(8000..=384000).contains(&s.audio) {
        return Err(format!(
            "Invalid audio sample rate {} Hz. Expected between 8000 and 384000 Hz.",
            s.audio
        ));
    }
    validate_effects("project", &project.effects)?;

    let mut prev_marker: Option<i64> = None;
    for &m in &project.markers {
        if m < 0 {
            return Err(format!("Marker frame {m} cannot be negative."));
        }
        if let Some(prev) = prev_marker {
            if m <= prev {
                return Err(format!(
                    "Markers must be strictly sorted and unique (found {m} after {prev})."
                ));
            }
        }
        prev_marker = Some(m);
    }

    let mut track_ids = BTreeSet::new();
    let mut object_ids = BTreeSet::new();
    let zero = Rational::from_integer(0);

    for track in &project.tracks {
        if track.id.trim().is_empty() {
            return Err("Track has an empty ID.".into());
        }
        if !track_ids.insert(track.id.as_str()) {
            return Err(format!("Duplicate track ID \"{}\".", track.id));
        }
        validate_effects(&format!("track \"{}\"", track.id), &track.effects)?;

        let mut ordered: Vec<_> = track.objects.iter().collect();
        ordered.sort_by_key(|o| o.start);
        let mut prev_end = 0i64;
        for obj in ordered {
            if obj.id.trim().is_empty() {
                return Err(format!(
                    "Track \"{}\" contains an object with an empty ID.",
                    track.id
                ));
            }
            if !object_ids.insert(obj.id.as_str()) {
                return Err(format!("Duplicate object ID \"{}\".", obj.id));
            }
            if obj.start < 0 || obj.duration < 1 {
                return Err(format!(
                    "Object \"{}\" has invalid timing (start {}, duration {}).",
                    obj.id, obj.start, obj.duration
                ));
            }
            for kind in [
                BLINK,
                EASING,
                crate::visual::COLOR,
                crate::visual::LUT,
                crate::visual::WARP,
            ] {
                let mut matching = obj.effects.iter().filter(|e| e.kind == kind);
                if matching.next().is_none() {
                    continue;
                }
                let valid = match kind {
                    BLINK => {
                        matches!(obj.kind, ObjectKind::Psd { .. })
                            && obj.blink().is_some_and(|b| b.valid())
                    }
                    _ => obj.supports_animation(),
                };
                if !valid || matching.next().is_some() {
                    return Err(format!("Invalid {kind} effect on object {:?}.", obj.id));
                }
            }
            if let ObjectKind::Psd { layer_keys, .. } = &obj.kind {
                if layer_keys.windows(2).any(|p| p[0].frame >= p[1].frame) {
                    return Err(format!(
                        "PSD layer keys must be strictly ordered on object {:?}.",
                        obj.id
                    ));
                }
            }
            if !obj.keyframes.is_empty()
                && (!obj.supports_animation()
                    || obj.keyframes.windows(2).any(|w| w[0].frame >= w[1].frame)
                    || obj.keyframes.iter().any(|k| {
                        let t = k.transform;
                        !k.easing.valid()
                            || k.section.is_some_and(|part| !part.valid())
                            || t.scale_x < 0.
                            || t.scale_y < 0.
                            || !(0.0..=1.0).contains(&t.opacity)
                    }))
            {
                return Err(format!(
                    "Invalid transform keyframes on object \"{}\".",
                    obj.id
                ));
            }
            if obj.start < prev_end {
                return Err(format!(
                    "Track \"{}\" has overlapping objects around frame {}.",
                    track.id, obj.start
                ));
            }
            prev_end = obj.end();
            match &obj.kind {
                ObjectKind::Video(p) | ObjectKind::Audio(p) => {
                    if !project.sources.contains_key(&p.source) {
                        return Err(format!(
                            "Object \"{}\" references unknown source \"{}\".",
                            obj.id,
                            String::from(p.source)
                        ));
                    }
                    if p.source_start < zero {
                        return Err(format!("Object \"{}\" has a negative sourceStart.", obj.id));
                    }
                    if p.speed <= zero {
                        return Err(format!(
                            "Object \"{}\" must have a positive playback speed.",
                            obj.id
                        ));
                    }
                }
                ObjectKind::Image { source } | ObjectKind::Psd { source, .. } => {
                    if !project.sources.contains_key(source) {
                        return Err(format!(
                            "Image object \"{}\" references unknown source \"{}\".",
                            obj.id,
                            String::from(*source)
                        ));
                    }
                }
                ObjectKind::Text { .. } | ObjectKind::Shape { .. } | ObjectKind::Adjustment => {}
            }
            validate_effects(&format!("object \"{}\"", obj.id), &obj.effects)?;
        }
    }
    Ok(())
}

fn validate_effects(owner: &str, effects: &[crate::project::Effect]) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    for effect in effects {
        if effect.kind == crate::visual::LUT {
            if let Some(look) = effect.params.get("look") {
                let valid = match look.as_str() {
                    Some("Custom") => effect.cube.is_some(),
                    Some(name) => crate::visual::LOOKS.contains(&name),
                    None => false,
                };
                if !valid {
                    return Err(format!("Unknown or missing LUT on {owner}."));
                }
            }
        }
        for p in crate::visual::controls(&effect.kind) {
            if let Some(value) = effect.params.get(p.key) {
                if !value
                    .as_i64()
                    .is_some_and(|v| (i64::from(p.min)..=i64::from(p.max)).contains(&v))
                {
                    return Err(format!("Invalid {} on {owner}.", p.title));
                }
            }
        }
        if effect
            .cube
            .as_ref()
            .is_some_and(|cube| effect.kind != crate::visual::LUT || !cube.valid())
        {
            return Err(format!("Invalid 3D LUT on {owner}."));
        }
        if effect.id.trim().is_empty() {
            return Err(format!("Effect on {owner} has an empty ID."));
        }
        if !ids.insert(effect.id.as_str()) {
            return Err(format!("Duplicate effect ID \"{}\" on {owner}.", effect.id));
        }
        if effect.kind.trim().is_empty() {
            return Err(format!(
                "Effect \"{}\" on {owner} has an empty type.",
                effect.id
            ));
        }
    }
    Ok(())
}

pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !matches!(
                    out.components().next_back(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn abs_normalized(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    // Canonicalize the deepest existing ancestor so symlinks (e.g. /var -> /private/var) match.
    let mut existing = joined.as_path();
    let mut suffix = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        suffix.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            break;
        };
        existing = parent;
    }
    let mut base = fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf());
    for part in suffix.into_iter().rev() {
        base.push(part);
    }
    normalize_lexical(&base)
}

pub fn relative_path(target: &Path, base_dir: &Path) -> PathBuf {
    let target_abs = abs_normalized(target);
    let base_abs = abs_normalized(base_dir);
    let t_comps: Vec<_> = target_abs.components().collect();
    let b_comps: Vec<_> = base_abs.components().collect();

    let mut common = 0;
    while common < t_comps.len() && common < b_comps.len() && t_comps[common] == b_comps[common] {
        common += 1;
    }
    if common == 0 {
        return target_abs;
    }
    let mut rel = PathBuf::new();
    for _ in common..b_comps.len() {
        rel.push("..");
    }
    for comp in &t_comps[common..] {
        rel.push(comp);
    }
    if rel.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        rel
    }
}

pub fn prepare_for_save(project: &Project, project_path: &Path) -> Project {
    let mut out = project.clone();
    out.prune_trailing_empty_tracks();
    if let Some(dir) = project_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        for source in out.sources.values_mut() {
            source.path = relative_path(&source.path, dir);
        }
    }
    out
}

pub fn resolve_loaded_paths(project: &mut Project, project_path: &Path) {
    let base_dir = project_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(abs_normalized);
    if let Some(dir) = base_dir {
        for source in project.sources.values_mut() {
            if source.path.is_relative() {
                source.path = normalize_lexical(&dir.join(&source.path));
            }
        }
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        return Err(format!(
            "Cannot save to {}: parent directory does not exist.",
            path.display()
        ));
    }
    if path.is_dir() {
        return Err(format!(
            "Cannot save to {}: target is a directory.",
            path.display()
        ));
    }
    let stem = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("project");
    let pid = std::process::id();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{stem}.{pid}.{seq}.tmp"));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Failed to write {}: {err}", path.display()));
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "Failed to replace {} atomically: {err}",
            path.display()
        ));
    }
    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

pub fn save_project(project: &Project, path: &Path) -> Result<(), String> {
    validate_project(project)?;
    let portable = prepare_for_save(project, path);
    let mut json = serde_json::to_string_pretty(&portable)
        .map_err(|e| format!("Failed to serialize project: {e}"))?;
    json.push('\n');
    atomic_write(path, json.as_bytes())
}

pub fn load_project(path: &Path) -> Result<Project, String> {
    let text =
        fs::read_to_string(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let mut project = parse_project(&text)?;
    resolve_loaded_paths(&mut project, path);
    Ok(project)
}

pub fn autosave_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("CROCUS_AUTOSAVE_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("crocus").join("autosave");
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("crocus")
            .join("autosave");
    }
    std::env::temp_dir().join("crocus-autosave")
}

pub fn session_autosave_path(dir: &Path, session_id: &str) -> PathBuf {
    dir.join(format!("session-{session_id}.{AUTOSAVE_EXT}"))
}

pub fn write_autosave(
    autosave_path: &Path,
    project_path: Option<&Path>,
    project: &Project,
) -> Result<(), String> {
    if let Some(parent) = autosave_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create autosave directory: {e}"))?;
    }
    let saved_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let data = RecoveryData {
        saved_at,
        project_path: project_path.map(Path::to_path_buf),
        project: project.clone(),
    };
    let json =
        serde_json::to_vec(&data).map_err(|e| format!("Failed to serialize autosave: {e}"))?;
    atomic_write(autosave_path, &json)
}

pub fn remove_autosave(path: &Path) {
    let _ = fs::remove_file(path);
}

pub fn find_latest_recovery(dir: &Path, ignore: Option<&Path>) -> Option<(PathBuf, RecoveryData)> {
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<(PathBuf, RecoveryData)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if ignore.is_some_and(|p| p == path) {
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some(AUTOSAVE_EXT) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(data) = serde_json::from_str::<RecoveryData>(&text) else {
            continue;
        };
        if validate_project(&data.project).is_err() {
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|(_, cur)| data.saved_at >= cur.saved_at)
        {
            best = Some((path, data));
        }
    }
    best
}

pub fn next_free_id(project: &Project) -> u64 {
    let mut max_id = project.sources.keys().map(|id| id.0).max().unwrap_or(0);
    let mut scan = |s: &str| {
        let digits: String = s
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if let Ok(n) = digits.parse::<u64>() {
            max_id = max_id.max(n);
        }
    };
    for track in &project.tracks {
        scan(&track.id);
        for obj in &track.objects {
            scan(&obj.id);
            if let Some(g) = &obj.group {
                scan(g);
            }
        }
    }
    max_id + 1
}

pub fn is_project_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("crocus"))
}
