//! Quicklisp Dist Index Parser, Automatic Network Fetcher & Archive Extractor (`#![forbid(unsafe_code)]`).
//!
//! Parses official Quicklisp/Ultralisp dist metadata (`quicklisp.txt`, `releases.txt`, `systems.txt`),
//! resolves transitive system dependencies, downloads `.tgz` archives via `curl`, extracts them
//! via `tar` into `<RUCLO_HOME>/dists/quicklisp/software/`, and registers extracted directories on
//! `ASDF:*CENTRAL-REGISTRY*`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DEFAULT_DIST_URL: &str = "https://beta.quicklisp.org/dist/quicklisp.txt";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuicklispDistInfo {
    pub name: String,
    pub version: String,
    pub system_index_url: String,
    pub release_index_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuicklispRelease {
    pub project: String,
    pub url: String,
    pub size: u64,
    pub file_md5: String,
    pub content_sha1: String,
    pub prefix: String,
    pub system_files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuicklispSystem {
    pub project: String,
    pub system_file: String,
    pub system_name: String,
    pub dependencies: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct QuicklispDist {
    pub info: Option<QuicklispDistInfo>,
    pub releases: HashMap<String, QuicklispRelease>,
    pub systems: HashMap<String, QuicklispSystem>,
}

/// Resolve the RUCLO cache/home directory (`$RUCLO_HOME`, else `$HOME/.ruclo`, else `.ruclo`).
pub fn ruclo_home_dir() -> PathBuf {
    if let Ok(p) = std::env::var("RUCLO_HOME")
        && !p.trim().is_empty()
    {
        return PathBuf::from(p);
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join(".ruclo");
    }
    PathBuf::from(".ruclo")
}

/// Parse Quicklisp `quicklisp.txt` / `distinfo.txt` key-value metadata.
pub fn parse_distinfo(text: &str) -> Result<QuicklispDistInfo, String> {
    let mut name = String::from("quicklisp");
    let mut version = String::new();
    let mut system_index_url = String::new();
    let mut release_index_url = String::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            match key {
                "name" => name = val.to_string(),
                "version" => version = val.to_string(),
                "system-index-url" => system_index_url = val.to_string(),
                "release-index-url" => release_index_url = val.to_string(),
                _ => {}
            }
        }
    }

    if system_index_url.is_empty() || release_index_url.is_empty() {
        return Err(
            "Invalid quicklisp distinfo: missing system-index-url or release-index-url".to_string(),
        );
    }

    Ok(QuicklispDistInfo {
        name,
        version,
        system_index_url,
        release_index_url,
    })
}

/// Parse Quicklisp `releases.txt`.
pub fn parse_releases(text: &str) -> Vec<QuicklispRelease> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 6 {
            continue;
        }
        let size = cols[2].parse::<u64>().unwrap_or(0);
        out.push(QuicklispRelease {
            project: cols[0].to_ascii_lowercase(),
            url: cols[1].to_string(),
            size,
            file_md5: cols[3].to_string(),
            content_sha1: cols[4].to_string(),
            prefix: cols[5].to_string(),
            system_files: cols[6..].iter().map(|s| (*s).to_string()).collect(),
        });
    }
    out
}

/// Parse Quicklisp `systems.txt`.
pub fn parse_systems(text: &str) -> Vec<QuicklispSystem> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 3 {
            continue;
        }
        out.push(QuicklispSystem {
            project: cols[0].to_ascii_lowercase(),
            system_file: cols[1].to_string(),
            system_name: cols[2].to_ascii_lowercase(),
            dependencies: cols[3..]
                .iter()
                .map(|s| s.to_ascii_lowercase())
                .collect(),
        });
    }
    out
}

fn is_builtin_or_provided_system(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(lower.as_str(), "asdf" | "uiop" | "sb-posix" | "sb-bsd-sockets")
        || lower.starts_with("sb-")
}

/// Download a URL to `dest` using `curl -fsSL`.
pub fn download_url_to_file(url: &str, dest: &Path) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create directory {}: {e}", parent.display()))?;
    }
    let tmp_dest = dest.with_extension("part");
    let output = Command::new("curl")
        .args(["-fsSL", "--retry", "2", "-o"])
        .arg(&tmp_dest)
        .arg(url)
        .output()
        .map_err(|e| format!("Failed to spawn curl for {url}: {e}"))?;
    if !output.status.success() {
        let _ = fs::remove_file(&tmp_dest);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("curl failed for {url}: {}", stderr.trim()));
    }
    fs::rename(&tmp_dest, dest)
        .map_err(|e| format!("Failed to finalize download {}: {e}", dest.display()))?;
    Ok(())
}

