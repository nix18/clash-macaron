import { execFileSync } from 'node:child_process'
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

export function buildRequestHeaders(url, env = process.env) {
  const headers = {
    'User-Agent': 'clash-party-rust-builder'
  }
  const token = typeof env?.GITHUB_TOKEN === 'string' ? env.GITHUB_TOKEN.trim() : ''
  if (token) {
    try {
      const { hostname } = new URL(url)
      if (GITHUB_AUTH_HOSTS.has(hostname)) {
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
  if (!MIHOMO_MAP[targetKey] || !MIHOMO_ALPHA_MAP[targetKey] || !MIHOMO_SMART_MAP[targetKey]) {
    throw new Error(`Unsupported platform-arch combination: "${targetKey}"`)
  }

  if (!Number.isInteger(options.retries) || options.retries < 1) {
    throw new Error(`Invalid --retries value: ${String(options.retries)}`)
  }
  if (!Number.isInteger(options.timeoutMs) || options.timeoutMs < 1000) {
    throw new Error(`Invalid --timeout-ms value: ${String(options.timeoutMs)}`)
  }

  return options
}

async function fetchWithRetry(url, { retries = 3, timeoutMs = 90_000, responseType = 'buffer' }) {
  let lastError = null

  for (let attempt = 1; attempt <= retries; attempt += 1) {
    try {
      const response = await fetch(url, {
        method: 'GET',
        redirect: 'follow',
        signal: AbortSignal.timeout(timeoutMs),
        headers: buildRequestHeaders(url)
      })

      if (!response.ok) {
        throw new Error(`HTTP ${response.status} ${response.statusText} for "${url}"`)
      }

      if (responseType === 'text') {
        return (await response.text()).trim()
      }

      const arrayBuffer = await response.arrayBuffer()
      return Buffer.from(arrayBuffer)
    } catch (error) {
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

function readManifest(manifestPath) {
  try {
    return JSON.parse(fs.readFileSync(manifestPath, 'utf-8'))
  } catch {
    return { platform: '', arch: '', cores: {} }
  }
}

function writeManifest(manifestPath, manifest) {
  fs.mkdirSync(path.dirname(manifestPath), { recursive: true })
  fs.writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`, 'utf-8')
}

export function buildCoreSpec(kind, targetPlatform, targetArch, version) {
  const safeVersion = validateVersionToken(version, `${kind} version.txt`)
  const key = `${targetPlatform}-${targetArch}`
  const isWin = targetPlatform === 'win32'
  const ext = isWin ? 'zip' : 'gz'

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

async function prepareSingleCore(spec, options, sidecarDir, manifest) {
  const targetPath = path.join(sidecarDir, spec.targetFile)
  const isSameTarget =
    manifest.platform === options.platform &&
    manifest.arch === options.arch &&
    manifest.cores?.[spec.name] === spec.version

  if (!options.force && isSameTarget && isUsableCachedFile(targetPath, 100 * 1024)) {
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

  // If switching target platform/arch into the same sidecarDir, clear stale opposite-OS binaries
  if (
    prevManifest.platform &&
    (prevManifest.platform !== options.platform || prevManifest.arch !== options.arch) &&
    fs.existsSync(sidecarDir)
  ) {
    for (const staleName of [
      'mihomo',
      'mihomo.exe',
      'mihomo-alpha',
      'mihomo-alpha.exe',
      'mihomo-smart',
      'mihomo-smart.exe'
    ]) {
      fs.rmSync(path.join(sidecarDir, staleName), { force: true })
    }
  }

  logInfo(
    `Target: ${options.platform}-${options.arch} | mode: ${options.minimal ? 'minimal' : 'full'} | outDir: ${options.outDir}`
  )

  const nextManifest = {
    platform: options.platform,
    arch: options.arch,
    cores: { ...(prevManifest.cores || {}) }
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

  if (!options.minimal) {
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
  }

  writeManifest(manifestPath, nextManifest)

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
