import { execFileSync } from 'node:child_process'
import crypto from 'node:crypto'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { pipeline } from 'node:stream/promises'
import { fileURLToPath, pathToFileURL } from 'node:url'
import zlib from 'node:zlib'

const __filename = fileURLToPath(import.meta.url)
const __dirname = path.dirname(__filename)
const DEFAULT_ROOT_DIR = path.resolve(__dirname, '..')

const SUPPORTED_PLATFORMS = new Set(['win32', 'linux', 'darwin'])
const SUPPORTED_ARCHS = new Set(['x64', 'arm64', 'ia32'])
const REMOTE_VERSION_RE = /^v?[0-9A-Za-z._-]+$/
const GITHUB_AUTH_HOSTS = new Set(['github.com', 'api.github.com'])

const MIHOMO_VERSION_URL =
  'https://github.com/MetaCubeX/mihomo/releases/latest/download/version.txt'
const MIHOMO_URL_PREFIX = 'https://github.com/MetaCubeX/mihomo/releases/download'

const MIHOMO_MAP = {
  'win32-x64': 'mihomo-windows-amd64-compatible',
  'win32-ia32': 'mihomo-windows-386',
  'win32-arm64': 'mihomo-windows-arm64',
  'darwin-x64': 'mihomo-darwin-amd64-compatible',
  'darwin-arm64': 'mihomo-darwin-arm64',
  'linux-x64': 'mihomo-linux-amd64-compatible',
  'linux-arm64': 'mihomo-linux-arm64'
}

const MIHOMO_ALPHA_VERSION_URL =
  'https://github.com/MetaCubeX/mihomo/releases/download/Prerelease-Alpha/version.txt'
const MIHOMO_ALPHA_URL_PREFIX =
  'https://github.com/MetaCubeX/mihomo/releases/download/Prerelease-Alpha'

const MIHOMO_ALPHA_MAP = {
  'win32-x64': 'mihomo-windows-amd64-compatible',
  'win32-ia32': 'mihomo-windows-386',
  'win32-arm64': 'mihomo-windows-arm64',
  'darwin-x64': 'mihomo-darwin-amd64-compatible',
  'darwin-arm64': 'mihomo-darwin-arm64',
  'linux-x64': 'mihomo-linux-amd64-compatible',
  'linux-arm64': 'mihomo-linux-arm64'
}

const MIHOMO_SMART_VERSION_URL =
  'https://github.com/vernesong/mihomo/releases/download/Prerelease-Alpha/version.txt'
const MIHOMO_SMART_URL_PREFIX =
  'https://github.com/vernesong/mihomo/releases/download/Prerelease-Alpha'

const MIHOMO_SMART_MAP = {
  'win32-x64': 'mihomo-windows-amd64-v2-go120',
  'win32-ia32': 'mihomo-windows-386-go120',
  'win32-arm64': 'mihomo-windows-arm64',
  'darwin-x64': 'mihomo-darwin-amd64-v2-go120',
  'darwin-arm64': 'mihomo-darwin-arm64',
  'linux-x64': 'mihomo-linux-amd64-v2-go120',
  'linux-arm64': 'mihomo-linux-arm64'
}

export const DEFAULT_CLASH_RS_REPO = 'nix18/clash-rs'
const ALLOWED_CLASH_RS_REPOS = new Set(['nix18/clash-rs', 'oxi-proxy/clash-rs'])
const CLASH_RS_VERSION_RE = /^[0-9A-Za-z][0-9A-Za-z._+-]*$/
const CLASH_RS_TAG_BODY_RE = /^[0-9A-Za-z][0-9A-Za-z._+-]*$/
const SHA256_HEX_RE = /^[0-9a-f]{64}$/
const MAX_CACHED_BINARY_BYTES = 512 * 1024 * 1024
const MAX_TEXT_RESPONSE_BYTES = 16 * 1024 * 1024
const MAX_FETCH_REDIRECTS = 5
const MIN_RAW_BINARY_BYTES = 100 * 1024

export function validateClashRsRepo(rawRepo) {
  const trimmed =
    typeof rawRepo === 'string' && rawRepo.trim().length > 0
      ? rawRepo.trim()
      : DEFAULT_CLASH_RS_REPO
  if (!ALLOWED_CLASH_RS_REPOS.has(trimmed)) {
    throw new Error(
      `Unsupported --clash-rs-repo "${String(rawRepo)}" (expected nix18/clash-rs | oxi-proxy/clash-rs)`
    )
  }
  return trimmed
}

function clashRsRepoUrls(repo) {
  const safeRepo = validateClashRsRepo(repo)
  return {
    repo: safeRepo,
    latestApiUrl: `https://api.github.com/repos/${safeRepo}/releases/latest`,
    versionUrl: `https://github.com/${safeRepo}/releases/latest/download/version.txt`,
    downloadBaseUrl: `https://github.com/${safeRepo}/releases/download`
  }
}

