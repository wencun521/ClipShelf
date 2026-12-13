#Requires -Version 7.0
<#
  导出品牌图标资产（PNG / ICO）。

  用法：
    pwsh -File docs/brand/tools/export-icons.ps1
    pwsh -File docs/brand/tools/export-icons.ps1 -Qa        # 额外生成小尺寸对比图到临时目录

  注意：本文件顶部的几何常量必须与 assets/icon.svg 保持一致。
  SVG 是视觉母版，本文件是位图导出管线；改图时两处一起改，再跑一遍。
#>
[CmdletBinding()]
param(
    [string]$AssetsRoot,
    [switch]$Qa
)

$ErrorActionPreference = 'Stop'

if (-not $AssetsRoot) { $AssetsRoot = Join-Path $PSScriptRoot '..\assets' }
$AssetsRoot = [System.IO.Path]::GetFullPath($AssetsRoot)
$ExportDir = Join-Path $AssetsRoot 'export'

try {
    Add-Type -AssemblyName System.Drawing -ErrorAction Stop
} catch {
    throw 'System.Drawing 不可用：请在 Windows 上的 PowerShell 7 中运行本脚本。'
}

# ---- 几何（64 网格），与 icon.svg 对齐 -------------------------------------
$Canvas        = 64.0
$BoardRadius   = 14.0
$CardRadius    = 7.0
$SheenMaxSize  = 20          # 大于该尺寸才叠加 18% 白色高光
$GradientTop   = '#4F8DF7'
$GradientBase  = '#1F55D4'
$LineColor     = '#2563EB'
$InkColor      = '#1B2733'

$Cards = @(
    @{ X = 12.0; Y = 8.0;    W = 30.0; H = 34.0; Alpha = 82  },
    @{ X = 17.5; Y = 13.5;   W = 30.0; H = 35.0; Alpha = 158 },
    @{ X = 23.0; Y = 19.0;   W = 31.0; H = 37.0; Alpha = 255 }
)
$Lines = @(
    @{ X = 28.0; Y = 28.0; W = 20.0; H = 4.0 },
    @{ X = 28.0; Y = 36.0; W = 20.0; H = 4.0 },
    @{ X = 28.0; Y = 44.0; W = 12.0; H = 4.0 }
)
# ≤ 20px 时前两层提亮，否则小尺寸下三层白会糊成一片
$SmallLayerAlpha = @(112, 178)

# ---- 尺寸清单 -------------------------------------------------------------
$ColorSizes = @(16, 20, 24, 32, 40, 48, 64, 128, 256)
$MonoSizes  = @(16, 24, 32, 48, 64)
$IcoSizes   = @(16, 20, 24, 32, 40, 48, 64, 128, 256)

function New-RoundRect {
    param([double]$X, [double]$Y, [double]$W, [double]$H, [double]$R)
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = [double]($R * 2)
    $path.AddArc([float]$X, [float]$Y, [float]$d, [float]$d, 180, 90)
    $path.AddArc([float]($X + $W - $d), [float]$Y, [float]$d, [float]$d, 270, 90)
    $path.AddArc([float]($X + $W - $d), [float]($Y + $H - $d), [float]$d, [float]$d, 0, 90)
    $path.AddArc([float]$X, [float]($Y + $H - $d), [float]$d, [float]$d, 90, 90)
    $path.CloseFigure()
    return $path
}

