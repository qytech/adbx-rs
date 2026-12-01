$ErrorActionPreference = 'Stop'

$toolsDir = "$(Split-Path -Parent $MyInvocation.MyCommand.Definition)"

$packageArgs = @{
  packageName    = $env:ChocolateyPackageName
  unzipLocation  = $toolsDir
  url64bit       = 'https://github.com/qytech/adbx-rs/releases/download/v0.0.5/adbx-v0.0.5-x86_64-pc-windows-msvc.zip'
  checksum64     = '0cef247540516267d2c93d6ca7b15351538d917e48ceca104b1d2b4d5d428924'
  checksumType64 = 'sha256'
}

Install-ChocolateyZipPackage @packageArgs