const CLASH_RS_MAP = {
  'win32-x64': 'clash-rs-x86_64-pc-windows-msvc.exe',
  'win32-ia32': 'clash-rs-i686-pc-windows-msvc.exe',
  'win32-arm64': 'clash-rs-aarch64-pc-windows-msvc.exe',
  'darwin-x64': 'clash-rs-x86_64-apple-darwin',
  'darwin-arm64': 'clash-rs-aarch64-apple-darwin',
  'linux-x64': 'clash-rs-x86_64-unknown-linux-gnu',
  'linux-arm64': 'clash-rs-aarch64-unknown-linux-gnu'
}

export const GEO_RESOURCES = [
  {
    file: 'country.mmdb',
    minimal: true,
    downloadURL:
      'https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/country-lite.mmdb'
  },
  {
    file: 'geoip.metadb',
    minimal: true,
    downloadURL: 'https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geoip.metadb'
  },
  {
    file: 'geosite.dat',
    minimal: false,
    downloadURL: 'https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geosite.dat'
  },
  {
    file: 'geoip.dat',
    minimal: false,
    downloadURL: 'https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geoip.dat'
  },
  {
    file: 'ASN.mmdb',
    minimal: false,
    downloadURL:
      'https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/GeoLite2-ASN.mmdb'
  }
]

export function validateVersionToken(rawVersion, label = 'version.txt') {
  const trimmed = typeof rawVersion === 'string' ? rawVersion.trim() : ''
  if (!REMOTE_VERSION_RE.test(trimmed) || trimmed.includes('..')) {
    throw new Error(`Invalid remote version token from ${label}: "${String(rawVersion)}"`)
  }
  return trimmed
}

export function validateClashRsVersionToken(rawVersion, label = 'clash-rs version.txt') {
  const trimmed = typeof rawVersion === 'string' ? rawVersion.trim() : ''
  if (!trimmed || trimmed.length > 96 || !CLASH_RS_VERSION_RE.test(trimmed) || trimmed.includes('..')) {
    throw new Error(
      `Invalid remote clash-rs version token from ${label}: ${JSON.stringify(String(rawVersion).slice(0, 120))}`
    )
  }
  return trimmed
}

export function validateClashRsTag(rawTag) {
  const trimmed = typeof rawTag === 'string' ? rawTag.trim() : ''
  const isLatest = trimmed === 'latest'
  const isVersionTag =
    (trimmed.startsWith('v') || trimmed.startsWith('V')) &&
    trimmed.length >= 2 &&
    CLASH_RS_TAG_BODY_RE.test(trimmed.slice(1))
  if ((!isLatest && !isVersionTag) || trimmed.length > 96 || trimmed.includes('..')) {
    throw new Error(
      `Invalid clash-rs release tag: ${JSON.stringify(String(rawTag).slice(0, 120))}`
    )
  }
  return trimmed
}

export function parseSha256SumsForAsset(sumsText, assetName) {
  if (typeof sumsText !== 'string') {
    throw new Error('SHA256SUMS content must be a string')
  }
  const target = typeof assetName === 'string' ? assetName.trim() : ''
  if (!target) {
    throw new Error('Asset name must be non-empty when parsing SHA256SUMS')
  }
  let found = null
  for (const line of sumsText.split(/\r?\n/)) {
    const trimmed = line.trim()
    if (!trimmed) continue
    const parts = trimmed.split(/\s+/)
    if (parts.length !== 2) continue
    const [digest, rawName] = parts
    let cleanName = rawName
    if (cleanName.startsWith('*./')) cleanName = cleanName.slice(3)
    else if (cleanName.startsWith('./*')) cleanName = cleanName.slice(3)
    else if (cleanName.startsWith('./')) cleanName = cleanName.slice(2)
    else if (cleanName.startsWith('*')) cleanName = cleanName.slice(1)
    if (cleanName === target) {
      const lower = digest.toLowerCase()
      if (!SHA256_HEX_RE.test(lower)) {
        throw new Error(`Invalid SHA-256 digest for "${target}" in SHA256SUMS`)
      }
      if (found && found !== lower) {
        throw new Error(`Conflicting duplicate SHA-256 digests for "${target}" in SHA256SUMS`)
      }
      found = lower
    }
  }
  if (!found) {
    throw new Error(`SHA-256 digest for "${target}" not found in SHA256SUMS`)
  }
  return found
}

function sha256Hex(buffer) {
  return crypto.createHash('sha256').update(buffer).digest('hex')
}

export function buildRequestHeaders(url, env = process.env) {
  const headers = {
    'User-Agent': 'clash-party-rust-builder'
  }
  const token = typeof env?.GITHUB_TOKEN === 'string' ? env.GITHUB_TOKEN.trim() : ''
  if (token) {
    try {
      const { protocol, hostname, port, username, password } = new URL(url)
      if (
        protocol === 'https:' &&
        (port === '' || port === '443') &&
        !username &&
        !password &&
        GITHUB_AUTH_HOSTS.has(hostname)
      ) {
        headers.Authorization = `Bearer ${token}`
      }
    } catch {
      // Malformed URL will be rejected by fetch()
    }
  }
  return headers
}

