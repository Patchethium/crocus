//! Layered PSD decoding (via the `psd` crate) and PSDToolKit naming-rule evaluation.
use crate::compositor::{BlendMode, ImageFrame, LayerInput, LayerStyle, Transform};
use std::{
    collections::{hash_map::DefaultHasher, BTreeMap, HashMap, HashSet},
    fs,
    hash::{Hash, Hasher},
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

fn next_layer_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub fn is_psd_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("psd"))
}

/// PSDToolKit `!` prefix: forces a layer or group to remain always visible.
pub fn is_forced_on(name: &str) -> bool {
    name.starts_with('!')
}

/// PSDToolKit `*` prefix: groups sibling layers/folders into a mutually exclusive radio set.
pub fn is_radio(name: &str) -> bool {
    name.starts_with('*')
}

/// Returns the user-facing name, stripping PSDToolKit's leading `!` or `*` when rules are active.
pub fn display_name(name: &str, rules: bool) -> &str {
    if !rules {
        return name;
    }
    let trimmed = name
        .strip_prefix('!')
        .or_else(|| name.strip_prefix('*'))
        .unwrap_or(name);
    if trimmed.is_empty() {
        name
    } else {
        trimmed
    }
}

#[derive(Clone, Debug)]
pub struct PsdLayerData {
    /// Full-canvas BGRA8 straight-alpha frame (`0x0` when the layer has empty bounds).
    pub frame: Arc<ImageFrame>,
    /// Process-unique ID for GPU texture caching.
    pub layer_id: u64,
    pub thumbnail: rune::NativeSurface,
    pub blend: BlendMode,
    pub clip_to_below: bool,
}

#[derive(Clone, Debug)]
pub struct PsdNode {
    /// Stable hierarchical path key used for `layerOverrides` persistence.
    pub key: String,
    pub name: String,
    pub parent: Option<usize>,
    /// Child node indices in bottom-to-top Photoshop order.
    pub children: Vec<usize>,
    pub depth: usize,
    pub default_visible: bool,
    pub opacity: f64,
    pub is_group: bool,
    pub layer: Option<PsdLayerData>,
}

/// Decoded PSD document held in runtime state (outside `.crocus` JSON).
#[derive(Clone, Debug)]
pub struct PsdDocument {
    pub width: u32,
    pub height: u32,
    pub nodes: Vec<PsdNode>,
    /// Top-level node indices in bottom-to-top Photoshop order.
    pub roots: Vec<usize>,
    /// Flattened composite image stored in the PSD (used for thumbnails and layerless PSDs).
    pub merged: Arc<ImageFrame>,
}

impl PsdDocument {
    /// Apply the procedural pose to a copy, never to a layer key.
    pub fn rendered_overrides(
        &self,
        obj: &crate::project::Object,
        at: i64,
        fps: f64,
    ) -> BTreeMap<String, bool> {
        let mut map = obj.psd_overrides(at).unwrap().clone();
        let crate::project::ObjectKind::Psd {
            psd_toolkit_rules: rules,
            ..
        } = &obj.kind
        else {
            return map;
        };
        let Some(b) = obj.blink() else { return map };
        let Some(key) = b.pose((at - obj.start).clamp(0, obj.duration - 1), fps) else {
            return map;
        };
        if !self.blink_compatible(&b, *rules) {
            return map;
        }
        for path in b.poses.iter().flatten() {
            map.insert(path.clone(), path == key);
        }
        if *rules {
            let node = self.nodes.iter().find(|n| n.key == key).unwrap();
            if is_radio(&node.name) {
                for sibling in &self.nodes {
                    if sibling.parent == node.parent && is_radio(&sibling.name) {
                        map.insert(sibling.key.clone(), sibling.key == key);
                    }
                }
            }
        }
        map
    }

    pub fn blink_compatible(&self, b: &crate::project::Blink, rules: bool) -> bool {
        b.poses.iter().flatten().all(|key| {
            self.nodes
                .iter()
                .any(|n| n.key == *key && !(rules && is_forced_on(&n.name)))
                && !b.poses.iter().flatten().any(|other| {
                    other
                        .strip_prefix(key)
                        .is_some_and(|suffix| suffix.starts_with('/'))
                })
        })
    }