/// Extract a `.tgz` / `.tar.gz` archive into `dest_dir` using `tar -xzf`.
pub fn extract_tgz_to_dir(archive: &Path, dest_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Failed to create directory {}: {e}", dest_dir.display()))?;
    let output = Command::new("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(dest_dir)
        .output()
        .map_err(|e| format!("Failed to spawn tar for {}: {e}", archive.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "tar failed extracting {}: {}",
            archive.display(),
            stderr.trim()
        ));
    }
    Ok(())
}

impl QuicklispDist {
    /// Construct an in-memory dist index from parsed `releases` and `systems`.
    pub fn from_parts(
        info: Option<QuicklispDistInfo>,
        releases_vec: Vec<QuicklispRelease>,
        systems_vec: Vec<QuicklispSystem>,
    ) -> Self {
        let mut releases = HashMap::with_capacity(releases_vec.len());
        for rel in releases_vec {
            releases.insert(rel.project.clone(), rel);
        }
        let mut systems = HashMap::with_capacity(systems_vec.len());
        for sys in systems_vec {
            systems.insert(sys.system_name.clone(), sys);
        }
        Self {
            info,
            releases,
            systems,
        }
    }

    /// Load cached Quicklisp dist metadata from `home/dists/quicklisp/`, or fetch it over the network.
    pub fn load_or_fetch(home: &Path, force_refresh: bool) -> Result<Self, String> {
        let dist_dir = home.join("dists").join("quicklisp");
        let distinfo_path = dist_dir.join("distinfo.txt");
        let systems_path = dist_dir.join("systems.txt");
        let releases_path = dist_dir.join("releases.txt");

        if force_refresh || !systems_path.exists() || !releases_path.exists() {
            let dist_url = std::env::var("RUCLO_DIST_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_DIST_URL.to_string());
            download_url_to_file(&dist_url, &distinfo_path)?;
            let distinfo_txt = fs::read_to_string(&distinfo_path)
                .map_err(|e| format!("Failed to read {}: {e}", distinfo_path.display()))?;
            let info = parse_distinfo(&distinfo_txt)?;
            download_url_to_file(&info.systems_index_or_default(), &systems_path)?;
            download_url_to_file(&info.release_index_url, &releases_path)?;
        }

        let info = fs::read_to_string(&distinfo_path)
            .ok()
            .and_then(|s| parse_distinfo(&s).ok());
        let systems_txt = fs::read_to_string(&systems_path)
            .map_err(|e| format!("Failed to read {}: {e}", systems_path.display()))?;
        let releases_txt = fs::read_to_string(&releases_path)
            .map_err(|e| format!("Failed to read {}: {e}", releases_path.display()))?;

        Ok(Self::from_parts(
            info,
            parse_releases(&releases_txt),
            parse_systems(&systems_txt),
        ))
    }

    /// Resolve the transitive closure of Quicklisp project names needed for `system_name`.
    pub fn resolve_project_closure(&self, system_name: &str) -> Result<Vec<String>, String> {
        let root = system_name.to_ascii_lowercase();
        if !self.systems.contains_key(&root) {
            return Err(format!(
                "System '{system_name}' not found in Quicklisp dist index"
            ));
        }

        let mut visited_sys = HashSet::new();
        let mut queue = VecDeque::new();
        let mut projects = Vec::new();
        let mut seen_projects = HashSet::new();

        queue.push_back(root);
        while let Some(sys_name) = queue.pop_front() {
            if !visited_sys.insert(sys_name.clone()) || is_builtin_or_provided_system(&sys_name) {
                continue;
            }
            if let Some(sys) = self.systems.get(&sys_name) {
                if seen_projects.insert(sys.project.clone()) {
                    projects.push(sys.project.clone());
                }
                for dep in &sys.dependencies {
                    if !visited_sys.contains(dep) && !is_builtin_or_provided_system(dep) {
                        queue.push_back(dep.clone());
                    }
                }
            }
        }
        Ok(projects)
    }

    /// Ensure `system_name` and all its Quicklisp dependencies are downloaded and extracted
    /// under `home/dists/quicklisp/software/`, returning the extracted directories (plus any
    /// subdirectories containing `.asd` files) to add to `ASDF:*CENTRAL-REGISTRY*`.
    pub fn ensure_system(&self, home: &Path, system_name: &str) -> Result<Vec<PathBuf>, String> {
        let projects = self.resolve_project_closure(system_name)?;
        let dist_dir = home.join("dists").join("quicklisp");
        let archives_dir = dist_dir.join("archives");
        let software_dir = dist_dir.join("software");

        let mut registry_dirs = Vec::new();
        for proj in projects {
            let rel = self.releases.get(&proj).ok_or_else(|| {
                format!("Quicklisp release '{proj}' missing from releases.txt")
            })?;
            let target_dir = software_dir.join(&rel.prefix);
            if !target_dir.exists() {
                let archive_path = archives_dir.join(format!("{proj}.tgz"));
                if !archive_path.exists() {
                    download_url_to_file(&rel.url, &archive_path)?;
                }
                extract_tgz_to_dir(&archive_path, &software_dir)?;
            }
            if target_dir.exists() {
                collect_asd_dirs(&target_dir, &mut registry_dirs);
            }
        }
        Ok(registry_dirs)
    }
}

impl QuicklispDistInfo {
    fn systems_index_or_default(&self) -> String {
        self.system_index_url.clone()
    }
}

fn collect_asd_dirs(dir: &Path, out: &mut Vec<PathBuf>) {
    if !out.contains(&dir.to_path_buf()) {
        out.push(dir.to_path_buf());
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if !name.starts_with('.') {
                let has_asd = fs::read_dir(&p).is_ok_and(|rd| {
                    rd.flatten()
                        .any(|e| e.path().extension().and_then(|x| x.to_str()) == Some("asd"))
                });
                if has_asd && !out.contains(&p) {
                    out.push(p);
                }
            }
        }
    }
}

