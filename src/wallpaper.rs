use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, SystemTime},
};

use serde_json::Value;

use crate::{
    color::Rgb,
    controller::Frame,
    error::Error,
    outer::OuterLed,
    reactive::{SourceHandle, SourceState},
    stream::FrameSender,
};

const MATUGEN_ROLES: [&str; 10] = [
    "primary",
    "secondary",
    "tertiary",
    "primaryContainer",
    "secondaryContainer",
    "tertiaryContainer",
    "error",
    "outline",
    "surfaceVariant",
    "background",
];

const SKWD_KEYS: [&str; 7] = [
    "primary",
    "tertiary",
    "outline",
    "surfaceVariant",
    "background",
    "surfaceContainer",
    "surface",
];

const PYWAL_KEYS: [&str; 12] = [
    "color4", "color5", "color2", "color1", "color3", "color6", "color9", "color10", "color12",
    "color13", "color11", "color14",
];

#[derive(Clone, Debug)]
pub struct Palette {
    pub source: String,
    pub path: PathBuf,
    pub colors: Vec<Rgb>,
}

impl Palette {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(
            |err| {
                Error::Palette(
                    format!(
                        "failed to read {}: {err}",
                        path.display()
                    ),
                )
            },
        )?;
        let colors = parse_palette_text(&text)?;
        let source = detect_source(
            path, &text,
        );
        Ok(
            Self {
                source,
                path: path.to_path_buf(),
                colors,
            },
        )
    }

    pub fn discover(source: Option<&str>) -> Result<Self, Error> {
        let mode = source.unwrap_or("auto");
        let candidates = candidate_paths(mode)?;
        let mut tried = 0usize;
        for path in candidates {
            if !path.is_file() {
                continue;
            }
            tried += 1;
            if let Ok(palette) = Self::load(&path) {
                return Ok(palette);
            }
        }
        Err(
            Error::Palette(
                format!(
                    "no usable wallpaper palette found for source {mode} ({tried} candidate files checked)"
                ),
            ),
        )
    }

    pub fn frame(&self) -> Frame {
        let first = self.colors[0];
        let mut frame = Frame::default().with_gpu(first);
        for (index, led) in OuterLed::NAMED.iter().enumerate() {
            let color = self.colors[(index + 1) % self.colors.len()];
            frame.outer[led.index()] = Some(color);
        }
        frame
    }
}

/// Watch a palette file and push a new frame whenever it changes.
pub fn watch(
    path: impl Into<PathBuf>,
    sender: FrameSender,
    interval: Duration,
) -> Result<SourceHandle, Error> {
    if interval.is_zero() {
        return Err(Error::InvalidArgument("wallpaper watch interval must be positive".to_owned()));
    }
    let path = path.into();
    let state = SourceState::new();
    let worker_state = state.clone();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let mut last_meta = file_meta(&path);
    let thread = thread::Builder::new()
        .name("omen-rgb-wallpaper".to_owned())
        .spawn(
            move || {
                loop {
                    match stop_rx.recv_timeout(interval) {
                        Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                    let meta = file_meta(&path);
                    if meta == last_meta {
                        continue;
                    }
                    last_meta = meta;
                    match Palette::load(&path) {
                        Ok(palette) => {
                            worker_state.clear_error();
                            sender.send(palette.frame());
                            worker_state.frame_sent();
                        }
                        Err(err) => worker_state.set_error(err.to_string()),
                    }
                }
            },
        )
        .map_err(Error::Io)?;
    Ok(
        SourceHandle::new(
            move || {
                let _ = stop_tx.send(());
            },
            thread,
            state,
        ),
    )
}

fn file_meta(
    path: &Path,
) -> Option<(
    Option<SystemTime>,
    u64,
)> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok();
    Some(
        (
            modified,
            meta.len(),
        ),
    )
}

fn parse_palette_text(text: &str) -> Result<Vec<Rgb>, Error> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(Error::Palette("palette file is empty".to_owned()));
    }
    let colors = if trimmed.starts_with('{') || trimmed.starts_with('[') {
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|err| Error::Palette(format!("invalid palette JSON: {err}")))?;
        palette_from_value(&value)
    } else {
        parse_hex_lines(trimmed)
    };
    if colors.is_empty() {
        return Err(Error::Palette("no colors found in palette".to_owned()));
    }
    Ok(colors)
}