    /// Flatten the same stack for the inspector, timeline and export.
    pub fn inputs(
        &self,
        overrides: &BTreeMap<String, bool>,
        rules: bool,
        generation: u64,
    ) -> Vec<LayerInput<'_>> {
        if self.layer_count() == 0 {
            return vec![LayerInput::from_frame(
                None,
                &self.merged,
                Transform::default(),
                LayerStyle::default(),
            )];
        }
        self.visible_layers(overrides, rules)
            .into_iter()
            .map(|(ld, opacity)| {
                LayerInput::from_frame(
                    Some((layer_cache_slot(ld.layer_id), generation)),
                    &ld.frame,
                    Transform {
                        opacity,
                        ..Default::default()
                    },
                    LayerStyle {
                        blend: ld.blend,
                        clip_to_below: ld.clip_to_below,
                        ..Default::default()
                    },
                )
            })
            .collect()
    }

    /// Returns the number of leaf layers.
    pub fn layer_count(&self) -> usize {
        self.nodes.iter().filter(|n| !n.is_group).count()
    }

    /// Returns node indices in top-to-bottom display order (matching Photoshop's Layers panel).
    pub fn display_order(&self) -> Vec<usize> {
        let mut out = Vec::with_capacity(self.nodes.len());
        fn visit(doc: &PsdDocument, list: &[usize], out: &mut Vec<usize>) {
            for &idx in list.iter().rev() {
                out.push(idx);
                if !doc.nodes[idx].children.is_empty() {
                    visit(doc, &doc.nodes[idx].children, out);
                }
            }
        }
        visit(self, &self.roots, &mut out);
        out
    }

    /// Computes each node's local visibility (before multiplying by ancestor visibility),
    /// applying PSDToolKit `!` and `*` rules when `rules` is enabled.
    pub fn resolve_local_visibility(
        &self,
        overrides: &BTreeMap<String, bool>,
        rules: bool,
    ) -> Vec<bool> {
        let mut local: Vec<bool> = self
            .nodes
            .iter()
            .map(|n| overrides.get(&n.key).copied().unwrap_or(n.default_visible))
            .collect();
        if !rules {
            return local;
        }
        for (i, node) in self.nodes.iter().enumerate() {
            if is_forced_on(&node.name) {
                local[i] = true;
            }
        }
        let apply_radio = |siblings: &[usize], local: &mut [bool]| {
            let radio: Vec<usize> = siblings
                .iter()
                .copied()
                .filter(|&i| is_radio(&self.nodes[i].name))
                .collect();
            if radio.len() <= 1 {
                return;
            }
            // Prefer an explicitly enabled radio sibling (topmost first), else topmost default-on.
            let chosen = radio
                .iter()
                .rev()
                .copied()
                .find(|&i| overrides.get(&self.nodes[i].key) == Some(&true))
                .or_else(|| radio.iter().rev().copied().find(|&i| local[i]));
            for i in radio {
                local[i] = chosen == Some(i);
            }
        };
        apply_radio(&self.roots, &mut local);
        for node in &self.nodes {
            if !node.children.is_empty() {
                apply_radio(&node.children, &mut local);
            }
        }
        local
    }

    /// Toggles `node_idx` in `overrides` respecting PSDToolKit rules.
    /// Returns `true` when visibility actually changed.
    pub fn toggle_node(
        &self,
        node_idx: usize,
        overrides: &mut BTreeMap<String, bool>,
        rules: bool,
    ) -> bool {
        let Some(node) = self.nodes.get(node_idx) else {
            return false;
        };
        if rules && is_forced_on(&node.name) {
            return false;
        }
        let local = self.resolve_local_visibility(overrides, rules);
        if rules && is_radio(&node.name) {
            if local[node_idx] {
                return false;
            }
            let siblings = match node.parent {
                Some(p) => &self.nodes[p].children,
                None => &self.roots,
            };
            for &s in siblings {
                if is_radio(&self.nodes[s].name) {
                    overrides.insert(self.nodes[s].key.clone(), s == node_idx);
                }
            }
            return true;
        }
        let next = !local[node_idx];
        if next == node.default_visible {
            overrides.remove(&node.key);
        } else {
            overrides.insert(node.key.clone(), next);
        }
        true
    }

    /// Collects visible leaf layers in bottom-to-top compositing order with effective opacity.
    pub fn visible_layers<'a>(
        &'a self,
        overrides: &BTreeMap<String, bool>,
        rules: bool,
    ) -> Vec<(&'a PsdLayerData, f64)> {
        let local = self.resolve_local_visibility(overrides, rules);
        let mut out = Vec::new();
        fn visit<'a>(
            doc: &'a PsdDocument,
            list: &[usize],
            local: &[bool],
            parent_opacity: f64,
            out: &mut Vec<(&'a PsdLayerData, f64)>,
        ) {
            for &idx in list {
                if !local[idx] {
                    continue;
                }
                let node = &doc.nodes[idx];
                let opacity = (parent_opacity * node.opacity).clamp(0.0, 1.0);
                if opacity <= 0.0 {
                    continue;
                }
                if node.is_group {
                    visit(doc, &node.children, local, opacity, out);
                } else if let Some(layer) = &node.layer {
                    if layer.frame.width > 0 && layer.frame.height > 0 {
                        out.push((layer, opacity));
                    }
                }
            }
        }
        visit(self, &self.roots, &local, 1.0, &mut out);
        out
    }
}

