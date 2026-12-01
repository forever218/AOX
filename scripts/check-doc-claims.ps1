# Documentation-truth gate.
#
# Each positive check requires the document to state a fact and the referenced
# source to contain the symbol or setting that backs it. Each negative check
# rejects a phrase that was true before V2 but is now false. The checks are
# literal, ordered, and local; they do not prove runtime behavior.
#
# Compatible with Windows PowerShell 5.1 and PowerShell 7.

[CmdletBinding()]
param(
    [string]$RepoRoot = ''
)

if ([string]::IsNullOrWhiteSpace($RepoRoot)) {
    $RepoRoot = if ($PSScriptRoot) {
        Split-Path -Parent $PSScriptRoot
    } else {
        (Get-Location).Path
    }
}

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$script:Failures = New-Object System.Collections.Generic.List[string]
$script:CheckCount = 0
$script:FileCache = @{}

function Get-RepoText {
    param([Parameter(Mandatory = $true)][string]$RelativePath)

    if ($script:FileCache.ContainsKey($RelativePath)) {
        return $script:FileCache[$RelativePath]
    }

    $fullPath = Join-Path $RepoRoot $RelativePath
    if (-not (Test-Path -LiteralPath $fullPath -PathType Leaf)) {
        throw "missing file: $RelativePath"
    }

    $text = Get-Content -LiteralPath $fullPath -Raw -Encoding UTF8
    $script:FileCache[$RelativePath] = $text
    return $text
}

function Test-ContainsText {
    param([string]$Text, [string]$Needle)

    return $Text.IndexOf($Needle, [StringComparison]::Ordinal) -ge 0
}

function Add-Failure {
    param([string]$Name, [string]$Detail)

    $script:Failures.Add(("{0}: {1}" -f $Name, $Detail))
}

function Test-DocClaim {
    param(
        [string]$Name,
        [string]$Doc,
        [string]$DocText,
        [string[]]$Sources,
        [string[]]$SourceTexts
    )

    $script:CheckCount++
    if ($Sources.Count -eq 0 -or $SourceTexts.Count -eq 0) {
        throw "check '$Name' has no source or symbol"
    }
    if ($Sources.Count -ne 1 -and $Sources.Count -ne $SourceTexts.Count) {
        throw "check '$Name' has mismatched source and symbol counts"
    }

    $docContent = Get-RepoText $Doc
    if (-not (Test-ContainsText $docContent $DocText)) {
        Add-Failure $Name ("{0} does not state: {1}" -f $Doc, $DocText)
        return
    }

    for ($index = 0; $index -lt $SourceTexts.Count; $index++) {
        $sourcePath = if ($Sources.Count -eq 1) { $Sources[0] } else { $Sources[$index] }
        $sourceContent = Get-RepoText $sourcePath
        if (-not (Test-ContainsText $sourceContent $SourceTexts[$index])) {
            Add-Failure $Name ("{0} does not contain: {1}" -f $sourcePath, $SourceTexts[$index])
            return
        }
    }

    Write-Host ("[ok] {0}" -f $Name)
}

function Test-StalePhraseAbsent {
    param(
        [string]$Name,
        [string[]]$Docs,
        [string]$Phrase
    )

    $script:CheckCount++
    foreach ($doc in $Docs) {
        $content = Get-RepoText $doc
        if (Test-ContainsText $content $Phrase) {
            Add-Failure $Name ("{0} still contains stale phrase: {1}" -f $doc, $Phrase)
            return
        }
    }

    Write-Host ("[ok] {0}" -f $Name)
}

function Test-FileContains {
    param(
        [string]$Name,
        [string]$Path,
        [string[]]$Texts
    )

    $script:CheckCount++
    $content = Get-RepoText $Path
    foreach ($text in $Texts) {
        if (-not (Test-ContainsText $content $text)) {
            Add-Failure $Name ("{0} does not contain: {1}" -f $Path, $text)
            return
        }
    }

    Write-Host ("[ok] {0}" -f $Name)
}

$security = 'SECURITY.md'
$taskList = 'docs/aox-task-list.md'
$architecture = 'docs/architecture.md'
$zhArchitecture = 'docs/zh-CN/architecture.md'
$acpServer = 'crates/aox-acp/src/server.rs'
$sdkServer = 'crates/aox-sdk/src/server.rs'
$mcpConfig = 'crates/aox-mcp/src/config.rs'
$configSource = 'crates/aox-config/src/lib.rs'
$eventSource = 'crates/aox-session/src/event.rs'
$apiSource = 'crates/aox-api/src/lib.rs'

Test-DocClaim -Name 'security-auto-default' -Doc $security `
    -DocText 'the V2 default: it allows ordinary workspace-bounded calls' `
    -Sources @($configSource, 'crates/aox-types/src/decision.rs') `
    -SourceTexts @('default_permission_mode', '    Auto,')

Test-DocClaim -Name 'security-working-directory' -Doc $security `
    -DocText 'WorkingDirectoryChanged' `
    -Sources @($eventSource) `
    -SourceTexts @('WorkingDirectoryChanged')

