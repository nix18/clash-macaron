use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

const METADATA_MARKER: &[u8] = b"\xAB\xCD\xEFMaxMind.com";
const MAX_METADATA_SEARCH_BYTES: usize = 128 * 1024;
const DATA_SECTION_SEPARATOR_SIZE: usize = 16;
const MAX_DECODE_DEPTH: u8 = 16;
const MAX_DECODE_BUDGET: usize = 65_536;
const MAX_COLLECTION_ITEMS: usize = 10_000;
const MAX_MMDB_BYTES: u64 = 128 * 1024 * 1024;
const MAX_CACHED_MMDBS: usize = 4;
const MAX_CACHED_RULE_PROVIDERS: usize = 64;
const MAX_RULE_PROVIDER_BYTES: u64 = 32 * 1024 * 1024;

/// Returns `true` when `ip` belongs to a LAN, loopback, link-local, multicast,
/// CGNAT (`100.64.0.0/10`), broadcast, unspecified, or IPv6 unique-local (`fc00::/7`) range.
pub fn is_lan_or_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xC0) == 64)
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_lan_or_private_ip(IpAddr::V4(mapped));
            }
            let s0 = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s0 & 0xFE00) == 0xFC00
                || (s0 & 0xFFC0) == 0xFE80
                || (s0 & 0xFFC0) == 0xFEC0
        }
    }
}

#[derive(Debug, Clone)]
enum MmdbValue {
    String(String),
    Uint(u64),
    Map(Vec<(String, MmdbValue)>),
    Array(Vec<MmdbValue>),
    Other,
}

#[derive(Clone)]
enum MmdbBacking {
    Heap(Vec<u8>),
    #[cfg(unix)]
    Mmap(Arc<MmdbMmap>),
}

impl std::fmt::Debug for MmdbBacking {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MmdbBacking")
            .field("len", &self.as_slice().len())
            .finish()
    }
}

impl MmdbBacking {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Heap(v) => v.as_slice(),
            #[cfg(unix)]
            Self::Mmap(m) => m.as_slice(),
        }
    }
}

impl std::ops::Deref for MmdbBacking {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}

#[cfg(unix)]
struct MmdbMmap {
    ptr: *mut std::ffi::c_void,
    len: usize,
}

#[cfg(unix)]
// SAFETY: Read-only `MAP_PRIVATE` mapping is immutable for the lifetime of `MmdbMmap`.
unsafe impl Send for MmdbMmap {}
#[cfg(unix)]
unsafe impl Sync for MmdbMmap {}

#[cfg(unix)]
impl MmdbMmap {
    /// Maps an opened MMDB file read-only (`MAP_PRIVATE`) using `file.metadata()` on the same
    /// descriptor to avoid open/stat TOCTOU. Callers must rely on atomic temp+rename updates
    /// so external processes never truncate an inode in place.
    fn from_file(path: &Path) -> Option<Self> {
        use std::os::unix::io::AsRawFd;
        let file = fs::File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_MMDB_BYTES {
            return None;
        }
        let len = usize::try_from(meta.len()).ok()?;
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED || ptr.is_null() {
            return None;
        }
        Some(Self { ptr, len })
    }

    fn as_slice(&self) -> &[u8] {
        // SAFETY: Valid non-null read-only mapping of `self.len` bytes until `Drop`.
        unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) }
    }
}

#[cfg(unix)]
impl Drop for MmdbMmap {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            unsafe {
                libc::munmap(self.ptr, self.len);
            }
        }
    }
}

/// Panic-free, pure-Rust MaxMind DB (`.mmdb`) and MetaCubeX (`geoip.metadb`) reader.
#[derive(Debug, Clone)]
pub struct MmdbReader {
    data: MmdbBacking,
    node_count: u32,
    record_size: u16,
    ip_version: u16,
    node_byte_size: usize,
    data_section_start: usize,
    metadata_marker_offset: usize,
    ipv4_start_node: u32,
    database_type: Option<String>,
}

impl MmdbReader {
    /// Parses an MMDB binary buffer into a validated reader.
    pub fn from_bytes(data: Vec<u8>) -> Option<Self> {
        Self::from_backing(MmdbBacking::Heap(data))
    }

    fn from_backing(data: MmdbBacking) -> Option<Self> {
        if (data.len() as u64) > MAX_MMDB_BYTES {
            return None;
        }
        let search_start = data.len().saturating_sub(MAX_METADATA_SEARCH_BYTES);
        let rel_marker = data[search_start..]
            .windows(METADATA_MARKER.len())
            .rposition(|w| w == METADATA_MARKER)?;
        let metadata_marker_offset = search_start + rel_marker;
        let meta_start = metadata_marker_offset + METADATA_MARKER.len();
        let meta_slice = data.get(meta_start..)?;

        let mut budget = MAX_DECODE_BUDGET;
        let (meta_val, _) = decode_value(meta_slice, 0, 0, &mut budget)?;
        let MmdbValue::Map(meta_entries) = meta_val else {
            return None;
        };

        let mut node_count: Option<u32> = None;
        let mut record_size: Option<u16> = None;
        let mut ip_version: Option<u16> = None;
        let mut database_type: Option<String> = None;

        for (k, v) in meta_entries {
            match k.as_str() {
                "node_count" => {
                    if let MmdbValue::Uint(n) = v {
                        node_count = u32::try_from(n).ok();
                    }
                }
                "record_size" => {
                    if let MmdbValue::Uint(n) = v {
                        record_size = u16::try_from(n).ok();
                    }
                }
                "ip_version" => {
                    if let MmdbValue::Uint(n) = v {
                        ip_version = u16::try_from(n).ok();
                    }
                }
                "database_type" => {
                    if let MmdbValue::String(s) = v {
                        database_type = Some(s);
                    }
                }
                _ => {}
            }
        }

        let node_count = node_count.filter(|&n| n > 0)?;
        let record_size = record_size.filter(|&r| matches!(r, 24 | 28 | 32))?;
        let ip_version = ip_version.filter(|&v| matches!(v, 4 | 6))?;
        let node_byte_size = ((record_size as usize) * 2) / 8;
        let search_tree_size = (node_count as usize).checked_mul(node_byte_size)?;
        let data_section_start = search_tree_size.checked_add(DATA_SECTION_SEPARATOR_SIZE)?;
        if data_section_start > metadata_marker_offset {
            return None;
        }

        let mut reader = Self {
            data,
            node_count,
            record_size,
            ip_version,
            node_byte_size,
            data_section_start,
            metadata_marker_offset,
            ipv4_start_node: 0,
            database_type,
        };

        if ip_version == 6 {
            let mut node = 0u32;
            for _ in 0..96 {
                if node >= node_count {
                    break;
                }
                node = reader.read_record(node, 0)?;
            }
            reader.ipv4_start_node = node;
        }

        Some(reader)
    }