function logInfo(message) {
  process.stdout.write(`[prepare-rust-sidecar] ${message}\n`)
}

function sleep(ms) {
  return new Promise((resolve) => {
    setTimeout(resolve, ms)
  })
}

export function parsePrepareArgs(argv) {
  const defaultArch =
    process.env.npm_config_arch && SUPPORTED_ARCHS.has(process.env.npm_config_arch)
      ? process.env.npm_config_arch
      : process.arch

  const options = {
    platform: process.platform,
    arch: defaultArch,
    minimal: false,
    force: false,
    retries: 3,
    timeoutMs: 90_000,
    clashRsRepo: process.env.CLASH_RS_REPO || DEFAULT_CLASH_RS_REPO,
    outDir: path.join(DEFAULT_ROOT_DIR, 'resources'),
    cacheDir: path.join(os.tmpdir(), 'clash-party-rust-sidecar-cache')
  }

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]
    if (arg === '--minimal') {
      options.minimal = true
    } else if (arg === '--force' || arg === '--no-cache') {
      options.force = true
    } else if (arg === '--platform') {
      options.platform = argv[i + 1] || ''
      i += 1
    } else if (arg.startsWith('--platform=')) {
      options.platform = arg.slice('--platform='.length)
    } else if (arg === '--arch') {
      options.arch = argv[i + 1] || ''
      i += 1
    } else if (arg.startsWith('--arch=')) {
      options.arch = arg.slice('--arch='.length)
    } else if (arg === '--out-dir') {
      options.outDir = path.resolve(argv[i + 1] || '')
      i += 1
    } else if (arg.startsWith('--out-dir=')) {
      options.outDir = path.resolve(arg.slice('--out-dir='.length))
    } else if (arg === '--cache-dir') {
      options.cacheDir = path.resolve(argv[i + 1] || '')
      i += 1
    } else if (arg.startsWith('--cache-dir=')) {
      options.cacheDir = path.resolve(arg.slice('--cache-dir='.length))
    } else if (arg === '--retries') {
      options.retries = Number.parseInt(argv[i + 1] || '3', 10)
      i += 1
    } else if (arg.startsWith('--retries=')) {
      options.retries = Number.parseInt(arg.slice('--retries='.length), 10)
    } else if (arg === '--timeout-ms') {
      options.timeoutMs = Number.parseInt(argv[i + 1] || '90000', 10)
      i += 1
    } else if (arg.startsWith('--timeout-ms=')) {
      options.timeoutMs = Number.parseInt(arg.slice('--timeout-ms='.length), 10)
    } else if (arg === '--clash-rs-repo') {
      options.clashRsRepo = argv[i + 1] || ''
      i += 1
    } else if (arg.startsWith('--clash-rs-repo=')) {
      options.clashRsRepo = arg.slice('--clash-rs-repo='.length)
    } else {
      throw new Error(`Unknown CLI argument: ${arg}`)
    }
  }

  if (!SUPPORTED_PLATFORMS.has(options.platform)) {
    throw new Error(
      `Unsupported --platform "${options.platform}" (expected win32 | linux | darwin)`
    )
  }
  if (!SUPPORTED_ARCHS.has(options.arch)) {
    throw new Error(`Unsupported --arch "${options.arch}" (expected x64 | arm64 | ia32)`)
  }

  const targetKey = `${options.platform}-${options.arch}`
  if (
    !MIHOMO_MAP[targetKey] ||
    !CLASH_RS_MAP[targetKey] ||
    !MIHOMO_ALPHA_MAP[targetKey] ||
    !MIHOMO_SMART_MAP[targetKey]
  ) {
    throw new Error(`Unsupported platform-arch combination: "${targetKey}"`)
  }

  if (!Number.isInteger(options.retries) || options.retries < 1) {
    throw new Error(`Invalid --retries value: ${String(options.retries)}`)
  }
  if (!Number.isInteger(options.timeoutMs) || options.timeoutMs < 1000) {
    throw new Error(`Invalid --timeout-ms value: ${String(options.timeoutMs)}`)
  }
  options.clashRsRepo = validateClashRsRepo(options.clashRsRepo)

  return options
}

async function readResponseWithCap(response, maxBytes) {
  if (!response.body || typeof response.body.getReader !== 'function') {
    const ab = await response.arrayBuffer()
    if (ab.byteLength > maxBytes) {
      throw new Error(`Response exceeded max allowed size (${ab.byteLength} > ${maxBytes} bytes)`)
    }
    return Buffer.from(ab)
  }
  const reader = response.body.getReader()
  const chunks = []
  let total = 0
  try {
    while (true) {
      const { done, value } = await reader.read()
      if (done) break
      const chunk = Buffer.from(value)
      total += chunk.length
      if (total > maxBytes) {
        await reader.cancel().catch(() => {})
        throw new Error(`Response exceeded max allowed size (> ${maxBytes} bytes)`)
      }
      chunks.push(chunk)
    }
  } finally {
    reader.releaseLock()
  }
  return Buffer.concat(chunks, total)
}