Test-DocClaim -Name 'security-working-directory-trust' -Doc $security `
    -DocText 'set_working_directory_trusted' `
    -Sources @($apiSource) `
    -SourceTexts @('set_working_directory_trusted')

Test-DocClaim -Name 'security-acp-load-session' -Doc $security `
    -DocText 'advertises `loadSession`' `
    -Sources @($acpServer) `
    -SourceTexts @('"loadSession": true')

Test-DocClaim -Name 'security-acp-working-directory' -Doc $security `
    -DocText 'session/set_working_directory' `
    -Sources @($acpServer) `
    -SourceTexts @('"session/set_working_directory"')

Test-DocClaim -Name 'security-sdk-working-directory' -Doc $security `
    -DocText 'session/working-directory/set' `
    -Sources @($sdkServer) `
    -SourceTexts @('"session/working-directory/set"')

Test-DocClaim -Name 'security-mcp-streamable-http' -Doc $security `
    -DocText 'Streamable HTTP' `
    -Sources @($mcpConfig) `
    -SourceTexts @('Streamable HTTP', 'auth_token_env')

Test-DocClaim -Name 'security-mcp-websocket' -Doc $security `
    -DocText '`ws://`/`wss://` with one JSON-RPC message per frame' `
    -Sources @('crates/aox-mcp/src/ws.rs') `
    -SourceTexts @('WebSocketStream')

Test-DocClaim -Name 'security-mcp-oauth' -Doc $security `
    -DocText 'PKCE S256' `
    -Sources @('crates/aox-mcp/src/oauth.rs') `
    -SourceTexts @('S256')

Test-DocClaim -Name 'security-mcp-elicitation' -Doc $security `
    -DocText 'elicitation/create' `
    -Sources @('crates/aox-mcp/src/client.rs') `
    -SourceTexts @('elicitation/create')

Test-DocClaim -Name 'security-browser-preset' -Doc $security `
    -DocText 'Playwright or Chrome DevTools' `
    -Sources @('crates/aox-mcp/src/preset.rs') `
    -SourceTexts @('@playwright/mcp@', 'chrome-devtools-mcp@')

Test-DocClaim -Name 'security-credential-reference' -Doc $security `
    -DocText '${credential:NAME}' `
    -Sources @('crates/aox-credentials/src/lib.rs') `
    -SourceTexts @('${credential:')

Test-DocClaim -Name 'security-dpapi-store' -Doc $security `
    -DocText 'credentials.bin' `
    -Sources @('crates/aox-credentials/src/local.rs') `
    -SourceTexts @('credentials.bin', 'DPAPI')

Test-DocClaim -Name 'security-plugin-market' -Doc $security `
    -DocText 'market index with rollback' `
    -Sources @($configSource, 'crates/aox-plugin/src/market.rs') `
    -SourceTexts @('market_index', 'pub fn rollback')

Test-DocClaim -Name 'tasklist-auto-default' -Doc $taskList `
    -DocText 'auto-default permission mode' `
    -Sources @($configSource) `
    -SourceTexts @('default_permission_mode')

Test-DocClaim -Name 'tasklist-mcp-transports' -Doc $taskList `
    -DocText 'Streamable HTTP, and WebSocket transports' `
    -Sources @($mcpConfig, 'crates/aox-mcp/src/ws.rs') `
    -SourceTexts @('Streamable HTTP', 'WebSocketStream')

Test-DocClaim -Name 'tasklist-acp-load-session' -Doc $taskList `
    -DocText 'loadSession' `
    -Sources @($acpServer) `
    -SourceTexts @('"loadSession": true')

Test-DocClaim -Name 'tasklist-sdk-working-directory' -Doc $taskList `
    -DocText 'session/working-directory/set' `
    -Sources @($sdkServer) `
    -SourceTexts @('"session/working-directory/set"')

Test-DocClaim -Name 'tasklist-sdk-commands' -Doc $taskList `
    -DocText 'commands/dispatch' `
    -Sources @($sdkServer) `
    -SourceTexts @('"commands/dispatch"')

Test-DocClaim -Name 'tasklist-profiles' -Doc $taskList `
    -DocText 'Config-selected plain-Rust patch layers and named profiles are implemented' `
    -Sources @($configSource) `
    -SourceTexts @('ProfilesSettings', 'resolve_profile')

Test-DocClaim -Name 'tasklist-ask-user' -Doc $taskList `
    -DocText 'bridge `ask_user`' `
    -Sources @('crates/aox-tools-builtin/src/lib.rs') `
    -SourceTexts @('"ask_user"')

Test-DocClaim -Name 'architecture-auto-default' -Doc $architecture `
    -DocText '`auto` (the V2 default)' `
    -Sources @($configSource) `
    -SourceTexts @('default_permission_mode')

