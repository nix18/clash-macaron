import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const __filename = fileURLToPath(import.meta.url)
const __dirname = path.dirname(__filename)
const DEFAULT_ROOT_DIR = path.resolve(__dirname, '..')
const SEMVER_CORE_RE = /^\d+\.\d+\.\d+$/
const FOUR_PART_VERSION_RE = /^\d+\.\d+\.\d+\.\d+$/

export const MAX_PE_VERSION_SEGMENT = 65535
export const WORKSPACE_CRATE_NAMES = ['cp-types', 'cp-core', 'cp-ui', 'cp-app']

export function detectEol(content) {
  return content.includes('\r\n') ? '\r\n' : '\n'
}

function assertU16Segment(
  rawSegment,
  { min = 0, max = MAX_PE_VERSION_SEGMENT, label = 'segment' }
) {
  const value = Number(rawSegment)
  if (!Number.isInteger(value) || value < min || value > max) {
    throw new Error(
      `${label} "${String(rawSegment)}" is out of Windows PE u16 range (${min}..=${max})`
    )
  }
  return value
}

export function validateFourPartVersionSegments(versionStr) {
  if (typeof versionStr !== 'string' || !FOUR_PART_VERSION_RE.test(versionStr)) {
    throw new Error(`Invalid 4-segment version "${String(versionStr)}"`)
  }
  const [major, minor, patch, forkPatch] = versionStr.split('.')
  assertU16Segment(major, { min: 0, label: 'Major version segment' })
  assertU16Segment(minor, { min: 0, label: 'Minor version segment' })
  assertU16Segment(patch, { min: 0, label: 'Patch version segment' })
  assertU16Segment(forkPatch, { min: 1, label: 'forkPatch segment' })
}

export function cleanUpstreamVersion(rawVersion) {
  if (typeof rawVersion !== 'string' || rawVersion.trim().length === 0) {
    throw new Error(`Invalid upstream version: ${String(rawVersion)}`)
  }
  const cleaned = rawVersion.trim().replace(/^v/, '').replace(/-.*$/, '').replace(/\+.*$/, '')

  if (!SEMVER_CORE_RE.test(cleaned)) {
    throw new Error(
      `Upstream version "${rawVersion}" (cleaned: "${cleaned}") is not a valid 3-segment SemVer`
    )
  }

  const [major, minor, patch] = cleaned.split('.')
  assertU16Segment(major, { min: 0, label: `Upstream version "${rawVersion}" major segment` })
  assertU16Segment(minor, { min: 0, label: `Upstream version "${rawVersion}" minor segment` })
  assertU16Segment(patch, { min: 0, label: `Upstream version "${rawVersion}" patch segment` })

  return cleaned
}

export function normalizeGitTag(rawTag) {
  if (typeof rawTag !== 'string') return ''
  const trimmed = rawTag.trim()
  if (trimmed.startsWith('refs/tags/')) {
    return trimmed.slice('refs/tags/'.length)
  }
  return trimmed
}