export async function fetchWithRetry(
  url,
  { retries = 3, timeoutMs = 90_000, responseType = 'buffer', maxBytes } = {}
) {
  const cap =
    typeof maxBytes === 'number' && maxBytes > 0
      ? maxBytes
      : responseType === 'text'
        ? MAX_TEXT_RESPONSE_BYTES
        : MAX_CACHED_BINARY_BYTES
  let lastError = null

  for (let attempt = 1; attempt <= retries; attempt += 1) {
    try {
      let currentUrl = url
      let response = null
      for (let hop = 0; hop <= MAX_FETCH_REDIRECTS; hop += 1) {
        const parsed = new URL(currentUrl)
        if (parsed.protocol !== 'https:') {
          const policyErr = new Error(`Refusing non-HTTPS URL "${currentUrl}"`)
          policyErr.noRetry = true
          throw policyErr
        }
        response = await fetch(currentUrl, {
          method: 'GET',
          redirect: 'manual',
          signal: AbortSignal.timeout(timeoutMs),
          headers: buildRequestHeaders(currentUrl)
        })
        if (
          response.status >= 300 &&
          response.status < 400 &&
          response.headers.get('location')
        ) {
          await response.body?.cancel?.().catch(() => {})
          if (hop === MAX_FETCH_REDIRECTS) {
            const tooManyErr = new Error(`Too many redirects for "${url}"`)
            tooManyErr.noRetry = true
            throw tooManyErr
          }
          const nextUrl = new URL(response.headers.get('location'), currentUrl)
          if (nextUrl.protocol !== 'https:') {
            const policyErr = new Error(`Refusing non-HTTPS redirect target "${nextUrl.toString()}"`)
            policyErr.noRetry = true
            throw policyErr
          }
          currentUrl = nextUrl.toString()
          continue
        }
        break
      }

      if (!response || !response.ok) {
        throw new Error(
          `HTTP ${response ? `${response.status} ${response.statusText}` : 'no response'} for "${url}"`
        )
      }
      const buf = await readResponseWithCap(response, cap)
      if (responseType === 'text') {
        return buf.toString('utf-8').trim()
      }
      return buf
    } catch (error) {
      if (error && error.noRetry) {
        throw error
      }
      lastError = error
      const msg = error instanceof Error ? error.message : String(error)
      console.warn(`[prepare-rust-sidecar] Attempt ${attempt}/${retries} failed for ${url}: ${msg}`)
      if (attempt < retries) {
        await sleep(1200 * attempt)
      }
    }
  }

  throw lastError instanceof Error
    ? lastError
    : new Error(`Failed to fetch "${url}" after ${retries} attempts`)
}

async function downloadFileAtomic(url, destinationPath, { retries, timeoutMs }) {
  fs.mkdirSync(path.dirname(destinationPath), { recursive: true })
  const partPath = `${destinationPath}.part-${process.pid}-${Date.now()}`
  try {
    const data = await fetchWithRetry(url, { retries, timeoutMs, responseType: 'buffer' })
    fs.writeFileSync(partPath, data)
    fs.rmSync(destinationPath, { force: true })
    fs.renameSync(partPath, destinationPath)
  } finally {
    fs.rmSync(partPath, { force: true })
  }
}

function isUsableCachedFile(filePath, minBytes = 1024) {
  try {
    const stat = fs.statSync(filePath)
    return stat.isFile() && stat.size >= minBytes
  } catch {
    return false
  }
}

function extractZipArchive(zipPath, extractDir) {
  fs.mkdirSync(extractDir, { recursive: true })
  const attempts = [
    {
      cmd: '7z',
      args: ['x', '-y', `-o${extractDir}`, zipPath]
    }
  ]

  if (process.platform === 'win32') {
    attempts.push(
      {
        cmd: 'tar',
        args: ['-xf', zipPath, '-C', extractDir]
      },
      {
        cmd: 'powershell',
        args: [
          '-NoProfile',
          '-NonInteractive',
          '-Command',
          `Expand-Archive -LiteralPath '${zipPath.replace(/'/g, "''")}' -DestinationPath '${extractDir.replace(/'/g, "''")}' -Force`
        ]
      }
    )
  } else {
    attempts.push(
      {
        cmd: 'unzip',
        args: ['-o', zipPath, '-d', extractDir]
      },
      {
        cmd: 'bsdtar',
        args: ['-xf', zipPath, '-C', extractDir]
      }
    )
  }

  const errors = []
  for (const item of attempts) {
    try {
      execFileSync(item.cmd, item.args, {
        stdio: ['ignore', 'pipe', 'pipe']
      })
      return
    } catch (error) {
      errors.push(
        `${item.cmd}: ${error instanceof Error ? error.message.split('\n')[0] : String(error)}`
      )
    }
  }

  throw new Error(`Unable to extract zip "${zipPath}" using system tools (${errors.join(' | ')})`)
}

