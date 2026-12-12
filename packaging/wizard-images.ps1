# Makes the installer's wizard images from the app icon, one per display
# scale (100 %, 125 %, 150 %, 200 %, 250 %), into packaging\wizard\:
#   small-*.png  top right of every page (55×55 at 100 %)
#   large-*.png  left of the welcome / finish page (164×314 at 100 %)
#
#   powershell -ExecutionPolicy Bypass -File packaging\wizard-images.ps1
#
# Run again after changing crates\app\assets\crewcam-512.png.
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing
$root = Split-Path -Parent $PSScriptRoot
$icon = [System.Drawing.Image]::FromFile((Join-Path $root "crates\app\assets\crewcam-512.png"))
$out = Join-Path $PSScriptRoot "wizard"
New-Item -ItemType Directory -Force $out | Out-Null

function New-Canvas([int]$w, [int]$h) {
    $bmp = New-Object System.Drawing.Bitmap $w, $h, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
    return $bmp, $g
}

foreach ($pct in 100, 125, 150, 200, 250) {
    $s = $pct / 100.0

    # Small: the icon alone on a transparent background.
    $n = [int][math]::Round(55 * $s)
    $bmp, $g = New-Canvas $n $n
    $g.DrawImage($icon, 0, 0, $n, $n)
    $g.Dispose()
    $bmp.Save((Join-Path $out "small-$pct.png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()

    # Large: app blue with the icon and the name.
    $w = [int][math]::Round(164 * $s); $h = [int][math]::Round(314 * $s)
    $bmp, $g = New-Canvas $w $h
    $g.Clear([System.Drawing.Color]::FromArgb(0x31, 0x82, 0xF6))
    $size = [int][math]::Round(88 * $s)
    $x = [int](($w - $size) / 2); $y = [int]($h * 0.32)
    $g.DrawImage($icon, $x, $y, $size, $size)
    $font = New-Object System.Drawing.Font "Segoe UI Semibold", ([single](17 * $s)), ([System.Drawing.FontStyle]::Regular), ([System.Drawing.GraphicsUnit]::Pixel)
    $fmt = New-Object System.Drawing.StringFormat
    $fmt.Alignment = [System.Drawing.StringAlignment]::Center
    $rect = New-Object System.Drawing.RectangleF 0, ([single]($y + $size + 12 * $s)), ([single]$w), ([single](30 * $s))
    $g.DrawString("crewcam", $font, [System.Drawing.Brushes]::White, $rect, $fmt)
    $font.Dispose(); $g.Dispose()
    $bmp.Save((Join-Path $out "large-$pct.png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}
$icon.Dispose()
Get-ChildItem $out | Format-Table Name, Length
