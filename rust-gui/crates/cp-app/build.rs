use std::env;
use std::fs;
use std::path::{Path, PathBuf};

struct ResolvedVersion {
    major: u16,
    minor: u16,
    patch: u16,
    fork_patch: u16,
    upstream_base: String,
    release_version: String,
    release_repo: String,
}

fn parse_three_part(raw: &str) -> Option<(u16, u16, u16)> {
    let clean = raw
        .trim()
        .trim_start_matches('v')
        .split('-')
        .next()
        .unwrap_or_default();
    let parts: Vec<&str> = clean.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let major = parts[0].parse::<u16>().ok()?;
    let minor = parts[1].parse::<u16>().ok()?;
    let patch = parts[2].parse::<u16>().ok()?;
    Some((major, minor, patch))
}

fn parse_four_part(raw: &str) -> Option<(u16, u16, u16, u16)> {
    let clean = raw
        .trim()
        .trim_start_matches('v')
        .split('-')
        .next()
        .unwrap_or_default();
    let parts: Vec<&str> = clean.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let major = parts[0].parse::<u16>().ok()?;
    let minor = parts[1].parse::<u16>().ok()?;
    let patch = parts[2].parse::<u16>().ok()?;
    let fork_patch = parts[3].parse::<u16>().ok()?;
    if fork_patch == 0 {
        return None;
    }
    Some((major, minor, patch, fork_patch))
}

fn fallback_from_cargo_pkg_version() -> ResolvedVersion {
    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "2.0.5+1".to_string());
    let (base_raw, plus_raw) = match pkg_ver.split_once('+') {
        Some((b, p)) => (b, Some(p)),
        None => (pkg_ver.as_str(), None),
    };

    let (major, minor, patch) = parse_three_part(base_raw).unwrap_or((2, 0, 5));
    let fork_patch = plus_raw
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or(1);

    let upstream_base = format!("{major}.{minor}.{patch}");
    let release_version = format!("{major}.{minor}.{patch}.{fork_patch}");

    ResolvedVersion {
        major,
        minor,
        patch,
        fork_patch,
        upstream_base,
        release_version,
        release_repo: "nix18/clash-macaron".to_string(),
    }
}

fn resolve_version_metadata(manifest_dir: &Path) -> ResolvedVersion {
    let mut resolved = fallback_from_cargo_pkg_version();
    let json_path = manifest_dir.join("../../../rust-version.json");

    let Ok(raw_json) = fs::read_to_string(&json_path) else {
        return resolved;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw_json) else {
        return resolved;
    };

    let mut has_explicit_base = false;
    if let Some(base_str) = val.get("upstreamBase").and_then(|v| v.as_str()) {
        if let Some((maj, min, pat)) = parse_three_part(base_str) {
            resolved.major = maj;
            resolved.minor = min;
            resolved.patch = pat;
            resolved.upstream_base = format!("{maj}.{min}.{pat}");
            has_explicit_base = true;
        }
    }

    let mut has_explicit_fork = false;
    if let Some(fp) = val
        .get("forkPatch")
        .and_then(|v| v.as_u64())
        .and_then(|n| u16::try_from(n).ok())
        .filter(|&n| n >= 1)
    {
        resolved.fork_patch = fp;
        has_explicit_fork = true;
    }

    if let Some(rel_str) = val
        .get("releaseVersion")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        resolved.release_version = rel_str.trim_start_matches('v').to_string();
        if let Some((maj, min, pat, fp)) = parse_four_part(&resolved.release_version) {
            if !has_explicit_base {
                resolved.major = maj;
                resolved.minor = min;
                resolved.patch = pat;
                resolved.upstream_base = format!("{maj}.{min}.{pat}");
            }
            if !has_explicit_fork {
                resolved.fork_patch = fp;
            }
        }
    } else {
        resolved.release_version = format!(
            "{}.{}.{}.{}",
            resolved.major, resolved.minor, resolved.patch, resolved.fork_patch
        );
    }

    if let Some(repo_str) = val
        .get("releaseRepo")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        resolved.release_repo = repo_str.to_string();
    }

    resolved
}

#[cfg(target_os = "windows")]
fn inject_windows_pe_resources(manifest_dir: &Path, ver: &ResolvedVersion) {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let packed_version: u64 = ((ver.major as u64) << 48)
        | ((ver.minor as u64) << 32)
        | ((ver.patch as u64) << 16)
        | (ver.fork_patch as u64);

    let mut res = winresource::WindowsResource::new();
    let icon_path = manifest_dir.join("../../assets/icons/icon.ico");
    if icon_path.is_file() {
        res.set_icon("../../assets/icons/icon.ico");
    } else if manifest_dir.join("../../../build/icon.ico").is_file() {
        res.set_icon("../../../build/icon.ico");
    }

    // Omit `<?xml ...?>` declaration because `winresource` prepends a space to each line
    // (leading whitespace before `<?xml` violates XML 1.0 §2.8).
    res.set_manifest(
        r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>"#,
    );

    res.set_version_info(winresource::VersionInfo::FILEVERSION, packed_version)
        .set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed_version)
        .set("FileVersion", &ver.release_version)
        .set("ProductVersion", &ver.release_version)
        .set("ProductName", "Clash Macaron")
        .set("FileDescription", "Clash Macaron Desktop Client")
        .set("OriginalFilename", "clash-macaron.exe");

    res.compile()
        .expect("failed to compile Windows PE resources for cp-app");
}

fn main() {
    println!("cargo:rerun-if-changed=../../../rust-version.json");
    println!("cargo:rerun-if-changed=../../assets/icons/icon.ico");

    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string()));
    let ver = resolve_version_metadata(&manifest_dir);

    println!("cargo:rustc-env=CP_DISPLAY_VERSION={}", ver.release_version);
    println!("cargo:rustc-env=CP_UPSTREAM_VERSION={}", ver.upstream_base);
    println!("cargo:rustc-env=CP_RELEASE_REPO={}", ver.release_repo);

    #[cfg(target_os = "windows")]
    inject_windows_pe_resources(&manifest_dir, &ver);
}
