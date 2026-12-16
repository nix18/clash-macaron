import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import {
  applyRustVersion,
  cleanUpstreamVersion,
  computeNextRustVersion,
  detectEol,
  getLocalGitTags,
  updateCargoLockWorkspaceVersions,
  updateCargoWorkspaceVersion
} from './rust-version.mjs'

const __filename = fileURLToPath(import.meta.url)
const __dirname = path.dirname(__filename)
const DEFAULT_ROOT_DIR = path.resolve(__dirname, '..')

export const WATCHED_SCOPES = [
  { label: '共享类型与常量 (src/shared/)', prefix: 'src/shared/' },
  { label: '内核生命周期与 IPC (src/main/core/)', prefix: 'src/main/core/' },
  { label: '配置读写与覆写 (src/main/config/)', prefix: 'src/main/config/' },
  { label: '页面交互与视图 (src/renderer/src/pages/)', prefix: 'src/renderer/src/pages/' },
  { label: 'Sidecar 与资源拉取 (scripts/prepare.mjs)', prefix: 'scripts/prepare.mjs' }
]

const TRACKED_INTERFACES = [
  'IAppConfig',
  'IMihomoConfig',
  'IMihomoTunConfig',
  'IMihomoDNSConfig',
  'IMihomoSnifferConfig',
  'IProfileItem'
]

function runGit(args, rootDir = DEFAULT_ROOT_DIR) {
  return execFileSync('git', args, {
    cwd: rootDir,
    encoding: 'utf-8',
    stdio: ['ignore', 'pipe', 'pipe']
  }).trim()
}

function tryReadGitBlob(gitRef, filePath, rootDir = DEFAULT_ROOT_DIR) {
  try {
    return runGit(['show', `${gitRef}:${filePath}`], rootDir)
  } catch {
    return null
  }
}

function isGitAncestor(ancestorRef, descendantRef = 'HEAD', rootDir = DEFAULT_ROOT_DIR) {
  try {
    execFileSync('git', ['merge-base', '--is-ancestor', ancestorRef, descendantRef], {
      cwd: rootDir,
      stdio: ['ignore', 'pipe', 'pipe']
    })
    return true
  } catch (error) {
    if (error && typeof error === 'object' && 'status' in error && error.status === 1) {
      return false
    }
    throw new Error(
      `Failed to verify git ancestry (${ancestorRef} -> ${descendantRef}): ${
        error instanceof Error ? error.message : String(error)
      }`
    )
  }
}

function parseJsonSafe(rawText, sourceLabel) {
  try {
    return JSON.parse(rawText)
  } catch (error) {
    throw new Error(
      `Failed to parse JSON from ${sourceLabel}: ${error instanceof Error ? error.message : String(error)}`
    )
  }
}

export function stripTsComments(source) {
  if (!source) return ''
  let result = ''
  let i = 0
  const len = source.length

  while (i < len) {
    const ch = source[i]
    const next = i + 1 < len ? source[i + 1] : ''

    if (ch === "'" || ch === '"' || ch === '`') {
      const quote = ch
      result += ch
      i += 1
      while (i < len) {
        const c = source[i]
        result += c
        if (c === '\\' && i + 1 < len) {
          result += source[i + 1]
          i += 2
          continue
        }
        i += 1
        if (c === quote) {
          break
        }
      }
      continue
    }

    if (ch === '/' && next === '/') {
      i += 2
      while (i < len && source[i] !== '\n' && source[i] !== '\r') {
        i += 1
      }
      continue
    }

    if (ch === '/' && next === '*') {
      i += 2
      let hasNewline = false
      while (i < len && !(source[i] === '*' && source[i + 1] === '/')) {
        if (source[i] === '\n') {
          hasNewline = true
        }
        i += 1
      }
      i = i < len ? i + 2 : len
      result += hasNewline ? '\n' : ' '
      continue
    }

    result += ch
    i += 1
  }

  return result
}