async function extractGunzipFile(gzPath, outputPath) {
  fs.mkdirSync(path.dirname(outputPath), { recursive: true })
  const partPath = `${outputPath}.part-${process.pid}-${Date.now()}`
  try {
    await pipeline(fs.createReadStream(gzPath), zlib.createGunzip(), fs.createWriteStream(partPath))
    fs.rmSync(outputPath, { force: true })
    fs.renameSync(partPath, outputPath)
  } finally {
    fs.rmSync(partPath, { force: true })
  }
}

export function readManifest(manifestPath) {
  try {
    const parsed = JSON.parse(fs.readFileSync(manifestPath, 'utf-8'))
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
      return { platform: '', arch: '', cores: {} }
    }
    return {
      platform: typeof parsed.platform === 'string' ? parsed.platform : '',
      arch: typeof parsed.arch === 'string' ? parsed.arch : '',
      cores:
        parsed.cores && typeof parsed.cores === 'object' && !Array.isArray(parsed.cores)
          ? parsed.cores
          : {}
    }
  } catch {
    return { platform: '', arch: '', cores: {} }
  }
}

function writeManifest(manifestPath, manifest) {
  const dir = path.dirname(manifestPath)
  fs.mkdirSync(dir, { recursive: true })
  const nonce = crypto.randomBytes(8).toString('hex')
  const tmpPath = path.join(dir, `.sidecar-manifest.${process.pid}.${nonce}.tmp`)
  try {
    fs.writeFileSync(tmpPath, `${JSON.stringify(manifest, null, 2)}\n`, {
      encoding: 'utf-8',
      flag: 'wx'
    })
    fs.renameSync(tmpPath, manifestPath)
  } catch (err) {
    fs.rmSync(tmpPath, { force: true })
    throw err
  }
}

export function buildCoreSpec(
  kind,
  targetPlatform,
  targetArch,
  version,
  releaseTag,
  clashRsRepo = DEFAULT_CLASH_RS_REPO
) {
  const key = `${targetPlatform}-${targetArch}`
  const isWin = targetPlatform === 'win32'
  const ext = isWin ? 'zip' : 'gz'

  if (kind === 'clash-rs') {
    const { repo, downloadBaseUrl } = clashRsRepoUrls(clashRsRepo)
    const safeVersion = validateClashRsVersionToken(version, 'clash-rs version.txt')
    const rawTag =
      releaseTag ||
      (safeVersion === 'latest' || safeVersion.includes('+')
        ? 'latest'
        : safeVersion.startsWith('v') || safeVersion.startsWith('V')
          ? safeVersion
          : `v${safeVersion}`)
    const safeTag = validateClashRsTag(rawTag)
    const assetName = CLASH_RS_MAP[key]
    if (!assetName) {
      throw new Error(`Unsupported clash-rs target: "${key}"`)
    }
    const encodedTag = encodeURIComponent(safeTag)
    return {
      name: 'clash-rs',
      repo,
      version: safeVersion,
      releaseTag: safeTag,
      isRawBinary: true,
      targetFile: `clash-rs${isWin ? '.exe' : ''}`,
      expectedEntry: assetName,
      archiveName: assetName,
      downloadURL: `${downloadBaseUrl}/${encodedTag}/${assetName}`,
      sha256SumsURL: `${downloadBaseUrl}/${encodedTag}/SHA256SUMS`
    }
  }

  const safeVersion = validateVersionToken(version, `${kind} version.txt`)

  if (kind === 'mihomo') {
    const assetBase = MIHOMO_MAP[key]
    const archiveName = `${assetBase}-${safeVersion}.${ext}`
    return {
      name: 'mihomo',
      version: safeVersion,
      targetFile: `mihomo${isWin ? '.exe' : ''}`,
      expectedEntry: `${assetBase}${isWin ? '.exe' : ''}`,
      archiveName,
      downloadURL: `${MIHOMO_URL_PREFIX}/${safeVersion}/${archiveName}`
    }
  }

  if (kind === 'mihomo-alpha') {
    const assetBase = MIHOMO_ALPHA_MAP[key]
    const archiveName = `${assetBase}-${safeVersion}.${ext}`
    return {
      name: 'mihomo-alpha',
      version: safeVersion,
      targetFile: `mihomo-alpha${isWin ? '.exe' : ''}`,
      expectedEntry: `${assetBase}${isWin ? '.exe' : ''}`,
      archiveName,
      downloadURL: `${MIHOMO_ALPHA_URL_PREFIX}/${archiveName}`
    }
  }

  if (kind === 'mihomo-smart') {
    const assetBase = MIHOMO_SMART_MAP[key]
    const archiveName = `${assetBase}-${safeVersion}.${ext}`
    return {
      name: 'mihomo-smart',
      version: safeVersion,
      targetFile: `mihomo-smart${isWin ? '.exe' : ''}`,
      expectedEntry: `${assetBase}${isWin ? '.exe' : ''}`,
      archiveName,
      downloadURL: `${MIHOMO_SMART_URL_PREFIX}/${archiveName}`
    }
  }

  throw new Error(`Unknown sidecar core kind: "${String(kind)}"`)
}