    /// Reads and parses an MMDB file from disk (capped at [`MAX_MMDB_BYTES`]), using read-only
    /// `mmap` on Unix to avoid copying large databases onto the private heap.
    pub fn from_file(path: &Path) -> Option<Self> {
        #[cfg(unix)]
        if let Some(mmap) = MmdbMmap::from_file(path) {
            return Self::from_backing(MmdbBacking::Mmap(Arc::new(mmap)));
        }
        let meta = fs::metadata(path).ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_MMDB_BYTES {
            return None;
        }
        let bytes = fs::read(path).ok()?;
        Self::from_bytes(bytes)
    }

    pub fn node_count(&self) -> u32 {
        self.node_count
    }

    pub fn record_size(&self) -> u16 {
        self.record_size
    }

    pub fn ip_version(&self) -> u16 {
        self.ip_version
    }

    pub fn database_type(&self) -> Option<&str> {
        self.database_type.as_deref()
    }

    /// Looks up all uppercase ISO country codes / MetaCubeX tags associated with `ip`.
    pub fn lookup_country_codes(&self, ip: IpAddr) -> Vec<String> {
        let Some(data_offset) = self.lookup_data_offset(ip) else {
            return Vec::new();
        };
        let Some(data_section) = self
            .data
            .get(self.data_section_start..self.metadata_marker_offset)
        else {
            return Vec::new();
        };
        let mut budget = MAX_DECODE_BUDGET;
        let Some((value, _)) = decode_value(data_section, data_offset, 0, &mut budget) else {
            return Vec::new();
        };
        let mut codes = Vec::new();
        extract_country_codes(&value, &mut codes);
        codes
    }

    fn lookup_data_offset(&self, ip: IpAddr) -> Option<usize> {
        match (self.ip_version, ip) {
            (4, IpAddr::V4(v4)) => self.walk_bits(0, &v4.octets()),
            (4, IpAddr::V6(v6)) => {
                let mapped = v6.to_ipv4_mapped()?;
                self.walk_bits(0, &mapped.octets())
            }
            (6, IpAddr::V4(v4)) => self
                .walk_bits(self.ipv4_start_node, &v4.octets())
                .or_else(|| self.walk_bits(0, &v4.to_ipv6_mapped().octets())),
            (6, IpAddr::V6(v6)) => self.walk_bits(0, &v6.octets()).or_else(|| {
                let mapped = v6.to_ipv4_mapped()?;
                self.walk_bits(self.ipv4_start_node, &mapped.octets())
            }),
            _ => None,
        }
    }

    fn walk_bits(&self, start_node: u32, bytes: &[u8]) -> Option<usize> {
        let mut node = start_node;
        if node >= self.node_count {
            return self.resolve_terminal_record(node);
        }
        for &byte in bytes {
            for shift in (0..8).rev() {
                let bit = (byte >> shift) & 1;
                node = self.read_record(node, bit)?;
                if node >= self.node_count {
                    return self.resolve_terminal_record(node);
                }
            }
        }
        None
    }

    fn resolve_terminal_record(&self, record: u32) -> Option<usize> {
        if record <= self.node_count {
            return None;
        }
        let rel = (record as usize)
            .checked_sub(self.node_count as usize)?
            .checked_sub(DATA_SECTION_SEPARATOR_SIZE)?;
        let abs = self.data_section_start.checked_add(rel)?;
        if abs < self.metadata_marker_offset {
            Some(rel)
        } else {
            None
        }
    }

    fn read_record(&self, node: u32, bit: u8) -> Option<u32> {
        let offset = (node as usize).checked_mul(self.node_byte_size)?;
        let end = offset.checked_add(self.node_byte_size)?;
        let slice = self.data.get(offset..end)?;
        let rec = match self.record_size {
            24 => {
                let b = if bit == 0 { &slice[0..3] } else { &slice[3..6] };
                ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | (b[2] as u32)
            }
            28 => {
                let mid = slice[3] as u32;
                if bit == 0 {
                    ((mid & 0xF0) << 20)
                        | ((slice[0] as u32) << 16)
                        | ((slice[1] as u32) << 8)
                        | (slice[2] as u32)
                } else {
                    ((mid & 0x0F) << 24)
                        | ((slice[4] as u32) << 16)
                        | ((slice[5] as u32) << 8)
                        | (slice[6] as u32)
                }
            }
            32 => {
                let b = if bit == 0 { &slice[0..4] } else { &slice[4..8] };
                u32::from_be_bytes([b[0], b[1], b[2], b[3]])
            }
            _ => return None,
        };
        Some(rec)
    }
}