fn palette_from_value(value: &Value) -> Vec<Rgb> {
    let mut colors = Vec::new();
    if let Some(entry) = value.get("colors") {
        match entry {
            Value::Object(map) =>
                if map.values().any(Value::is_object) {
                    for role in MATUGEN_ROLES {
                        if let Some(color) = map.get(role).and_then(
                            |entry| {
                                matugen_color(
                                    entry, value,
                                )
                            },
                        ) {
                            push_unique(
                                &mut colors,
                                color,
                            );
                        }
                    }
                    if colors.len() < 2 {
                        for entry in map.values() {
                            if let Some(color) = matugen_color(
                                entry, value,
                            ) {
                                push_unique(
                                    &mut colors,
                                    color,
                                );
                            }
                        }
                    }
                } else {
                    for key in PYWAL_KEYS {
                        if let Some(color) =
                            map.get(key).and_then(Value::as_str).and_then(parse_hex)
                        {
                            push_unique(
                                &mut colors,
                                color,
                            );
                        }
                    }
                    if colors.is_empty() {
                        for entry in map.values() {
                            if let Some(color) = entry.as_str().and_then(parse_hex) {
                                push_unique(
                                    &mut colors,
                                    color,
                                );
                            }
                        }
                    }
                },
            Value::Array(items) =>
                for item in items {
                    if let Some(color) = item.as_str().and_then(parse_hex) {
                        push_unique(
                            &mut colors,
                            color,
                        );
                    }
                },
            _ => {}
        }
    }

    if colors.len() < 2 {
        for key in SKWD_KEYS {
            if let Some(color) = value.get(key).and_then(Value::as_str).and_then(parse_hex) {
                push_unique(
                    &mut colors,
                    color,
                );
            }
        }
    }

    if colors.is_empty() {
        for key in ["color4", "color5", "color2", "color1", "color3", "color6"] {
            if let Some(color) = value.get(key).and_then(Value::as_str).and_then(parse_hex) {
                push_unique(
                    &mut colors,
                    color,
                );
            }
        }
    }

    if colors.is_empty()
        && let Some(base16) = value.get("base16")
    {
        collect_hex(
            base16,
            &mut colors,
        );
    }

    if colors.is_empty() {
        collect_hex(
            value,
            &mut colors,
        );
        colors.sort_by(
            |a, b| {
                let (_, sa, va) = a.to_hsv();
                let (_, sb, vb) = b.to_hsv();
                (sb * vb).partial_cmp(&(sa * va)).unwrap_or(std::cmp::Ordering::Equal)
            },
        );
    }

    colors.truncate(16);
    colors
}

fn matugen_color(entry: &Value, root: &Value) -> Option<Rgb> {
    if let Some(color) = entry.as_str().and_then(parse_hex) {
        return Some(color);
    }
    let dark = root.get("is_dark_mode").and_then(Value::as_bool).unwrap_or(true);
    let mode = if dark { "dark" } else { "light" };
    let object = entry
        .get(mode)
        .or_else(|| entry.get("default"))
        .or_else(|| entry.get("light"))
        .or_else(|| entry.get("dark"))?;
    object.get("color").or_else(|| object.get("hex")).and_then(Value::as_str).and_then(parse_hex)
}

fn collect_hex(value: &Value, colors: &mut Vec<Rgb>) {
    match value {
        Value::String(text) =>
            if let Some(color) = parse_hex(text) {
                push_unique(
                    colors, color,
                );
            },
        Value::Array(items) =>
            for item in items {
                collect_hex(
                    item, colors,
                );
            },
        Value::Object(map) =>
            for item in map.values() {
                collect_hex(
                    item, colors,
                );
            },
        _ => {}
    }
}

fn parse_hex_lines(text: &str) -> Vec<Rgb> {
    let mut colors = Vec::new();
    for line in text.lines() {
        let token = line.split_whitespace().next().unwrap_or("");
        if let Some(color) = parse_hex(token) {
            push_unique(
                &mut colors,
                color,
            );
        }
    }
    colors
}

fn parse_hex(text: &str) -> Option<Rgb> {
    let trimmed = text.trim();
    let hex = trimmed
        .strip_prefix('#')
        .or_else(|| trimmed.strip_prefix("0x"))
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        3 => {
            let mut expanded = String::with_capacity(6);
            for ch in hex.chars() {
                expanded.push(ch);
                expanded.push(ch);
            }
            u32::from_str_radix(
                &expanded, 16,
            )
            .ok()
            .map(Rgb::from_hex)
        }
        6 => u32::from_str_radix(
            hex, 16,
        )
        .ok()
        .map(Rgb::from_hex),
        8 => u32::from_str_radix(
            &hex[..6],
            16,
        )
        .ok()
        .map(Rgb::from_hex),
        _ => None,
    }
}