export function readCachedBinarySafe(
  filePath,
  { minBytes = MIN_RAW_BINARY_BYTES, maxBytes = MAX_CACHED_BINARY_BYTES } = {}
) {
  let fd = -1
  try {
    const lst = fs.lstatSync(filePath)
    if (!lst.isFile() || lst.isSymbolicLink() || lst.size < minBytes || lst.size > maxBytes) {
      return null
    }
    const readFlags = fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW || 0)
    fd = fs.openSync(filePath, readFlags)
    const fst = fs.fstatSync(fd)
    if (
      !fst.isFile() ||
      fst.dev !== lst.dev ||
      fst.ino !== lst.ino ||
      fst.size < minBytes ||
      fst.size > maxBytes
    ) {
      return null
    }
    const chunks = []
    let total = 0
    const buf = Buffer.allocUnsafe(64 * 1024)
    while (true) {
      const n = fs.readSync(fd, buf, 0, buf.length, null)
      if (n === 0) break
      total += n
      if (total > maxBytes) {
        return null
      }
      chunks.push(Buffer.from(buf.subarray(0, n)))
    }
    if (total < minBytes) {
      return null
    }
    return Buffer.concat(chunks, total)
  } catch {
    return null
  } finally {
    if (fd >= 0) {
      fs.closeSync(fd)
    }
  }
}

export function writeExclusiveAtomic(destPath, bytes, makeExec, targetPlatform = process.platform) {
  const parentDir = path.dirname(destPath)
  fs.mkdirSync(parentDir, { recursive: true })
  const nonce = crypto.randomBytes(8).toString('hex')
  const partPath = `${destPath}.part-${process.pid}-${nonce}`
  const flags =
    fs.constants.O_WRONLY |
    fs.constants.O_CREAT |
    fs.constants.O_EXCL |
    (fs.constants.O_NOFOLLOW || 0)
  let created = false
  let hasBackup = false
  const candidateBackup = `${destPath}.bak-${process.pid}-${nonce}`
  try {
    const fd = fs.openSync(partPath, flags, makeExec ? 0o755 : 0o644)
    created = true
    try {
      fs.writeFileSync(fd, bytes)
      if (makeExec && targetPlatform !== 'win32' && typeof fs.fchmodSync === 'function') {
        fs.fchmodSync(fd, 0o755)
      }
      if (typeof fs.fsyncSync === 'function') {
        fs.fsyncSync(fd)
      }
    } finally {
      fs.closeSync(fd)
    }
    if (process.platform === 'win32') {
      let destExists = false
      try {
        fs.lstatSync(destPath)
        destExists = true
      } catch {
        destExists = false
      }
      if (destExists) {
        fs.renameSync(destPath, candidateBackup)
        hasBackup = true
      }
    }
    try {
      fs.renameSync(partPath, destPath)
      created = false
    } catch (installErr) {
      if (hasBackup) {
        try {
          fs.renameSync(candidateBackup, destPath)
          hasBackup = false
        } catch {
          // Keep `candidateBackup` untouched so caller does not lose the prior binary.
        }
      }
      throw installErr
    }
  } finally {
    if (created) {
      fs.rmSync(partPath, { force: true })
    }
  }
  if (hasBackup) {
    try {
      fs.rmSync(candidateBackup, { force: true })
    } catch {
      // Best-effort cleanup; new verified binary is already installed at `destPath`.
    }
  }
}

export function shouldResetManifestForTarget(prevManifest, targetPlatform, targetArch) {
  const cores =
    prevManifest && prevManifest.cores && typeof prevManifest.cores === 'object'
      ? prevManifest.cores
      : {}
  const hasPrevMetadata = Boolean(
    prevManifest?.platform || prevManifest?.arch || Object.keys(cores).length > 0
  )
  return (
    hasPrevMetadata &&
    (prevManifest.platform !== targetPlatform || prevManifest.arch !== targetArch)
  )
}

function ensureSafeCacheDir(cacheDir) {
  fs.mkdirSync(cacheDir, { recursive: true, mode: 0o700 })
  const st = fs.lstatSync(cacheDir)
  if (!st.isDirectory() || st.isSymbolicLink()) {
    throw new Error(`Refusing unsafe cache directory (symlink or non-directory): ${cacheDir}`)
  }
  if (typeof process.getuid === 'function' && st.uid !== process.getuid()) {
    throw new Error(`Refusing cache directory owned by another user: ${cacheDir}`)
  }
}

