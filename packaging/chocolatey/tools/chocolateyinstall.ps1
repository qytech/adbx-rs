$ErrorActionPreference = 'Stop'

$toolsDir = "$(Split-Path -Parent $MyInvocation.MyCommand.Definition)"

$packageArgs = @{
  packageName    = $env:ChocolateyPackageName
  unzipLocation  = $toolsDir
  url64bit       = 'https://github.com/qytech/adbx-rs/releases/download/v0.0.6/adbx-v0.0.6-x86_64-pc-windows-msvc.zip'
  checksum64     = '9dbe8e6b215da39bcbc1f1e9e8ada31fae0a8d43ea8789202dde2abf8c8a90e0'
  checksumType64 = 'sha256'
}

Install-ChocolateyZipPackage @packageArgs
