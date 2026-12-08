//! Local junk heuristics: known patterns are marked without asking the model.

use super::context::ext_of;

/// Returns a group label for names that are almost always safe to remove.
pub fn classify(name: &str, path: &str) -> Option<&'static str> {
    let n = name.to_ascii_lowercase();
    let p = path.replace('\\', "/").to_ascii_lowercase();
    if n == "node_modules" || p.contains("/node_modules/") {
        return Some("build");
    }
    if matches!(n.as_str(), "target" | "build" | "dist" | ".next" | ".nuxt" | ".gradle" | ".venv") {
        return Some("build");
    }
    if matches!(n.as_str(), "cache" | "caches" | ".cache" | "cache2" | "code cache" | "gpucache") || p.contains("/cache/") {
        return Some("cache");
    }
    if matches!(n.as_str(), "logs" | "log") || n.ends_with(".log") {
        return Some("logs");
    }
    if matches!(n.as_str(), "tmp" | "temp" | ".tmp") || n.ends_with(".tmp") {
        return Some("temp");
    }
    if matches!(n.as_str(), "trash" | ".trash" | "$recycle.bin" | ".trashes") {
        return Some("trash");
    }
    if n.ends_with(".dmg") || n.ends_with(".pkg") || n.ends_with(".msi") || (n.ends_with(".exe") && p.contains("download")) {
        return Some("old-installer");
    }
    None
}

/// A short, specific label for a known junk item (a translation key).
pub fn reason(name: &str, path: &str) -> &'static str {
    let n = name.to_ascii_lowercase();
    let p = path.replace('\\', "/").to_ascii_lowercase();
    if p.contains("roblox") {
        return "Roblox cache";
    }
    if p.contains("microsoft teams") || p.contains("msteams") {
        return "Microsoft Teams cache";
    }
    if p.contains("hermes") {
        return "Hermes cache";
    }
    if p.contains("unity") {
        return "Unity cache";
    }
    if p.contains("npm") {
        return "npm cache";
    }
    if p.contains("/uv/") || n == "uv" {
        return "uv cache";
    }
    if p.contains("chrome") || p.contains("chromium") || p.contains("firefox") || p.contains("microsoft edge") {
        return "Browser cache";
    }
    if p.contains("vscode") || p.contains("jetbrains") || p.contains("visual studio code") {
        return "Editor cache";
    }
    if n == "node_modules" {
        return "Build dependencies";
    }
    if matches!(n.as_str(), "target" | "build" | "dist" | ".next" | ".nuxt" | ".gradle" | ".venv") {
        return "Build output";
    }
    if matches!(n.as_str(), "logs" | "log") {
        return "Log files";
    }
    if n.ends_with(".log") {
        return "Log file";
    }
    if matches!(n.as_str(), "tmp" | "temp" | ".tmp") {
        return "Temporary files";
    }
    if n.ends_with(".tmp") {
        return "Temporary file";
    }
    if matches!(n.as_str(), "trash" | ".trash" | "$recycle.bin" | ".trashes") {
        return "Trash";
    }
    if n.ends_with(".dmg") || n.ends_with(".pkg") || n.ends_with(".msi") || n.ends_with(".exe") {
        return "Old installer";
    }
    "Cache folder"
}

/// A stable pattern for a name: `*.ext` when it has an extension, else the name.
pub fn pattern_of(name: &str) -> String {
    match ext_of(name) {
        Some(e) => format!("*.{e}"),
        None => name.to_ascii_lowercase(),
    }
}

pub fn matches_learned(name: &str, learned: &[String]) -> bool {
    let n = name.to_ascii_lowercase();
    learned.iter().any(|p| match p.strip_prefix("*.") {
        Some(ext) => n.ends_with(&format!(".{ext}")),
        None => n == *p,
    })
}