async function prepareSingleCore(spec, options, sidecarDir, manifest) {
  const targetPath = path.join(sidecarDir, spec.targetFile)
  const manifestVersionKey = spec.isRawBinary
    ? `${spec.repo || DEFAULT_CLASH_RS_REPO}@${spec.releaseTag}`
    : spec.version
  const isSameTarget =
    manifest.platform === options.platform &&
    manifest.arch === options.arch &&
    manifest.cores?.[spec.name] === manifestVersionKey &&
    (!spec.isRawBinary || spec.releaseTag !== 'latest')

  if (!options.force && isSameTarget && isUsableCachedFile(targetPath, MIN_RAW_BINARY_BYTES)) {
    logInfo(`[CACHE HIT] ${spec.targetFile} (${spec.version})`)
    return
  }

  fs.mkdirSync(sidecarDir, { recursive: true })
  const archiveCachePath = path.join(
    options.cacheDir,
    `${options.platform}-${options.arch}`,
    spec.name,
    spec.archiveName
  )

  if (spec.isRawBinary) {
    if (!spec.sha256SumsURL) {
      throw new Error(`Missing sha256SumsURL for raw binary sidecar "${spec.name}"`)
    }
    const sumsText = await fetchWithRetry(spec.sha256SumsURL, {
      retries: options.retries,
      timeoutMs: options.timeoutMs,
      responseType: 'text'
    })
    const expectedSha = parseSha256SumsForAsset(sumsText, spec.archiveName)

    ensureSafeCacheDir(options.cacheDir)
    let data = null
    if (!options.force) {
      const cached = readCachedBinarySafe(archiveCachePath)
      if (cached) {
        if (sha256Hex(cached) === expectedSha) {
          logInfo(`Reusing cached verified binary ${spec.archiveName}`)
          data = cached
        } else {
          logInfo(`Cached ${spec.archiveName} failed SHA-256 check; re-downloading`)
        }
      }
    }

    if (!data) {
      logInfo(`Downloading ${spec.name} (${spec.version}) from ${spec.downloadURL}`)
      data = await fetchWithRetry(spec.downloadURL, {
        retries: options.retries,
        timeoutMs: options.timeoutMs,
        responseType: 'buffer',
        maxBytes: MAX_CACHED_BINARY_BYTES
      })
      if (data.length < MIN_RAW_BINARY_BYTES) {
        throw new Error(
          `Downloaded ${spec.archiveName} is unexpectedly small (${data.length} bytes)`
        )
      }
      const actualSha = sha256Hex(data)
      if (actualSha !== expectedSha) {
        throw new Error(
          `SHA-256 mismatch for ${spec.archiveName}: expected ${expectedSha}, got ${actualSha}`
        )
      }
      writeExclusiveAtomic(archiveCachePath, data, false, options.platform)
    }

    writeExclusiveAtomic(targetPath, data, true, options.platform)
    logInfo(`Prepared verified sidecar -> ${targetPath}`)
    return
  }

  if (options.force || !isUsableCachedFile(archiveCachePath, 100 * 1024)) {
    logInfo(`Downloading ${spec.name} (${spec.version}) from ${spec.downloadURL}`)
    await downloadFileAtomic(spec.downloadURL, archiveCachePath, {
      retries: options.retries,
      timeoutMs: options.timeoutMs
    })
  } else {
    logInfo(`Reusing cached archive ${spec.archiveName}`)
  }

  if (spec.archiveName.endsWith('.zip')) {
    const tempExtractDir = fs.mkdtempSync(path.join(os.tmpdir(), `cp-sidecar-${spec.name}-`))
    try {
      extractZipArchive(archiveCachePath, tempExtractDir)
      const directPath = path.join(tempExtractDir, spec.expectedEntry)
      let extractedBinPath = directPath

      if (!fs.existsSync(extractedBinPath)) {
        const entries = fs.readdirSync(tempExtractDir)
        const fallbackExe = entries.find((f) => f.toLowerCase().endsWith('.exe')) || entries[0]
        if (!fallbackExe) {
          throw new Error(`Archive "${spec.archiveName}" extracted empty directory`)
        }
        extractedBinPath = path.join(tempExtractDir, fallbackExe)
      }

      fs.rmSync(targetPath, { force: true })
      fs.copyFileSync(extractedBinPath, targetPath)
    } finally {
      fs.rmSync(tempExtractDir, { recursive: true, force: true })
    }
  } else {
    await extractGunzipFile(archiveCachePath, targetPath)
  }

  if (options.platform !== 'win32') {
    fs.chmodSync(targetPath, 0o755)
  }

  logInfo(`Prepared sidecar -> ${targetPath}`)
}

async function prepareGeoResource(resource, options, filesDir) {
  const targetPath = path.join(filesDir, resource.file)
  if (!options.force && isUsableCachedFile(targetPath, 1024)) {
    logInfo(`[CACHE HIT] Geo resource ${resource.file}`)
    return
  }

  logInfo(`Downloading Geo resource ${resource.file} from ${resource.downloadURL}`)
  await downloadFileAtomic(resource.downloadURL, targetPath, {
    retries: options.retries,
    timeoutMs: options.timeoutMs
  })
  logInfo(`Prepared Geo resource -> ${targetPath}`)
}