fn decode_value(
    section: &[u8],
    offset: usize,
    depth: u8,
    budget: &mut usize,
) -> Option<(MmdbValue, usize)> {
    if depth > MAX_DECODE_DEPTH || *budget == 0 {
        return None;
    }
    *budget -= 1;
    let ctrl = *section.get(offset)?;
    let mut pos = offset + 1;
    let raw_type = ctrl >> 5;

    if raw_type == 1 {
        let size_bits = (ctrl >> 3) & 0x03;
        let low3 = (ctrl & 0x07) as usize;
        let (ptr, next_pos) = match size_bits {
            0 => {
                let b1 = *section.get(pos)? as usize;
                ((low3 << 8) | b1, pos + 1)
            }
            1 => {
                let b1 = *section.get(pos)? as usize;
                let b2 = *section.get(pos + 1)? as usize;
                (((low3 << 16) | (b1 << 8) | b2).checked_add(2048)?, pos + 2)
            }
            2 => {
                let b1 = *section.get(pos)? as usize;
                let b2 = *section.get(pos + 1)? as usize;
                let b3 = *section.get(pos + 2)? as usize;
                (
                    ((low3 << 24) | (b1 << 16) | (b2 << 8) | b3).checked_add(526_336)?,
                    pos + 3,
                )
            }
            3 => {
                let b1 = *section.get(pos)? as usize;
                let b2 = *section.get(pos + 1)? as usize;
                let b3 = *section.get(pos + 2)? as usize;
                let b4 = *section.get(pos + 3)? as usize;
                ((b1 << 24) | (b2 << 16) | (b3 << 8) | b4, pos + 4)
            }
            _ => return None,
        };
        let (val, _) = decode_value(section, ptr, depth + 1, budget)?;
        return Some((val, next_pos));
    }

    let data_type = if raw_type == 0 {
        let ext = *section.get(pos)?;
        pos += 1;
        7u16 + (ext as u16)
    } else {
        raw_type as u16
    };

    if data_type == 14 {
        return Some((MmdbValue::Other, pos));
    }

    let size_field = (ctrl & 0x1F) as usize;
    let size = match size_field {
        0..=28 => size_field,
        29 => {
            let b1 = *section.get(pos)? as usize;
            pos += 1;
            29 + b1
        }
        30 => {
            let b1 = *section.get(pos)? as usize;
            let b2 = *section.get(pos + 1)? as usize;
            pos += 2;
            285 + ((b1 << 8) | b2)
        }
        31 => {
            let b1 = *section.get(pos)? as usize;
            let b2 = *section.get(pos + 1)? as usize;
            let b3 = *section.get(pos + 2)? as usize;
            pos += 3;
            65_821 + ((b1 << 16) | (b2 << 8) | b3)
        }
        _ => return None,
    };

    match data_type {
        2 => {
            let end = pos.checked_add(size)?;
            let raw = section.get(pos..end)?;
            let s = std::str::from_utf8(raw).ok()?.to_string();
            Some((MmdbValue::String(s), end))
        }
        3 | 4 | 8 | 10 | 12 | 15 => {
            let end = pos.checked_add(size)?;
            section.get(pos..end)?;
            Some((MmdbValue::Other, end))
        }
        5 | 6 | 9 => {
            if size > 8 {
                return None;
            }
            let end = pos.checked_add(size)?;
            let bytes = section.get(pos..end)?;
            let mut val = 0u64;
            for &b in bytes {
                val = (val << 8) | (b as u64);
            }
            Some((MmdbValue::Uint(val), end))
        }
        13 => Some((MmdbValue::Other, pos)),
        7 => {
            if size > MAX_COLLECTION_ITEMS {
                return None;
            }
            let mut entries = Vec::with_capacity(size.min(64));
            for _ in 0..size {
                let (k, next_pos) = decode_value(section, pos, depth + 1, budget)?;
                let (v, next_pos) = decode_value(section, next_pos, depth + 1, budget)?;
                pos = next_pos;
                if let MmdbValue::String(key_str) = k {
                    entries.push((key_str, v));
                }
            }
            Some((MmdbValue::Map(entries), pos))
        }
        11 => {
            if size > MAX_COLLECTION_ITEMS {
                return None;
            }
            let mut items = Vec::with_capacity(size.min(64));
            for _ in 0..size {
                let (item, next_pos) = decode_value(section, pos, depth + 1, budget)?;
                pos = next_pos;
                items.push(item);
            }
            Some((MmdbValue::Array(items), pos))
        }
        _ => None,
    }
}

fn push_unique_code(out: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let upper = trimmed.to_ascii_uppercase();
    if !out.contains(&upper) {
        out.push(upper);
    }
}

fn extract_iso_code_from_value(val: &MmdbValue, out: &mut Vec<String>) {
    match val {
        MmdbValue::String(s) => push_unique_code(out, s),
        MmdbValue::Array(items) => {
            for item in items {
                extract_iso_code_from_value(item, out);
            }
        }
        MmdbValue::Map(entries) => {
            for (k, v) in entries {
                if k.eq_ignore_ascii_case("iso_code") || k.eq_ignore_ascii_case("code") {
                    extract_iso_code_from_value(v, out);
                }
            }
        }
        _ => {}
    }
}

fn extract_country_codes(val: &MmdbValue, out: &mut Vec<String>) {
    match val {
        MmdbValue::String(s) => push_unique_code(out, s),
        MmdbValue::Array(items) => {
            for item in items {
                extract_country_codes(item, out);
            }
        }
        MmdbValue::Map(entries) => {
            for key_name in ["country", "registered_country", "represented_country"] {
                if let Some((_, sub)) = entries.iter().find(|(k, _)| k == key_name) {
                    extract_iso_code_from_value(sub, out);
                    if !out.is_empty() {
                        return;
                    }
                }
            }
            for (k, v) in entries {
                if k.eq_ignore_ascii_case("iso_code") || k.eq_ignore_ascii_case("code") {
                    extract_iso_code_from_value(v, out);
                }
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileCacheKey {
    path: PathBuf,
    len: u64,
    mtime: Option<SystemTime>,
}

fn file_cache_key(path: &Path) -> Option<FileCacheKey> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }
    Some(FileCacheKey {
        path: path.to_path_buf(),
        len: meta.len(),
        mtime: meta.modified().ok(),
    })
}

type MmdbCacheEntries = Vec<(FileCacheKey, Arc<MmdbReader>)>;
static MMDB_CACHE: OnceLock<Mutex<MmdbCacheEntries>> = OnceLock::new();

/// Loads and caches an MMDB reader keyed by `(PathBuf, file_len, mtime)`.
pub fn load_cached_mmdb(path: &Path) -> Option<Arc<MmdbReader>> {
    let key = file_cache_key(path)?;
    if key.len > MAX_MMDB_BYTES {
        return None;
    }
    let cache = MMDB_CACHE.get_or_init(|| Mutex::new(Vec::new()));
    {
        let mut guard = cache.lock();
        if let Some(pos) = guard.iter().position(|(k, _)| k == &key) {
            let entry = guard.remove(pos);
            let reader = Arc::clone(&entry.1);
            guard.push(entry);
            return Some(reader);
        }
    }

    let reader = Arc::new(MmdbReader::from_file(path)?);
    let mut guard = cache.lock();
    guard.retain(|(k, _)| k.path != key.path);
    if guard.len() >= MAX_CACHED_MMDBS {
        guard.remove(0);
    }
    guard.push((key, Arc::clone(&reader)));
    Some(reader)
}

/// Returns candidate GeoIP MMDB paths in priority order for `data_dir`.
pub fn candidate_mmdb_paths(data_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };

    let work = crate::dirs::work_dir(data_dir);
    push_unique(work.join("country.mmdb"));
    push_unique(work.join("geoip.metadb"));
    push_unique(data_dir.join("country.mmdb"));
    push_unique(data_dir.join("geoip.metadb"));

    let exe_path = std::env::current_exe().ok();
    let exe_dir = exe_path.as_deref().and_then(Path::parent);
    let cwd = std::env::current_dir().ok();
    for dir in crate::dirs::collect_bundled_geo_dirs(exe_dir, cwd.as_deref()) {
        push_unique(dir.join("country.mmdb"));
        push_unique(dir.join("geoip.metadb"));
    }

    out
}

/// Checks whether `ip` matches `expected_code` (uppercase ISO country code or MetaCubeX tag)
/// using the cached MMDB databases discovered from `data_dir`.
pub fn lookup_ip_matches_geoip_code(data_dir: &Path, ip: IpAddr, expected_code: &str) -> bool {
    let target = expected_code.trim().to_ascii_uppercase();
    if target.is_empty() {
        return false;
    }
    let target_is_iso2 = target.len() == 2 && target.bytes().all(|b| b.is_ascii_alphabetic());

    for path in candidate_mmdb_paths(data_dir) {
        let Some(reader) = load_cached_mmdb(&path) else {
            continue;
        };
        let codes = reader.lookup_country_codes(ip);
        if codes.iter().any(|c| c == &target) {
            return true;
        }
        // If this DB already resolved a 2-letter ISO country code for `ip` and we're testing
        // another 2-letter ISO country code, avoid loading larger fallback DBs unnecessarily.
        if target_is_iso2
            && codes
                .iter()
                .any(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()))
        {
            return false;
        }
    }
    false
}

