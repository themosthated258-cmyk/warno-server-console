param(
    [string]$GameDir = "E:\SteamLibrary\steamapps\common\WARNO",
    [string]$DataRepo = "themosthated258-cmyk/warno-data",
    [string]$DataRepoDir = "D:\warno-cargo-target\warno-data-git",
    [string]$VpsUrl = $(if ($env:WARNO_VPS_URL) { $env:WARNO_VPS_URL } else { "" }),
    [switch]$SkipSync,
    [switch]$SkipPush,
    [switch]$NoPrompt,
    [switch]$NotifyVps1,
    [switch]$ForceRelease
)

$ErrorActionPreference = "Stop"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$Owner, $RepoName = $DataRepo.Split("/")
$PagesBase = "https://$Owner.github.io/$RepoName"
$CdnBase = "https://cdn.jsdelivr.net/gh/$DataRepo@main"

function Resolve-Tool([string]$Name, [string[]]$Candidates) {
    $cmd = Get-Command $Name -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    foreach ($c in $Candidates) {
        if ($c -and (Test-Path $c)) { return $c }
    }
    throw "找不到必要工具: $Name（已检查 PATH 与候选路径）"
}

$WarnoTools = Resolve-Tool "warno-tools.exe" @(
    "D:\warno-cargo-target\release\warno-tools.exe",
    (Join-Path $RepoRoot "tools\warno-tools.exe")
)
$GitExe = Resolve-Tool "git.exe" @(
    (Join-Path $env:USERPROFILE ".qoder\bin\git\cmd\git.exe"),
    "C:\Program Files\Git\cmd\git.exe"
)
$GhExe = Resolve-Tool "gh.exe" @(
    "C:\Program Files\GitHub CLI\gh.exe"
)
$PythonExe = Resolve-Tool "python.exe" @(
    "python3.exe"
)

$GitDir = Split-Path $GitExe -Parent
if ($env:PATH -notlike "*$GitDir*") {
    $env:PATH = "$GitDir;$env:PATH"
}

Write-Host "=====================================================" -ForegroundColor Cyan
Write-Host "  WARNO 游戏更新一条龙（控制台 + 战术工具箱 + GitHub）" -ForegroundColor Cyan
Write-Host "=====================================================" -ForegroundColor Cyan
Write-Host "  warno-tools : $WarnoTools"
Write-Host "  Steam 游戏  : $GameDir"
Write-Host "  云端数据仓  : https://github.com/$DataRepo"
Write-Host ""

# 1. 解包本机 Steam WARNO + 导出战术工具箱 9 大数据集（含火炮机动/目标库/经验库）
if (-not $SkipSync) {
    if (-not (Test-Path $GameDir)) {
        throw "未找到 WARNO 游戏目录: $GameDir（可用 -GameDir 指定路径，或传 -SkipSync 直接复用现有数据）"
    }
    Write-Host "[1/6] 正在 12 核并发解包本机 Steam WARNO（控制台 meta / 图库 / shared_export）..." -ForegroundColor Yellow
    & $WarnoTools sync --game $GameDir --out-root $RepoRoot
    if ($LASTEXITCODE -ne 0) { throw "warno-tools sync 失败（退出码 $LASTEXITCODE）" }

    $ArchiveRoot = Join-Path $RepoRoot "data\game_archives"
    $LatestZip = Get-ChildItem -Path $ArchiveRoot -Directory -Filter "r*" -ErrorAction SilentlyContinue |
        Sort-Object { [int]($_.Name -replace '^r', '') } -Descending |
        ForEach-Object { Join-Path $_.FullName "base.zip" } |
        Where-Object { Test-Path $_ } |
        Select-Object -First 1
    if (-not $LatestZip) {
        $LatestZip = Join-Path $GameDir "Mods\ModData\base.zip"
    }
    Write-Host "[2/6] 正在导出 WARNO 战术工具箱 9 大数据集（含火炮机动/目标库/经验库）（来源: $(Split-Path $LatestZip -Leaf)）..." -ForegroundColor Yellow
    & $WarnoTools export `
        --zip $LatestZip `
        --game-dir $GameDir `
        --out (Join-Path $RepoRoot "data\shared_export\tactical") `
        --shared-dir (Join-Path $RepoRoot "data\shared_export")
    if ($LASTEXITCODE -ne 0) { throw "warno-tools export 失败（退出码 $LASTEXITCODE）" }
} else {
    Write-Host "[1-2/6] 已跳过 Steam 解包（-SkipSync），直接复用本地最新数据。" -ForegroundColor DarkGray
}

