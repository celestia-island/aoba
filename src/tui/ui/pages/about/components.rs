use anyhow::Result;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use crate::{tui::ui::components::kv_pairs_to_lines, utils::i18n::lang};

#[derive(Default, Clone)]
pub struct RepoManifest {
    pub full_name: String,
    pub version: String,
    pub authors: String,
    pub repo: String,
    pub license: String,
    pub deps: Vec<(String, String)>,
    pub license_map: HashMap<String, String>,
}

static ABOUT_CACHE: OnceLock<Arc<Mutex<RepoManifest>>> = OnceLock::new();

#[allow(clippy::too_many_lines)]
pub(crate) fn init_about_cache() -> Arc<Mutex<RepoManifest>> {
    const ABOUT_TOML: &str = include_str!(concat!(env!("OUT_DIR"), "/res/about_cache.toml"));

    if let Some(v) = ABOUT_CACHE.get() {
        return v.clone();
    }

    let mut cache = RepoManifest::default();

    match toml::from_str::<toml::Value>(ABOUT_TOML) {
        Ok(val) => {
            if let Some(pkg) = val.get("package") {
                if let Some(n) = pkg.get("name").and_then(|v| v.as_str()) {
                    cache.full_name = n.to_string();
                }
                if let Some(ver) = pkg.get("version").and_then(|v| v.as_str()) {
                    cache.version = ver.to_string();
                }
                if let Some(a) = pkg.get("authors").and_then(|v| v.as_array()) {
                    let auth_str = a
                        .iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    cache.authors = auth_str;
                }
                if let Some(repo) = pkg.get("repository").and_then(|v| v.as_str()) {
                    cache.repo = repo.to_string();
                }
                if let Some(lic) = pkg.get("license").and_then(|v| v.as_str()) {
                    cache.license = lic.to_string();
                }
            }

            let mut added = Vec::new();
            if let Some(deps) = val.get("deps").and_then(|v| v.as_array()) {
                for dep in deps {
                    if let Some(dep_map) = dep.as_table() {
                        if let (Some(name), Some(version)) = (
                            dep_map.get("name").and_then(|v| v.as_str()),
                            dep_map.get("version").and_then(|v| v.as_str()),
                        ) {
                            cache.deps.push((name.to_string(), version.to_string()));
                            added.push(name.to_string());
                            if let Some(lic) = dep_map.get("license").and_then(|v| v.as_str()) {
                                cache.license_map.insert(name.to_string(), lic.to_string());
                            }
                        }
                    }
                }
            }

            if let Some(deps2) = val.get("dependencies").and_then(|v| v.as_array()) {
                for dep in deps2 {
                    if let Some(dep_map) = dep.as_table() {
                        if let (Some(name), Some(version)) = (
                            dep_map.get("name").and_then(|v| v.as_str()),
                            dep_map.get("version").and_then(|v| v.as_str()),
                        ) {
                            if !added.iter().any(|added_name| added_name == name) {
                                cache.deps.push((name.to_string(), version.to_string()));
                                added.push(name.to_string());
                            }
                            if let Some(lic) = dep_map.get("license").and_then(|v| v.as_str()) {
                                cache.license_map.insert(name.to_string(), lic.to_string());
                            }
                        }
                    }
                }
            }

            if let Some(lmap) = val.get("license_map").and_then(|v| v.as_table()) {
                for (k, v) in lmap {
                    if let Some(s) = v.as_str() {
                        cache
                            .license_map
                            .entry(k.clone())
                            .or_insert_with(|| s.to_string());
                    }
                }
            }
        }
        Err(err) => {
            log::error!("Failed to parse about_cache.toml: {err}");
        }
    }

    if cache.full_name.trim().is_empty() {
        if let Some(name) = option_env!("CARGO_PKG_NAME") {
            if !name.trim().is_empty() {
                cache.full_name = name.to_string();
            }
        }
    }

    if cache.version.trim().is_empty() {
        if let Some(version) = option_env!("CARGO_PKG_VERSION") {
            if !version.trim().is_empty() {
                cache.version = version.to_string();
            }
        }
    }

    if cache.authors.trim().is_empty() {
        if let Some(authors_env) = option_env!("CARGO_PKG_AUTHORS") {
            let formatted = authors_env
                .split(':')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            if !formatted.is_empty() {
                cache.authors = formatted;
            }
        }
    }

    if cache.repo.trim().is_empty() {
        if let Some(repo) = option_env!("CARGO_PKG_REPOSITORY") {
            if !repo.trim().is_empty() {
                cache.repo = repo.to_string();
            }
        }
    }

    if cache.license.trim().is_empty() {
        if let Some(license) = option_env!("CARGO_PKG_LICENSE") {
            if !license.trim().is_empty() {
                cache.license = license.to_string();
            }
        }
    }

    let arc = Arc::new(Mutex::new(cache));
    if ABOUT_CACHE.set(arc.clone()).is_err() {
        log::warn!("Failed to set ABOUT_CACHE, use default value instead");
        return Arc::new(Mutex::new(RepoManifest::default()));
    }
    arc
}

/// Render about content on right panel. Reads Cargo.toml at repo root and shows package and deps.
///
/// Render the about details (label/value pairs) into lines. This can be used both for
/// the entry preview and the full about subpage.
pub fn render_about_page_manifest_lines(app_snapshot: &RepoManifest) -> Result<Vec<Line<'static>>> {
    let mut out: Vec<Line> = Vec::new();

    out.push(Line::from(lang().about.welcome.clone()));
    out.push(Line::from(Span::raw("")));

    let base_pairs: Vec<(String, String)> = vec![
        (lang().about.version.clone(), app_snapshot.version.clone()),
        (lang().about.authors.clone(), app_snapshot.authors.clone()),
        (lang().about.repository.clone(), app_snapshot.repo.clone()),
        (lang().about.license.clone(), app_snapshot.license.clone()),
    ];

    let mut base_kv_lines = kv_pairs_to_lines(&base_pairs, 5);
    out.append(&mut base_kv_lines);

    if !app_snapshot.deps.is_empty() {
        out.push(Line::from(Span::raw("")));
        out.push(Line::from(Span::styled(
            lang().about.dependencies_license_list.clone(),
            ratatui::style::Style::default().add_modifier(ratatui::style::Modifier::BOLD),
        )));

        let max_name_w = app_snapshot
            .deps
            .iter()
            .map(|(n, _)| UnicodeWidthStr::width(n.as_str()))
            .max()
            .unwrap_or(0usize);
        for (name, decl) in &app_snapshot.deps {
            let license = app_snapshot
                .license_map
                .get(name)
                .map_or("-", std::string::String::as_str);
            let name_w = UnicodeWidthStr::width(name.as_str());
            let pad = max_name_w.saturating_sub(name_w);
            let padded_name = format!("  {}{}", name, " ".repeat(pad));
            let name_span = Span::raw(padded_name);
            let spacer = Span::raw("  ");
            let license_span = Span::styled(
                format!("{decl} ({license})"),
                Style::default().fg(Color::DarkGray),
            );
            out.push(Line::from(vec![name_span, spacer, license_span]));
        }
    }

    Ok(out)
}