function New-IconBitmap {
    param([int]$Size, [ValidateSet('color', 'mono-ink', 'mono-white')][string]$Mode)

    $bmp = New-Object System.Drawing.Bitmap($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode      = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode    = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)
    $g.ScaleTransform([float]($Size / $Canvas), [float]($Size / $Canvas))

    if ($Mode -eq 'color') {
        $board = New-RoundRect 0 0 $Canvas $Canvas $BoardRadius
        $g.SetClip($board)
        $grad = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
            (New-Object System.Drawing.PointF(0, 0)),
            (New-Object System.Drawing.PointF(0, [float]$Canvas)),
            [System.Drawing.ColorTranslator]::FromHtml($GradientTop),
            [System.Drawing.ColorTranslator]::FromHtml($GradientBase))
        $g.FillRectangle($grad, 0, 0, [float]$Canvas, [float]$Canvas)
        if ($Size -gt $SheenMaxSize) {
            $sheen = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
                (New-Object System.Drawing.PointF(0, 0)),
                (New-Object System.Drawing.PointF(0, [float]$Canvas)),
                [System.Drawing.Color]::FromArgb(46, 255, 255, 255),
                [System.Drawing.Color]::FromArgb(0, 255, 255, 255))
            $g.FillRectangle($sheen, 0, 0, [float]$Canvas, [float]$Canvas)
            $sheen.Dispose()
        }
        $g.ResetClip()
        $grad.Dispose()
        $board.Dispose()

        $index = 0
        foreach ($card in $Cards) {
            $alpha = [int]$card.Alpha
            if ($index -lt 2 -and $Size -le $SheenMaxSize) { $alpha = $SmallLayerAlpha[$index] }
            $path = New-RoundRect $card.X $card.Y $card.W $card.H $CardRadius
            $brush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb($alpha, 255, 255, 255))
            $g.FillPath($brush, $path)
            $brush.Dispose(); $path.Dispose()
            $index++
        }

        $ink = New-Object System.Drawing.SolidBrush([System.Drawing.ColorTranslator]::FromHtml($LineColor))
        foreach ($line in $Lines) {
            $path = New-RoundRect $line.X $line.Y $line.W $line.H 2
            $g.FillPath($ink, $path)
            $path.Dispose()
        }
        $ink.Dispose()
    }
    else {
        if ($Mode -eq 'mono-white') {
            $fill = [System.Drawing.Color]::FromArgb(255, 255, 255, 255)
        } else {
            $fill = [System.Drawing.ColorTranslator]::FromHtml($InkColor)
        }

        # 三张卡片先合并为剪影，再把文本行镂空（SourceCopy 直接写入透明度）
        $silhouette = New-Object System.Drawing.SolidBrush($fill)
        foreach ($card in $Cards) {
            $path = New-RoundRect $card.X $card.Y $card.W $card.H $CardRadius
            $g.FillPath($silhouette, $path)
            $path.Dispose()
        }
        $silhouette.Dispose()

        $g.CompositingMode = [System.Drawing.Drawing2D.CompositingMode]::SourceCopy
        $cut = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(0, 0, 0, 0))
        foreach ($line in $Lines) {
            $path = New-RoundRect $line.X $line.Y $line.W $line.H 2
            $g.FillPath($cut, $path)
            $path.Dispose()
        }
        $cut.Dispose()
        $g.CompositingMode = [System.Drawing.Drawing2D.CompositingMode]::SourceOver
    }

    $g.Dispose()
    return $bmp
}

function Save-IconPng {
    param([string]$Path, [int]$Size, [string]$Mode)
    $bmp = New-IconBitmap $Size $Mode
    try {
        $bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $bmp.Dispose()
    }
}