export function computeNextRustVersion(
  currentState,
  upstreamVersion,
  { bump = false, existingTags = [] } = {}
) {
  const cleanUpstream = cleanUpstreamVersion(upstreamVersion)
  const tagSet = new Set(
    (existingTags ?? []).map((tag) => normalizeGitTag(String(tag))).filter((tag) => tag.length > 0)
  )

  const hasReleasedTag = (base, patch) =>
    tagSet.has(`v${base}.${patch}`) || tagSet.has(`${base}.${patch}`)

  const prevBase =
    currentState && typeof currentState.upstreamBase === 'string'
      ? currentState.upstreamBase.trim()
      : ''

  let prevPatch = 1
  if (currentState && currentState.forkPatch !== undefined) {
    if (
      !Number.isInteger(currentState.forkPatch) ||
      currentState.forkPatch < 1 ||
      currentState.forkPatch > MAX_PE_VERSION_SEGMENT
    ) {
      throw new Error(
        `forkPatch must be an integer in 1..=${MAX_PE_VERSION_SEGMENT}, got "${String(currentState.forkPatch)}"`
      )
    }
    prevPatch = currentState.forkPatch
  }

  let upstreamBase = cleanUpstream
  let forkPatch = prevPatch

  if (cleanUpstream !== prevBase) {
    upstreamBase = cleanUpstream
    forkPatch = 1
    while (hasReleasedTag(upstreamBase, forkPatch)) {
      forkPatch += 1
      if (forkPatch > MAX_PE_VERSION_SEGMENT) {
        throw new Error(
          `forkPatch "${forkPatch}" exceeds Windows PE u16 limit (1..=${MAX_PE_VERSION_SEGMENT})`
        )
      }
    }
  } else if (bump || hasReleasedTag(upstreamBase, forkPatch)) {
    forkPatch += 1
    while (hasReleasedTag(upstreamBase, forkPatch)) {
      forkPatch += 1
      if (forkPatch > MAX_PE_VERSION_SEGMENT) {
        throw new Error(
          `forkPatch "${forkPatch}" exceeds Windows PE u16 limit (1..=${MAX_PE_VERSION_SEGMENT})`
        )
      }
    }
  }

  if (!Number.isInteger(forkPatch) || forkPatch < 1 || forkPatch > MAX_PE_VERSION_SEGMENT) {
    throw new Error(
      `forkPatch "${String(forkPatch)}" exceeds Windows PE u16 limit (1..=${MAX_PE_VERSION_SEGMENT})`
    )
  }

  const releaseVersion = `${upstreamBase}.${forkPatch}`
  validateFourPartVersionSegments(releaseVersion)
  const cargoVersion = `${upstreamBase}+${forkPatch}`

  return {
    ...(currentState && typeof currentState === 'object' ? currentState : {}),
    upstreamBase,
    forkPatch,
    releaseVersion,
    cargoVersion,
    releaseRepo:
      currentState && typeof currentState.releaseRepo === 'string' && currentState.releaseRepo
        ? currentState.releaseRepo
        : 'nix18/clash-macaron',
    lastSyncedUpstreamCommit:
      currentState && typeof currentState.lastSyncedUpstreamCommit === 'string'
        ? currentState.lastSyncedUpstreamCommit
        : ''
  }
}