/// Looks up country codes for `ip` using the first matching candidate MMDB in `data_dir`.
pub fn lookup_country_codes_in_data_dir(data_dir: &Path, ip: IpAddr) -> Vec<String> {
    for path in candidate_mmdb_paths(data_dir) {
        let Some(reader) = load_cached_mmdb(&path) else {
            continue;
        };
        let codes = reader.lookup_country_codes(ip);
        if !codes.is_empty() {
            return codes;
        }
    }
    Vec::new()
}

/// A parsed entry inside a cached text or YAML `rule-provider` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleProviderEntry {
    DomainExact(String),
    DomainSuffix(String),
    DomainSubdomain(String),
    DomainWildcard(String),
    IpCidr(String),
    Classical { rule_type: String, payload: String },
}

/// Indexed representation of a cached text/YAML rule-provider for fast preview evaluation.
#[derive(Debug, Clone)]
pub struct ParsedRuleProvider {
    pub entries: Vec<RuleProviderEntry>,
    pub exact_domains: HashSet<String>,
    pub suffix_domains: HashSet<String>,
    pub subdomain_domains: HashSet<String>,
    pub wildcard_domains: Vec<String>,
    pub ip_cidrs: Vec<String>,
    pub classical: Vec<(String, String)>,
}

impl ParsedRuleProvider {
    fn from_entries(entries: Vec<RuleProviderEntry>) -> Self {
        let mut exact_domains = HashSet::new();
        let mut suffix_domains = HashSet::new();
        let mut subdomain_domains = HashSet::new();
        let mut wildcard_domains = Vec::new();
        let mut ip_cidrs = Vec::new();
        let mut classical = Vec::new();

        for entry in &entries {
            match entry {
                RuleProviderEntry::DomainExact(d) => {
                    exact_domains.insert(d.clone());
                }
                RuleProviderEntry::DomainSuffix(d) => {
                    suffix_domains.insert(d.clone());
                }
                RuleProviderEntry::DomainSubdomain(d) => {
                    subdomain_domains.insert(d.clone());
                }
                RuleProviderEntry::DomainWildcard(w) => {
                    wildcard_domains.push(w.clone());
                }
                RuleProviderEntry::IpCidr(cidr) => {
                    ip_cidrs.push(cidr.clone());
                }
                RuleProviderEntry::Classical { rule_type, payload } => {
                    classical.push((rule_type.clone(), payload.clone()));
                }
            }
        }

        Self {
            entries,
            exact_domains,
            suffix_domains,
            subdomain_domains,
            wildcard_domains,
            ip_cidrs,
            classical,
        }
    }

    /// Checks whether a normalized lowercase domain matches any exact, suffix, or subdomain entry.
    pub fn matches_domain_indexed(&self, clean_lower_domain: &str) -> bool {
        if clean_lower_domain.is_empty() {
            return false;
        }
        if self.exact_domains.contains(clean_lower_domain)
            || self.suffix_domains.contains(clean_lower_domain)
        {
            return true;
        }
        if self.suffix_domains.is_empty() && self.subdomain_domains.is_empty() {
            return false;
        }
        for (idx, b) in clean_lower_domain.bytes().enumerate() {
            if b == b'.' && idx + 1 < clean_lower_domain.len() {
                let parent = &clean_lower_domain[idx + 1..];
                if self.suffix_domains.contains(parent) || self.subdomain_domains.contains(parent) {
                    return true;
                }
            }
        }
        false
    }
}

#[derive(Debug, Clone)]
struct RuleProviderConfigMeta {
    path: Option<PathBuf>,
    behavior: Option<String>,
}

type WorkConfigProvidersEntry = (FileCacheKey, Arc<HashMap<String, RuleProviderConfigMeta>>);
static WORK_CONFIG_PROVIDERS_CACHE: OnceLock<Mutex<Option<WorkConfigProvidersEntry>>> =
    OnceLock::new();

fn load_work_config_rule_providers(
    data_dir: &Path,
) -> Arc<HashMap<String, RuleProviderConfigMeta>> {
    let config_path = crate::dirs::work_config_path(data_dir);
    let Some(key) = file_cache_key(&config_path) else {
        return Arc::new(HashMap::new());
    };
    let cache = WORK_CONFIG_PROVIDERS_CACHE.get_or_init(|| Mutex::new(None));
    {
        let guard = cache.lock();
        if let Some((cached_key, map)) = guard.as_ref() {
            if cached_key == &key {
                return Arc::clone(map);
            }
        }
    }

    let parsed = Arc::new(parse_rule_providers_section_from_yaml(
        &config_path,
        data_dir,
    ));
    let mut guard = cache.lock();
    *guard = Some((key, Arc::clone(&parsed)));
    parsed
}

fn parse_rule_providers_section_from_yaml(
    config_path: &Path,
    data_dir: &Path,
) -> HashMap<String, RuleProviderConfigMeta> {
    let Ok(raw) = fs::read_to_string(config_path) else {
        return HashMap::new();
    };

    // Extract only the top-level `rule-providers:` block to avoid parsing large full configs.
    let mut section = String::new();
    let mut in_section = false;
    for line in raw.lines() {
        let trimmed_end = line.trim_end();
        if !in_section {
            if trimmed_end == "rule-providers:"
                || (line.starts_with("rule-providers:")
                    && line["rule-providers:".len()..]
                        .trim_start()
                        .starts_with('#'))
            {
                in_section = true;
                section.push_str("rule-providers:\n");
            }
        } else {
            let trimmed = line.trim();
            if !trimmed.is_empty()
                && !trimmed.starts_with('#')
                && !line.starts_with([' ', '\t', '-'])
            {
                break;
            }
            section.push_str(line);
            section.push('\n');
        }
    }

    if section.is_empty() {
        return HashMap::new();
    }

    let Ok(val) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&section) else {
        return HashMap::new();
    };
    let Some(map) = val.get("rule-providers").and_then(|v| v.as_mapping()) else {
        return HashMap::new();
    };

    let work_dir = crate::dirs::work_dir(data_dir);
    let mut out = HashMap::new();
    for (k, v) in map {
        let Some(name) = k.as_str() else {
            continue;
        };
        let path = v
            .get("path")
            .and_then(|p| p.as_str())
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| {
                let pb = PathBuf::from(p);
                if pb.is_absolute() {
                    pb
                } else {
                    work_dir.join(pb)
                }
            });
        let behavior = v
            .get("behavior")
            .and_then(|b| b.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        out.insert(name.to_string(), RuleProviderConfigMeta { path, behavior });
    }
    out
}