/// Computes a stable hash of a PSD object's layer-visibility configuration for GPU caching.
pub fn config_hash(overrides: &BTreeMap<String, bool>, rules: bool) -> u64 {
    let mut h = DefaultHasher::new();
    rules.hash(&mut h);
    for (k, v) in overrides {
        k.hash(&mut h);
        v.hash(&mut h);
    }
    h.finish().max(1)
}

fn rgba_to_bgra(mut rgba: Vec<u8>) -> Vec<u8> {
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    rgba
}

fn map_blend_mode(debug_name: &str) -> BlendMode {
    match debug_name {
        "Multiply" => BlendMode::Multiply,
        "Screen" => BlendMode::Screen,
        "Overlay" => BlendMode::Overlay,
        "LinearDodge" => BlendMode::Add,
        "Darken" => BlendMode::Darken,
        "Lighten" => BlendMode::Lighten,
        "Difference" => BlendMode::Difference,
        "SoftLight" => BlendMode::SoftLight,
        _ => BlendMode::Normal,
    }
}

pub fn decode_psd(path: &Path) -> Result<PsdDocument, String> {
    let bytes = fs::read(path).map_err(|e| format!("Could not read PSD: {e}"))?;
    let psd = psd::Psd::from_bytes(&bytes).map_err(|e| format!("Could not parse PSD: {e}"))?;
    let width = psd.width();
    let height = psd.height();
    if width == 0 || height == 0 {
        return Err("PSD file has empty dimensions".into());
    }
    let merged = Arc::new(ImageFrame::new(width, height, rgba_to_bgra(psd.rgba())));

    let mut nodes: Vec<PsdNode> = Vec::new();
    let mut group_to_node: HashMap<u32, usize> = HashMap::new();
    for &gid in psd.group_ids_in_order() {
        let Some(group) = psd.groups().get(&gid) else {
            continue;
        };
        let idx = nodes.len();
        group_to_node.insert(gid, idx);
        nodes.push(PsdNode {
            key: String::new(),
            name: group.name().to_owned(),
            parent: None,
            children: Vec::new(),
            depth: 0,
            default_visible: group.visible(),
            opacity: group.opacity() as f64 / 255.0,
            is_group: true,
            layer: None,
        });
    }
    // Resolve group parent indices.
    for (&gid, &idx) in &group_to_node {
        if let Some(pid) = psd.groups()[&gid].parent_id() {
            nodes[idx].parent = group_to_node.get(&pid).copied();
        }
    }

    let mut roots: Vec<usize> = Vec::new();
    let mut attached: HashSet<usize> = HashSet::new();

    fn ensure_attached(
        idx: usize,
        nodes: &mut [PsdNode],
        roots: &mut Vec<usize>,
        attached: &mut HashSet<usize>,
    ) {
        if attached.contains(&idx) {
            return;
        }
        if let Some(p) = nodes[idx].parent {
            ensure_attached(p, nodes, roots, attached);
            nodes[p].children.push(idx);
        } else {
            roots.push(idx);
        }
        attached.insert(idx);
    }

    // `psd` 0.3.5 reverses the file's bottom-to-top layer records, so `psd.layers()` is
    // top-to-bottom. Iterate in reverse to build true bottom-to-top compositing order.
    for layer in psd.layers().iter().rev() {
        let parent = layer
            .parent_id()
            .and_then(|pid| group_to_node.get(&pid).copied());
        let frame = if layer.width() > 0 && layer.height() > 0 {
            let expected = width as usize * height as usize * 4;
            let raw = layer.rgba();
            if raw.len() == expected {
                Arc::new(ImageFrame::new(width, height, rgba_to_bgra(raw)))
            } else {
                Arc::new(ImageFrame::new(0, 0, Vec::new()))
            }
        } else {
            Arc::new(ImageFrame::new(0, 0, Vec::new()))
        };
        let blend_name = format!("{:?}", layer.blend_mode());
        let idx = nodes.len();
        nodes.push(PsdNode {
            key: String::new(),
            name: layer.name().to_owned(),
            parent,
            children: Vec::new(),
            depth: 0,
            default_visible: layer.visible(),
            opacity: layer.opacity() as f64 / 255.0,
            is_group: false,
            layer: Some(PsdLayerData {
                frame,
                layer_id: next_layer_id(),
                thumbnail: rune::NativeSurface::new(),
                blend: map_blend_mode(&blend_name),
                clip_to_below: layer.is_clipping_mask(),
            }),
        });
        ensure_attached(idx, &mut nodes, &mut roots, &mut attached);
    }

    // Attach any remaining empty groups in file order.
    for &gid in psd.group_ids_in_order() {
        if let Some(&idx) = group_to_node.get(&gid) {
            ensure_attached(idx, &mut nodes, &mut roots, &mut attached);
        }
    }

    // Assign nesting depth and unique hierarchical path keys.
    fn assign_keys(list: &[usize], prefix: &str, depth: usize, nodes: &mut [PsdNode]) {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for &idx in list {
            let base_name = if nodes[idx].name.is_empty() {
                "Layer".to_owned()
            } else {
                nodes[idx].name.replace('/', "\\")
            };
            let n = counts.entry(base_name.clone()).or_insert(0);
            *n += 1;
            let segment = if *n == 1 {
                base_name
            } else {
                format!("{base_name}#{n}")
            };
            let key = if prefix.is_empty() {
                segment
            } else {
                format!("{prefix}/{segment}")
            };
            nodes[idx].depth = depth;
            nodes[idx].key = key.clone();
            let children = nodes[idx].children.clone();
            assign_keys(&children, &key, depth + 1, nodes);
        }
    }
    assign_keys(&roots, "", 0, &mut nodes);

    Ok(PsdDocument {
        width,
        height,
        nodes,
        roots,
        merged,
    })
}