fn push_unique(colors: &mut Vec<Rgb>, color: Rgb) {
    if !colors.contains(&color) {
        colors.push(color);
    }
}

fn detect_source(path: &Path, text: &str) -> String {
    let path_text = path.to_string_lossy();
    if path_text.contains("skwd-wall") {
        return "skwd".to_owned();
    }
    if path_text.contains("wallust") || path_text.contains("/wal/") {
        return "wallust".to_owned();
    }
    if path_text.contains("matugen") {
        return "matugen".to_owned();
    }
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        if value.get("colors").is_some_and(
            |colors| colors.as_object().is_some_and(|map| map.values().any(Value::is_object)),
        ) {
            return "matugen".to_owned();
        }
        if value.get("colors").is_some() {
            return "wallust".to_owned();
        }
        if value.get("primary").is_some() && value.get("tertiary").is_some() {
            return "skwd".to_owned();
        }
    }
    "palette".to_owned()
}

fn candidate_paths(source: &str) -> Result<Vec<PathBuf>, Error> {
    let cache = cache_dir();
    let config = config_dir();
    let data = data_dir();
    let mut paths = Vec::new();
    match source {
        "auto" | "skwd" | "wallust" | "matugen" => {}
        other => {
            return Err(
                Error::InvalidArgument(
                    format!(
                        "unknown wallpaper source: {other} (expected auto, skwd, wallust or matugen)"
                    ),
                ),
            );
        }
    }
    if source == "auto" || source == "skwd" {
        paths.push(cache.join("skwd-wall-v2/colors.json"));
        paths.push(config.join("skwd-wall-v2/colors.json"));
    }
    if source == "auto" || source == "wallust" {
        paths.push(cache.join("wal/colors.json"));
        paths.push(cache.join("wal/colors"));
        paths.push(cache.join("wallust/colors.json"));
        paths.extend(wallust_files(&cache.join("wallust")));
        paths.push(cache.join("wallust/colors"));
    }
    if source == "auto" || source == "matugen" {
        paths.push(cache.join("skwd-wall-v2/matugen/colors.json"));
        paths.push(cache.join("matugen/colors.json"));
        paths.push(config.join("matugen/colors.json"));
        paths.push(data.join("matugen/colors.json"));
        paths.push(config.join("matugen/templates/colors.json"));
    }
    Ok(paths)
}

fn wallust_files(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    let mut result = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            dirs.push(
                (
                    path,
                    meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                ),
            );
        } else if meta.is_file() && path.extension().is_some_and(|ext| ext == "json") {
            result.push(
                (
                    path,
                    meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                ),
            );
        }
    }
    dirs.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    result.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    for (dir, _) in dirs.into_iter().take(8) {
        let Ok(files) = fs::read_dir(&dir) else {
            continue;
        };
        let mut files: Vec<(
            PathBuf,
            SystemTime,
            bool,
        )> = files
            .flatten()
            .filter_map(
                |entry| {
                    let meta = entry.metadata().ok()?;
                    if !meta.is_file() {
                        return None;
                    }
                    let path = entry.path();
                    let name = path.file_name()?.to_string_lossy().to_string();
                    let preferred =
                        name.contains("Dark") || name.ends_with(".json") || name.contains("colors");
                    Some(
                        (
                            path,
                            meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                            preferred,
                        ),
                    )
                },
            )
            .collect();
        files.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.1.cmp(&a.1)));
        for (path, _, _) in files.into_iter().take(8) {
            result.push(
                (
                    path,
                    SystemTime::UNIX_EPOCH,
                ),
            );
        }
    }
    let mut seen = HashSet::new();
    result
        .into_iter()
        .map(|(path, _)| path)
        .filter(|path| seen.insert(path.clone()))
        .take(32)
        .collect()
}

fn cache_dir() -> PathBuf {
    env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(|| PathBuf::from(".cache"))
}

fn config_dir() -> PathBuf {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(|| PathBuf::from(".config"))
}