fn is_safe_single_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains(['/', '\\', ':', '\0'])
    {
        return false;
    }
    let mut comps = Path::new(trimmed).components();
    matches!(
        (comps.next(), comps.next()),
        (Some(Component::Normal(_)), None)
    )
}

fn canonicalize_contained_file(
    canonical_data_dir: &Path,
    canonical_work_dir: &Path,
    candidate: &Path,
) -> Option<PathBuf> {
    let canonical_file = fs::canonicalize(candidate).ok()?;
    if canonical_file.starts_with(canonical_data_dir)
        && canonical_file.starts_with(canonical_work_dir)
        && canonical_file.is_file()
    {
        Some(canonical_file)
    } else {
        None
    }
}

fn resolve_rule_provider_file(
    data_dir: &Path,
    provider_name: &str,
) -> Option<(PathBuf, Option<String>)> {
    let name = provider_name.trim();
    if name.is_empty() {
        return None;
    }

    let canonical_data_dir = fs::canonicalize(data_dir).ok()?;
    let work = crate::dirs::work_dir(data_dir);
    let canonical_work_dir = fs::canonicalize(&work).ok()?;
    if !canonical_work_dir.starts_with(&canonical_data_dir) {
        return None;
    }

    let config_map = load_work_config_rule_providers(data_dir);
    let config_behavior = config_map.get(name).and_then(|m| m.behavior.clone());
    if let Some(meta) = config_map.get(name) {
        if let Some(ref p) = meta.path {
            if let Ok(canonical_file) = fs::canonicalize(p) {
                if canonical_file.starts_with(&canonical_data_dir)
                    && canonical_file.starts_with(&canonical_work_dir)
                    && canonical_file.is_file()
                {
                    return Some((canonical_file, config_behavior));
                }
                return None;
            }
        }
    }

    if !is_safe_single_name(name) {
        return None;
    }

    let search_dirs = [work.join("ruleset"), work.join("rule-providers")];
    for dir in &search_dirs {
        if !dir.is_dir() {
            continue;
        }
        for ext in ["yaml", "yml", "txt", "list"] {
            let candidate = dir.join(format!("{name}.{ext}"));
            if let Some(safe) =
                canonicalize_contained_file(&canonical_data_dir, &canonical_work_dir, &candidate)
            {
                return Some((safe, config_behavior));
            }
        }
        let exact = dir.join(name);
        if let Some(safe) =
            canonicalize_contained_file(&canonical_data_dir, &canonical_work_dir, &exact)
        {
            return Some((safe, config_behavior));
        }
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("mrs"))
                {
                    continue;
                }
                let stem_matches = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case(name));
                if stem_matches {
                    if let Some(safe) =
                        canonicalize_contained_file(&canonical_data_dir, &canonical_work_dir, &p)
                    {
                        return Some((safe, config_behavior));
                    }
                }
            }
        }
    }

    None
}

fn looks_like_binary_or_mrs(path: &Path, bytes: &[u8]) -> bool {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mrs"))
    {
        return true;
    }
    if bytes.starts_with(&[0x28, 0xB5, 0x2F, 0xFD])
        || bytes.starts_with(&[0x1F, 0x8B])
        || bytes.starts_with(b"MRS")
    {
        return true;
    }
    let sample_len = bytes.len().min(512);
    bytes[..sample_len].contains(&0)
}

fn unquote_rule_line(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 {
        if let Some(inner) = trimmed
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
        {
            return inner.replace("''", "'").trim().to_string();
        }
        if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            return inner.trim().to_string();
        }
    }
    // Strip inline `# comment` only when preceded by whitespace on unquoted lines.
    if let Some(idx) = trimmed.find(" #") {
        return trimmed[..idx].trim().to_string();
    }
    trimmed.to_string()
}

fn extract_raw_provider_lines(text: &str) -> Vec<String> {
    let text = text.trim_start_matches('\u{FEFF}');
    let mut lines_iter = text.lines().peekable();
    let mut saw_payload_header = false;
    let mut inline_payload_yaml = false;

    while let Some(&line) = lines_iter.peek() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            lines_iter.next();
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("payload:") {
            saw_payload_header = true;
            let rest_trimmed = rest.trim();
            if !rest_trimmed.is_empty() && !rest_trimmed.starts_with('#') {
                inline_payload_yaml = true;
            }
            lines_iter.next();
        }
        break;
    }

    if inline_payload_yaml {
        if let Ok(val) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text) {
            if let Some(seq) = val.get("payload").and_then(|v| v.as_sequence()) {
                return seq
                    .iter()
                    .filter_map(|item| item.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        }
        return Vec::new();
    }

    let mut out = Vec::new();
    for line in lines_iter {
        if saw_payload_header {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if !line.starts_with([' ', '\t', '-']) {
                break;
            }
            let body = trimmed.strip_prefix('-').unwrap_or(trimmed).trim();
            let item = unquote_rule_line(body);
            if !item.is_empty() {
                out.push(item);
            }
        } else {
            let trimmed = line.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('#')
                || trimmed.starts_with("//")
                || trimmed.starts_with(';')
            {
                continue;
            }
            let body = trimmed.strip_prefix("- ").unwrap_or(trimmed).trim();
            let item = unquote_rule_line(body);
            if !item.is_empty() {
                out.push(item);
            }
        }
    }
    out
}

fn looks_like_ip_or_cidr(raw: &str) -> bool {
    let first = raw.split(',').next().unwrap_or("").trim();
    if first.is_empty() {
        return false;
    }
    if first.parse::<IpAddr>().is_ok() {
        return true;
    }
    if let Some((ip_part, prefix_part)) = first.split_once('/') {
        return ip_part.trim().parse::<IpAddr>().is_ok()
            && prefix_part.trim().parse::<u8>().is_ok();
    }
    false
}