function Write-Ico {
    param([string]$Path, [string[]]$PngPaths)

    $payload = New-Object System.Collections.ArrayList
    foreach ($png in $PngPaths) { [void]$payload.Add([System.IO.File]::ReadAllBytes($png)) }

    $count = $payload.Count
    $stream = New-Object System.IO.MemoryStream
    $writer = New-Object System.IO.BinaryWriter($stream)
    $writer.Write([UInt16]0)           # reserved
    $writer.Write([UInt16]1)           # type: icon
    $writer.Write([UInt16]$count)

    $offset = 6 + 16 * $count
    for ($i = 0; $i -lt $count; $i++) {
        if ($PngPaths[$i] -notmatch '-(\d+)\.png$') { throw "无法从文件名推断尺寸：$($PngPaths[$i])" }
        $dimension = [int]$Matches[1]
        $byte = if ($dimension -ge 256) { 0 } else { $dimension }   # 256 在 ICO 头里记 0
        $writer.Write([Byte]$byte)
        $writer.Write([Byte]$byte)
        $writer.Write([Byte]0)         # 调色板
        $writer.Write([Byte]0)         # reserved
        $writer.Write([UInt16]1)       # color planes
        $writer.Write([UInt16]32)      # bits per pixel
        $writer.Write([UInt32]$payload[$i].Length)
        $writer.Write([UInt32]$offset)
        $offset += $payload[$i].Length
    }
    foreach ($data in $payload) { $writer.Write($data) }
    $writer.Flush()
    [System.IO.File]::WriteAllBytes($Path, $stream.ToArray())
    $writer.Dispose()
    $stream.Dispose()
}

function New-QaSheet {
    param([string]$Path)

    $scale = 6
    $cell = 40 * $scale
    $sizes = @(16, 24, 32, 64)
    $gap = 24
    $pad = 24
    $width = $pad * 2 + $cell * $sizes.Count + $gap * ($sizes.Count - 1)
    $height = $pad * 2 + ($cell + 46) * 2 + $gap

    $sheet = New-Object System.Drawing.Bitmap($width, $height, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($sheet)
    $g.Clear([System.Drawing.Color]::FromArgb(255, 12, 15, 19))
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::NearestNeighbor
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::Half

    $strips = @(
        @{ Y = $pad;                 Bg = '#F4F6F9' },
        @{ Y = $pad + $cell + $gap + 46; Bg = '#0F1217' }
    )
    foreach ($strip in $strips) {
        $bg = New-Object System.Drawing.SolidBrush([System.Drawing.ColorTranslator]::FromHtml($strip.Bg))
        $g.FillRectangle($bg, $pad - 12, [int]$strip.Y - 12, $width - ($pad - 12) * 2, $cell + 38)
        $bg.Dispose()

        $x = $pad
        foreach ($size in $sizes) {
            $bmp = New-IconBitmap $size 'color'
            $g.DrawImage($bmp, (New-Object System.Drawing.Rectangle($x, [int]$strip.Y, $cell, $cell)))
            $bmp.Dispose()
            $x += $cell + $gap
        }
    }

    $g.Dispose()
    $sheet.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    $sheet.Dispose()
}

# ---- 主流程 ---------------------------------------------------------------
if (-not (Test-Path $AssetsRoot)) { throw "资产目录不存在：$AssetsRoot" }
New-Item -ItemType Directory -Force -Path $ExportDir | Out-Null

foreach ($size in $ColorSizes) {
    Save-IconPng (Join-Path $ExportDir "icon-$size.png") $size 'color'
}
foreach ($size in $MonoSizes) {
    Save-IconPng (Join-Path $ExportDir "icon-mono-ink-$size.png") $size 'mono-ink'
    Save-IconPng (Join-Path $ExportDir "icon-mono-white-$size.png") $size 'mono-white'
}

$icoPath = Join-Path $AssetsRoot 'app.ico'
$icoSources = @()
foreach ($size in $IcoSizes) { $icoSources += (Join-Path $ExportDir "icon-$size.png") }
Write-Ico $icoPath $icoSources

$probe = New-Object System.Drawing.Icon($icoPath)
Write-Host ("app.ico 校验通过：{0}×{1}（{2} 个尺寸）" -f $probe.Width, $probe.Height, $IcoSizes.Count)
$probe.Dispose()

if ($Qa) {
    $qaPath = Join-Path $env:TEMP 'brand-icon-qa.png'
    New-QaSheet $qaPath
    Write-Host "小尺寸对比图：$qaPath（不变清晰度请放大到 100% 查看）"
}

Write-Host "彩色 PNG $($ColorSizes.Count) 个、单色 PNG $($MonoSizes.Count * 2) 个"
Write-Host "输出目录：$ExportDir"