fn data_dir() -> PathBuf {
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from(".local/share"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skwd_palette_parses_primary_first() {
        let json = r##"{
			"background": "#101014",
			"outline": "#8a8a90",
			"primary": "#ff5500",
			"primaryText": "#ffffff",
			"surface": "#18181c",
			"surfaceContainer": "#202026",
			"surfaceText": "#eeeeee",
			"surfaceVariant": "#303038",
			"tertiary": "#00aaff"
		}"##;
        let colors = parse_palette_text(json).unwrap();
        assert_eq!(
            colors[0],
            Rgb::new(
                255, 85, 0
            )
        );
        assert_eq!(
            colors[1],
            Rgb::new(
                0, 170, 255
            )
        );
        assert_eq!(
            colors[2],
            Rgb::new(
                138, 138, 144
            )
        );
        assert!(!colors.contains(&Rgb::WHITE));
    }

    #[test]
    fn pywal_palette_parses_json_and_plain() {
        let json = r##"{
			"wallpaper": "/tmp/wall.png",
			"background": "#101010",
			"colors": {
				"color0": "#101010", "color1": "#cc241d", "color2": "#98971a",
				"color3": "#d79921", "color4": "#458588", "color5": "#b16286",
				"color6": "#689d6a", "color7": "#a89984"
			}
		}"##;
        let colors = parse_palette_text(json).unwrap();
        assert_eq!(
            colors[0],
            Rgb::new(
                0x45, 0x85, 0x88
            )
        );
        assert_eq!(
            colors[1],
            Rgb::new(
                0xb1, 0x62, 0x86
            )
        );
        assert!(
            colors.contains(
                &Rgb::new(
                    0xcc, 0x24, 0x1d
                )
            )
        );

        let plain = "#ff0000\n#00ff00\n#0000ff\n";
        let colors = parse_palette_text(plain).unwrap();
        assert_eq!(
            colors,
            vec![
                Rgb::new(
                    255, 0, 0
                ),
                Rgb::new(
                    0, 255, 0
                ),
                Rgb::new(
                    0, 0, 255
                )
            ]
        );
    }

    #[test]
    fn matugen_palette_prefers_mode_roles() {
        let json = r##"{
			"is_dark_mode": true,
			"colors": {
				"primary": {
					"dark": {"color": "#80d8ff"},
					"light": {"color": "#00658a"},
					"default": {"color": "#0088bb"}
				},
				"secondary": {
					"dark": {"color": "#ff80ab"},
					"light": {"color": "#8a0040"}
				},
				"tertiary": {
					"dark": {"color": "#a5ff80"},
					"light": {"color": "#2a6a00"}
				}
			},
			"palettes": {
				"primary": {"40": "#0088bb"}
			}
		}"##;
        let colors = parse_palette_text(json).unwrap();
        assert_eq!(
            colors[0],
            Rgb::new(
                0x80, 0xd8, 0xff
            )
        );
        assert_eq!(
            colors[1],
            Rgb::new(
                0xff, 0x80, 0xab
            )
        );
        assert_eq!(
            colors[2],
            Rgb::new(
                0xa5, 0xff, 0x80
            )
        );
    }

    #[test]
    fn frame_maps_primary_to_gpu_and_cycles_leds() {
        let palette = Palette {
            source: "test".to_owned(),
            path: PathBuf::from("test.json"),
            colors: vec![
                Rgb::new(
                    1, 2, 3,
                ),
                Rgb::new(
                    4, 5, 6,
                ),
                Rgb::new(
                    7, 8, 9,
                ),
            ],
        };
        let frame = palette.frame();
        assert_eq!(
            frame.gpu,
            Some(
                Rgb::new(
                    1, 2, 3
                )
            )
        );
        for (index, &led) in OuterLed::NAMED.iter().enumerate() {
            assert_eq!(
                frame.outer(led),
                Some(palette.colors[(index + 1) % 3])
            );
        }
    }

    #[test]
    fn single_color_palette_is_solid() {
        let palette = Palette {
            source: "test".to_owned(),
            path: PathBuf::from("test.json"),
            colors: vec![Rgb::new(
                9, 8, 7,
            )],
        };
        assert_eq!(
            palette.frame(),
            Frame::solid(
                Rgb::new(
                    9, 8, 7
                )
            )
        );
    }

    #[test]
    fn hex_variants_and_invalid_input() {
        assert_eq!(
            parse_hex("#abc"),
            Some(
                Rgb::new(
                    0xaa, 0xbb, 0xcc
                )
            )
        );
        assert_eq!(
            parse_hex("0x112233"),
            Some(
                Rgb::new(
                    0x11, 0x22, 0x33
                )
            )
        );
        assert_eq!(
            parse_hex("#11223344"),
            Some(
                Rgb::new(
                    0x11, 0x22, 0x33
                )
            )
        );
        assert_eq!(
            parse_hex("not-a-color"),
            None
        );
        assert!(parse_palette_text("not json or hex").is_err());
        assert!(parse_palette_text("{}").is_err());
    }
}