function matchTomlSectionHeader(trimmedLine) {
  if (!trimmedLine.startsWith('[')) return null
  const arrayTableMatch = trimmedLine.match(/^\[\[\s*([A-Za-z0-9_.-]+)\s*\]\]\s*(?:#.*)?$/)
  if (arrayTableMatch) {
    return { kind: 'array', name: arrayTableMatch[1] }
  }
  const tableMatch = trimmedLine.match(/^\[\s*([A-Za-z0-9_.-]+)\s*\]\s*(?:#.*)?$/)
  if (tableMatch) {
    return { kind: 'table', name: tableMatch[1] }
  }
  return null
}

function countTomlBracketDelta(line) {
  let delta = 0
  let inQuote = ''
  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i]
    if (inQuote) {
      if (ch === '\\' && inQuote === '"') {
        i += 1
        continue
      }
      if (ch === inQuote) {
        inQuote = ''
      }
      continue
    }
    if (ch === '"' || ch === "'") {
      inQuote = ch
      continue
    }
    if (ch === '#') {
      break
    }
    if (ch === '[') delta += 1
    else if (ch === ']') delta -= 1
  }
  return delta
}

export function readCargoWorkspaceVersion(cargoTomlContent) {
  const lines = cargoTomlContent.split(/\r?\n/)
  let inWorkspacePackage = false
  let bracketDepth = 0

  for (const line of lines) {
    const trimmed = line.trim()
    if (bracketDepth === 0) {
      const header = matchTomlSectionHeader(trimmed)
      if (header) {
        inWorkspacePackage = header.kind === 'table' && header.name === 'workspace.package'
        continue
      }
      if (inWorkspacePackage) {
        const match = line.match(/^\s*version\s*=\s*"([^"]+)"\s*(?:#.*)?$/)
        if (match) {
          return match[1]
        }
      }
    }
    bracketDepth = Math.max(0, bracketDepth + countTomlBracketDelta(line))
  }

  throw new Error('Failed to locate [workspace.package] version in rust-gui/Cargo.toml')
}

export function updateCargoWorkspaceVersion(cargoTomlContent, nextCargoVersion) {
  const eol = detectEol(cargoTomlContent)
  const lines = cargoTomlContent.split(/\r?\n/)
  let inWorkspacePackage = false
  let bracketDepth = 0
  let replaced = false

  const updatedLines = lines.map((line) => {
    const trimmed = line.trim()
    if (bracketDepth === 0) {
      const header = matchTomlSectionHeader(trimmed)
      if (header) {
        inWorkspacePackage = header.kind === 'table' && header.name === 'workspace.package'
        return line
      }
      if (inWorkspacePackage && !replaced) {
        const match = line.match(/^(\s*version\s*=\s*")([^"]+)("\s*(?:#.*)?)$/)
        if (match) {
          replaced = true
          bracketDepth = Math.max(0, bracketDepth + countTomlBracketDelta(line))
          return `${match[1]}${nextCargoVersion}${match[3]}`
        }
      }
    }
    bracketDepth = Math.max(0, bracketDepth + countTomlBracketDelta(line))
    return line
  })

  if (!replaced) {
    throw new Error('Failed to update [workspace.package] version in rust-gui/Cargo.toml')
  }

  return updatedLines.join(eol)
}

function scanCargoLockWorkspacePackages(cargoLockContent, packageNames = WORKSPACE_CRATE_NAMES) {
  const targetSet = new Set(packageNames)
  const lines = cargoLockContent.split(/\r?\n/)
  const matchedPackages = new Map()

  let currentBlock = null
  let bracketDepth = 0

  const flushBlock = () => {
    if (
      currentBlock &&
      !currentBlock.hasSource &&
      currentBlock.name &&
      targetSet.has(currentBlock.name)
    ) {
      matchedPackages.set(currentBlock.name, currentBlock)
    }
    currentBlock = null
  }

  for (let idx = 0; idx < lines.length; idx += 1) {
    const line = lines[idx]
    const trimmed = line.trim()

    if (bracketDepth === 0) {
      const header = matchTomlSectionHeader(trimmed)
      if (header) {
        flushBlock()
        if (header.kind === 'array' && header.name === 'package') {
          currentBlock = {
            name: '',
            version: '',
            versionLineIdx: -1,
            versionMatch: null,
            hasSource: false
          }
        }
        continue
      }

      if (currentBlock) {
        const nameMatch = line.match(/^\s*name\s*=\s*"([^"]+)"\s*(?:#.*)?$/)
        if (nameMatch) {
          currentBlock.name = nameMatch[1]
        } else {
          const versionMatch = line.match(/^(\s*version\s*=\s*")([^"]+)("\s*(?:#.*)?)$/)
          if (versionMatch) {
            currentBlock.version = versionMatch[2]
            currentBlock.versionLineIdx = idx
            currentBlock.versionMatch = versionMatch
          } else if (/^\s*source\s*=\s*"/.test(line)) {
            currentBlock.hasSource = true
          }
        }
      }
    }

    bracketDepth = Math.max(0, bracketDepth + countTomlBracketDelta(line))
  }

  flushBlock()
  return { lines, matchedPackages }
}

export function readCargoLockWorkspaceVersions(
  cargoLockContent,
  packageNames = WORKSPACE_CRATE_NAMES
) {
  const { matchedPackages } = scanCargoLockWorkspacePackages(cargoLockContent, packageNames)
  const versions = {}
  for (const [pkgName, block] of matchedPackages.entries()) {
    if (block.version) {
      versions[pkgName] = block.version
    }
  }
  return versions
}

export function updateCargoLockWorkspaceVersions(
  cargoLockContent,
  nextCargoVersion,
  packageNames = WORKSPACE_CRATE_NAMES
) {
  const eol = detectEol(cargoLockContent)
  const { lines, matchedPackages } = scanCargoLockWorkspacePackages(cargoLockContent, packageNames)

  const missing = []
  for (const pkgName of packageNames) {
    const block = matchedPackages.get(pkgName)
    if (!block || block.versionLineIdx < 0 || !block.versionMatch) {
      missing.push(pkgName)
    }
  }

  if (missing.length > 0) {
    throw new Error(
      `Failed to locate workspace package version(s) in rust-gui/Cargo.lock: ${missing.join(', ')}`
    )
  }

  const updatedLines = [...lines]
  for (const pkgName of packageNames) {
    const block = matchedPackages.get(pkgName)
    updatedLines[block.versionLineIdx] =
      `${block.versionMatch[1]}${nextCargoVersion}${block.versionMatch[3]}`
  }

  return updatedLines.join(eol)
}

export function getLocalGitTags(rootDir = DEFAULT_ROOT_DIR) {
  try {
    const output = execFileSync('git', ['tag', '--list', 'v*.*.*.*'], {
      cwd: rootDir,
      encoding: 'utf-8',
      stdio: ['ignore', 'pipe', 'ignore']
    })
    return output
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter(Boolean)
  } catch {
    return []
  }
}

export function validateRustVersionAlignment({
  pkgVersion,
  state,
  cargoTomlContent,
  cargoLockContent,
  expectedTag = ''
}) {
  const errors = []
  let cleanUpstream = ''

  try {
    cleanUpstream = cleanUpstreamVersion(pkgVersion)
  } catch (error) {
    errors.push(error instanceof Error ? error.message : String(error))
  }

  if (!state || typeof state !== 'object' || Array.isArray(state)) {
    errors.push('rust-version.json content is not a valid JSON object')
    return { valid: false, errors, cleanUpstream, cargoWorkspaceVersion: null }
  }

  if (typeof state.upstreamBase !== 'string' || !SEMVER_CORE_RE.test(state.upstreamBase)) {
    errors.push(
      `upstreamBase must be a clean 3-segment SemVer, got "${String(state.upstreamBase)}"`
    )
  } else {
    try {
      cleanUpstreamVersion(state.upstreamBase)
    } catch (error) {
      errors.push(error instanceof Error ? error.message : String(error))
    }
  }

  if (cleanUpstream && state.upstreamBase !== cleanUpstream) {
    errors.push(
      `upstreamBase mismatch: package.json="${cleanUpstream}" vs rust-version.json="${String(state.upstreamBase)}"`
    )
  }

  if (
    !Number.isInteger(state.forkPatch) ||
    state.forkPatch < 1 ||
    state.forkPatch > MAX_PE_VERSION_SEGMENT
  ) {
    errors.push(
      `forkPatch must be an integer in 1..=${MAX_PE_VERSION_SEGMENT}, got "${String(state.forkPatch)}"`
    )
  }

  const expectedReleaseVersion = `${String(state.upstreamBase)}.${String(state.forkPatch)}`
  if (state.releaseVersion !== expectedReleaseVersion) {
    errors.push(
      `releaseVersion mismatch: expected "${expectedReleaseVersion}", got "${String(state.releaseVersion)}"`
    )
  } else {
    try {
      validateFourPartVersionSegments(state.releaseVersion)
    } catch (error) {
      errors.push(error instanceof Error ? error.message : String(error))
    }
  }

  const expectedCargoVersion = `${String(state.upstreamBase)}+${String(state.forkPatch)}`
  if (state.cargoVersion !== expectedCargoVersion) {
    errors.push(
      `cargoVersion mismatch: expected "${expectedCargoVersion}", got "${String(state.cargoVersion)}"`
    )
  }

  let cargoWorkspaceVersion = null
  try {
    cargoWorkspaceVersion = readCargoWorkspaceVersion(cargoTomlContent)
    if (cargoWorkspaceVersion !== state.cargoVersion) {
      errors.push(
        `Cargo.toml [workspace.package].version mismatch: Cargo.toml="${cargoWorkspaceVersion}" vs rust-version.json="${String(state.cargoVersion)}"`
      )
    }
  } catch (error) {
    errors.push(error instanceof Error ? error.message : String(error))
  }

  if (typeof cargoLockContent === 'string') {
    const lockVersions = readCargoLockWorkspaceVersions(cargoLockContent)
    for (const crateName of WORKSPACE_CRATE_NAMES) {
      const actualVer = lockVersions[crateName]
      if (!actualVer) {
        errors.push(`Cargo.lock missing local workspace package "${crateName}"`)
      } else if (actualVer !== state.cargoVersion) {
        errors.push(
          `Cargo.lock package "${crateName}" version mismatch: Cargo.lock="${actualVer}" vs rust-version.json="${String(state.cargoVersion)}"`
        )
      }
    }
  }

  if (expectedTag && expectedTag.trim().length > 0) {
    const normalizedTag = normalizeGitTag(expectedTag)
    const requiredTag = `v${String(state.releaseVersion)}`
    if (normalizedTag !== requiredTag) {
      errors.push(`Git tag mismatch: expected "${requiredTag}", got "${normalizedTag}"`)
    }
  }

  return {
    valid: errors.length === 0,
    errors,
    cleanUpstream,
    cargoWorkspaceVersion
  }
}

export function applyRustVersion({
  bump = false,
  checkOnly = false,
  expectedTag = '',
  rootDir = DEFAULT_ROOT_DIR,
  existingTags,
  exitOnError = false
} = {}) {
  const pkgPath = path.join(rootDir, 'package.json')
  const statePath = path.join(rootDir, 'rust-version.json')
  const cargoTomlPath = path.join(rootDir, 'rust-gui', 'Cargo.toml')
  const cargoLockPath = path.join(rootDir, 'rust-gui', 'Cargo.lock')

  const fail = (message) => {
    if (exitOnError) {
      console.error(message)
      process.exit(1)
    }
    throw new Error(message)
  }

  if (bump && checkOnly) {
    return fail('Mutually exclusive options: bump and checkOnly cannot both be true')
  }

  if (!fs.existsSync(pkgPath)) {
    return fail(`Missing package.json at ${pkgPath}`)
  }
  if (!fs.existsSync(statePath)) {
    return fail(`Missing rust-version.json at ${statePath}`)
  }
  if (!fs.existsSync(cargoTomlPath)) {
    return fail(`Missing rust-gui/Cargo.toml at ${cargoTomlPath}`)
  }
  if (!fs.existsSync(cargoLockPath)) {
    return fail(`Missing rust-gui/Cargo.lock at ${cargoLockPath}`)
  }

  const pkgRaw = fs.readFileSync(pkgPath, 'utf-8')
  const stateRaw = fs.readFileSync(statePath, 'utf-8')
  const cargoRaw = fs.readFileSync(cargoTomlPath, 'utf-8')
  const cargoLockRaw = fs.readFileSync(cargoLockPath, 'utf-8')

  let pkg
  try {
    pkg = JSON.parse(pkgRaw)
  } catch (error) {
    return fail(
      `Failed to parse JSON in ${pkgPath}: ${error instanceof Error ? error.message : String(error)}`
    )
  }
  if (!pkg || typeof pkg !== 'object' || Array.isArray(pkg)) {
    return fail(`Invalid package.json root value in ${pkgPath}: expected a JSON object`)
  }

  let currentState
  try {
    currentState = JSON.parse(stateRaw)
  } catch (error) {
    return fail(
      `Failed to parse JSON in ${statePath}: ${error instanceof Error ? error.message : String(error)}`
    )
  }
  if (!currentState || typeof currentState !== 'object' || Array.isArray(currentState)) {
    return fail(`Invalid rust-version.json root value in ${statePath}: expected a JSON object`)
  }

  if (checkOnly) {
    const validation = validateRustVersionAlignment({
      pkgVersion: pkg.version,
      state: currentState,
      cargoTomlContent: cargoRaw,
      cargoLockContent: cargoLockRaw,
      expectedTag
    })

    if (!validation.valid) {
      return fail(
        `Rust version alignment check failed:\n${validation.errors.map((e) => `  - ${e}`).join('\n')}`
      )
    }

    return {
      state: currentState,
      changed: false,
      valid: true
    }
  }

  const resolvedTags = Array.isArray(existingTags) ? existingTags : getLocalGitTags(rootDir)
  let nextState
  try {
    nextState = computeNextRustVersion(currentState, pkg.version, {
      bump,
      existingTags: resolvedTags
    })
  } catch (error) {
    return fail(error instanceof Error ? error.message : String(error))
  }

  if (expectedTag && expectedTag.trim().length > 0) {
    const normalizedTag = normalizeGitTag(expectedTag)
    const requiredTag = `v${nextState.releaseVersion}`
    if (normalizedTag !== requiredTag) {
      return fail(
        `Git tag mismatch after compute: expected "${requiredTag}", got "${normalizedTag}"`
      )
    }
  }

  const stateEol = detectEol(stateRaw)
  const formattedState = `${JSON.stringify(nextState, null, 2).replace(/\n/g, stateEol)}${stateEol}`

  let updatedCargo
  let updatedCargoLock
  try {
    updatedCargo = updateCargoWorkspaceVersion(cargoRaw, nextState.cargoVersion)
    updatedCargoLock = updateCargoLockWorkspaceVersions(cargoLockRaw, nextState.cargoVersion)
  } catch (error) {
    return fail(error instanceof Error ? error.message : String(error))
  }

  let changed = false
  if (formattedState !== stateRaw) {
    fs.writeFileSync(statePath, formattedState, 'utf-8')
    changed = true
  }
  if (updatedCargo !== cargoRaw) {
    fs.writeFileSync(cargoTomlPath, updatedCargo, 'utf-8')
    changed = true
  }
  if (updatedCargoLock !== cargoLockRaw) {
    fs.writeFileSync(cargoLockPath, updatedCargoLock, 'utf-8')
    changed = true
  }

  return {
    state: nextState,
    changed,
    valid: true
  }
}

export function parseCliArgs(argv) {
  const options = {
    check: false,
    bump: false,
    sync: false,
    json: false,
    tag: ''
  }

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]
    if (arg === '--check') {
      options.check = true
    } else if (arg === '--bump') {
      options.bump = true
    } else if (arg === '--sync') {
      options.sync = true
    } else if (arg === '--json') {
      options.json = true
    } else if (arg === '--tag') {
      const next = argv[i + 1]
      if (!next || next.startsWith('--')) {
        throw new Error('Missing value for --tag <tag>')
      }
      options.tag = next
      i += 1
    } else if (arg.startsWith('--tag=')) {
      const tagVal = arg.slice('--tag='.length)
      if (!tagVal.trim()) {
        throw new Error('Missing value for --tag=<tag>')
      }
      options.tag = tagVal
    } else {
      throw new Error(`Unknown CLI argument: ${arg}`)
    }
  }

  const activeModes = [
    options.check ? '--check' : '',
    options.bump ? '--bump' : '',
    options.sync ? '--sync' : ''
  ].filter(Boolean)

  if (activeModes.length > 1) {
    throw new Error(`Mutually exclusive CLI flags cannot be combined: ${activeModes.join(', ')}`)
  }

  return options
}

function runCli() {
  let options
  try {
    options = parseCliArgs(process.argv.slice(2))
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error))
    process.exit(1)
  }

  const shouldMutate = options.bump || options.sync
  const checkOnly = options.check || !shouldMutate

  const result = applyRustVersion({
    bump: options.bump,
    checkOnly,
    expectedTag: options.tag,
    exitOnError: true
  })

  if (options.json) {
    process.stdout.write(`${JSON.stringify(result.state, null, 2)}\n`)
    return
  }

  const modeLabel = checkOnly ? 'CHECK OK' : result.changed ? 'UPDATED' : 'UNCHANGED'
  process.stdout.write(
    `[rust-version] ${modeLabel} | release=${result.state.releaseVersion} | cargo=${result.state.cargoVersion} | upstream=${result.state.upstreamBase}${options.tag ? ` | tag=${normalizeGitTag(options.tag)}` : ''}\n`
  )
}

const isDirectExecution =
  Boolean(process.argv[1]) && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url

if (isDirectExecution) {
  runCli()
}