function advanceNestingDepth(text, initialDepth) {
  let depth = initialDepth
  let i = 0
  while (i < text.length) {
    const ch = text[i]
    if (ch === "'" || ch === '"' || ch === '`') {
      const quote = ch
      i += 1
      while (i < text.length) {
        if (text[i] === '\\') {
          i += 2
          continue
        }
        if (text[i] === quote) {
          i += 1
          break
        }
        i += 1
      }
      continue
    }
    if (ch === '{' || ch === '(' || ch === '[') {
      depth += 1
    } else if (ch === '}' || ch === ')' || ch === ']') {
      depth = Math.max(0, depth - 1)
    }
    i += 1
  }
  return depth
}

function findMatchingClosingBrace(source, openAfterPos) {
  let depth = 1
  let pos = openAfterPos
  while (pos < source.length && depth > 0) {
    const ch = source[pos]
    if (ch === "'" || ch === '"' || ch === '`') {
      const quote = ch
      pos += 1
      while (pos < source.length) {
        if (source[pos] === '\\') {
          pos += 2
          continue
        }
        if (source[pos] === quote) {
          pos += 1
          break
        }
        pos += 1
      }
      continue
    }
    if (ch === '{') depth += 1
    else if (ch === '}') depth -= 1
    pos += 1
  }
  return pos - 1
}

export function extractInterfaceFields(tsContent, interfaceName) {
  const fields = new Map()
  if (!tsContent) return fields

  const clean = stripTsComments(tsContent)
  const headerRe = new RegExp(`\\binterface\\s+${interfaceName}\\b[^{]*\\{`, 'g')
  const match = headerRe.exec(clean)
  if (!match) return fields

  const bodyStart = match.index + match[0].length
  const bodyEnd = findMatchingClosingBrace(clean, bodyStart)
  const body = clean.slice(bodyStart, Math.max(bodyStart, bodyEnd))
  const lines = body.split(/\r?\n/)
  let nestedDepth = 0
  let currentFieldKey = ''
  let currentFieldType = ''

  const flushCurrent = () => {
    if (currentFieldKey) {
      const normalizedType = currentFieldType
        .replace(/\s+/g, ' ')
        .trim()
        .replace(/^[|&]\s*/, '')
        .replace(/[;,]$/, '')
        .trim()
      fields.set(currentFieldKey, normalizedType)
      currentFieldKey = ''
      currentFieldType = ''
    }
  }

  for (const rawLine of lines) {
    const line = rawLine.trim()
    if (!line) continue

    if (nestedDepth === 0) {
      const trimmedType = currentFieldType.trim()
      const isTypeContinuation =
        Boolean(currentFieldKey) &&
        (trimmedType.length === 0 ||
          line.startsWith('|') ||
          line.startsWith('&') ||
          /[|&,=]$/.test(trimmedType))

      if (isTypeContinuation) {
        currentFieldType += ` ${line}`
      } else {
        const propMatch = line.match(
          /^(?:readonly\s+)?(?:'([^']+)'|"([^"]+)"|([A-Za-z_$][\w$-]*))(\?)?\s*:\s*(.*)$/
        )
        if (propMatch) {
          flushCurrent()
          const propName = propMatch[1] || propMatch[2] || propMatch[3]
          const optionalFlag = propMatch[4] ? '?' : ''
          currentFieldKey = `${propName}${optionalFlag}`
          currentFieldType = propMatch[5]
        } else if (
          line.startsWith('[') ||
          /^(?:readonly\s+|new\s+)?[A-Za-z_$][\w$-]*\??\s*[(<]/.test(line)
        ) {
          flushCurrent()
        } else if (currentFieldKey) {
          currentFieldType += ` ${line}`
        }
      }
    } else if (currentFieldKey) {
      currentFieldType += ` ${line}`
    }

    nestedDepth = advanceNestingDepth(line, nestedDepth)
  }

  flushCurrent()
  return fields
}