# 2. 双区打包（控制台根目录 manifest.json + 战术工具箱 tactical/ & shared_export/）
$WorkTmp = Join-Path ([System.IO.Path]::GetTempPath()) ("warno_publish_" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
$StagingDir = Join-Path $WorkTmp "staging"
New-Item -ItemType Directory -Path $StagingDir -Force | Out-Null

try {
    Write-Host "[3/6] 正在打包控制台 + 战术工具箱双区发布包与 SHA-256 清单..." -ForegroundColor Yellow
    & $WarnoTools publish `
        --source-root $RepoRoot `
        --out $StagingDir `
        --base-url $PagesBase `
        --include-images `
        --include-tactical
    if ($LASTEXITCODE -ne 0) { throw "warno-tools publish 失败（退出码 $LASTEXITCODE）" }

    # 3. 准备本地持久化的 warno-data 仓库副本
    Write-Host "[4/6] 正在同步远端 $DataRepo 最新基线..." -ForegroundColor Yellow
    if (-not (Test-Path (Join-Path $DataRepoDir ".git"))) {
        New-Item -ItemType Directory -Path (Split-Path $DataRepoDir -Parent) -Force | Out-Null
        & $GitExe clone "https://github.com/$DataRepo.git" $DataRepoDir
        if ($LASTEXITCODE -ne 0) { throw "克隆 $DataRepo 失败" }
    } else {
        & $GitExe -C $DataRepoDir fetch origin main
        if ($LASTEXITCODE -ne 0) { throw "拉取 $DataRepo 失败" }
        & $GitExe -C $DataRepoDir checkout -B main origin/main
        if ($LASTEXITCODE -ne 0) { throw "切换 $DataRepo main 失败" }
        & $GitExe -C $DataRepoDir reset --hard origin/main
        & $GitExe -C $DataRepoDir clean -fd
    }
    & $GitExe -C $DataRepoDir config core.autocrlf false
    $CurName = (& $GitExe -C $DataRepoDir config user.name 2>$null)
    if (-not $CurName) { & $GitExe -C $DataRepoDir config user.name $Owner }
    $CurEmail = (& $GitExe -C $DataRepoDir config user.email 2>$null)
    if (-not $CurEmail) { & $GitExe -C $DataRepoDir config user.email "$Owner@users.noreply.github.com" }

    # 4. 生成四合一自动更新日志（终端摘要 + CHANGELOG.md + latest_changelog.json + Release Notes + 战术历史时间轴）
    Write-Host "[5/6] 正在比对新旧数据、留存战术历史时间轴并生成 GitHub 更新日志..." -ForegroundColor Yellow
    $NotesMd = Join-Path $WorkTmp "release_notes.md"
    $LatestJson = Join-Path $WorkTmp "latest_changelog.json"
    $UpdatedChangelog = Join-Path $WorkTmp "CHANGELOG.md"
    $TacticalHistoryOut = Join-Path $WorkTmp "tactical_history"
    if (Test-Path (Join-Path $DataRepoDir "CHANGELOG.md")) {
        Copy-Item (Join-Path $DataRepoDir "CHANGELOG.md") $UpdatedChangelog -Force
    }

    $SummaryRaw = & $PythonExe (Join-Path $PSScriptRoot "generate_data_changelog.py") `
        --old-dir $DataRepoDir `
        --new-dir $StagingDir `
        --out-md $NotesMd `
        --out-json $LatestJson `
        --update-changelog $UpdatedChangelog `
        --out-tactical-history-dir $TacticalHistoryOut `
        --out-tactical-diff (Join-Path $StagingDir "tactical\diff_summary.json")
    if ($LASTEXITCODE -ne 0) { throw "生成更新日志与历史时间轴失败" }

    $Summary = $SummaryRaw | ConvertFrom-Json
    Write-Host ""
    Write-Host "---------------- 本次数据更新日志预览 ----------------" -ForegroundColor Green
    Get-Content $NotesMd -Encoding UTF8 | ForEach-Object { Write-Host $_ }
    Write-Host "------------------------------------------------------" -ForegroundColor Green
    Write-Host ""

    if (-not $Summary.has_changes -and -not $ForceRelease) {
        Write-Host "数据与 GitHub 仓库 ($DataRepo) 完全一致，无需推送！" -ForegroundColor Green
        exit 0
    }

    if ($SkipPush) {
        Write-Host "已开启 -SkipPush（预览模式），未推送 GitHub。" -ForegroundColor Yellow
        exit 0
    }

    # 5. 镜像同步白名单内容到 warno-data（保留 tactical/history/ 历代差异档案）并严格防泄密校验
    Write-Host "[6/6] 正在推送变更至 GitHub $DataRepo 并发布 Release 公告..." -ForegroundColor Yellow
    $PreservedHistoryDir = Join-Path $WorkTmp "preserved_old_history"
    $OldHistoryPath = Join-Path $DataRepoDir "tactical\history"
    if (Test-Path $OldHistoryPath) {
        Copy-Item -LiteralPath $OldHistoryPath -Destination $PreservedHistoryDir -Recurse -Force
    }

    foreach ($sub in @("meta", "data", "images", "tactical", "shared_export")) {
        $dstSub = Join-Path $DataRepoDir $sub
        if (Test-Path $dstSub) {
            Remove-Item -LiteralPath $dstSub -Recurse -Force
        }
        $srcSub = Join-Path $StagingDir $sub
        if (Test-Path $srcSub) {
            Copy-Item -LiteralPath $srcSub -Destination $dstSub -Recurse -Force
        }
    }

    # 恢复原有历代历史并覆盖写入本次更新后的 tactical/history/（只增不删，严格零 cost）
    $DstHistoryDir = Join-Path $DataRepoDir "tactical\history"
    if (Test-Path $PreservedHistoryDir) {
        New-Item -ItemType Directory -Path $DstHistoryDir -Force | Out-Null
        Copy-Item -Path (Join-Path $PreservedHistoryDir "*") -Destination $DstHistoryDir -Recurse -Force
    }
    if (Test-Path $TacticalHistoryOut) {
        New-Item -ItemType Directory -Path $DstHistoryDir -Force | Out-Null
        Copy-Item -Path (Join-Path $TacticalHistoryOut "*") -Destination $DstHistoryDir -Recurse -Force
    }

    foreach ($rootFile in @("manifest.json", "SHA256SUMS.txt", ".nojekyll")) {
        $sf = Join-Path $StagingDir $rootFile
        if (Test-Path $sf) {
            Copy-Item -LiteralPath $sf -Destination (Join-Path $DataRepoDir $rootFile) -Force
        }
    }
    Copy-Item -LiteralPath $LatestJson -Destination (Join-Path $DataRepoDir "latest_changelog.json") -Force
    if (Test-Path $UpdatedChangelog) {
        Copy-Item -LiteralPath $UpdatedChangelog -Destination (Join-Path $DataRepoDir "CHANGELOG.md") -Force
    }

    $ReadmeLines = @(
        "# WARNO Data Feed & Asset CDN",
        "",
        "Static game metadata, WebP unit/division assets, and tactical combat datasets for **WARNO Server Console** and **WARNO Tactical Toolbox**.",
        "",
        "- **Latest Version**: ``$($Summary.new_version)`` (Revision ``r$($Summary.revision)``)",
        "- **Console Hot-Update Feed**: ``$PagesBase/manifest.json``",
        "- **Console Image CDN Base**: ``$CdnBase``",
        "- **Tactical Toolbox Feed**: ``$PagesBase/tactical/manifest.json``",
        "- **Tactical History Timeline**: ``$PagesBase/tactical/history/index.json``",
        "- **Latest Changelog JSON**: ``$PagesBase/latest_changelog.json``",
        "- **Full Changelog**: [CHANGELOG.md](./CHANGELOG.md)"
    )
    [System.IO.File]::WriteAllText((Join-Path $DataRepoDir "README.md"), ($ReadmeLines -join "`n") + "`n", [System.Text.UTF8Encoding]::new($false))

    & $GitExe -C $DataRepoDir add -A
    $StagedNames = & $GitExe -C $DataRepoDir diff --cached --name-only
    $Bad = $StagedNames | Where-Object { $_ -match "config\.json|\.db$|\.env|\.pem$|\.key$|secret|token|password" }
    if ($Bad) {
        throw "安全拦截：检测到禁止上传的文件: $($Bad -join ', ')"
    }

    if ($StagedNames) {
        $CommitMsgFile = Join-Path $WorkTmp "commit_msg.txt"
        $CommitTitle = "data(r$($Summary.revision)): $($Summary.headline)"
        $CommitBody = Get-Content $NotesMd -Raw -Encoding UTF8
        [System.IO.File]::WriteAllText($CommitMsgFile, "$CommitTitle`n`n$CommitBody", [System.Text.UTF8Encoding]::new($false))
        & $GitExe -C $DataRepoDir commit -q -F $CommitMsgFile
        if ($LASTEXITCODE -ne 0) { throw "git commit 失败" }
        & $GitExe -C $DataRepoDir push origin main
        if ($LASTEXITCODE -ne 0) { throw "git push 失败" }
        Write-Host "已推送 GitHub main 分支！" -ForegroundColor Green
    } else {
        Write-Host "Git 工作树无额外文件变动，跳过 commit。" -ForegroundColor DarkGray
    }

    # 发布或刷新 GitHub Release（四合一）
    $Tag = $Summary.release_tag
    $ReleaseTitle = "WARNO Data r$($Summary.revision) ($($Summary.new_version))"
    $PrevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    $null = & $GhExe release view $Tag --repo $DataRepo 2>$null
    $RelExists = ($LASTEXITCODE -eq 0)
    $ErrorActionPreference = $PrevEap
    if ($RelExists) {
        & $GhExe release edit $Tag --repo $DataRepo --title $ReleaseTitle --notes-file $NotesMd
        if ($LASTEXITCODE -ne 0) { throw "更新 GitHub Release ($Tag) 失败" }
        Write-Host "已更新 GitHub Release 公告: https://github.com/$DataRepo/releases/tag/$Tag" -ForegroundColor Green
    } else {
        & $GhExe release create $Tag --repo $DataRepo --target main --title $ReleaseTitle --notes-file $NotesMd
        if ($LASTEXITCODE -ne 0) { throw "创建 GitHub Release ($Tag) 失败" }
        Write-Host "已发布 GitHub Release 公告: https://github.com/$DataRepo/releases/tag/$Tag" -ForegroundColor Green
    }

    # 6. 可选：自动触发线上 VPS1 拉取云端热更（方案 2 融合）
    $DoNotify = $NotifyVps1.IsPresent
    if (-not $DoNotify -and -not $NoPrompt) {
        $PromptTarget = if ($VpsUrl) { " ($VpsUrl)" } else { "" }
        $Ans = Read-Host "是否顺手触发线上控制台$PromptTarget 立即拉取最新云端数据？(y/N)"
        if ($Ans -match '^[Yy]') { $DoNotify = $true }
    }

    if ($DoNotify) {
        if (-not $VpsUrl) {
            $VpsUrl = (Read-Host "请输入线上控制台地址（例如 https://warno.example.com）").Trim().TrimEnd('/')
        }
        if (-not $VpsUrl) {
            Write-Warning "未提供控制台地址，已跳过线上拉取。"
        } else {
        Write-Host "正在等待 GitHub Pages 发布新版本 $($Summary.new_version)（最多 90 秒）..." -ForegroundColor Yellow
        $PagesReady = $false
        for ($i = 0; $i -lt 18; $i++) {
            try {
                $RemoteMan = Invoke-RestMethod -Uri "$PagesBase/manifest.json?t=$([DateTimeOffset]::UtcNow.ToUnixTimeSeconds())" -TimeoutSec 10
                if ($RemoteMan.data_version -eq $Summary.new_version) {
                    $PagesReady = $true
                    break
                }
            } catch {}
            Start-Sleep -Seconds 5
        }
        if (-not $PagesReady) {
            Write-Warning "GitHub Pages 仍在刷新中，请 1 分钟后直接在网页后台点「一键云端热更」。"
        } else {
            $AdminUser = if ($env:WARNO_ADMIN_USER) { $env:WARNO_ADMIN_USER } else { Read-Host "请输入控制台管理员账号" }
            $SecPass = Read-Host "请输入管理员密码（暗文不回显，绝不落盘）" -AsSecureString
            $Bstr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($SecPass)
            try {
                $PlainPass = [Runtime.InteropServices.Marshal]::PtrToStringAuto($Bstr)
                $Sess = New-Object Microsoft.PowerShell.Commands.WebRequestSession
                $LoginBody = (@{ username = $AdminUser; password = $PlainPass } | ConvertTo-Json -Compress)
                $LoginRes = Invoke-RestMethod -Method Post -Uri "$VpsUrl/api/auth/login" -Body $LoginBody -ContentType "application/json; charset=utf-8" -WebSession $Sess -TimeoutSec 15
                if (-not $LoginRes.ok) {
                    Write-Warning "登录控制台失败，请改去网页后台手动点击「一键云端热更」。"
                } else {
                    $PullRes = Invoke-RestMethod -Method Post -Uri "$VpsUrl/api/admin/data-sync" -Body '{"action":"pull"}' -ContentType "application/json; charset=utf-8" -WebSession $Sess -TimeoutSec 120
                    Write-Host ("线上热更完成！version={0}, downloaded={1}, skipped={2}" -f $PullRes.data_version, $PullRes.downloaded, $PullRes.skipped_unchanged) -ForegroundColor Green
                }
            } finally {
                [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($Bstr)
                Remove-Variable PlainPass, SecPass, LoginBody -ErrorAction SilentlyContinue
            }
        }
        }
    }

    Write-Host ""
    Write-Host "全部完成！" -ForegroundColor Green
    Write-Host "  控制台清单 : $PagesBase/manifest.json"
    Write-Host "  战术库清单 : $PagesBase/tactical/manifest.json"
    Write-Host "  更新日志   : https://github.com/$DataRepo/blob/main/CHANGELOG.md"
} finally {
    if (Test-Path $WorkTmp) {
        Remove-Item -LiteralPath $WorkTmp -Recurse -Force -ErrorAction SilentlyContinue
    }
}