Test-DocClaim -Name 'architecture-working-directory' -Doc $architecture `
    -DocText 'session/working-directory/get|set' `
    -Sources @($sdkServer, $eventSource) `
    -SourceTexts @('"session/working-directory/set"', 'WorkingDirectoryChanged')

Test-DocClaim -Name 'architecture-acp-load-session' -Doc $architecture `
    -DocText 'loadSession' `
    -Sources @($acpServer) `
    -SourceTexts @('"loadSession": true')

Test-DocClaim -Name 'architecture-mcp-http' -Doc $architecture `
    -DocText 'Streamable HTTP' `
    -Sources @($mcpConfig) `
    -SourceTexts @('Streamable HTTP', 'auth_token_env')

Test-DocClaim -Name 'architecture-mcp-oauth' -Doc $architecture `
    -DocText 'OAuth' `
    -Sources @('crates/aox-mcp/src/oauth.rs') `
    -SourceTexts @('S256')

Test-DocClaim -Name 'architecture-plugin-market' -Doc $architecture `
    -DocText 'local market index' `
    -Sources @($configSource) `
    -SourceTexts @('market_index')

Test-DocClaim -Name 'zh-architecture-acp-load-session' -Doc $zhArchitecture `
    -DocText 'loadSession' `
    -Sources @($acpServer) `
    -SourceTexts @('"loadSession": true')

Test-DocClaim -Name 'zh-architecture-working-directory' -Doc $zhArchitecture `
    -DocText 'session/set_working_directory' `
    -Sources @($acpServer) `
    -SourceTexts @('"session/set_working_directory"')

Test-DocClaim -Name 'zh-architecture-mcp-http' -Doc $zhArchitecture `
    -DocText 'Streamable HTTP' `
    -Sources @($mcpConfig) `
    -SourceTexts @('Streamable HTTP')

Test-StalePhraseAbsent -Name 'security-no-stdio-only' -Docs @($security) `
    -Phrase 'MCP uses local stdio only'

Test-StalePhraseAbsent -Name 'security-no-transport-gap' -Docs @($security) `
    -Phrase 'HTTP/SSE, OAuth, reconnect, and remote servers are not implemented'

Test-StalePhraseAbsent -Name 'security-no-stdio-only-acp' -Docs @($security) `
    -Phrase 'must use absolute stdio commands'

Test-StalePhraseAbsent -Name 'security-no-rejected-acp-capabilities' -Docs @($security) `
    -Phrase 'Prompt images and session configuration options are rejected'

Test-StalePhraseAbsent -Name 'security-no-ignored-annotations' -Docs @($security) `
    -Phrase 'server annotations are ignored'

Test-StalePhraseAbsent -Name 'security-no-missing-installer' -Docs @($security) `
    -Phrase 'TUI plugin installer'

Test-StalePhraseAbsent -Name 'security-no-stale-scope-summary' -Docs @($security) `
    -Phrase 'MCP stdio, the data-only'

Test-StalePhraseAbsent -Name 'tasklist-no-stdio-only' -Docs @($taskList) `
    -Phrase 'Local stdio MCP client'

Test-StalePhraseAbsent -Name 'tasklist-no-typed-cwd-load' -Docs @($taskList) `
    -Phrase 'SDK cwd set and ACP loadSession are typed errors'

Test-StalePhraseAbsent -Name 'tasklist-no-deferred-remote-mcp' -Docs @($taskList) `
    -Phrase 'Remote MCP, OAuth, reconnect, list_changed | In fusion target'

Test-StalePhraseAbsent -Name 'tasklist-no-deferred-teams' -Docs @($taskList) `
    -Phrase 'multi-agent team extensions are deferred'

Test-StalePhraseAbsent -Name 'tasklist-no-offline-classifier' -Docs @($taskList) `
    -Phrase 'not connected to policy'

Test-StalePhraseAbsent -Name 'tasklist-no-sse-mcp-claim' -Docs @($taskList) `
    -Phrase 'HTTP/SSE MCP false'

Test-StalePhraseAbsent -Name 'tasklist-no-missing-ask-user' -Docs @($taskList) `
    -Phrase 'no `ask_user`'

Test-StalePhraseAbsent -Name 'architecture-no-stdio-only' -Docs @($architecture) `
    -Phrase 'MCP uses local stdio only'

Test-StalePhraseAbsent -Name 'architecture-no-rejected-acp-capabilities' -Docs @($architecture) `
    -Phrase 'Prompt images and session configuration options are rejected'

Test-FileContains -Name 'adr-0012-record' `
    -Path 'docs/adr/0012-auto-default-supersedes-approval.md' `
    -Texts @('Supersedes the approval-required default', 'ADR-010', 'Auto', 'D-74')

Write-Host ''
if ($script:Failures.Count -gt 0) {
    Write-Host ("doc-claims: {0} failure(s) in {1} checks" -f $script:Failures.Count, $script:CheckCount)
    foreach ($failure in $script:Failures) {
        Write-Host ("[FAIL] {0}" -f $failure)
    }
    exit 1
}

Write-Host ("doc-claims: {0} checks passed" -f $script:CheckCount)
exit 0