export function diffInterfaceFields(baseContent, targetContent, interfaceName) {
  const baseFields = extractInterfaceFields(baseContent, interfaceName)
  const targetFields = extractInterfaceFields(targetContent, interfaceName)

  const baseByCleanName = new Map()
  for (const [rawKey, typeSig] of baseFields.entries()) {
    baseByCleanName.set(rawKey.replace(/\?$/, ''), { rawKey, typeSig })
  }

  const targetByCleanName = new Map()
  for (const [rawKey, typeSig] of targetFields.entries()) {
    targetByCleanName.set(rawKey.replace(/\?$/, ''), { rawKey, typeSig })
  }

  const added = []
  const removed = []
  const modified = []

  for (const [name, targetInfo] of targetByCleanName.entries()) {
    const baseInfo = baseByCleanName.get(name)
    if (!baseInfo) {
      added.push(`${targetInfo.rawKey}: ${targetInfo.typeSig}`)
    } else if (baseInfo.rawKey !== targetInfo.rawKey || baseInfo.typeSig !== targetInfo.typeSig) {
      modified.push(
        `${targetInfo.rawKey}: \`${baseInfo.typeSig}\` → \`${targetInfo.typeSig}\`${
          baseInfo.rawKey !== targetInfo.rawKey
            ? ` (可选性: ${baseInfo.rawKey} → ${targetInfo.rawKey})`
            : ''
        }`
      )
    }
  }

  for (const [name, baseInfo] of baseByCleanName.entries()) {
    if (!targetByCleanName.has(name)) {
      removed.push(`${baseInfo.rawKey}: ${baseInfo.typeSig}`)
    }
  }

  return {
    interfaceName,
    added,
    removed,
    modified,
    hasChanges: added.length > 0 || removed.length > 0 || modified.length > 0
  }
}

export function parseSyncCliArgs(argv) {
  const options = {
    upstreamRef: 'origin/smart_core',
    dryRun: true,
    syncVersion: false,
    updateLock: false,
    forceLock: false,
    writeReport: '',
    json: false
  }

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]
    if (arg === '--dry-run') {
      options.dryRun = true
    } else if (arg === '--sync-version' || arg === '--apply') {
      options.syncVersion = true
      options.dryRun = false
    } else if (arg === '--update-lock') {
      options.updateLock = true
      options.dryRun = false
    } else if (arg === '--force-lock') {
      options.forceLock = true
    } else if (arg === '--json') {
      options.json = true
    } else if (arg === '--upstream-ref') {
      const next = argv[i + 1]
      if (!next || next.startsWith('--')) {
        throw new Error('Missing value for --upstream-ref <ref>')
      }
      options.upstreamRef = next
      i += 1
    } else if (arg.startsWith('--upstream-ref=')) {
      options.upstreamRef = arg.slice('--upstream-ref='.length)
    } else if (arg === '--write-report') {
      const next = argv[i + 1]
      if (next && !next.startsWith('--')) {
        options.writeReport = next
        i += 1
      } else {
        options.writeReport = 'rust-gui/UPSTREAM_SYNC_REPORT.md'
      }
    } else if (arg.startsWith('--write-report=')) {
      options.writeReport =
        arg.slice('--write-report='.length) || 'rust-gui/UPSTREAM_SYNC_REPORT.md'
    } else {
      throw new Error(`Unknown CLI argument: ${arg}`)
    }
  }

  return options
}

function classifyDiffLines(diffOutput) {
  if (!diffOutput) return []
  return diffOutput
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => {
      const parts = line.split(/\t+/)
      const status = parts[0] || 'M'
      const filePath = parts[parts.length - 1] || ''
      const oldPath = parts.length > 2 ? parts[1] : ''
      return { status, filePath, oldPath }
    })
}