/// Convenience helper: load/fetch Quicklisp dist at `ruclo_home_dir()` and ensure `system_name` is
/// downloaded & extracted, returning all directories to add to `ASDF:*CENTRAL-REGISTRY*`.
pub fn ensure_quicklisp_system(system_name: &str) -> Result<Vec<PathBuf>, String> {
    let home = ruclo_home_dir();
    let dist = QuicklispDist::load_or_fetch(&home, false)?;
    dist.ensure_system(&home, system_name)
}

/// Force-refresh Quicklisp dist metadata under `ruclo_home_dir()`.
pub fn update_quicklisp_dist() -> Result<QuicklispDistInfo, String> {
    let home = ruclo_home_dir();
    let dist = QuicklispDist::load_or_fetch(&home, true)?;
    dist.info
        .ok_or_else(|| "Updated distinfo.txt could not be parsed".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_distinfo_releases_systems_and_closure() {
        let distinfo = "\
name: quicklisp
version: 2026-01-01
system-index-url: https://example.org/systems.txt
release-index-url: https://example.org/releases.txt
";
        let info = parse_distinfo(distinfo).expect("distinfo should parse");
        assert_eq!(info.name, "quicklisp");
        assert_eq!(info.version, "2026-01-01");
        assert_eq!(info.system_index_url, "https://example.org/systems.txt");
        assert_eq!(info.release_index_url, "https://example.org/releases.txt");

        let releases_txt = "\
# project url size file-md5 content-sha1 prefix [system-file1..system-fileN]
alexandria https://example.org/alexandria.tgz 100 abc def alexandria-2026-git alexandria.asd
bordeaux-threads https://example.org/bt.tgz 200 ghi jkl bordeaux-threads-2026-git bordeaux-threads.asd
cl-ppcre https://example.org/cl-ppcre.tgz 300 mno pqr cl-ppcre-2026-git cl-ppcre.asd
";
        let systems_txt = "\
# project system-file system-name [dependency1..dependencyN]
alexandria alexandria.asd alexandria
bordeaux-threads bordeaux-threads.asd bordeaux-threads alexandria asdf
cl-ppcre cl-ppcre.asd cl-ppcre bordeaux-threads uiop
";

        let dist = QuicklispDist::from_parts(
            Some(info),
            parse_releases(releases_txt),
            parse_systems(systems_txt),
        );
        let closure = dist
            .resolve_project_closure("cl-ppcre")
            .expect("closure should resolve");
        assert_eq!(
            closure,
            vec![
                "cl-ppcre".to_string(),
                "bordeaux-threads".to_string(),
                "alexandria".to_string()
            ]
        );
    }
}