export async function prepareRustSidecar(rawOptions = {}) {
  const options =
    rawOptions && rawOptions.platform && rawOptions.arch
      ? rawOptions
      : { ...parsePrepareArgs([]), ...rawOptions }

  const sidecarDir = path.join(options.outDir, 'sidecar')
  const filesDir = path.join(options.outDir, 'files')
  const manifestPath = path.join(sidecarDir, '.sidecar-manifest.json')
  const prevManifest = readManifest(manifestPath)

  const targetChanged = shouldResetManifestForTarget(
    prevManifest,
    options.platform,
    options.arch
  )
  // If switching target platform/arch into the same sidecarDir, clear stale opposite-OS binaries
  // and remove the old manifest immediately so partial failures never leave poisoned cache metadata.
  if (targetChanged && fs.existsSync(sidecarDir)) {
    for (const staleName of [
      'mihomo',
      'mihomo.exe',
      'clash-rs',
      'clash-rs.exe',
      'mihomo-alpha',
      'mihomo-alpha.exe',
      'mihomo-smart',
      'mihomo-smart.exe'
    ]) {
      fs.rmSync(path.join(sidecarDir, staleName), { force: true })
    }
    fs.rmSync(manifestPath, { force: true })
  }

  logInfo(
    `Target: ${options.platform}-${options.arch} | mode: ${options.minimal ? 'minimal' : 'full'} | outDir: ${options.outDir}`
  )

  const nextManifest = {
    platform: options.platform,
    arch: options.arch,
    cores: targetChanged ? {} : { ...(prevManifest.cores || {}) }
  }

  const releaseVersion = validateVersionToken(
    await fetchWithRetry(MIHOMO_VERSION_URL, {
      retries: options.retries,
      timeoutMs: options.timeoutMs,
      responseType: 'text'
    }),
    'mihomo version.txt'
  )
  const mihomoSpec = buildCoreSpec('mihomo', options.platform, options.arch, releaseVersion)
  await prepareSingleCore(mihomoSpec, options, sidecarDir, prevManifest)
  nextManifest.cores.mihomo = releaseVersion
  writeManifest(manifestPath, nextManifest)

  if (!options.minimal) {
    const clashRsUrls = clashRsRepoUrls(options.clashRsRepo)
    let clashRsTag = null
    try {
      const releaseJson = JSON.parse(
        await fetchWithRetry(clashRsUrls.latestApiUrl, {
          retries: options.retries,
          timeoutMs: options.timeoutMs,
          responseType: 'text'
        })
      )
      clashRsTag = validateClashRsTag(releaseJson?.tag_name)
    } catch (err) {
      logInfo(
        `Falling back to ${clashRsUrls.repo} version.txt (${err instanceof Error ? err.message : String(err)})`
      )
    }
    const clashRsVersion = clashRsTag
      ? validateClashRsVersionToken(clashRsTag, `${clashRsUrls.repo} releases/latest`)
      : validateClashRsVersionToken(
          await fetchWithRetry(clashRsUrls.versionUrl, {
            retries: options.retries,
            timeoutMs: options.timeoutMs,
            responseType: 'text'
          }),
          `${clashRsUrls.repo} version.txt`
        )
    const clashRsSpec = buildCoreSpec(
      'clash-rs',
      options.platform,
      options.arch,
      clashRsVersion,
      clashRsTag || undefined,
      clashRsUrls.repo
    )
    await prepareSingleCore(clashRsSpec, options, sidecarDir, prevManifest)
    nextManifest.cores['clash-rs'] = `${clashRsSpec.repo}@${clashRsSpec.releaseTag}`
    writeManifest(manifestPath, nextManifest)

    const alphaVersion = validateVersionToken(
      await fetchWithRetry(MIHOMO_ALPHA_VERSION_URL, {
        retries: options.retries,
        timeoutMs: options.timeoutMs,
        responseType: 'text'
      }),
      'mihomo-alpha version.txt'
    )
    const alphaSpec = buildCoreSpec('mihomo-alpha', options.platform, options.arch, alphaVersion)
    await prepareSingleCore(alphaSpec, options, sidecarDir, prevManifest)
    nextManifest.cores['mihomo-alpha'] = alphaVersion
    writeManifest(manifestPath, nextManifest)

    const smartVersion = validateVersionToken(
      await fetchWithRetry(MIHOMO_SMART_VERSION_URL, {
        retries: options.retries,
        timeoutMs: options.timeoutMs,
        responseType: 'text'
      }),
      'mihomo-smart version.txt'
    )
    const smartSpec = buildCoreSpec('mihomo-smart', options.platform, options.arch, smartVersion)
    await prepareSingleCore(smartSpec, options, sidecarDir, prevManifest)
    nextManifest.cores['mihomo-smart'] = smartVersion
    writeManifest(manifestPath, nextManifest)
  }

  const selectedGeoResources = options.minimal
    ? GEO_RESOURCES.filter((item) => item.minimal)
    : GEO_RESOURCES

  for (const resource of selectedGeoResources) {
    await prepareGeoResource(resource, options, filesDir)
  }

  logInfo('All sidecar binaries and Geo data files are ready.')
}

async function runCli() {
  let options
  try {
    options = parsePrepareArgs(process.argv.slice(2))
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error))
    process.exit(1)
  }

  try {
    await prepareRustSidecar(options)
  } catch (error) {
    console.error(
      `[prepare-rust-sidecar] Failed: ${error instanceof Error ? error.message : String(error)}`
    )
    process.exit(1)
  }
}

const isDirectExecution =
  Boolean(process.argv[1]) && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url

if (isDirectExecution) {
  void runCli()
}