export function generateSyncReportMarkdown(summary) {
  const lines = []
  lines.push('# 上游 `smart_core` 分支同步与差异评估报告')
  lines.push('')
  lines.push(
    `- **对比区间**: \`${summary.baseCommit}..${summary.targetShortSha}\` (\`${summary.upstreamRef}\`)`
  )
  lines.push(
    `- **区间总提交数**: ${summary.totalCommits}（关注域相关提交: ${summary.watchedCommits.length}）`
  )
  lines.push(
    `- **上游基线版本**: 本地 \`${summary.localUpstreamVersion}\` / 目标分支 \`${summary.targetUpstreamVersion}\``
  )
  lines.push(
    `- **Rust 四段版本号对账**: \`${summary.currentRustState.releaseVersion}\` (\`${summary.currentRustState.cargoVersion}\`) → **\`${summary.projectedRustState.releaseVersion}\`** (\`${summary.projectedRustState.cargoVersion}\`)`
  )
  lines.push(`- **运行模式**: ${summary.modeDescription}`)
  lines.push('')

  lines.push('## 1. 版本状态机对账结论')
  lines.push('')
  if (summary.currentRustState.upstreamBase !== summary.projectedRustState.upstreamBase) {
    lines.push(
      `- 检测到官方上游版本升级 (\`${summary.currentRustState.upstreamBase}\` → \`${summary.projectedRustState.upstreamBase}\`)，Rust 分支版本号自动重置为首版 **\`v${summary.projectedRustState.releaseVersion}\`** (Cargo: \`${summary.projectedRustState.cargoVersion}\`)。`
    )
  } else if (
    summary.currentRustState.releaseVersion !== summary.projectedRustState.releaseVersion
  ) {
    lines.push(
      `- 上游基线保持 \`${summary.projectedRustState.upstreamBase}\`，检测到本地已发 Tag 进位至 **\`v${summary.projectedRustState.releaseVersion}\`** (Cargo: \`${summary.projectedRustState.cargoVersion}\`)。`
    )
  } else {
    lines.push(
      `- 上游基线版本仍为 \`${summary.projectedRustState.upstreamBase}\`，Rust 版本保持 **\`v${summary.projectedRustState.releaseVersion}\`** (Cargo: \`${summary.projectedRustState.cargoVersion}\`) 幂等对齐。`
    )
  }
  lines.push('')

  lines.push('## 2. 核心关注域文件变更摘要')
  lines.push('')
  if (summary.changedFiles.length === 0) {
    lines.push('- 当前对比区间内关注目录无新增或修改文件，已与上游保持同步。')
  } else {
    for (const group of summary.groupedFiles) {
      lines.push(`### ${group.label} (${group.items.length})`)
      if (group.items.length === 0) {
        lines.push('- 无变更')
      } else {
        for (const item of group.items) {
          const badge = item.status.startsWith('A')
            ? '[新增]'
            : item.status.startsWith('D')
              ? '[删除]'
              : item.status.startsWith('R')
                ? '[重命名]'
                : '[修改]'
          const pathText = item.oldPath
            ? `\`${item.oldPath}\` → \`${item.filePath}\``
            : `\`${item.filePath}\``
          lines.push(`- ${badge} ${pathText}`)
        }
      }
      lines.push('')
    }
  }
  if (summary.changedFiles.length === 0) {
    lines.push('')
  }

  lines.push('## 3. `IAppConfig` / `IMihomoConfig` 配置契约字段变化')
  lines.push('')
  const changedInterfaces = summary.interfaceDiffs.filter((item) => item.hasChanges)
  if (changedInterfaces.length === 0) {
    lines.push(
      '- `IAppConfig`、`IMihomoConfig` 及其关联子配置契约字段均无变化，`cp-types` 现有结构体保持 100% 兼容。'
    )
  } else {
    for (const diff of changedInterfaces) {
      lines.push(`### \`${diff.interfaceName}\``)
      for (const field of diff.added) {
        lines.push(`- **新增字段**: \`+ ${field}\``)
      }
      for (const field of diff.modified) {
        lines.push(`- **类型调整**: \`~ ${field}\``)
      }
      for (const field of diff.removed) {
        lines.push(`- **移除字段**: \`- ${field}\``)
      }
      lines.push('')
    }
  }
  if (changedInterfaces.length === 0) {
    lines.push('')
  }

  lines.push('## 4. 关注域关联上游提交记录')
  lines.push('')
  if (summary.watchedCommits.length === 0) {
    lines.push('- 对比区间内无新增待跟进提交。')
  } else {
    for (const commit of summary.watchedCommits) {
      lines.push(`- \`${commit}\``)
    }
  }
  lines.push('')

  return lines.join('\n')
}