/// GPU source cache slot for an individual PSD leaf layer.
pub const fn layer_cache_slot(layer_id: u64) -> u64 {
    (1u64 << 62) | (layer_id & ((1u64 << 61) - 1))
}

/// GPU source cache slot for a flattened PSD instance keyed by source ID and variant.
pub fn flattened_cache_slot(source_id: u64, variant: u64) -> u64 {
    let mut h = DefaultHasher::new();
    source_id.hash(&mut h);
    variant.hash(&mut h);
    (1u64 << 61) | (h.finish() & ((1u64 << 60) - 1))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn red_layer() -> PsdDocument {
        let merged = Arc::new(ImageFrame::new(4, 4, [0, 0, 255, 255].repeat(16)));
        let mut node = mock_node("Red", "Red", true, false);
        node.layer = Some(PsdLayerData {
            frame: merged.clone(),
            layer_id: next_layer_id(),
            thumbnail: rune::NativeSurface::new(),
            blend: BlendMode::Normal,
            clip_to_below: false,
        });
        PsdDocument {
            width: 4,
            height: 4,
            nodes: vec![node],
            roots: vec![0],
            merged,
        }
    }

    pub(crate) fn two_poses() -> PsdDocument {
        let mut doc = red_layer();
        let mut closed = mock_node("Green", "Green", false, false);
        closed.layer = Some(PsdLayerData {
            frame: Arc::new(ImageFrame::new(4, 4, [0, 255, 0, 255].repeat(16))),
            layer_id: next_layer_id(),
            thumbnail: rune::NativeSurface::new(),
            blend: BlendMode::Normal,
            clip_to_below: false,
        });
        doc.nodes.push(closed);
        doc.roots.push(1);
        doc
    }

    fn mock_node(name: &str, key: &str, default_visible: bool, is_group: bool) -> PsdNode {
        PsdNode {
            key: key.into(),
            name: name.into(),
            parent: None,
            children: Vec::new(),
            depth: 0,
            default_visible,
            opacity: 1.0,
            is_group,
            layer: None,
        }
    }

    #[test]
    fn psdtoolkit_rules_force_and_radio_groups() {
        let mut nodes = vec![
            mock_node("!Base", "!Base", false, false),
            mock_node("*Smile", "Face/*Smile", true, false),
            mock_node("*Sad", "Face/*Sad", true, false),
            mock_node("Hat", "Hat", false, false),
            mock_node("Face", "Face", true, true),
        ];
        nodes[1].parent = Some(4);
        nodes[2].parent = Some(4);
        nodes[4].children = vec![1, 2]; // bottom-to-top: *Sad is topmost
        let doc = PsdDocument {
            width: 4,
            height: 4,
            nodes,
            roots: vec![0, 3, 4],
            merged: Arc::new(ImageFrame::new(4, 4, vec![0; 64])),
        };
        let mut overrides = BTreeMap::new();

        // With rules on: !Base is forced ON; only topmost *Sad is active among * siblings.
        let local = doc.resolve_local_visibility(&overrides, true);
        assert_eq!(local, vec![true, false, true, false, true]);

        // Toggling !Base is a no-op while rules are enabled.
        assert!(!doc.toggle_node(0, &mut overrides, true));

        // Selecting *Smile turns *Sad off and *Smile on.
        assert!(doc.toggle_node(1, &mut overrides, true));
        let local = doc.resolve_local_visibility(&overrides, true);
        assert_eq!(local[1], true);
        assert_eq!(local[2], false);

        // Selecting already-active *Smile is a no-op.
        assert!(!doc.toggle_node(1, &mut overrides, true));

        // Normal layer Hat toggles freely.
        assert!(doc.toggle_node(3, &mut overrides, true));
        assert!(doc.resolve_local_visibility(&overrides, true)[3]);

        // With rules off: !Base can be turned off and follows default (false), and both * can be toggled independently.
        let local_off = doc.resolve_local_visibility(&overrides, false);
        assert_eq!(local_off[0], false);
        assert!(doc.toggle_node(2, &mut overrides, false));
        let local_off2 = doc.resolve_local_visibility(&overrides, false);
        assert_eq!(local_off2[1], true);
        assert_eq!(local_off2[2], true);
    }

    #[test]
    fn psd_object_serializes_and_flattens_on_gpu_with_transparent_background() {
        use crate::{
            compositor::{HeadlessCompositor, LayerInput, LayerStyle, Transform},
            project::{Object, ObjectKind, Project, Source, SourceId},
            storage,
        };

        // Build a 4x4 PSD-like two-layer stack: left-half opaque red + full-canvas green (clipped to red).
        let mut red_bgra = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..2 {
                let i = (y * 4 + x) * 4;
                red_bgra[i..i + 4].copy_from_slice(&[0, 0, 255, 255]);
            }
        }
        let mut green_bgra = Vec::with_capacity(4 * 4 * 4);
        for _ in 0..16 {
            green_bgra.extend_from_slice(&[0, 200, 0, 255]);
        }
        let red = ImageFrame::new(4, 4, red_bgra);
        let green = ImageFrame::new(4, 4, green_bgra);
        let mut blue_bg = Vec::with_capacity(4 * 4 * 4);
        for _ in 0..16 {
            blue_bg.extend_from_slice(&[255, 0, 0, 255]);
        }
        let bg = ImageFrame::new(4, 4, blue_bg);

        let mut hc = HeadlessCompositor::new().unwrap();
        let slot = flattened_cache_slot(1, 42);
        hc.prepare_composite_source(
            slot,
            42,
            4,
            4,
            &[
                LayerInput::from_frame(None, &red, Transform::default(), LayerStyle::default()),
                LayerInput::from_frame(
                    None,
                    &green,
                    Transform::default(),
                    LayerStyle {
                        clip_to_below: true,
                        ..Default::default()
                    },
                ),
            ],
        );
        let mut out = Vec::new();
        hc.render_bgra(
            4,
            4,
            &[
                LayerInput::from_frame(None, &bg, Transform::default(), LayerStyle::default()),
                LayerInput::from_cached(slot, 4, 4, Transform::default(), LayerStyle::default()),
            ],
            &mut out,
        )
        .unwrap();
        // Left half: green clipped to red. Right half: transparent in flattened PSD -> blue bg shows through.
        assert_eq!(&out[0..4], &[0, 200, 0, 255]);
        assert_eq!(&out[8..12], &[255, 0, 0, 255]);

        // Project JSON round-trip preserves ObjectKind::Psd, rules flag, and overrides.
        let mut overrides = BTreeMap::new();
        overrides.insert("Face/*Smile".into(), true);
        let mut project = Project::default();
        project.sources.insert(
            SourceId(1),
            Source {
                path: "char.psd".into(),
            },
        );
        project.tracks[0].objects.push(Object {
            keyframes: vec![],
            id: "psd-1".into(),
            group: None,
            start: 0,
            duration: 60,
            kind: ObjectKind::Psd {
                source: SourceId(1),

                layer_keys: vec![],
                psd_toolkit_rules: false,
                layer_overrides: overrides.clone(),
            },
            effects: vec![],
        });
        let json = serde_json::to_string(&project).unwrap();
        let parsed = storage::parse_project(&json).unwrap();
        assert_eq!(
            parsed.tracks[0].objects[0].kind,
            ObjectKind::Psd {
                source: SourceId(1),

                layer_keys: vec![],
                psd_toolkit_rules: false,
                layer_overrides: overrides,
            }
        );
    }
}