fn classify_domain_entry(raw: &str) -> Option<RuleProviderEntry> {
    let clean = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    if clean.is_empty() {
        return None;
    }
    if let Some(rest) = clean.strip_prefix("+.") {
        if rest.is_empty() {
            return None;
        }
        if rest.contains(['*', '+', '?']) {
            return Some(RuleProviderEntry::DomainWildcard(clean));
        }
        return Some(RuleProviderEntry::DomainSuffix(rest.to_string()));
    }
    if let Some(rest) = clean.strip_prefix('.') {
        if rest.is_empty() {
            return None;
        }
        if rest.contains(['*', '+', '?']) {
            return Some(RuleProviderEntry::DomainWildcard(clean));
        }
        return Some(RuleProviderEntry::DomainSubdomain(rest.to_string()));
    }
    if clean.contains(['*', '+', '?']) {
        return Some(RuleProviderEntry::DomainWildcard(clean));
    }
    Some(RuleProviderEntry::DomainExact(clean))
}

fn classify_entry(raw: &str, behavior: Option<&str>) -> Option<RuleProviderEntry> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match behavior.map(str::to_ascii_lowercase).as_deref() {
        Some("domain") => classify_domain_entry(trimmed),
        Some("ipcidr") => Some(RuleProviderEntry::IpCidr(trimmed.to_string())),
        Some("classical") => {
            let (rtype, payload) = trimmed
                .split_once(',')
                .map(|(t, p)| (t.trim().to_string(), p.trim().to_string()))
                .unwrap_or_else(|| (trimmed.to_string(), String::new()));
            Some(RuleProviderEntry::Classical {
                rule_type: rtype,
                payload,
            })
        }
        _ => {
            if looks_like_ip_or_cidr(trimmed) {
                return Some(RuleProviderEntry::IpCidr(trimmed.to_string()));
            }
            if let Some((first, rest)) = trimmed.split_once(',') {
                let first_t = first.trim();
                let looks_like_rule_type = !first_t.is_empty()
                    && !first_t.contains('.')
                    && first_t
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
                if looks_like_rule_type {
                    return Some(RuleProviderEntry::Classical {
                        rule_type: first_t.to_string(),
                        payload: rest.trim().to_string(),
                    });
                }
            }
            classify_domain_entry(trimmed)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RuleProviderCacheKey {
    file: FileCacheKey,
    behavior: Option<String>,
}

type RuleProviderCacheEntries = Vec<(RuleProviderCacheKey, Arc<ParsedRuleProvider>)>;
static RULE_PROVIDER_CACHE: OnceLock<Mutex<RuleProviderCacheEntries>> = OnceLock::new();

/// Releases cached parsed rule providers and work-config provider metadata (e.g., on hibernation).
pub fn clear_caches() {
    if let Some(cache) = RULE_PROVIDER_CACHE.get() {
        let mut guard = cache.lock();
        guard.clear();
        guard.shrink_to_fit();
    }
    if let Some(cache) = WORK_CONFIG_PROVIDERS_CACHE.get() {
        *cache.lock() = None;
    }
}

pub(crate) fn load_cached_rule_provider(
    data_dir: &Path,
    provider_name: &str,
    behavior_hint: Option<&str>,
) -> Option<Arc<ParsedRuleProvider>> {
    let (path, config_behavior) = resolve_rule_provider_file(data_dir, provider_name)?;
    let effective_behavior = behavior_hint
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .or(config_behavior);
    let file_key = file_cache_key(&path)?;
    if file_key.len > MAX_RULE_PROVIDER_BYTES {
        return None;
    }

    let cache_key = RuleProviderCacheKey {
        file: file_key,
        behavior: effective_behavior.clone(),
    };

    let cache = RULE_PROVIDER_CACHE.get_or_init(|| Mutex::new(Vec::new()));
    {
        let mut guard = cache.lock();
        if let Some(pos) = guard.iter().position(|(k, _)| k == &cache_key) {
            let entry = guard.remove(pos);
            let parsed = Arc::clone(&entry.1);
            guard.push(entry);
            return Some(parsed);
        }
    }

    let bytes = fs::read(&path).ok()?;
    if looks_like_binary_or_mrs(&path, &bytes) {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    let raw_lines = extract_raw_provider_lines(text);
    let entries: Vec<RuleProviderEntry> = raw_lines
        .iter()
        .filter_map(|line| classify_entry(line, effective_behavior.as_deref()))
        .collect();
    let parsed = Arc::new(ParsedRuleProvider::from_entries(entries));

    let mut guard = cache.lock();
    guard.retain(|(k, _)| k.file.path != cache_key.file.path);
    if guard.len() >= MAX_CACHED_RULE_PROVIDERS {
        guard.remove(0);
    }
    guard.push((cache_key, Arc::clone(&parsed)));
    Some(parsed)
}

/// Loads and parses cached text or YAML `rule-provider` entries from `<data_dir>/work/ruleset/`
/// (or the path declared under `rule-providers:` in `<data_dir>/work/config.yaml`).
/// Silently returns `None` when absent or for binary `.mrs` files.
pub fn load_rule_provider_entries(
    data_dir: &Path,
    provider_name: &str,
) -> Option<Vec<RuleProviderEntry>> {
    load_cached_rule_provider(data_dir, provider_name, None).map(|p| p.entries.clone())
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    fn encode_mmdb_type_and_size(out: &mut Vec<u8>, data_type: u16, size: usize) {
        let size_code = if size < 29 {
            size as u8
        } else if size < 285 {
            29
        } else {
            30
        };
        if data_type < 8 {
            out.push(((data_type as u8) << 5) | size_code);
        } else {
            out.push(size_code);
            out.push((data_type - 7) as u8);
        }
        if (29..285).contains(&size) {
            out.push((size - 29) as u8);
        } else if size >= 285 {
            let rem = size - 285;
            out.push((rem >> 8) as u8);
            out.push((rem & 0xFF) as u8);
        }
    }

    fn encode_mmdb_str(out: &mut Vec<u8>, s: &str) {
        encode_mmdb_type_and_size(out, 2, s.len());
        out.extend_from_slice(s.as_bytes());
    }

    fn encode_mmdb_uint(out: &mut Vec<u8>, data_type: u16, val: u64) {
        if val == 0 {
            encode_mmdb_type_and_size(out, data_type, 0);
            return;
        }
        let be = val.to_be_bytes();
        let first_nz = be.iter().position(|&b| b != 0).unwrap_or(7);
        let slice = &be[first_nz..];
        encode_mmdb_type_and_size(out, data_type, slice.len());
        out.extend_from_slice(slice);
    }

    fn encode_mmdb_pointer_11(out: &mut Vec<u8>, ptr: usize) {
        assert!(ptr < 2048);
        out.push(0x20 | (((ptr >> 8) as u8) & 0x07));
        out.push((ptr & 0xFF) as u8);
    }

    fn build_synthetic_mmdb(
        ip_version: u16,
        record_size: u16,
        nodes: &[(u32, u32)],
        data_section: &[u8],
        db_type: &str,
    ) -> Vec<u8> {
        let mut buf = Vec::new();
        for &(left, right) in nodes {
            match record_size {
                24 => {
                    buf.extend_from_slice(&[
                        ((left >> 16) & 0xFF) as u8,
                        ((left >> 8) & 0xFF) as u8,
                        (left & 0xFF) as u8,
                        ((right >> 16) & 0xFF) as u8,
                        ((right >> 8) & 0xFF) as u8,
                        (right & 0xFF) as u8,
                    ]);
                }
                28 => {
                    let mid = ((((left >> 24) & 0x0F) << 4) | ((right >> 24) & 0x0F)) as u8;
                    buf.extend_from_slice(&[
                        ((left >> 16) & 0xFF) as u8,
                        ((left >> 8) & 0xFF) as u8,
                        (left & 0xFF) as u8,
                        mid,
                        ((right >> 16) & 0xFF) as u8,
                        ((right >> 8) & 0xFF) as u8,
                        (right & 0xFF) as u8,
                    ]);
                }
                32 => {
                    buf.extend_from_slice(&left.to_be_bytes());
                    buf.extend_from_slice(&right.to_be_bytes());
                }
                _ => panic!("unsupported record size"),
            }
        }
        buf.extend_from_slice(&[0u8; 16]);
        buf.extend_from_slice(data_section);
        buf.extend_from_slice(METADATA_MARKER);

        // Metadata map with 4 keys: node_count, record_size, ip_version, database_type
        encode_mmdb_type_and_size(&mut buf, 7, 4);
        encode_mmdb_str(&mut buf, "node_count");
        encode_mmdb_uint(&mut buf, 6, nodes.len() as u64);
        encode_mmdb_str(&mut buf, "record_size");
        encode_mmdb_uint(&mut buf, 5, record_size as u64);
        encode_mmdb_str(&mut buf, "ip_version");
        encode_mmdb_uint(&mut buf, 5, ip_version as u64);
        encode_mmdb_str(&mut buf, "database_type");
        encode_mmdb_str(&mut buf, db_type);
        buf
    }

    #[test]
    fn synthetic_mmdb_ipv4_ipv6_pointers_maxmind_and_metacubex_formats() {
        // Build data section:
        // offset 0: string "CN" (direct MetaCubeX format)
        // offset str_us: string "US"
        // offset map_cn: {"country": {"iso_code": ->ptr(0)}} (MaxMind nested format with pointer)
        // offset arr_tags: ["JP", ->ptr(str_us)] (MetaCubeX array format with pointer)
        let mut data = Vec::new();
        let off_cn = data.len();
        encode_mmdb_str(&mut data, "CN");
        let off_us = data.len();
        encode_mmdb_str(&mut data, "US");
        let off_map_cn = data.len();
        encode_mmdb_type_and_size(&mut data, 7, 1);
        encode_mmdb_str(&mut data, "country");
        encode_mmdb_type_and_size(&mut data, 7, 1);
        encode_mmdb_str(&mut data, "iso_code");
        encode_mmdb_pointer_11(&mut data, off_cn);
        let off_arr_jp_us = data.len();
        encode_mmdb_type_and_size(&mut data, 11, 2);
        encode_mmdb_str(&mut data, "JP");
        encode_mmdb_pointer_11(&mut data, off_us);

        // Build an IPv6 28-bit tree:
        // Nodes 0..96 form the 96 zero-bit path (`::/96`) to node 96 (IPv4 root).
        // At bit 0 of IPv6 (node 0): left -> node 1 (continues `::/96`), right -> arr_jp_us (8000::/1).
        // At node 96 (bit 0 of IPv4): left (0.0.0.0/1, e.g. 8.8.8.8) -> off_us;
        // right (128.0.0.0/1, e.g. 223.111.252.67) -> off_map_cn (MaxMind nested map w/ pointer!).
        let node_count: u32 = 97;
        let data_rec = |off: usize| node_count + 16 + off as u32;
        let mut nodes = Vec::with_capacity(node_count as usize);
        nodes.push((1, data_rec(off_arr_jp_us)));
        for i in 1..96u32 {
            nodes.push((i + 1, node_count));
        }
        nodes.push((data_rec(off_us), data_rec(off_map_cn)));

        let bytes = build_synthetic_mmdb(6, 28, &nodes, &data, "Meta-geoip0");
        let reader = MmdbReader::from_bytes(bytes).expect("parse synthetic v6 28-bit mmdb");
        assert_eq!(reader.ip_version(), 6);
        assert_eq!(reader.record_size(), 28);
        assert_eq!(reader.node_count(), 97);
        assert_eq!(reader.database_type(), Some("Meta-geoip0"));

        // IPv4 high-bit (223.111.252.67) -> nested MaxMind map with pointer -> "CN"
        assert_eq!(
            reader.lookup_country_codes("223.111.252.67".parse().unwrap()),
            vec!["CN"]
        );
        // IPv4 low-bit (8.8.8.8) -> MetaCubeX direct string -> "US"
        assert_eq!(
            reader.lookup_country_codes("8.8.8.8".parse().unwrap()),
            vec!["US"]
        );
        // IPv6 high-bit (fe80::1 or 8000::1) -> MetaCubeX array with pointer -> ["JP", "US"]
        assert_eq!(
            reader.lookup_country_codes("8000::1".parse().unwrap()),
            vec!["JP", "US"]
        );
        // IPv6 unmapped branch (4000::1) -> empty
        assert!(reader
            .lookup_country_codes("4000::1".parse().unwrap())
            .is_empty());

        // Also test an IPv4-only 24-bit DB directly
        let v4_nodes = vec![(1 + 16 + off_cn as u32, 1)];
        let v4_bytes = build_synthetic_mmdb(4, 24, &v4_nodes, &data, "GeoLite2-Country");
        let v4_reader = MmdbReader::from_bytes(v4_bytes).expect("parse synthetic v4 24-bit mmdb");
        assert_eq!(
            v4_reader.lookup_country_codes("1.1.1.1".parse().unwrap()),
            vec!["CN"]
        );
        assert!(v4_reader
            .lookup_country_codes("223.111.252.67".parse().unwrap())
            .is_empty());

        // Also test IPv4-mapped `::ffff:0:0/96` fallback when `::/96` is empty in an IPv6 tree.
        // Build 96 nodes along `::ffff:0:0/96`: bits 0..80 are 0 (left), bits 80..96 are 1 (right),
        // then node 96 branches on IPv4 bit 0 (right -> off_cn).
        let mapped_node_count: u32 = 97;
        let mapped_rec = |off: usize| mapped_node_count + 16 + off as u32;
        let mut mapped_nodes = Vec::with_capacity(mapped_node_count as usize);
        for bit_idx in 0..96u32 {
            if bit_idx < 80 {
                mapped_nodes.push((bit_idx + 1, mapped_node_count));
            } else {
                mapped_nodes.push((mapped_node_count, bit_idx + 1));
            }
        }
        mapped_nodes.push((mapped_node_count, mapped_rec(off_cn)));
        let mapped_bytes = build_synthetic_mmdb(6, 32, &mapped_nodes, &data, "Meta-geoip0");
        let mapped_reader =
            MmdbReader::from_bytes(mapped_bytes).expect("parse synthetic v6 32-bit mapped mmdb");
        assert_eq!(
            mapped_reader.lookup_country_codes("223.111.252.67".parse().unwrap()),
            vec!["CN"]
        );
        assert!(mapped_reader
            .lookup_country_codes("8.8.8.8".parse().unwrap())
            .is_empty());
    }

    #[test]
    fn lan_and_private_ip_classification_is_accurate() {
        for priv_ip in [
            "192.168.1.1",
            "10.0.0.1",
            "172.16.5.4",
            "127.0.0.1",
            "100.64.0.1",
            "169.254.1.1",
            "::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "::ffff:192.168.1.10",
        ] {
            assert!(
                is_lan_or_private_ip(priv_ip.parse().unwrap()),
                "expected {priv_ip} to be private/LAN"
            );
        }

        for pub_ip in [
            "8.8.8.8",
            "1.1.1.1",
            "223.111.252.67",
            "2606:4700:4700::1111",
        ] {
            assert!(
                !is_lan_or_private_ip(pub_ip.parse().unwrap()),
                "expected {pub_ip} NOT to be private/LAN"
            );
        }
    }

    #[test]
    fn malformed_mmdb_and_binary_mrs_never_panic() {
        assert!(MmdbReader::from_bytes(Vec::new()).is_none());
        assert!(MmdbReader::from_bytes(b"not an mmdb file".to_vec()).is_none());
        let mut corrupt = b"\xAB\xCD\xEFMaxMind.com\xFF\xFF\xFF".to_vec();
        assert!(MmdbReader::from_bytes(corrupt.clone()).is_none());
        corrupt.extend_from_slice(&[0u8; 32]);
        assert!(MmdbReader::from_bytes(corrupt).is_none());
    }

    #[test]
    fn mmdb_pointer_dag_exhausts_decode_budget_cleanly() {
        // Construct a compact exponential pointer DAG that stays well within `MAX_DECODE_DEPTH` (depth <= 12 <= 16):
        // level 0 = string "CN"
        // level k (1..=6) = array of 8 pointers to level (k - 1) => 8^6 = 262,144 leaf visits > MAX_DECODE_BUDGET
        let mut section = Vec::new();
        let mut prev_offset = section.len();
        encode_mmdb_str(&mut section, "CN");
        for _ in 0..6 {
            let level_offset = section.len();
            encode_mmdb_type_and_size(&mut section, 11, 8);
            for _ in 0..8 {
                encode_mmdb_pointer_11(&mut section, prev_offset);
            }
            prev_offset = level_offset;
        }

        let mut budget = MAX_DECODE_BUDGET;
        assert!(
            decode_value(&section, prev_offset, 0, &mut budget).is_none(),
            "exponential pointer DAG must terminate cleanly on budget exhaustion"
        );
        assert_eq!(budget, 0);
    }

    #[test]
    fn resolve_rule_provider_file_blocks_path_escape() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static GEOIP_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

        let seq = GEOIP_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("cp_geoip_escape_test_{}_{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        let data_dir = root.join("data");
        let work_dir = crate::dirs::work_dir(&data_dir);
        let ruleset_dir = work_dir.join("ruleset");
        fs::create_dir_all(&ruleset_dir).unwrap();

        // Files outside `work_dir` and outside `data_dir`
        let outside_root = root.join("outside.yaml");
        let outside_data = data_dir.join("outside.yaml");
        let inside_valid = ruleset_dir.join("safe.yaml");
        fs::write(&outside_root, "payload:\n  - '+.secret-root.example'\n").unwrap();
        fs::write(&outside_data, "payload:\n  - '+.secret-data.example'\n").unwrap();
        fs::write(&inside_valid, "payload:\n  - '+.allowed.example'\n").unwrap();

        let outside_abs_yaml = outside_root.to_string_lossy().replace('\\', "/");
        let work_cfg = format!(
            "rule-providers:\n  escape_parent:\n    type: file\n    behavior: domain\n    path: ../outside.yaml\n  escape_grandparent:\n    type: file\n    behavior: domain\n    path: ../../outside.yaml\n  escape_abs:\n    type: file\n    behavior: domain\n    path: \"{outside_abs_yaml}\"\n  valid_inside:\n    type: file\n    behavior: domain\n    path: ./ruleset/safe.yaml\n"
        );
        fs::write(work_dir.join("config.yaml"), work_cfg).unwrap();

        assert!(
            resolve_rule_provider_file(&data_dir, "escape_parent").is_none(),
            "path: ../outside.yaml must be blocked"
        );
        assert!(
            resolve_rule_provider_file(&data_dir, "escape_grandparent").is_none(),
            "path: ../../outside.yaml must be blocked"
        );
        assert!(
            resolve_rule_provider_file(&data_dir, "escape_abs").is_none(),
            "absolute path outside data_dir must be blocked"
        );
        assert!(
            resolve_rule_provider_file(&data_dir, "../outside.yaml").is_none(),
            "provider name with path traversal must be blocked"
        );
        assert!(load_rule_provider_entries(&data_dir, "escape_parent").is_none());
        assert!(load_rule_provider_entries(&data_dir, "escape_grandparent").is_none());

        let (resolved_valid, behavior) =
            resolve_rule_provider_file(&data_dir, "valid_inside").expect("valid inside path");
        assert_eq!(behavior.as_deref(), Some("domain"));
        assert_eq!(resolved_valid, fs::canonicalize(&inside_valid).unwrap());
        let entries = load_rule_provider_entries(&data_dir, "valid_inside").unwrap();
        assert_eq!(
            entries,
            vec![RuleProviderEntry::DomainSuffix(
                "allowed.example".to_string()
            )]
        );

        let _ = fs::remove_dir_all(&root);
    }
}