export function runUpstreamSync(rawOptions = {}, rootDir = DEFAULT_ROOT_DIR) {
  const options = {
    upstreamRef: 'origin/smart_core',
    dryRun: true,
    syncVersion: false,
    updateLock: false,
    forceLock: false,
    writeReport: '',
    json: false,
    ...rawOptions
  }

  const statePath = path.join(rootDir, 'rust-version.json')
  const pkgPath = path.join(rootDir, 'package.json')
  const cargoPath = path.join(rootDir, 'rust-gui', 'Cargo.toml')
  const cargoLockPath = path.join(rootDir, 'rust-gui', 'Cargo.lock')

  const stateRaw = fs.readFileSync(statePath, 'utf-8')
  const currentRustState = parseJsonSafe(stateRaw, statePath)
  const localPkg = parseJsonSafe(fs.readFileSync(pkgPath, 'utf-8'), pkgPath)
  const localUpstreamVersion = cleanUpstreamVersion(localPkg.version)

  let resolvedRef = options.upstreamRef
  try {
    runGit(['rev-parse', '--verify', resolvedRef], rootDir)
  } catch {
    if (options.upstreamRef === 'origin/smart_core') {
      runGit(['rev-parse', '--verify', 'smart_core'], rootDir)
      resolvedRef = 'smart_core'
    } else {
      throw new Error(`Cannot resolve git ref "${options.upstreamRef}"`)
    }
  }

  const targetShortSha = runGit(['rev-parse', '--short=7', resolvedRef], rootDir)
  const baseCommit = currentRustState.lastSyncedUpstreamCommit || targetShortSha

  // Verify baseCommit exists in local git history
  runGit(['rev-parse', '--verify', `${baseCommit}^{commit}`], rootDir)

  if (options.updateLock && !options.forceLock) {
    if (!isGitAncestor(resolvedRef, 'HEAD', rootDir)) {
      throw new Error(
        `Refusing to advance lastSyncedUpstreamCommit to unmerged commit "${targetShortSha}" (${resolvedRef}): target commit is not an ancestor of HEAD. Merge "${resolvedRef}" into current branch first, or pass --force-lock to override.`
      )
    }
  }

  const targetPkgRaw = tryReadGitBlob(resolvedRef, 'package.json', rootDir)
  const targetUpstreamVersion = targetPkgRaw
    ? cleanUpstreamVersion(parseJsonSafe(targetPkgRaw, `${resolvedRef}:package.json`).version)
    : localUpstreamVersion

  const existingTags = getLocalGitTags(rootDir)
  const projectedRustState = computeNextRustVersion(currentRustState, targetUpstreamVersion, {
    bump: false,
    existingTags
  })

  const rangeSpec = `${baseCommit}..${resolvedRef}`
  const watchedPaths = WATCHED_SCOPES.map((s) => s.prefix)

  const allCommitsOutput = runGit(['log', '--oneline', rangeSpec], rootDir)
  const totalCommits = allCommitsOutput ? allCommitsOutput.split(/\r?\n/).filter(Boolean).length : 0

  const watchedCommitsOutput = runGit(
    ['log', '--oneline', rangeSpec, '--', ...watchedPaths],
    rootDir
  )
  const watchedCommits = watchedCommitsOutput
    ? watchedCommitsOutput.split(/\r?\n/).filter(Boolean)
    : []

  const diffNameStatus = runGit(
    ['diff', '--name-status', rangeSpec, '--', ...watchedPaths],
    rootDir
  )
  const changedFiles = classifyDiffLines(diffNameStatus)

  const groupedFiles = WATCHED_SCOPES.map((scope) => ({
    label: scope.label,
    prefix: scope.prefix,
    items: changedFiles.filter((item) =>
      scope.prefix.endsWith('/')
        ? item.filePath.startsWith(scope.prefix)
        : item.filePath === scope.prefix
    )
  }))

  const baseTypesContent = tryReadGitBlob(baseCommit, 'src/shared/types.d.ts', rootDir)
  const targetTypesContent = tryReadGitBlob(resolvedRef, 'src/shared/types.d.ts', rootDir)
  const interfaceDiffs = TRACKED_INTERFACES.map((iface) =>
    diffInterfaceFields(baseTypesContent, targetTypesContent, iface)
  )

  const modeParts = []
  if (options.dryRun && !options.syncVersion && !options.updateLock) {
    modeParts.push('dry-run（只读分析）')
  }
  if (options.syncVersion) {
    modeParts.push('sync-version（同步更新版本号）')
  }
  if (options.updateLock) {
    modeParts.push(
      `update-lock（更新 lastSyncedUpstreamCommit → ${targetShortSha}${options.forceLock ? ', force-lock' : ''}）`
    )
  }
  if (options.writeReport) {
    modeParts.push(`write-report（写入 ${options.writeReport}）`)
  }

  let appliedState = currentRustState
  if (options.syncVersion) {
    const applied = applyRustVersion({ bump: false, checkOnly: false, rootDir, existingTags })
    appliedState = applied.state
  }

  if (options.updateLock) {
    const mergedPkg = parseJsonSafe(fs.readFileSync(pkgPath, 'utf-8'), pkgPath)
    const mergedUpstreamVersion = cleanUpstreamVersion(mergedPkg.version)
    const latestStateRaw = fs.readFileSync(statePath, 'utf-8')
    const stateEol = detectEol(latestStateRaw)
    const latestState = computeNextRustVersion(
      parseJsonSafe(latestStateRaw, statePath),
      mergedUpstreamVersion,
      {
        bump: false,
        existingTags
      }
    )
    const nextLockedState = {
      ...latestState,
      lastSyncedUpstreamCommit: targetShortSha
    }
    const serialized = `${JSON.stringify(nextLockedState, null, 2).replace(/\n/g, stateEol)}${stateEol}`
    fs.writeFileSync(statePath, serialized, 'utf-8')

    if (fs.existsSync(cargoPath)) {
      const cargoRaw = fs.readFileSync(cargoPath, 'utf-8')
      const updatedCargo = updateCargoWorkspaceVersion(cargoRaw, nextLockedState.cargoVersion)
      if (updatedCargo !== cargoRaw) {
        fs.writeFileSync(cargoPath, updatedCargo, 'utf-8')
      }
    }

    if (fs.existsSync(cargoLockPath)) {
      const cargoLockRaw = fs.readFileSync(cargoLockPath, 'utf-8')
      const updatedCargoLock = updateCargoLockWorkspaceVersions(
        cargoLockRaw,
        nextLockedState.cargoVersion
      )
      if (updatedCargoLock !== cargoLockRaw) {
        fs.writeFileSync(cargoLockPath, updatedCargoLock, 'utf-8')
      }
    }
    appliedState = nextLockedState
  }

  const summary = {
    upstreamRef: resolvedRef,
    baseCommit,
    targetShortSha,
    localUpstreamVersion,
    targetUpstreamVersion,
    totalCommits,
    watchedCommits,
    changedFiles,
    groupedFiles,
    interfaceDiffs,
    currentRustState,
    projectedRustState,
    appliedState,
    modeDescription: modeParts.join(', ')
  }

  const markdown = generateSyncReportMarkdown(summary)

  if (options.writeReport) {
    const reportPath = path.isAbsolute(options.writeReport)
      ? options.writeReport
      : path.join(rootDir, options.writeReport)
    fs.mkdirSync(path.dirname(reportPath), { recursive: true })
    fs.writeFileSync(reportPath, markdown, 'utf-8')
  }

  return { summary, markdown }
}

function runCli() {
  let options
  try {
    options = parseSyncCliArgs(process.argv.slice(2))
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error))
    process.exit(1)
  }

  try {
    const { summary, markdown } = runUpstreamSync(options)
    if (options.json) {
      process.stdout.write(`${JSON.stringify(summary, null, 2)}\n`)
    } else {
      process.stdout.write(`${markdown}\n`)
    }
  } catch (error) {
    console.error(
      `[sync-upstream] Failed: ${error instanceof Error ? error.message : String(error)}`
    )
    process.exit(1)
  }
}

const isDirectExecution =
  Boolean(process.argv[1]) && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url

if (isDirectExecution) {
  runCli()
}
